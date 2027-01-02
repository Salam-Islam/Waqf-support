//! Articles du centre d'aide (P4-T1b, SPEC F-KB-2 et F-KB-4) : copie de travail par langue, versions publiées en ajout
//! seul (la base refuse à `app_rw` de les modifier ou de les supprimer). Écrire exige `CanEditHelpCenter` (D13), publier,
//! dépublier, archiver ou créer une collection `CanPublishHelpCenter` (D14). Chaque geste part de la révision lue : si
//! elle n'est plus la dernière, il est refusé sans rien écraser ; il est décidé par `domain::article`, puis écrit et
//! audité dans la même transaction.
//!
//! Un geste public (D14) relit sous verrou le compte et le droit de son auteur : un compte désactivé ou un droit retiré
//! pendant que la page était ouverte ne publie plus. Un brouillon (D13) ne le fait pas, comme `store::responses` : la
//! session est relue à chaque requête, et rien n'atteint le public sans un geste D14.

use domain::article::{
    ArticleBody, ArticleError, ArticleSlug, ArticleState, ArticleText, ArticleTitle, ArticleVersion, EditStep,
    PublishStep, SEARCH_SLUG, may_cite,
};
use domain::article_info::{AppRange, ArticleInfo, Authority, Codes, Validity};
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter};
use domain::import_key::ImportKey;
use domain::old_path::OldPath;
use domain::rights::{Access, Right, active_extras};
use domain::{AgentId, ArticleId, CollectionId, IdError, Locale, Role, Timestamp, Version, limits};
use sqlx::postgres::PgRow;
use sqlx::{Connection, PgConnection, Row};

use crate::agents;
use crate::article_images;
use crate::audit;
use crate::bot::BotStoreError;
use crate::conversation::RepoError;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ArticlesError {
    #[error("article inconnu")]
    UnknownArticle,
    #[error("collection inconnue")]
    UnknownCollection,
    /// La révision lue n'est plus la dernière : rien n'est écrasé.
    #[error("révision périmée")]
    Conflict,
    #[error("adresse déjà prise dans cette langue")]
    SlugTaken,
    #[error("article déjà écrit dans cette langue")]
    LanguageTaken,
    /// Une borne de `domain::limits` est atteinte : langues, collections, articles, versions, nombre ou poids des images.
    #[error("trop de langues, de collections, d'articles, de versions ou d'images")]
    TooMany,
    /// La personne garde déjà toutes les images permises hors articles et bot (`ImageRoom::per_person`).
    #[error("trop d'images pour cette personne")]
    TooManyOwn,
    /// Compte désactivé, ou droit d'écrire ou de publier retiré depuis l'ouverture de la page.
    #[error("droit d'écrire ou de publier perdu")]
    Denied,
    /// Version de l'original absente pour une traduction, donnée pour un original, ou ni la dernière ni celle déjà citée.
    #[error("version de l'original invalide")]
    Source,
    /// Traduction reprise d'un ancien outil : à comparer à son original avant de la publier.
    #[error("traduction à comparer à son original")]
    Pending,
    /// L'article a déjà été publié : changer son adresse casserait des liens (redirections : P4-T3). Ou sa collection
    /// est celle de son original.
    #[error("adresse fixe")]
    AddressFixed,
    /// Une image citée n'existe pas, n'a pas encore sa copie, ou a été refusée.
    #[error("image absente ou pas prête")]
    Image,
    #[error("ancienne adresse déjà prise par un autre texte")]
    OldPathTaken,
    #[error("geste refusé : {0}")]
    Refused(ArticleError),
    /// L'article est verrouillé par une autre écriture au-delà du délai d'attente.
    #[error("article occupé")]
    Busy,
    #[error("journal d'audit indisponible")]
    Audit,
    /// Une valeur lue en base ne passe pas le domaine.
    #[error("article illisible en base")]
    Corrupt,
    /// Seul le code SQLSTATE est gardé : le détail de PostgreSQL peut citer une valeur.
    #[error("erreur de base de données (SQLSTATE {code:?})")]
    Database { code: Option<String> },
}

impl From<sqlx::Error> for ArticlesError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        if matches!(error, sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_)) {
            return Self::Corrupt;
        }
        let database = error.as_database_error();
        match database.and_then(|e| e.constraint()) {
            Some("articles_locale_slug_key" | "kb_collections_slug_key") => return Self::SlugTaken,
            Some("articles_translation_group_locale_key" | "articles_import_key_locale_key") => {
                return Self::LanguageTaken;
            }
            Some("redirects_pkey") => return Self::OldPathTaken,
            Some("articles_collection_id_fkey") => return Self::UnknownCollection,
            // Image effacée pendant la publication.
            Some("article_version_images_image_id_fkey") => return Self::Image,
            _ => {}
        }
        match database.and_then(|e| e.code()).map(|code| code.into_owned()) {
            Some(code) if code == "55P03" => Self::Busy,
            code => Self::Database { code },
        }
    }
}

/// Le bot partage les images du centre d'aide : seules des lectures de sa version désignée passent par ici.
impl From<BotStoreError> for ArticlesError {
    fn from(error: BotStoreError) -> Self {
        if let BotStoreError::Database { code } = error { Self::Database { code } } else { Self::Corrupt }
    }
}

impl From<IdError> for ArticlesError {
    fn from(_: IdError) -> Self {
        Self::Corrupt
    }
}

/// Un article et sa copie de travail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Article {
    pub id: ArticleId,
    pub collection: CollectionId,
    pub locale: Locale,
    pub slug: ArticleSlug,
    pub text: ArticleText,
    pub info: ArticleInfo,
    pub link: Link,
    pub state: ArticleState,
    /// À rendre avec le geste suivant (`expected`).
    pub revision: Version,
    /// Dernière personne qui a écrit le texte.
    pub author: AgentId,
    /// Dernière fois qu'une personne a publié l'article ou l'a dit toujours juste (rappel tous les 6 mois : P4-T5).
    pub last_reviewed_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Original,
    /// Traduit la version `source` de l'original `of`.
    Translation {
        of: ArticleId,
        source: ArticleVersion,
        freshness: Freshness,
    },
    /// Traduction reprise d'un ancien outil (P4-T3a) avec son original `of`, sans version citée : personne ne l'a encore
    /// comparée à lui. Un brouillon, jamais publié avant que quelqu'un dise quelle version elle traduit.
    Pending {
        of: ArticleId,
    },
}

/// Où en est la copie de travail d'une traduction ; déduit à la lecture, jamais écrit (ADR 0022).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    UpToDate,
    /// À mettre à jour : la dernière version publiée de l'original n'a plus le texte traduit.
    Late,
    /// L'original n'est plus visible (dépublié ou archivé) ; la traduction, elle, reste en ligne : à une personne de voir.
    OriginalWithdrawn,
    /// Les deux : le texte de l'original a changé, puis il a été retiré.
    LateAndWithdrawn,
}

/// Une version publiée, telle que figée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub text: ArticleText,
    pub info: ArticleInfo,
    pub source: Option<ArticleVersion>,
    pub author: AgentId,
    /// Qui a publié, si ce n'est pas l'auteur du texte.
    pub reviewed_by: Option<AgentId>,
}

pub(crate) fn text(title: &str, body: &str) -> Result<ArticleText, ArticlesError> {
    let parsed = ArticleTitle::parse(title).ok().zip(ArticleBody::parse(body).ok());
    // Une forme que le domaine corrigerait (espaces de bord, `\r\n`) est une ligne abîmée.
    let same = parsed.filter(|(t, b)| t.as_str() == title && b.as_str() == body);
    same.map(|(title, body)| ArticleText { title, body }).ok_or(ArticlesError::Corrupt)
}

pub(crate) fn number(n: Option<i64>) -> Result<Option<ArticleVersion>, ArticlesError> {
    n.map(ArticleVersion::new).transpose().map_err(|_| ArticlesError::Corrupt)
}

pub(crate) fn stored_revision(n: i64) -> Result<Version, ArticlesError> {
    u64::try_from(n).ok().and_then(|n| Version::new(n).ok()).ok_or(ArticlesError::Corrupt)
}

pub(crate) fn state(status: &str, live: Option<i64>) -> Result<ArticleState, ArticlesError> {
    ArticleState::from_parts(status, number(live)?).map_err(|_| ArticlesError::Corrupt)
}

pub(crate) async fn record(
    tx: &mut PgConnection,
    agent: AgentId,
    action: &'static str,
    target: Option<Result<AuditTarget, AuditError>>,
    detail: Option<(&'static str, AuditValue)>,
) -> Result<(), ArticlesError> {
    let entry = || {
        let mut details = AuditDetails::new();
        if let Some((key, value)) = detail {
            details.insert(AuditCode::from_static(key)?, value)?;
        }
        Ok(AuditEntry {
            actor: AuditActor::Agent(agent),
            action: AuditCode::from_static(action)?,
            target: target.transpose()?,
            ip_hash: None,
            details,
        })
    };
    let entry = entry().map_err(|_: AuditError| ArticlesError::Audit)?;
    audit::append(tx, &entry).await.map(|_| ()).map_err(|_| ArticlesError::Audit)
}

/// Verrou des créations (collections, articles) : les bornes tiennent aussi quand deux personnes créent en même temps.
pub(crate) const CREATE_LOCK: i64 = 0x7773_5f6b_6200; // « ws_kb »

/// Prend le verrou des créations et compte les lignes déjà là ; `TooMany` à `max`.
pub(crate) async fn room(tx: &mut PgConnection, count: &'static str, max: usize) -> Result<(), ArticlesError> {
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(CREATE_LOCK).execute(&mut *tx).await?;
    let found: i64 = sqlx::query_scalar(count).fetch_one(tx).await?;
    if usize::try_from(found).is_ok_and(|n| n < max) { Ok(()) } else { Err(ArticlesError::TooMany) }
}

/// L'auteur est encore un compte actif qui peut publier (D14). Sa ligne reste verrouillée en partage jusqu'au COMMIT :
/// une désactivation ou un retrait de droit (`store::team` verrouille la même ligne) attend, ou est déjà vu ici.
pub(crate) async fn still_publisher(
    tx: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    now: Timestamp,
) -> Result<(), ArticlesError> {
    still_allowed(tx, publisher.agent(), Right::PublishHelpCenter, now).await
}

/// `still_publisher` pour qui écrit sans publier (D13).
pub(crate) async fn still_editor(
    tx: &mut PgConnection,
    editor: &CanEditHelpCenter,
    now: Timestamp,
) -> Result<(), ArticlesError> {
    still_allowed(tx, editor.agent(), Right::EditHelpCenter, now).await
}

/// `still_publisher` pour un droit quelconque.
pub(crate) async fn still_allowed(
    tx: &mut PgConnection,
    agent: AgentId,
    right: Right,
    now: Timestamp,
) -> Result<(), ArticlesError> {
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    let role: Option<String> =
        sqlx::query_scalar("SELECT role::text FROM agents WHERE id = $1::uuid AND disabled_at IS NULL FOR SHARE")
            .bind(agent.to_string())
            .fetch_optional(&mut *tx)
            .await?;
    let role = Role::parse(&role.ok_or(ArticlesError::Denied)?).ok_or(ArticlesError::Corrupt)?;
    let grants = agents::grants(tx, agent).await.map_err(unread)?;
    let table = crate::role_rights::held(tx, now).await.map_err(unread)?;
    let access = Access::new(role, active_extras(&grants, now), table).map_err(|_| ArticlesError::Denied)?;
    if access.allows(right) { Ok(()) } else { Err(ArticlesError::Denied) }
}

/// Une lecture de droits qui échoue : tableau tenu par un changement en cours, panne (son SQLSTATE est gardé), ou donnée abîmée.
fn unread(error: RepoError) -> ArticlesError {
    match error {
        RepoError::Database { sqlstate: Some(code) } if code == "55P03" => ArticlesError::Busy,
        RepoError::Database { sqlstate: code } => ArticlesError::Database { code },
        _ => ArticlesError::Corrupt,
    }
}

/// Titres d'une collection en jsonb (langue → titre) : une langue au moins, `ARTICLE_LANGUAGES_MAX` au plus.
pub(crate) fn titles_json(titles: &[(Locale, ArticleTitle)]) -> Result<String, ArticlesError> {
    if titles.len() > limits::ARTICLE_LANGUAGES_MAX {
        return Err(ArticlesError::TooMany);
    }
    if titles.is_empty() {
        return Err(ArticlesError::Refused(ArticleError::Title));
    }
    let titles = titles.iter().map(|(lang, title)| (lang.as_str().to_owned(), title.as_str().into())).collect();
    Ok(serde_json::Value::Object(titles).to_string())
}

/// Crée une collection (`kb_collection.created`), titre en une langue au moins, rangée la dernière. Son titre n'est pas relu : d'où D14.
pub async fn create_collection(
    conn: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    slug: &ArticleSlug,
    titles: &[(Locale, ArticleTitle)],
    now: Timestamp,
) -> Result<CollectionId, ArticlesError> {
    let titles = titles_json(titles)?;
    if slug.as_str() == SEARCH_SLUG {
        return Err(ArticlesError::SlugTaken);
    }
    let mut tx = conn.begin().await?;
    still_publisher(&mut tx, publisher, now).await?;
    room(&mut tx, "SELECT count(*) FROM kb_collections", limits::KB_COLLECTIONS_MAX).await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO kb_collections (slug, titles, position)
             VALUES ($1, $2::jsonb, (SELECT coalesce(max(position), 0) + 1 FROM kb_collections)) RETURNING id::text",
    )
    .bind(slug.as_str())
    .bind(titles)
    .fetch_one(&mut *tx)
    .await?;
    let id = CollectionId::parse(&id)?;
    record(
        &mut tx,
        publisher.agent(),
        "kb_collection.created",
        Some(AuditTarget::new("kb_collection", id.as_uuid())),
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// Où va un nouvel article : un original dans une collection, ou la traduction d'un original déjà publié une fois.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Original(CollectionId),
    Translation {
        of: ArticleId,
        source: ArticleVersion,
    },
    /// Traduction reprise d'un ancien outil : son original peut n'avoir jamais été publié (`Link::Pending`).
    Pending {
        of: ArticleId,
    },
}

pub struct NewArticle {
    pub place: Place,
    pub locale: Locale,
    pub slug: ArticleSlug,
    pub text: ArticleText,
}

/// Crée un article en brouillon (`article.created`) ; une traduction reprend les métadonnées de l'original.
pub async fn create(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    new: &NewArticle,
    now: Timestamp,
) -> Result<ArticleId, ArticlesError> {
    let mut tx = conn.begin().await?;
    still_editor(&mut tx, editor, now).await?;
    let id = insert(&mut tx, editor, new, None, now).await?;
    tx.commit().await?;
    Ok(id)
}

/// `create`, dans la transaction de l'appelant ; `key` : l'identifiant de l'article dans l'outil d'où il vient (P4-T3a).
pub(crate) async fn insert(
    tx: &mut PgConnection,
    editor: &CanEditHelpCenter,
    new: &NewArticle,
    key: Option<&ImportKey>,
    now: Timestamp,
) -> Result<ArticleId, ArticlesError> {
    room(tx, "SELECT count(*) FROM articles", limits::ARTICLES_MAX).await?;
    let translates = match new.place {
        Place::Original(collection) => Err(collection),
        Place::Translation { of, source } => Ok((of, Some(source))),
        Place::Pending { of } => Ok((of, None)),
    };
    let (collection, group, source) = match translates {
        Err(collection) => (collection.as_uuid().to_string(), None, None),
        Ok((of, source)) => {
            let original = lock(tx, of).await?;
            if original.group != of || source.is_some_and(|source| !may_cite(source, None, original.latest)) {
                return Err(ArticlesError::Source);
            }
            original.state.revised().map_err(ArticlesError::Refused)?;
            let (collection, languages): (String, i64) = sqlx::query_as(
                "SELECT collection_id::text, (SELECT count(*) FROM articles t WHERE t.translation_group = a.id)
                 FROM articles a WHERE id = $1::uuid",
            )
            .bind(of.as_uuid().to_string())
            .fetch_one(&mut *tx)
            .await?;
            if usize::try_from(languages).map_or(true, |n| n >= limits::ARTICLE_LANGUAGES_MAX) {
                return Err(ArticlesError::TooMany);
            }
            (collection, Some(of.as_uuid().to_string()), source.map(ArticleVersion::get))
        }
    };
    let id: String = sqlx::query_scalar(
        "INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, source_version,
                               author_id, products, platforms, app_version_range, authority, valid_from, valid_until,
                               updated_at, import_key)
         SELECT n.id, $2::uuid, coalesce($3::uuid, n.id), $4, $5, $6, $7, $8, $9::uuid,
                coalesce(o.products, '{}'), coalesce(o.platforms, '{}'), o.app_version_range,
                coalesce(o.authority, 'team'), o.valid_from, o.valid_until,
                to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond', $10
         FROM (SELECT uuidv7() AS id) n LEFT JOIN articles o ON o.id = $3::uuid RETURNING id::text",
    )
    .bind(now.as_unix_micros())
    .bind(collection)
    .bind(group)
    .bind(new.locale.as_str())
    .bind(new.slug.as_str())
    .bind(new.text.title.as_str())
    .bind(new.text.body.as_str())
    .bind(source)
    .bind(editor.agent().as_uuid().to_string())
    .bind(key.map(ImportKey::as_str))
    .fetch_one(&mut *tx)
    .await?;
    let id = ArticleId::parse(&id)?;
    let detail = ("translation", AuditValue::Bool(translates.is_ok()));
    record(tx, editor.agent(), "article.created", Some(AuditTarget::new("article", id.as_uuid())), Some(detail))
        .await?;
    Ok(id)
}

/// Les anciennes adresses qui manquent à un article repris (P4-T3b), et combien. Prise par un autre article : refus.
pub(crate) async fn add_old_paths(tx: &mut PgConnection, id: ArticleId, old: &[OldPath]) -> Result<u64, ArticlesError> {
    let old: Vec<&str> = old.iter().map(OldPath::as_str).collect();
    let added = sqlx::query(
        "INSERT INTO redirects (from_path, article_id) SELECT path, $1::uuid FROM unnest($2::text[]) AS path
         WHERE NOT EXISTS (SELECT 1 FROM redirects r WHERE r.from_path = path AND r.article_id = $1::uuid)",
    )
    .bind(id.as_uuid().to_string())
    .bind(&old)
    .execute(tx)
    .await?;
    Ok(added.rows_affected())
}

/// Ce qu'un geste relit sous le verrou de l'article.
pub(crate) struct Locked {
    pub(crate) state: ArticleState,
    pub(crate) revision: Version,
    pub(crate) group: ArticleId,
    source: Option<ArticleVersion>,
    /// Dernière version publiée de l'article.
    pub(crate) latest: Option<ArticleVersion>,
}

/// État, version visible, révision, groupe, source.
type LockedRow = (String, Option<i64>, i64, String, Option<i64>);

async fn lock(tx: &mut PgConnection, id: ArticleId) -> Result<Locked, ArticlesError> {
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    let row: Option<LockedRow> = sqlx::query_as(
        "SELECT status::text, live_version::bigint, revision, translation_group::text, source_version::bigint
         FROM articles WHERE id = $1::uuid FOR UPDATE",
    )
    .bind(id.as_uuid().to_string())
    .fetch_optional(&mut *tx)
    .await?;
    let (status, live, revision, group, source) = row.ok_or(ArticlesError::UnknownArticle)?;
    Ok(Locked {
        state: state(&status, live)?,
        revision: stored_revision(revision)?,
        group: ArticleId::parse(&group)?,
        source: number(source)?,
        latest: latest(tx, id).await?,
    })
}

/// Le dernier numéro publié, lisible ou non ; `None` si l'article n'a jamais été publié.
pub async fn latest(tx: &mut PgConnection, id: ArticleId) -> Result<Option<ArticleVersion>, ArticlesError> {
    let sql = "SELECT max(number)::bigint FROM article_versions WHERE article_id = $1::uuid";
    number(sqlx::query_scalar(sql).bind(id.as_uuid().to_string()).fetch_one(tx).await?)
}

/// L'article verrouillé, à la révision lue par la personne ; `Conflict` sinon.
pub(crate) async fn lock_at(tx: &mut PgConnection, id: ArticleId, expected: Version) -> Result<Locked, ArticlesError> {
    let locked = lock(tx, id).await?;
    if locked.revision == expected { Ok(locked) } else { Err(ArticlesError::Conflict) }
}

/// Écrit le nouvel état et la révision suivante, qu'il rend.
pub(crate) async fn write_state(
    tx: &mut PgConnection,
    id: ArticleId,
    to: ArticleState,
    from: Version,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let next = from.next().map_err(|_| ArticlesError::Conflict)?;
    sqlx::query(
        "UPDATE articles SET status = $3::kb_status, live_version = $4, revision = $5,
                updated_at = to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond'
         WHERE id = $2::uuid",
    )
    .bind(now.as_unix_micros())
    .bind(id.as_uuid().to_string())
    .bind(to.status())
    .bind(to.live().map(ArticleVersion::get))
    .bind(i64::try_from(next.get()).map_err(|_| ArticlesError::Conflict)?)
    .execute(tx)
    .await?;
    Ok(next)
}

/// Date de dernière relecture.
pub(crate) async fn stamp_reviewed(tx: &mut PgConnection, id: ArticleId, now: Timestamp) -> Result<(), ArticlesError> {
    sqlx::query(
        "UPDATE articles SET last_reviewed_at =
                to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond'
         WHERE id = $2::uuid",
    )
    .bind(now.as_unix_micros())
    .bind(id.as_uuid().to_string())
    .execute(tx)
    .await?;
    Ok(())
}

/// Remplace la copie de travail (`article.revised`) ; l'article redevient un brouillon, la version visible reste.
/// `source` : pour une traduction, la version de l'original qu'elle traduit (`may_cite`) ; `None` pour un original, ou
/// pour une traduction reprise que personne n'a encore comparée à lui (`Link::Pending`).
pub async fn revise(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    (id, expected): (ArticleId, Version),
    text: &ArticleText,
    source: Option<ArticleVersion>,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let mut tx = conn.begin().await?;
    still_editor(&mut tx, editor, now).await?;
    let locked = lock_at(&mut tx, id, expected).await?;
    let to = locked.state.revised().map_err(ArticlesError::Refused)?;
    let source_ok = match source {
        None => locked.group == id || locked.source.is_none(),
        Some(given) => locked.group != id && may_cite(given, locked.source, latest(&mut tx, locked.group).await?),
    };
    if !source_ok {
        return Err(ArticlesError::Source);
    }
    sqlx::query(
        "UPDATE articles SET title = $2, body_md = $3, source_version = $4, author_id = $5::uuid WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(text.title.as_str())
    .bind(text.body.as_str())
    .bind(source.map(ArticleVersion::get))
    .bind(editor.agent().as_uuid().to_string())
    .execute(&mut *tx)
    .await?;
    let next = write_state(&mut tx, id, to, locked.revision, now).await?;
    record(&mut tx, editor.agent(), "article.revised", Some(AuditTarget::new("article", id.as_uuid())), None).await?;
    tx.commit().await?;
    Ok(next)
}

/// Propose à la relecture (`article.submitted`) ou remet en brouillon (`article.sent_back`).
pub async fn edit_step(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    (id, expected): (ArticleId, Version),
    step: EditStep,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let action = match step {
        EditStep::Submit => "article.submitted",
        EditStep::SendBack => "article.sent_back",
    };
    let mut tx = conn.begin().await?;
    still_editor(&mut tx, editor, now).await?;
    let next = move_to(&mut tx, editor.agent(), (id, expected), |s| s.edit_step(step), action, now).await?;
    tx.commit().await?;
    Ok(next)
}

/// Dépublie, archive ou restaure (`article.unpublished`, `article.archived`, `article.restored`) ; rien n'est supprimé.
pub async fn publish_step(
    conn: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    (id, expected): (ArticleId, Version),
    step: PublishStep,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let action = match step {
        PublishStep::Unpublish => "article.unpublished",
        PublishStep::Archive => "article.archived",
        PublishStep::Restore => "article.restored",
    };
    let mut tx = conn.begin().await?;
    still_publisher(&mut tx, publisher, now).await?;
    let next = move_to(&mut tx, publisher.agent(), (id, expected), |s| s.publish_step(step), action, now).await?;
    tx.commit().await?;
    Ok(next)
}

async fn move_to(
    tx: &mut PgConnection,
    agent: AgentId,
    (id, expected): (ArticleId, Version),
    change: impl FnOnce(ArticleState) -> Result<ArticleState, ArticleError>,
    action: &'static str,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let locked = lock_at(tx, id, expected).await?;
    let to = change(locked.state).map_err(ArticlesError::Refused)?;
    let next = write_state(tx, id, to, locked.revision, now).await?;
    record(tx, agent, action, Some(AuditTarget::new("article", id.as_uuid())), None).await?;
    Ok(next)
}

/// Publie la copie relue (`article.published`) : une version immuable de plus, que le public voit aussitôt, avec ses
/// images (`Image` si l'une manque).
pub async fn publish(
    conn: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    (id, expected): (ArticleId, Version),
    now: Timestamp,
) -> Result<ArticleVersion, ArticlesError> {
    let mut tx = conn.begin().await?;
    still_publisher(&mut tx, publisher, now).await?;
    let locked = lock_at(&mut tx, id, expected).await?;
    // Reprise d'un ancien outil, pas encore comparée à son original : le public ne saurait pas si elle est en retard.
    if locked.group != id && locked.source.is_none() {
        return Err(ArticlesError::Pending);
    }
    let version = ArticleVersion::after(locked.latest).map_err(ArticlesError::Refused)?;
    if version.get() > limits::ARTICLE_VERSIONS_MAX {
        return Err(ArticlesError::TooMany);
    }
    let to = locked.state.published(version).map_err(ArticlesError::Refused)?;
    let body: String = sqlx::query_scalar(
        "INSERT INTO article_versions (article_id, number, title, body_md, source_version, author_id, reviewed_by,
                                       products, platforms, app_version_range, authority, valid_from, valid_until, created_at)
         SELECT id, $3, title, body_md, source_version, author_id, nullif($4::uuid, author_id),
                products, platforms, app_version_range, authority, valid_from, valid_until,
                to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond'
         FROM articles WHERE id = $2::uuid RETURNING body_md",
    )
    .bind(now.as_unix_micros())
    .bind(id.as_uuid().to_string())
    .bind(version.get())
    .bind(publisher.agent().as_uuid().to_string())
    .fetch_one(&mut *tx)
    .await?;
    article_images::link(&mut tx, (id, version), &body).await?;
    write_state(&mut tx, id, to, locked.revision, now).await?;
    stamp_reviewed(&mut tx, id, now).await?;
    let detail = ("version", AuditValue::Int(i64::from(version.get())));
    record(
        &mut tx,
        publisher.agent(),
        "article.published",
        Some(AuditTarget::new("article", id.as_uuid())),
        Some(detail),
    )
    .await?;
    tx.commit().await?;
    Ok(version)
}

/// Instant lu en microsecondes.
pub(crate) fn instant(micros: Option<i64>) -> Result<Option<Timestamp>, ArticlesError> {
    micros.map(Timestamp::from_unix_micros).transpose().map_err(|_| ArticlesError::Corrupt)
}

/// Métadonnées d'un article ou d'une version ; une forme non canonique (codes en désordre) est une ligne abîmée.
pub(crate) fn info(row: &PgRow) -> Result<ArticleInfo, ArticlesError> {
    let codes = |column: &str| {
        let stored: Vec<String> = row.try_get(column)?;
        let borrowed: Vec<&str> = stored.iter().map(String::as_str).collect();
        Codes::parse(&borrowed).ok().filter(|codes| codes.as_slice() == stored).ok_or(ArticlesError::Corrupt)
    };
    let range: Option<String> = row.try_get("app_version_range")?;
    let (from, until) = (instant(row.try_get("valid_from_us")?)?, instant(row.try_get("valid_until_us")?)?);
    Ok(ArticleInfo {
        products: codes("products")?,
        platforms: codes("platforms")?,
        app_range: range.as_deref().map(AppRange::parse).transpose().map_err(|_| ArticlesError::Corrupt)?,
        authority: Authority::parse(row.try_get("authority")?).map_err(|_| ArticlesError::Corrupt)?,
        validity: Validity::new(from, until).map_err(|_| ArticlesError::Corrupt)?,
    })
}

/// Le lien d'un article de ce groupe avec son original : version citée, texte cité périmé, original visible.
pub(crate) fn link(
    (id, group): (ArticleId, ArticleId),
    source: Option<i64>,
    late: bool,
    original_live: bool,
) -> Result<Link, ArticlesError> {
    let freshness = match (original_live, late) {
        (false, true) => Freshness::LateAndWithdrawn,
        (false, false) => Freshness::OriginalWithdrawn,
        (true, true) => Freshness::Late,
        (true, false) => Freshness::UpToDate,
    };
    Ok(match number(source)? {
        Some(source) => Link::Translation { of: group, source, freshness },
        None if id == group => Link::Original,
        None => Link::Pending { of: group },
    })
}

fn article(row: &PgRow) -> Result<Article, ArticlesError> {
    let id = ArticleId::parse(row.try_get("id")?)?;
    let group = ArticleId::parse(row.try_get("translation_group")?)?;
    Ok(Article {
        id,
        collection: CollectionId::parse(row.try_get("collection_id")?)?,
        locale: Locale::parse(row.try_get("locale")?).map_err(|_| ArticlesError::Corrupt)?,
        slug: ArticleSlug::parse(row.try_get("slug")?).map_err(|_| ArticlesError::Corrupt)?,
        text: text(row.try_get("title")?, row.try_get("body_md")?)?,
        info: info(row)?,
        link: link((id, group), row.try_get("source_version")?, row.try_get("late")?, row.try_get("original_live")?)?,
        state: state(row.try_get("status")?, row.try_get("live_version")?)?,
        revision: stored_revision(row.try_get("revision")?)?,
        author: AgentId::parse(row.try_get("author_id")?)?,
        last_reviewed_at: instant(row.try_get("last_reviewed_us")?)?,
    })
}

/// Les textes ne sont comparés (donc lus) que si la version citée n'est plus la dernière.
/// Les articles du groupe de `$1`, ou lui seul (`$2` faux) : l'original d'abord, puis par code de langue.
const READ: &str = "SELECT a.id::text, a.collection_id::text, a.translation_group::text, a.locale, a.slug, a.title, a.body_md,
        a.source_version::bigint, CASE WHEN s.number <> o.number THEN (s.title, s.body_md) IS DISTINCT FROM (o.title, o.body_md) ELSE false END AS late,
        g.live_version IS NOT NULL AS original_live, a.status::text, a.live_version::bigint, a.revision, a.author_id::text,
        a.products, a.platforms, a.app_version_range, a.authority::text,
        (extract(epoch FROM a.valid_from) * 1000000)::bigint AS valid_from_us,
        (extract(epoch FROM a.valid_until) * 1000000)::bigint AS valid_until_us,
        (extract(epoch FROM a.last_reviewed_at) * 1000000)::bigint AS last_reviewed_us
     FROM articles a
     JOIN articles g ON g.id = a.translation_group
     LEFT JOIN article_versions s ON s.article_id = a.translation_group AND s.number = a.source_version
     LEFT JOIN article_versions o ON o.article_id = s.article_id
          AND o.number = (SELECT max(number) FROM article_versions WHERE article_id = s.article_id)
     WHERE a.translation_group = (SELECT translation_group FROM articles WHERE id = $1::uuid) AND ($2 OR a.id = $1::uuid)
     ORDER BY a.original_id IS NULL, a.locale LIMIT $3";

async fn read(conn: &mut PgConnection, id: ArticleId, all: bool) -> Result<Vec<Article>, ArticlesError> {
    let rows = sqlx::query(READ)
        .bind(id.as_uuid().to_string())
        .bind(all)
        .bind(i64::try_from(limits::ARTICLE_LANGUAGES_MAX).unwrap_or(i64::MAX))
        .fetch_all(conn)
        .await?;
    if rows.is_empty() {
        return Err(ArticlesError::UnknownArticle);
    }
    rows.iter().map(article).collect()
}

/// Titres en ligne de ces articles, chacun nommé par son original, dans chaque langue publiée (P5-T15g). Sans page en ligne,
/// l'article manque : le titre d'un brouillon ne sort pas d'ici.
pub async fn live_titles(
    conn: &mut PgConnection,
    originals: &[ArticleId],
) -> Result<Vec<(ArticleId, Locale, String)>, ArticlesError> {
    titles_of(conn, Some(originals.iter().map(|id| id.as_uuid().to_string()).collect())).await
}

/// Les mêmes titres, pour tous les articles en ligne (P5-T7d : choisir l'article d'un bloc). Au plus `ARTICLES_MAX` articles.
pub async fn all_live_titles(conn: &mut PgConnection) -> Result<Vec<(ArticleId, Locale, String)>, ArticlesError> {
    titles_of(conn, None).await
}

async fn titles_of(
    conn: &mut PgConnection,
    originals: Option<Vec<String>>,
) -> Result<Vec<(ArticleId, Locale, String)>, ArticlesError> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT a.translation_group::text, a.locale, v.title
         FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
         WHERE $1::uuid[] IS NULL OR a.translation_group = ANY($1::uuid[]) ORDER BY a.translation_group, a.locale",
    )
    .bind(originals)
    .fetch_all(conn)
    .await?;
    let line = |(id, locale, title): (String, String, String)| {
        Ok((ArticleId::parse(&id)?, Locale::parse(&locale).map_err(|_| ArticlesError::Corrupt)?, title))
    };
    rows.into_iter().map(line).collect()
}

/// Un article et toutes les langues du même groupe : l'original d'abord, puis par code de langue.
pub async fn group(conn: &mut PgConnection, id: ArticleId) -> Result<Vec<Article>, ArticlesError> {
    read(conn, id, true).await
}

/// Un article seul : une autre langue illisible ne le bloque pas.
pub async fn get(conn: &mut PgConnection, id: ArticleId) -> Result<Article, ArticlesError> {
    read(conn, id, false).await?.pop().ok_or(ArticlesError::UnknownArticle)
}

/// Une version publiée d'un article, visible ou non ; `None` si ce numéro n'existe pas.
pub async fn version(
    conn: &mut PgConnection,
    id: ArticleId,
    wanted: ArticleVersion,
) -> Result<Option<Published>, ArticlesError> {
    let row = sqlx::query(
        "SELECT title, body_md, source_version::bigint, author_id::text, reviewed_by::text, products, platforms,
                app_version_range, authority::text, (extract(epoch FROM valid_from) * 1000000)::bigint AS valid_from_us,
                (extract(epoch FROM valid_until) * 1000000)::bigint AS valid_until_us
         FROM article_versions WHERE article_id = $1::uuid AND number = $2",
    )
    .bind(id.as_uuid().to_string())
    .bind(wanted.get())
    .fetch_optional(conn)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let reviewer: Option<String> = row.try_get("reviewed_by")?;
    Ok(Some(Published {
        text: text(row.try_get("title")?, row.try_get("body_md")?)?,
        info: info(&row)?,
        source: number(row.try_get("source_version")?)?,
        author: AgentId::parse(row.try_get("author_id")?)?,
        reviewed_by: reviewer.as_deref().map(AgentId::parse).transpose()?,
    }))
}

/// Une personne citée dans l'historique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub id: AgentId,
    pub name: String,
}

/// Une version publiée, sans son texte (`version` le donne).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionLine {
    pub number: ArticleVersion,
    pub title: ArticleTitle,
    pub published_at: Timestamp,
    pub author: Person,
    /// Qui a publié, si ce n'est pas l'auteur du texte.
    pub reviewed_by: Option<Person>,
    /// Pour une traduction : la version de l'original traduite.
    pub source: Option<ArticleVersion>,
    /// La version que voit le public.
    pub live: bool,
}

/// Une page de l'historique, de la plus récente à la plus ancienne. Une ligne abîmée ne cache pas les autres : elle est
/// comptée, à dire à l'écran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub versions: Vec<VersionLine>,
    pub unreadable: usize,
    /// `before` de la page suivante ; `None` à la dernière.
    pub next: Option<ArticleVersion>,
}

/// Les versions publiées d'un article de numéro inférieur à `before` (toutes sans lui), au plus
/// `ARTICLE_VERSIONS_PAGE_SIZE`. Article inconnu ou jamais publié : aucune.
pub async fn versions(
    conn: &mut PgConnection,
    id: ArticleId,
    before: Option<ArticleVersion>,
) -> Result<History, ArticlesError> {
    let size = limits::ARTICLE_VERSIONS_PAGE_SIZE;
    // Une ligne de plus que la page : elle dit seulement qu'il y en a d'autres.
    let mut rows: Vec<VersionRow> = sqlx::query_as(
        "SELECT v.number::bigint, v.title, (extract(epoch FROM v.created_at) * 1000000)::bigint, v.author_id::text,
                w.display_name, v.reviewed_by::text, r.display_name, v.source_version::bigint,
                a.live_version IS NOT DISTINCT FROM v.number
         FROM article_versions v
         JOIN articles a ON a.id = v.article_id
         JOIN agents w ON w.id = v.author_id
         LEFT JOIN agents r ON r.id = v.reviewed_by
         WHERE v.article_id = $1::uuid AND ($2::integer IS NULL OR v.number < $2)
         ORDER BY v.number DESC LIMIT $3",
    )
    .bind(id.as_uuid().to_string())
    .bind(before.map(ArticleVersion::get))
    .bind(i64::try_from(size).unwrap_or(i64::MAX).saturating_add(1))
    .fetch_all(conn)
    .await?;
    let more = rows.len() > size;
    rows.truncate(size);
    let next = match rows.last() {
        Some(last) if more => number(Some(last.0))?,
        _ => None,
    };
    let total = rows.len();
    let versions: Vec<VersionLine> = rows.into_iter().filter_map(|row| version_line(row).ok()).collect();
    Ok(History { unreadable: total - versions.len(), versions, next })
}

/// Numéro, titre, date, auteur et son nom, relecteur et son nom, source, en ligne.
type VersionRow = (i64, String, i64, String, String, Option<String>, Option<String>, Option<i64>, bool);

fn version_line(row: VersionRow) -> Result<VersionLine, ArticlesError> {
    let (n, title, at, author, author_name, reviewer, reviewer_name, source, live) = row;
    let person = |id: &str, name: String| AgentId::parse(id).map(|id| Person { id, name });
    Ok(VersionLine {
        number: number(Some(n))?.ok_or(ArticlesError::Corrupt)?,
        title: ArticleTitle::parse(&title).ok().filter(|t| t.as_str() == title).ok_or(ArticlesError::Corrupt)?,
        published_at: instant(Some(at))?.ok_or(ArticlesError::Corrupt)?,
        author: person(&author, author_name)?,
        reviewed_by: reviewer.zip(reviewer_name).map(|(id, name)| person(&id, name)).transpose()?,
        source: number(source)?,
        live,
    })
}
