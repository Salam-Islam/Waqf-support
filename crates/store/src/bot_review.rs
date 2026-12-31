//! Relecture avant mise en ligne (P5-T3b1, BOT §6.1) : le graphe en attente et la dernière révision de chaque réponse
//! citée, lus dans un même état de la base ; les liens sont revérifiés avec la liste du jour ; la vérification du domaine
//! rend tous les constats ; l'empreinte du contenu n'existe que pour un graphe prêt. La mise en ligne (P5-T3b2) refait le
//! même calcul dans sa transaction et refuse si l'empreinte diffère de celle montrée ici. Le texte commun d'une réponse
//! ne porte jamais de variable d'email (refusée à l'écriture) : `ResponseUse::EmailVariables` n'est donc pas produit ici.
//! Un texte stocké qui ne passe plus les règles du jour, autres que la liste des liens, rend le bot illisible (`Corrupt`).

use std::collections::BTreeSet;

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditValue};
use domain::authz::{CanFollowBot, CanPublishBot};
use domain::bot::graph::risk::{self, Risk, Risks, Shown};
use domain::bot::graph::second_person::{SecondPerson, second_person};
use domain::bot::graph::{BlockKind, Filing, FlowKind, Graph, GraphDraft, ScreensError};
use domain::bot::graph_ready::{GraphFinding, Served, check_graph, ready_graph};
use domain::bot::{Message, ResponseUse};
use domain::catalogue::CatalogueCode;
use domain::response::{AllowedLinks, ResponseError, ResponseScope, ResponseText, ResponseTitle, TextKind};
use domain::rights::Right;
use domain::{AgentId, ArticleId, ArticleImageId, BotListId, BotOpId, Locale, ResponseId, TagId, Timestamp, limits};
use kb::bot_format::{self, CitedResponse, FormatError, GraphExchange};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::audit;
use crate::bot::{self, BotStoreError};
use crate::bot_approval::{self, SecondPersonPolicy};
use crate::bot_key::{self, BotKey};
use crate::bot_rollback;
use crate::bot_rollback::blocking;
use crate::bot_rules;
use crate::responses::{self, LateTranslation, ResponsesError};
use crate::sessions::ReauthPurpose;

/// Empreinte du contenu d'une future version : langues servies, graphe et textes des réponses citées dans ces langues.
/// Elle se répète pour un même contenu (retour arrière, BOT §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentDigest([u8; 32]);

impl ContentDigest {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Empreinte écrite en 64 caractères hexadécimaux minuscules (celle que montre la relecture).
    pub fn parse_hex(text: &str) -> Result<Self, BotStoreError> {
        Self::from_stored(&data_encoding::HEXLOWER.decode(text.as_bytes()).map_err(|_| BotStoreError::Corrupt)?)
    }

    /// Empreinte lue dans `bot_versions.content_digest`.
    pub(crate) fn from_stored(bytes: &[u8]) -> Result<Self, BotStoreError> {
        Ok(Self(<[u8; 32]>::try_from(bytes).map_err(|_| BotStoreError::Corrupt)?))
    }

    #[must_use]
    pub fn to_hex(&self) -> String {
        data_encoding::HEXLOWER.encode(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// Révision des changements en attente relue : la mise en ligne la redemande (une seule de deux simultanées).
    pub revision: u64,
    pub findings: Vec<GraphFinding>,
    /// `None` tant qu'une erreur bloque la mise en ligne.
    pub digest: Option<ContentDigest>,
    /// Réponses dont la traduction est en retard (V3) : un conseil, jamais un blocage ; `None` si l'âge n'a pas pu être
    /// lu (texte stocké abîmé hors de ce que montre le bot). Les textes courts du graphe n'ont pas de date par langue.
    pub late: Option<Vec<LateTranslation>>,
}

/// Les traductions en retard de ces réponses ; `None` si leur âge ne se lit pas.
pub async fn late(
    conn: &mut PgConnection,
    responses: &[ResponseId],
    served: &[Locale],
) -> Result<Option<Vec<LateTranslation>>, BotStoreError> {
    let ids: Vec<String> = responses.iter().map(|id| id.as_uuid().to_string()).collect();
    match responses::late_common(conn, &ids, served).await {
        Ok(late) => Ok(Some(late)),
        Err(ResponsesError::Database { code }) => Err(BotStoreError::Database { code }),
        Err(_) => Ok(None),
    }
}

/// Celles de ces réponses que le bot peut montrer, avec leur titre : publiques et pas archivées, comme dans `library`.
pub async fn showable(
    conn: &mut PgConnection,
    responses: &[ResponseId],
) -> Result<Vec<(ResponseId, String)>, BotStoreError> {
    let ids: Vec<String> = responses.iter().map(|id| id.as_uuid().to_string()).collect();
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id::text, title FROM responses WHERE id = ANY($1::uuid[]) AND scope = 'public' AND archived_at IS NULL ORDER BY id",
    )
    .bind(&ids)
    .fetch_all(conn)
    .await?;
    let read = |(id, title): (String, String)| Ok((ResponseId::parse(&id).map_err(|_| BotStoreError::Corrupt)?, title));
    rows.into_iter().map(read).collect()
}

/// Ces réponses vérifiées pour la dernière fois avant `before`, la plus ancienne d'abord.
pub async fn unverified(
    conn: &mut PgConnection,
    responses: &[ResponseId],
    before: Timestamp,
) -> Result<Vec<(ResponseId, Timestamp)>, BotStoreError> {
    let ids: Vec<String> = responses.iter().map(|id| id.as_uuid().to_string()).collect();
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT id::text, (extract(epoch FROM verified_at) * 1000000)::bigint FROM responses
         WHERE id = ANY($1::uuid[]) AND verified_at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
         ORDER BY verified_at, id",
    )
    .bind(&ids)
    .bind(before.as_unix_micros())
    .fetch_all(conn)
    .await?;
    let read = |(id, at): (String, i64)| Some((ResponseId::parse(&id).ok()?, Timestamp::from_unix_micros(at).ok()?));
    rows.into_iter().map(|row| read(row).ok_or(BotStoreError::Corrupt)).collect()
}

/// Relit les changements en attente avec l'état du jour de la bibliothèque, sans rien écrire.
pub async fn review(
    conn: &mut PgConnection,
    served: &[Locale],
    allowed: &AllowedLinks,
) -> Result<Review, BotStoreError> {
    // Au-delà, des textes manqueraient à la lecture bornée ci-dessous.
    if served.len() > limits::BOT_LANGUAGES_MAX {
        return Err(BotStoreError::TooLarge);
    }
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let draft = bot::draft(&mut tx).await?.ok_or(BotStoreError::NoDraft)?;
    let (state, cited) = library(&mut tx, draft.graph(), served, allowed).await?;
    let shown: Vec<ResponseId> = cited.iter().filter(|c| !c.texts.is_empty()).map(|c| c.id).collect();
    let late = late(&mut tx, &shown, served).await?;
    tx.commit().await?;
    let findings = check_graph(draft.graph(), &state);
    let digest = match content(&draft, &state, cited) {
        Ok((_, digest)) => Some(digest),
        Err(BotStoreError::NotReady) => None,
        Err(error) => return Err(error),
    };
    Ok(Review { revision: draft.revision(), findings, digest, late })
}

/// Les changements en attente et ce qui y est à corriger, lus dans un même état de la base, pour l'éditeur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub draft: GraphDraft,
    /// La version désignée.
    pub version: Option<u64>,
    /// Les siennes, sinon `first`.
    pub languages: Vec<Locale>,
    /// `None` : un texte cité de la bibliothèque, ou la version en ligne, ne se lit plus ; le bot se montre quand même.
    pub findings: Option<Vec<GraphFinding>>,
    /// Changements écartés que la mise en ligne refuserait ; aucun compté quand `findings` manque.
    pub aside: usize,
}

/// `None` : aucun changement en attente. `first` : les langues d'un bot jamais mis en ligne.
pub async fn check_draft(
    conn: &mut PgConnection,
    _: &CanFollowBot,
    first: &[Locale],
    allowed: &AllowedLinks,
) -> Result<Option<Checked>, BotStoreError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let Some(draft) = bot::draft(&mut tx).await? else { return Ok(None) };
    let designated: Option<(i64, Vec<String>)> = sqlx::query_as(
        "SELECT v.number, v.languages FROM bot_live l JOIN bot_versions v ON v.number = l.version WHERE l.id = 1",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let version = designated.as_ref().and_then(|(number, _)| u64::try_from(*number).ok());
    let languages = match designated {
        Some((_, codes)) => codes
            .iter()
            .map(|code| Locale::parse(code))
            .collect::<Result<_, _>>()
            .map_err(|_| BotStoreError::Corrupt)?,
        None => first.to_vec(),
    };
    let findings = match library(&mut tx, draft.graph(), &languages, allowed).await {
        Ok((state, _)) => Some(check_graph(draft.graph(), &state)),
        Err(BotStoreError::Corrupt) => None,
        Err(error) => return Err(error),
    };
    // Version en ligne illisible : ce qui reste écarté ne se compte pas, donc rien n'est dit juste.
    let (findings, aside) = match findings {
        None => (None, 0),
        found => match blocking(&mut tx, &languages).await {
            Ok(waiting) => (found, waiting.len()),
            Err(BotStoreError::Corrupt) => (None, 0),
            Err(error) => return Err(error),
        },
    };
    tx.commit().await?;
    Ok(Some(Checked { draft, version, languages, findings, aside }))
}

/// Étiquettes de l'encodage de l'empreinte : le fichier d'échange canonique, une par format. Changer de format ou de mise en
/// page change l'étiquette, et l'ancien encodage reste disponible pour recalculer l'empreinte des versions existantes.
const ENCODING: &[u8] = b"waqf-bot-content/format-3\n";
const OLD_ENCODING: &[u8] = b"waqf-bot-content/format-2\n";

/// Ce qu'une version garde de ce graphe prêt (`NotReady` sinon) et son empreinte ; un parcours dont la page dépasse
/// `BOT_TABLE_MAX_BYTES` dans une langue servie est refusé ici, à la relecture comme à la mise en ligne.
pub(crate) fn content(
    draft: &GraphDraft,
    state: &Served,
    cited: Vec<CitedResponse>,
) -> Result<(Stored, ContentDigest), BotStoreError> {
    let done = ready_graph(draft.graph(), state).map_err(|_| BotStoreError::NotReady)?;
    stored(draft, done.served(), cited)
}

/// [`content`] sans la vérification du domaine, que l'appelant a faite. `served` : triées et sans doublon.
pub(crate) fn stored(
    draft: &GraphDraft,
    served: &[Locale],
    cited: Vec<CitedResponse>,
) -> Result<(Stored, ContentDigest), BotStoreError> {
    let exchange = GraphExchange::new(draft.clone(), cited).map_err(|_| BotStoreError::Corrupt)?;
    for flow in draft.graph().flows().iter().filter(|f| !matches!(f.kind, FlowKind::Sub { .. })) {
        for locale in served {
            exchange.screens(flow.id, locale).map_err(|e| match e {
                ScreensError::TooLarge => BotStoreError::TooLarge,
                ScreensError::NoFlow | ScreensError::Unshowable(_) => BotStoreError::NotReady,
            })?;
        }
    }
    // Un bot trop gros pour être relu est refusé ici, avant toute écriture.
    let bytes = bot_format::write_graph(&exchange).map_err(|e| match e {
        FormatError::TooLarge => BotStoreError::TooLarge,
        _ => BotStoreError::Corrupt,
    })?;
    let codes: Vec<&str> = served.iter().map(Locale::as_str).collect();
    let digest = content_of(&codes, &bytes);
    let texts = String::from_utf8(bytes).map_err(|_| BotStoreError::Corrupt)?;
    Ok((Stored { languages: codes.into_iter().map(str::to_owned).collect(), texts }, digest))
}

/// Empreinte du contenu à partir des langues servies et des octets du fichier d'échange (ceux de `bot_versions.texts`).
pub(crate) fn content_of(served: &[&str], texts: &[u8]) -> ContentDigest {
    let mut hash = Sha256::new();
    let old = bot_format::graph_format(texts) == Some(bot_format::OLD_GRAPH_FORMAT);
    hash.update(if old { OLD_ENCODING } else { ENCODING });
    for code in served {
        hash.update(code.as_bytes());
        hash.update(b",");
    }
    hash.update(b"\n");
    hash.update(texts);
    ContentDigest(hash.finalize().into())
}

type Meta = (String, String, String, bool, bool);
type Text = (String, String, String, Vec<String>, Vec<String>);

/// Ce que « prêt » lit à côté du graphe : langues servies, état de chaque réponse citée, étiquettes actives et produits posés par
/// un bloc Classer, images dont la copie est prête, articles publiés, listes en service ; avec, pour les réponses que le bot peut montrer, leur texte commun dans les langues servies. Les
/// pages qu'un déclencheur peut viser viennent de la liste des sites autorisés du serveur.
pub(crate) async fn library(
    conn: &mut PgConnection,
    graph: &Graph,
    served: &[Locale],
    allowed: &AllowedLinks,
) -> Result<(Served, Vec<CitedResponse>), BotStoreError> {
    library_of(conn, graph, &bot::cited(graph), served, allowed).await
}

/// [`library`] qui ne lit que ces réponses : un texte abîmé d'une autre ne gêne pas.
pub(crate) async fn library_of(
    conn: &mut PgConnection,
    graph: &Graph,
    responses: &[ResponseId],
    served: &[Locale],
    allowed: &AllowedLinks,
) -> Result<(Served, Vec<CitedResponse>), BotStoreError> {
    let ids: Vec<String> = responses.iter().map(|id| id.as_uuid().to_string()).collect();
    let (mut marked, mut sold, mut pages) = (Vec::new(), Vec::new(), Vec::new());
    let mut filled = Vec::new();
    for block in graph.flows().iter().flat_map(|flow| &flow.blocks) {
        match &block.kind {
            BlockKind::Mark { set: Filing::Tag(tag), .. } => marked.push(tag.as_uuid().to_string()),
            BlockKind::Mark { set: Filing::Product(product), .. } => sold.push(product.as_str()),
            BlockKind::Article { article, .. } => pages.push(article.as_uuid().to_string()),
            BlockKind::List { list, .. } => filled.push(list.as_uuid().to_string()),
            BlockKind::Start { .. }
            | BlockKind::Message { .. }
            | BlockKind::Buttons { .. }
            | BlockKind::Answer(_)
            | BlockKind::Question { .. }
            | BlockKind::Team
            | BlockKind::Mark { set: Filing::Priority(_), .. }
            | BlockKind::Link { .. }
            | BlockKind::Video { .. }
            | BlockKind::Image { .. }
            | BlockKind::GoTo { .. }
            | BlockKind::SubEnd { .. } => {}
        }
    }
    let tags: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM tags WHERE id = ANY($1::uuid[]) AND archived_at IS NULL")
            .bind(&marked)
            .fetch_all(&mut *conn)
            .await?;
    let tags = tags.iter().map(|t| TagId::parse(t)).collect::<Result<_, _>>().map_err(|_| BotStoreError::Corrupt)?;
    let products: Vec<String> = sqlx::query_scalar(
        "SELECT slug FROM catalogue_items WHERE kind = 'product' AND slug = ANY($1) AND NOT retired",
    )
    .bind(&sold)
    .fetch_all(&mut *conn)
    .await?;
    let products = products
        .iter()
        .map(|p| CatalogueCode::parse(p))
        .collect::<Result<_, _>>()
        .map_err(|_| BotStoreError::Corrupt)?;
    let images: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM article_images WHERE id = ANY($1::uuid[]) AND state = 'ready'")
            .bind(image_ids(graph))
            .fetch_all(&mut *conn)
            .await?;
    let images = images
        .iter()
        .map(|i| ArticleImageId::parse(i))
        .collect::<Result<_, _>>()
        .map_err(|_| BotStoreError::Corrupt)?;
    let lists: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM bot_lists WHERE id = ANY($1::uuid[]) AND archived_at IS NULL")
            .bind(&filled)
            .fetch_all(&mut *conn)
            .await?;
    let lists =
        lists.iter().map(|l| BotListId::parse(l)).collect::<Result<_, _>>().map_err(|_| BotStoreError::Corrupt)?;
    let langs: Vec<&str> = served.iter().map(Locale::as_str).collect();
    let articles: Vec<(String, String)> = sqlx::query_as(
        "SELECT translation_group::text, locale FROM articles
         WHERE translation_group = ANY($1::uuid[]) AND locale = ANY($2) AND live_version IS NOT NULL",
    )
    .bind(&pages)
    .bind(&langs)
    .fetch_all(&mut *conn)
    .await?;
    let article = |(id, locale): &(String, String)| ArticleId::parse(id).ok().zip(Locale::parse(locale).ok());
    let articles = articles.iter().map(article).collect::<Option<_>>().ok_or(BotStoreError::Corrupt)?;
    let metas: Vec<Meta> = sqlx::query_as(
        "SELECT id::text, title, scope, official, archived_at IS NOT NULL FROM responses WHERE id = ANY($1::uuid[])",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await?;
    let texts: Vec<Text> = sqlx::query_as(
        "SELECT DISTINCT ON (response_id, lang) response_id::text, lang, body,
                ARRAY(SELECT l->>'host' FROM jsonb_array_elements(body_links) WITH ORDINALITY AS t(l, i) ORDER BY i),
                ARRAY(SELECT l->>'path' FROM jsonb_array_elements(body_links) WITH ORDINALITY AS t(l, i) ORDER BY i)
         FROM response_revisions WHERE response_id = ANY($1::uuid[]) AND lang = ANY($2)
         ORDER BY response_id, lang, revision DESC LIMIT $3",
    )
    .bind(&ids)
    .bind(&langs)
    .bind(i64::try_from(limits::BOT_CITED_TEXTS_MAX).map_err(|_| BotStoreError::Corrupt)?)
    .fetch_all(&mut *conn)
    .await?;
    let (mut uses, mut cited) = (Vec::new(), Vec::new());
    for (id, title, scope, official, archived) in metas {
        let id = ResponseId::parse(&id).map_err(|_| BotStoreError::Corrupt)?;
        let scope = ResponseScope::parse(&scope).map_err(|_| BotStoreError::Corrupt)?;
        // Les textes d'une réponse que le bot ne montrera pas ne sont pas relus : un ancien texte ne la rend pas illisible.
        let shown = scope == ResponseScope::Public && !archived;
        let own = texts.iter().filter(|t| shown && ResponseId::parse(&t.0).ok() == Some(id));
        let (mut lengths, mut kept, mut refused) = (Vec::new(), Vec::new(), false);
        for (_, lang, body, hosts, paths) in own {
            let links: Vec<(String, String)> = hosts.iter().cloned().zip(paths.iter().cloned()).collect();
            let stored =
                ResponseText::from_stored(body, &links, TextKind::Common).map_err(|_| BotStoreError::Corrupt)?;
            let authored = stored.authored();
            match ResponseText::parse(&authored, TextKind::Common, allowed) {
                Ok(text) => {
                    let locale = Locale::parse(lang).map_err(|_| BotStoreError::Corrupt)?;
                    lengths.push((locale, authored.chars().count()));
                    kept.push((locale, text));
                }
                Err(ResponseError::LinkNotAllowed) => refused = true,
                Err(_) => return Err(BotStoreError::Corrupt),
            }
        }
        let state = match (scope, archived, refused, official) {
            (ResponseScope::Agents, _, _, _) => ResponseUse::AgentsOnly,
            (_, true, _, _) => ResponseUse::Archived,
            (_, _, true, _) => ResponseUse::LinkRefused,
            (_, _, _, true) => ResponseUse::Official { lengths },
            _ => ResponseUse::Usable { lengths },
        };
        let title = ResponseTitle::parse(&title).map_err(|_| BotStoreError::Corrupt)?;
        uses.push((id, state));
        cited.push(CitedResponse { id, title, official, texts: kept });
    }
    let (locales, links) = (served.to_vec(), allowed.clone());
    let state =
        Served { locales, responses: uses, pages: allowed.pages(), tags, products, links, images, articles, lists };
    Ok((state, cited))
}

/// Règles du serveur pour un contenu qui part en ligne, relues à chaque geste.
#[derive(Debug, Clone, Copy)]
pub struct Rules<'a> {
    pub allowed: &'a AllowedLinks,
    /// Accord d'une deuxième personne, tant que le propriétaire n'a rien enregistré ([`bot_rules`]).
    pub second: SecondPersonPolicy,
}

/// Une demande de mise en ligne : la relecture montrée à la personne, les langues servies et la note.
#[derive(Debug, Clone)]
pub struct Publish {
    pub op: BotOpId,
    pub served: Vec<Locale>,
    pub seen: Review,
    pub note: Message,
}

/// Met en ligne les changements en attente, dans une seule transaction : verrou sur le pointeur, rejeu, révision lue,
/// relecture refaite, empreinte comparée à celle montrée, clé d'accès signée pour elle ([`bot_key`]), quota, version avec copie des textes, pointeur déplacé sans
/// changer l'état (arrêté le reste), gestes vidés, alerte à chaque administrateur, audit. Rend le numéro de la version.
pub async fn publish(
    conn: &mut PgConnection,
    editor: &CanPublishBot,
    key: BotKey<'_>,
    ask: Publish,
    rules: Rules<'_>,
    now: Timestamp,
) -> Result<u64, BotStoreError> {
    let (op, seen) = (ask.op, ask.seen.digest);
    for _ in 0..limits::BOT_VERSION_WRITE_TRIES_MAX {
        match publish_once(conn, editor, key, ask.clone(), rules, now).await {
            // Chaîne d'audit, pointeur ou brouillon changés par une autre transaction depuis l'instantané : tout est rejoué.
            Err(BotStoreError::Busy) => {}
            // Même opération envoyée deux fois en même temps : la seconde a attendu le verrou, puis trouvé la version écrite.
            // Si la première a créé la version, c'est un rejeu : on rend son numéro.
            Err(BotStoreError::Conflict) => {
                return match (seen, replayed(conn, editor, op).await?) {
                    (Some(seen), Some((number, content))) if content == seen.0 => number_u64(number),
                    _ => Err(BotStoreError::Conflict),
                };
            }
            other => return other,
        }
    }
    Err(BotStoreError::Busy)
}

/// Version déjà créée par cette opération et cet auteur : son numéro et son empreinte de contenu.
pub(crate) async fn replayed(
    conn: &mut PgConnection,
    editor: &CanPublishBot,
    op: BotOpId,
) -> Result<Option<(i64, Vec<u8>)>, BotStoreError> {
    Ok(sqlx::query_as(
        "SELECT number, content_digest FROM bot_versions WHERE op_id = $1::uuid AND author_id = $2::uuid",
    )
    .bind(op.as_uuid().to_string())
    .bind(editor.agent().as_uuid().to_string())
    .fetch_optional(&mut *conn)
    .await?)
}

async fn publish_once(
    conn: &mut PgConnection,
    editor: &CanPublishBot,
    key: BotKey<'_>,
    ask: Publish,
    rules: Rules<'_>,
    now: Timestamp,
) -> Result<u64, BotStoreError> {
    let seen = ask.seen.digest.ok_or(BotStoreError::NotReady)?;
    if ask.served.len() > limits::BOT_LANGUAGES_MAX {
        return Err(BotStoreError::TooLarge);
    }
    let op = ask.op.as_uuid().to_string();
    let mut tx = conn.begin().await?;
    // Un seul instantané pour toute la mise en ligne : changements en attente et bibliothèque lus dans le même état. Une
    // ligne verrouillée ci-dessous et changée par une autre transaction depuis cet instantané rend `Busy` : tout est rejoué.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    // Le pointeur sert de verrou : deux mises en ligne passent l'une après l'autre.
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *tx).await?;
    // Opération déjà utilisée : `publish` y reconnaît un rejeu (même auteur, même contenu) ou refuse.
    let used: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bot_versions WHERE op_id = $1::uuid)")
        .bind(&op)
        .fetch_one(&mut *tx)
        .await?;
    if used {
        return Err(BotStoreError::Conflict);
    }
    // La première version vient d'une commande du serveur (`first_version`), jamais d'une mise en ligne.
    if !has_version(&mut tx).await? {
        return Err(BotStoreError::NoVersion);
    }
    // Verrouillé : un geste ne peut pas se glisser entre cette lecture et la mise en ligne.
    let draft = bot::draft_locked(&mut tx).await?;
    if draft.revision() != ask.seen.revision {
        return Err(BotStoreError::Conflict);
    }
    let (state, cited) = library(&mut tx, draft.graph(), &ask.served, rules.allowed).await?;
    let (copy, content) = content(&draft, &state, cited)?;
    if content != seen {
        return Err(BotStoreError::Changed);
    }
    let approver = approver(&mut tx, editor, rules.second, &copy, &content, now).await?;
    // Signature liée à l'empreinte recalculée ici, pas à celle de la requête.
    bot_key::require(&mut tx, editor.agent(), key, (Right::PublishBot, ReauthPurpose::BotPublish(content)), now)
        .await?;
    // Écarts d'un retour arrière ni annulés ni confirmés : ils seraient remis en ligne sans que personne l'ait voulu.
    let kept = bot_rollback::kept_marks(&mut tx, &copy.languages, copy.texts.as_bytes()).await?;
    quota(&mut tx, editor.agent(), &["publish", "fix"], limits::BOT_PUBLISH_PER_DAY_MAX, now).await?;
    let new =
        NewVersion { origin: "publish", author: Some(editor.agent()), approver, op: Some(op), note: ask.note.as_str() };
    let number = write_version(&mut tx, new, &copy, &content, now).await?;
    // Ce qui part en ligne est désormais voulu : les écarts annulés ne doivent pas bloquer les corrections suivantes.
    // Restent ceux d'une réponse que cette version ne cite plus : ils attendent son retour.
    sqlx::query("DELETE FROM bot_discarded WHERE id <> ALL($1)").bind(&kept).execute(&mut *tx).await?;
    tx.commit().await?;
    number_u64(number)
}

/// Première version (BOT §6, première mise en service) : créée par une commande du serveur à partir des changements en
/// attente, sans auteur, seulement s'il n'existe encore aucune version. Le bot reste arrêté : l'administrateur le
/// relance quand l'équipe a relu. L'empreinte donnée est celle que l'équipe a relue (`review`). Ni quota ni identifiant
/// d'opération : une seconde exécution est refusée.
pub async fn first_version(
    conn: &mut PgConnection,
    served: &[Locale],
    seen: &ContentDigest,
    allowed: &AllowedLinks,
    now: Timestamp,
) -> Result<u64, BotStoreError> {
    if served.len() > limits::BOT_LANGUAGES_MAX {
        return Err(BotStoreError::TooLarge);
    }
    for _ in 0..limits::BOT_VERSION_WRITE_TRIES_MAX {
        match first_once(conn, served, seen, allowed, now).await {
            Err(BotStoreError::Busy) => {}
            other => return other,
        }
    }
    Err(BotStoreError::Busy)
}

async fn first_once(
    conn: &mut PgConnection,
    served: &[Locale],
    seen: &ContentDigest,
    allowed: &AllowedLinks,
    now: Timestamp,
) -> Result<u64, BotStoreError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *tx).await?;
    if has_version(&mut tx).await? {
        return Err(BotStoreError::HasVersion);
    }
    let draft = bot::draft_locked(&mut tx).await?;
    let (state, cited) = library(&mut tx, draft.graph(), served, allowed).await?;
    let (copy, content) = content(&draft, &state, cited)?;
    // Le contenu relu par l'équipe, rien d'autre : un geste ou un texte changé depuis est refusé.
    if &content != seen {
        return Err(BotStoreError::Changed);
    }
    let new = NewVersion { origin: "first", author: None, approver: None, op: None, note: "" };
    let number = write_version(&mut tx, new, &copy, &content, now).await?;
    tx.commit().await?;
    number_u64(number)
}

/// Refuse (`Quota`) si ce compte a déjà créé `max` versions de ces origines sur les dernières 24 heures écoulées.
pub(crate) async fn quota(
    tx: &mut Transaction<'_, Postgres>,
    author: AgentId,
    origins: &[&str],
    max: usize,
    now: Timestamp,
) -> Result<(), BotStoreError> {
    let recent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM bot_versions WHERE author_id = $1::uuid AND origin = ANY($2) AND created_at > to_timestamp(0)
           + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond' - interval '24 hours'",
    )
    .bind(author.as_uuid().to_string())
    .bind(origins)
    .bind(now.as_unix_micros())
    .fetch_one(&mut **tx)
    .await?;
    if usize::try_from(recent).map_err(|_| BotStoreError::Corrupt)? >= max { Err(BotStoreError::Quota) } else { Ok(()) }
}

pub(crate) async fn has_version(tx: &mut Transaction<'_, Postgres>) -> Result<bool, BotStoreError> {
    Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bot_versions)").fetch_one(&mut **tx).await?)
}

/// Ce qui distingue une version de la suivante : origine, auteur (aucun pour la première), opération, note.
pub(crate) struct NewVersion<'a> {
    pub(crate) origin: &'static str,
    pub(crate) author: Option<AgentId>,
    /// Deuxième personne dont l'accord a été exigé (V1).
    pub(crate) approver: Option<AgentId>,
    pub(crate) op: Option<String>,
    pub(crate) note: &'a str,
}

/// Ce que la version garde, octet pour octet : langues servies et fichier d'échange (graphe et
/// copie des textes).
pub(crate) struct Stored {
    pub(crate) languages: Vec<String>,
    pub(crate) texts: String,
}

/// Écrit la version et ses suites, dans la transaction de l'appelant : version, pointeur (état inchangé), changements
/// en attente rattachés à la version (révision suivante ; gestes vidés par une mise en ligne de tous les changements ;
/// après une correction, un retrait ou un retour arrière, ils restent en attente), alerte aux administrateurs, audit.
pub(crate) async fn write_version(
    tx: &mut Transaction<'_, Postgres>,
    new: NewVersion<'_>,
    copy: &Stored,
    content: &ContentDigest,
    now: Timestamp,
) -> Result<i64, BotStoreError> {
    let author = new.author.map(|a| a.as_uuid().to_string());
    let number: i64 =
        sqlx::query_scalar("SELECT coalesce(max(number), 0) + 1 FROM bot_versions").fetch_one(&mut **tx).await?;
    let record = record_digest(number, new.origin, content, new.note);
    // Avant de déplacer le pointeur : la version encore en ligne, pour les codes de risque de l'alerte (X48).
    let after = read_shown(copy)?;
    let risks = risks_of(tx, &after).await?;
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, note,
                                   author_id, op_id, created_at, approver_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8::uuid, $9::uuid,
                 to_timestamp(0) + ($10 / 1000000) * interval '1 second' + ($10 % 1000000) * interval '1 microsecond', $11::uuid)",
    )
    .bind(number)
    .bind(new.origin)
    .bind(&copy.languages)
    .bind(&copy.texts)
    .bind(content.0.to_vec())
    .bind(record.to_vec())
    .bind(new.note)
    .bind(&author)
    .bind(&new.op)
    .bind(now.as_unix_micros())
    .bind(new.approver.map(|a| a.to_string()))
    .execute(&mut **tx)
    .await?;
    link_images(tx, number, &after.0).await?;
    sqlx::query(
        "UPDATE bot_live SET version = $1, changed_by = $2::uuid,
                changed_at = to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
         WHERE id = 1",
    )
    .bind(number)
    .bind(&author)
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE bot_draft SET base_version = $1, revision = revision + 1 WHERE id = 1")
        .bind(number)
        .execute(&mut **tx)
        .await?;
    // Un accord valait pour passer de l'ancienne version à celle-ci.
    sqlx::query("DELETE FROM bot_approvals").execute(&mut **tx).await?;
    if matches!(new.origin, "first" | "publish") {
        sqlx::query("DELETE FROM bot_draft_ops").execute(&mut **tx).await?;
    }
    let template = if new.origin == "rollback" { "bot_rolled_back" } else { "bot_published" };
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', 'bot.published:' || $1 || ':' || id,
                jsonb_build_object('template', $2::text, 'agent_id', id::text, 'version', $1,
                                   'risks', to_jsonb($3::text[]), 'languages', to_jsonb($4::text[]))
         FROM agents WHERE role IN ('admin', 'owner') AND disabled_at IS NULL",
    )
    .bind(number)
    .bind(template)
    .bind(risks.codes.iter().map(|r| r.as_str()).collect::<Vec<_>>())
    .bind(risks.languages.iter().map(Locale::as_str).collect::<Vec<_>>())
    .execute(&mut **tx)
    .await?;
    let actor = new.author.map_or(AuditActor::System, AuditActor::Agent);
    // La version s'écrit en lecture répétable : si une autre transaction a ajouté une ligne d'audit depuis l'instantané,
    // la fin de chaîne lue est périmée et l'ajout heurte l'unicité de l'empreinte précédente (23505). Rien n'est écrit :
    // l'appelant rejoue toute la transaction, un nombre borné de fois ; une chaîne durablement refusée rend `Busy`.
    audit::append(tx, &published(actor, new.approver, new.origin, number, content, record)?).await.map_err(
        |e| match e {
            audit::AuditStoreError::Database { sqlstate } if sqlstate.as_deref() == Some("23505") => {
                BotStoreError::Busy
            }
            audit::AuditStoreError::Database { sqlstate } => BotStoreError::Database { code: sqlstate },
            _ => BotStoreError::Corrupt,
        },
    )?;
    Ok(number)
}

fn image_ids(graph: &Graph) -> Vec<String> {
    graph.images().iter().map(|image| image.as_uuid().to_string()).collect()
}

/// Lie à la version qui vient d'être écrite les images qu'elle montre ; toutes doivent être prêtes (`NotReady`).
async fn link_images(tx: &mut Transaction<'_, Postgres>, version: i64, graph: &Graph) -> Result<(), BotStoreError> {
    let images = image_ids(graph);
    let linked = sqlx::query(
        "INSERT INTO bot_version_images (version, image_id)
         SELECT $1, id FROM article_images WHERE id = ANY($2::uuid[]) AND state = 'ready'",
    )
    .bind(version)
    .bind(&images)
    .execute(&mut **tx)
    .await?;
    if usize::try_from(linked.rows_affected()) == Ok(images.len()) { Ok(()) } else { Err(BotStoreError::NotReady) }
}

/// Graphe, langues servies, textes des réponses et réponses officielles d'une version, sans relire les liens.
pub(crate) type Read = (Graph, Vec<Locale>, Vec<(ResponseId, Vec<(Locale, String)>)>, Vec<ResponseId>);

pub(crate) fn read_shown(copy: &Stored) -> Result<Read, BotStoreError> {
    let locale = |code: &String| Locale::parse(code).map_err(|_| BotStoreError::Corrupt);
    let (graph, raw, official) =
        bot_format::read_graph_for_compare(copy.texts.as_bytes()).map_err(|_| BotStoreError::Corrupt)?;
    let languages = copy.languages.iter().map(locale).collect::<Result<_, _>>()?;
    let mut responses = Vec::new();
    for (id, texts) in raw {
        let texts = texts.into_iter().map(|(l, t)| Ok((locale(&l)?, t))).collect::<Result<_, BotStoreError>>()?;
        responses.push((id, texts));
    }
    Ok((graph, languages, responses, official))
}

/// La version en ligne, s'il y en a une ; l'erreur intérieure la dit illisible.
async fn live_shown(tx: &mut Transaction<'_, Postgres>) -> Result<Option<Result<Read, BotStoreError>>, BotStoreError> {
    let live: Option<(Vec<String>, String)> = sqlx::query_as(
        "SELECT v.languages, v.texts FROM bot_live l JOIN bot_versions v ON v.number = l.version WHERE l.id = 1",
    )
    .fetch_optional(&mut **tx)
    .await?;
    Ok(live.map(|(languages, texts)| read_shown(&Stored { languages, texts })))
}

/// Qui a donné son accord à ce contenu, si les règles en vigueur ([`bot_rules`]) le demandent à `editor` ; `policy` : le
/// réglage du serveur. Accord demandé et absent : `NeedsApproval`.
pub(crate) async fn approver(
    tx: &mut Transaction<'_, Postgres>,
    editor: &CanPublishBot,
    policy: SecondPersonPolicy,
    copy: &Stored,
    content: &ContentDigest,
    now: Timestamp,
) -> Result<Option<AgentId>, BotStoreError> {
    let risky = needs_second_person(tx, copy).await?;
    if !bot_rules::asks(tx, editor.agent(), (policy, risky), now).await? {
        return Ok(None);
    }
    Ok(Some(bot_approval::second_person(tx, editor.agent(), content, now).await?))
}

/// Ce contenu demande-t-il l'accord d'une deuxième personne (V1) ? Oui aussi quand la version en ligne est illisible.
async fn needs_second_person(tx: &mut Transaction<'_, Postgres>, copy: &Stored) -> Result<bool, BotStoreError> {
    Ok(second_person_reasons(tx, copy).await?.is_none_or(|reasons| !reasons.is_empty()))
}

/// Pourquoi l'accord d'une deuxième personne est demandé ; vide : il ne l'est pas. `None` : pas de version en ligne à
/// comparer, ou illisible, l'accord est donc demandé.
pub(crate) async fn second_person_reasons(
    tx: &mut Transaction<'_, Postgres>,
    copy: &Stored,
) -> Result<Option<BTreeSet<SecondPerson>>, BotStoreError> {
    let Some(Ok(before)) = live_shown(tx).await? else { return Ok(None) };
    Ok(Some(second_person(&shown(&before), &shown(&read_shown(copy)?))))
}

/// Codes de risque du contenu `after` face à la version en ligne. Une version en ligne illisible n'empêche pas de la
/// remplacer : tout compte alors comme neuf, avec le code `Uncompared`.
async fn risks_of(tx: &mut Transaction<'_, Postgres>, after: &Read) -> Result<Risks, BotStoreError> {
    let before = live_shown(tx).await?;
    let unreadable = matches!(before, Some(Err(_)));
    let before = before.and_then(Result::ok);
    let french = Locale::parse("fr").map_err(|_| BotStoreError::Corrupt)?;
    let mut out = risk::risks(before.as_ref().map(shown).as_ref(), &shown(after), french);
    if unreadable {
        out.codes.insert(Risk::Uncompared);
    }
    Ok(out)
}

fn shown((graph, languages, responses, official): &Read) -> Shown<'_> {
    Shown { graph, languages, responses, official }
}

pub(crate) fn number_u64(number: i64) -> Result<u64, BotStoreError> {
    u64::try_from(number).map_err(|_| BotStoreError::Corrupt)
}

/// Empreinte de l'enregistrement (BOT §5) : numéro, origine, empreinte du contenu, puis la note.
pub(crate) fn record_digest(number: i64, origin: &str, content: &ContentDigest, note: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(format!("waqf-bot-version/1\n{number}\n{origin}\n").as_bytes());
    hash.update(content.0);
    hash.update(note.as_bytes());
    hash.finalize().into()
}

/// Audit d'une mise en ligne : numéro, empreinte du contenu et empreinte de l'enregistrement, jamais de texte.
fn published(
    actor: AuditActor,
    approver: Option<AgentId>,
    origin: &str,
    number: i64,
    content: &ContentDigest,
    record: [u8; 32],
) -> Result<AuditEntry, BotStoreError> {
    let code = |c| AuditCode::from_static(c).map_err(|_| BotStoreError::Corrupt);
    let mut details = AuditDetails::new();
    for (key, value) in [
        ("version", AuditValue::Int(number)),
        ("content", AuditValue::Digest(content.0)),
        ("record", AuditValue::Digest(record)),
    ] {
        details.insert(code(key)?, value).map_err(|_| BotStoreError::Corrupt)?;
    }
    if let Some(approver) = approver {
        details.insert(code("approver")?, AuditValue::Id(approver.as_uuid())).map_err(|_| BotStoreError::Corrupt)?;
    }
    // Une correction seule ou un sujet retiré se distinguent d'une mise en ligne entière.
    if let Some(alone) = ["fix", "withdraw"].into_iter().find(|alone| *alone == origin) {
        details.insert(code("alone")?, AuditValue::Code(code(alone)?)).map_err(|_| BotStoreError::Corrupt)?;
    }
    Ok(AuditEntry {
        actor,
        action: code(match origin {
            "first" => "bot.version.first",
            "rollback" => "bot.version.rollback",
            _ => "bot.version.published",
        })?,
        target: None,
        ip_hash: None,
        details,
    })
}
