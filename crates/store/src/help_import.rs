//! Reprise des articles d'un ancien outil (P4-T3a, F-HC-4, MIGRATION §2), par la commande du serveur `app articles-import`.
//! Le fichier et le dossier d'images sont préparés hors de ce dépôt (`kb::help_import`).
//!
//! Tout arrive en brouillon, au nom d'un compte qui a D13 et D14 ; seules les collections qui manquent sont créées. Chaque
//! langue d'un article est une transaction à elle, images comprises : un refus ne garde rien d'elle et n'arrête pas les
//! autres. Un article déjà repris n'est jamais réécrit, l'équipe a pu le corriger : relancer ne reprend que ce qui manque.

use std::collections::HashMap;
use std::fmt;

use domain::article::{ArticleBody, ArticleSlug, ArticleText};
use domain::article_image::{ArticleImageFile, ImageFileError, address};
use domain::audit::AuditValue;
use domain::authz::CanImportContent;
use domain::import_key::ImportKey;
use domain::rights::Right;
use domain::{AgentId, ArticleId, ArticleImageId, CollectionId, EmailAddress, Locale, Timestamp};
use kb::article_html::{self, Dropped, RenderError};
use kb::help_import::{Article, Fault, HelpFile, Local, local_links, rewrite};
use sqlx::{Connection, PgConnection};

use crate::articles::{self, ArticlesError, NewArticle, Place, record, still_allowed};
use crate::{article_images, article_shelf};

/// Pourquoi un objet n'est pas repris.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error(transparent)]
    File(#[from] Fault),
    #[error(transparent)]
    Store(#[from] ArticlesError),
    #[error("image « {0} » absente ou illisible dans le dossier")]
    NoImage(String),
    #[error("image « {0} » : {1}")]
    Image(String, ImageFileError),
    #[error("lien vers l'article « {0} », absent du fichier ou refusé à la lecture")]
    UnknownArticle(String),
    #[error(
        "plus de place pour les images en attente de copie : attendre quelques minutes, puis relancer ; si cela continue, relever « Images gardées en tout » dans les réglages, sauf si le poids total (2 Gio) est atteint"
    )]
    ImagesFull,
    #[error("affichage impossible : {0}")]
    Render(#[from] RenderError),
    #[error("le texte d'origine n'est pas repris : corriger, puis relancer")]
    Original,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Avec ce que la page ne montrera pas comme écrit.
    Imported {
        dropped: Vec<Dropped>,
        more: bool,
    },
    AlreadyThere,
    /// Texte déjà là, laissé tel quel ; autant d'anciennes adresses ajoutées.
    OldPaths(u64),
    /// Texte repris, mais son lien vers cet article ne mène pas à la page voulue.
    LostLink(String),
    Refused(Refusal),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    /// Ce dont il s'agit, par ses identifiants.
    pub about: String,
    pub outcome: Outcome,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub lines: Vec<Line>,
}

impl Report {
    fn say(&mut self, about: String, outcome: Outcome) {
        self.lines.push(Line { about, outcome });
    }
    fn count(&self, wanted: fn(&Outcome) -> bool) -> usize {
        self.lines.iter().filter(|line| wanted(&line.outcome)).count()
    }
    #[must_use]
    pub fn imported(&self) -> usize {
        self.count(|o| matches!(o, Outcome::Imported { .. }))
    }
    #[must_use]
    pub fn refused(&self) -> usize {
        self.count(|o| matches!(o, Outcome::Refused(_)))
    }
}

/// Une ligne par objet refusé ou montré autrement qu'écrit, puis les totaux ; ce qui est repris tel quel se compte.
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for Line { about, outcome } in &self.lines {
            match outcome {
                Outcome::Refused(why) => writeln!(f, "refusé : {about} : {why}")?,
                Outcome::Imported { dropped, more } => {
                    for item in dropped {
                        let (kind, label) = match item {
                            Dropped::Link(label) => ("lien", label.trim().to_owned()),
                            Dropped::ImageAddress(label) => ("image hors du dossier", label.trim().to_owned()),
                            Dropped::ImageText(id) => ("image sans texte de remplacement", address(*id)),
                        };
                        writeln!(f, "à revoir : {about} : {kind} pas affiché : « {} »", label.replace('\n', " "))?;
                    }
                    if *more {
                        writeln!(f, "à revoir : {about} : d'autres éléments ne sont pas affichés")?;
                    }
                }
                Outcome::LostLink(to) => {
                    writeln!(f, "à revoir : {about} : lien vers l'article « {to} », pas repris à cette adresse")?;
                }
                Outcome::OldPaths(added) => {
                    writeln!(f, "déjà là : {about} : {added} ancienne(s) adresse(s) ajoutée(s)")?
                }
                Outcome::AlreadyThere => {}
            }
        }
        let there = self.count(|o| matches!(o, Outcome::AlreadyThere | Outcome::OldPaths(_)));
        write!(f, "{} repris, {there} déjà là, {} refusé(s)", self.imported(), self.refused())
    }
}

/// Le compte actif de cette adresse, au nom de qui importer.
pub async fn account(conn: &mut PgConnection, email: &EmailAddress) -> Result<Option<AgentId>, ArticlesError> {
    let id: Option<String> =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE email = $1::citext AND disabled_at IS NULL")
            .bind(email.as_str())
            .fetch_optional(conn)
            .await?;
    Ok(id.as_deref().map(AgentId::parse).transpose()?)
}

/// Un refus propre à l'objet ; les autres (base, droit perdu, article occupé) arrêtent l'import.
fn own(error: ArticlesError) -> Result<Refusal, ArticlesError> {
    match error {
        ArticlesError::Database { .. }
        | ArticlesError::Denied
        | ArticlesError::Busy
        | ArticlesError::Audit
        | ArticlesError::Corrupt => Err(error),
        error => Ok(Refusal::Store(error)),
    }
}

struct Import<'a, F> {
    cap: &'a CanImportContent,
    /// Contenu d'une image du dossier ; `None` : absente ou illisible.
    image: F,
    /// Où mène chaque article du fichier, dans chaque langue (celle d'origine d'abord) ; `None` : langue refusée à la lecture.
    places: HashMap<&'a ImportKey, Vec<(Locale, Option<String>)>>,
    /// Liens écrits vers un autre article, à vérifier à la fin.
    written: Vec<Written>,
    /// Images déjà rangées par ce passage.
    images: HashMap<ImportKey, ArticleImageId>,
    now: Timestamp,
}

/// Un lien écrit dans le texte `about`, vers l'article `to` dans la langue `wanted`.
struct Written {
    about: String,
    to: ImportKey,
    wanted: Locale,
    address: String,
}

/// Reprend ce qui manque. Une erreur arrête tout : ce qui était déjà repris le reste, et le rapport le dit quand même, car
/// relancer ne redirait rien de ces textes.
pub async fn import<F: Fn(&ImportKey) -> Option<Vec<u8>>>(
    conn: &mut PgConnection,
    cap: &CanImportContent,
    file: &HelpFile,
    image: F,
    now: Timestamp,
) -> (Report, Result<(), ArticlesError>) {
    let mut report = Report::default();
    let done = run(conn, cap, file, (image, now), &mut report).await;
    if done.is_err() && report.imported() == 0 {
        return (report, done);
    }
    let noted = note(conn, cap, report.imported()).await;
    (report, done.and(noted))
}

async fn note(conn: &mut PgConnection, cap: &CanImportContent, imported: usize) -> Result<(), ArticlesError> {
    let count = AuditValue::Int(i64::try_from(imported).unwrap_or(i64::MAX));
    let mut tx = conn.begin().await?;
    record(&mut tx, cap.agent(), "help_center.imported", None, Some(("count", count))).await?;
    Ok(tx.commit().await?)
}

async fn run<F: Fn(&ImportKey) -> Option<Vec<u8>>>(
    conn: &mut PgConnection,
    cap: &CanImportContent,
    file: &HelpFile,
    (image, now): (F, Timestamp),
    report: &mut Report,
) -> Result<(), ArticlesError> {
    let mut tx = conn.begin().await?;
    still_allowed(&mut tx, cap.agent(), Right::EditHelpCenter, now).await?;
    still_allowed(&mut tx, cap.agent(), Right::PublishHelpCenter, now).await?;
    tx.rollback().await?;

    let collections = collections(conn, (cap, now), file, report).await?;
    // Par article déjà repris : son original, et ses langues.
    let there: Vec<(String, String, Vec<String>)> = sqlx::query_as(
        "SELECT import_key, min(translation_group::text), array_agg(locale) FROM articles
         WHERE import_key IS NOT NULL GROUP BY import_key",
    )
    .fetch_all(&mut *conn)
    .await?;
    let there: There = there.into_iter().map(|(key, original, langs)| (key, (original, langs))).collect();

    let real = addresses(conn).await?;
    let places = file.articles.iter().filter_map(|a| a.as_ref().ok()).map(|a| (&a.key, places(a, &real))).collect();
    let mut import = Import { cap, image, places, written: Vec::new(), images: HashMap::new(), now };
    let done = articles(conn, file, (&there, &collections), &mut import, report).await;
    // Un lien suit l'adresse prévue de sa cible : elle a pu être refusée depuis, et ce texte ne sera plus réécrit.
    let real = addresses(conn).await?;
    for link in import.written {
        if real.get(&(link.to.as_str().to_owned(), link.wanted)) != Some(&link.address) {
            report.say(link.about, Outcome::LostLink(link.to.as_str().to_owned()));
        }
    }
    done
}

/// Articles déjà repris : l'original de chacun, et ses langues.
type There = HashMap<String, (String, Vec<String>)>;

async fn articles<F: Fn(&ImportKey) -> Option<Vec<u8>>>(
    conn: &mut PgConnection,
    file: &HelpFile,
    (there, collections): (&There, &HashMap<String, CollectionId>),
    import: &mut Import<'_, F>,
    report: &mut Report,
) -> Result<(), ArticlesError> {
    for article in &file.articles {
        let article = match article {
            Ok(article) => article,
            Err(refused) => {
                let key = refused.key.as_ref().map(|key| format!(" ({})", key.as_str())).unwrap_or_default();
                let about = format!("article n° {}{key}", refused.place);
                report.say(about, Outcome::Refused(refused.fault.into()));
                continue;
            }
        };
        let known = there.get(article.key.as_str());
        let mut original = known.map(|(id, _)| ArticleId::parse(id)).transpose()?;
        for (at, text) in article.texts.iter().enumerate() {
            let about = about(&article.key, text.locale);
            if known.is_some_and(|(_, langs)| langs.iter().any(|lang| lang == text.locale.as_str())) {
                let outcome = import.old_paths(conn, &article.key, text).await?;
                report.say(about, outcome);
                continue;
            }
            let place = match (original, collections.get(article.collection.as_str())) {
                (Some(of), _) => Ok(Place::Pending { of }),
                // Sans son texte d'origine, une traduction n'a rien à quoi se rattacher.
                (None, _) if at > 0 => Err(Refusal::Original),
                (None, Some(collection)) => Ok(Place::Original(*collection)),
                (None, None) => Err(ArticlesError::UnknownCollection.into()),
            };
            let done = match (place, &text.content) {
                (Err(why), _) => Err(why),
                (_, Err(fault)) => Err((*fault).into()),
                (Ok(place), Ok(content)) => import.text(conn, (&article.key, place), text, content).await?,
            };
            let outcome = done.map_or_else(Outcome::Refused, |(id, outcome)| {
                original.get_or_insert(id);
                outcome
            });
            report.say(about, outcome);
        }
    }
    Ok(())
}

/// Adresse de chaque langue des articles déjà repris.
async fn addresses(conn: &mut PgConnection) -> Result<HashMap<(String, Locale), String>, ArticlesError> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT a.import_key, a.locale, '/' || a.locale || '/' || c.slug || '/' || a.slug
         FROM articles a JOIN kb_collections c ON c.id = a.collection_id WHERE a.import_key IS NOT NULL",
    )
    .fetch_all(conn)
    .await?;
    let one = |(key, lang, address): (String, String, String)| {
        Ok(((key, Locale::parse(&lang).map_err(|_| ArticlesError::Corrupt)?), address))
    };
    rows.into_iter().map(one).collect()
}

/// Où mène chaque langue d'un article : son adresse en base s'il est déjà repris, sinon celle du fichier.
fn places(article: &Article, real: &HashMap<(String, Locale), String>) -> Vec<(Locale, Option<String>)> {
    let planned = |text: &kb::help_import::Text| {
        let (slug, _) = text.content.as_ref().ok()?;
        Some(format!("/{}/{}/{}", text.locale, article.collection.as_str(), slug.as_str()))
    };
    let place = |text: &kb::help_import::Text| {
        real.get(&(article.key.as_str().to_owned(), text.locale)).cloned().or_else(|| planned(text))
    };
    article.texts.iter().map(|text| (text.locale, place(text))).collect()
}

/// Crée les collections qui manquent, et rend toutes celles qui existent, par adresse.
async fn collections(
    conn: &mut PgConnection,
    (cap, now): (&CanImportContent, Timestamp),
    file: &HelpFile,
    report: &mut Report,
) -> Result<HashMap<String, CollectionId>, ArticlesError> {
    let known = article_shelf::collections(conn).await?;
    let mut known: HashMap<String, CollectionId> =
        known.into_iter().map(|c| (c.slug.as_str().to_owned(), c.id)).collect();
    for collection in &file.collections {
        let (about, outcome) = match collection {
            Err(refused) => (format!("collection n° {}", refused.place), Outcome::Refused(refused.fault.into())),
            Ok(collection) => {
                let slug = collection.slug.as_str();
                let outcome = if known.contains_key(slug) {
                    Outcome::AlreadyThere
                } else {
                    let publisher = cap.publish_help_center();
                    let made =
                        articles::create_collection(conn, &publisher, &collection.slug, &collection.titles, now).await;
                    match made {
                        Ok(id) => {
                            known.insert(slug.to_owned(), id);
                            Outcome::Imported { dropped: Vec::new(), more: false }
                        }
                        Err(error) => Outcome::Refused(own(error)?),
                    }
                };
                (format!("collection {slug}"), outcome)
            }
        };
        report.say(about, outcome);
    }
    Ok(known)
}

type Done = Result<(ArticleId, Outcome), Refusal>;

impl<F: Fn(&ImportKey) -> Option<Vec<u8>>> Import<'_, F> {
    /// Les anciennes adresses d'un texte déjà repris, que le fichier n'avait pas encore.
    async fn old_paths(
        &self,
        conn: &mut PgConnection,
        key: &ImportKey,
        read: &kb::help_import::Text,
    ) -> Result<Outcome, ArticlesError> {
        if read.old_paths.is_empty() {
            return Ok(Outcome::AlreadyThere);
        }
        let mut tx = conn.begin().await?;
        still_allowed(&mut tx, self.cap.agent(), Right::EditHelpCenter, self.now).await?;
        let id: String = sqlx::query_scalar("SELECT id::text FROM articles WHERE import_key = $1 AND locale = $2")
            .bind(key.as_str())
            .bind(read.locale.as_str())
            .fetch_one(&mut *tx)
            .await?;
        match articles::add_old_paths(&mut tx, ArticleId::parse(&id)?, &read.old_paths).await {
            Ok(0) => Ok(Outcome::AlreadyThere),
            Ok(added) => {
                tx.commit().await?;
                Ok(Outcome::OldPaths(added))
            }
            Err(error) => own(error).map(Outcome::Refused),
        }
    }

    /// Une langue d'un article, avec ses images, dans une transaction.
    async fn text(
        &mut self,
        conn: &mut PgConnection,
        (key, place): (&ImportKey, Place),
        read: &kb::help_import::Text,
        (slug, text): &(ArticleSlug, ArticleText),
    ) -> Result<Done, ArticlesError> {
        let locale = read.locale;
        let links = match self.links(locale, &text.body) {
            Ok(links) => links,
            Err(why) => return Ok(Err(why)),
        };
        let mut tx = conn.begin().await?;
        still_allowed(&mut tx, self.cap.agent(), Right::EditHelpCenter, self.now).await?;
        let (mut added, mut changes, mut written) = (HashMap::new(), Vec::new(), Vec::new());
        for (range, to) in links {
            let to = match to {
                To::Page { to, wanted, address } => {
                    let about = about(key, locale);
                    written.push(Written { about, to, wanted, address: address.clone() });
                    address
                }
                To::Image(name) => {
                    let id = match self.images.get(&name).or_else(|| added.get(&name)) {
                        Some(id) => *id,
                        None => {
                            let file = match self.file(&name) {
                                Ok(file) => file,
                                Err(why) => return Ok(Err(why)),
                            };
                            match article_images::add_imported(&mut tx, &self.cap.add_images(), &file, self.now).await {
                                Ok(id) => id,
                                Err(ArticlesError::TooMany) => return Ok(Err(Refusal::ImagesFull)),
                                Err(error) => return own(error).map(Err),
                            }
                        }
                    };
                    added.insert(name, id);
                    address(id)
                }
            };
            changes.push((range, to));
        }
        let shown = rewrite(&text.body, &changes)
            .map_err(Refusal::from)
            .and_then(|body| Ok((article_html::render(&body, locale)?, body)));
        let (page, body) = match shown {
            Ok(shown) => shown,
            Err(why) => return Ok(Err(why)),
        };
        let text = ArticleText { title: text.title.clone(), body };
        let new = NewArticle { place, locale, slug: slug.clone(), text };
        let id = match articles::insert(&mut tx, &self.cap.edit_help_center(), &new, Some(key), self.now).await {
            Ok(id) => id,
            Err(error) => return own(error).map(Err),
        };
        if let Err(error) = articles::add_old_paths(&mut tx, id, &read.old_paths).await {
            return own(error).map(Err);
        }
        tx.commit().await?;
        self.images.extend(added);
        self.written.extend(written);
        Ok(Ok((id, Outcome::Imported { dropped: page.dropped, more: page.more_dropped })))
    }

    fn file(&self, name: &ImportKey) -> Result<ArticleImageFile, Refusal> {
        let named = || name.as_str().to_owned();
        let content = (self.image)(name).ok_or_else(|| Refusal::NoImage(named()))?;
        ArticleImageFile::parse(content).map_err(|why| Refusal::Image(named(), why))
    }

    /// Les liens locaux d'un texte. Un autre article mène à sa page dans la même langue, sinon dans sa langue d'origine.
    fn links(&self, locale: Locale, body: &ArticleBody) -> Result<Vec<(std::ops::Range<usize>, To)>, Refusal> {
        let to = |(range, local)| {
            let to = match local {
                Local::Image(name) => To::Image(name),
                Local::Article(key) => {
                    let unknown = || Refusal::UnknownArticle(key.as_str().to_owned());
                    let places = self.places.get(&key).ok_or_else(unknown)?;
                    let same = places.iter().find(|(lang, _)| *lang == locale).or_else(|| places.first());
                    let (wanted, own) = same.ok_or_else(unknown)?;
                    // La langue voulue est refusée à la lecture : une autre page de l'article, et le rapport le dira.
                    let any = || places.iter().find_map(|(_, address)| address.as_ref());
                    let address = own.as_ref().or_else(any).ok_or_else(unknown)?.clone();
                    To::Page { wanted: *wanted, address, to: key }
                }
            };
            Ok((range, to))
        };
        local_links(body)?.into_iter().map(to).collect()
    }
}

fn about(key: &ImportKey, locale: Locale) -> String {
    format!("article {} ({locale})", key.as_str())
}

enum To {
    Page { to: ImportKey, wanted: Locale, address: String },
    Image(ImportKey),
}
