//! Import et export du bot (P5-T3d, BOT §8), réservés à `CanAdministerBot` (D22) avec la clé d'accès signée pour ce
//! fichier ou cet export ([`bot_key`]). Le fichier porte le graphe, ses textes courts et les réponses citées.
//!
//! L'import n'écrit que des changements en attente : son graphe remplace celui en attente, les compteurs d'identifiants
//! ne reculent pas, le public ne voit rien avant une mise en ligne, qui refait tous ses contrôles (deuxième personne
//! comprise). Dans la bibliothèque, il crée les réponses absentes sous l'identifiant du fichier, écrit une révision des
//! réponses que cite la version désignée, et ne touche à aucune autre : ce qui diffère est rendu en liste ([`Gap`]). Il
//! pose la marque « procédure officielle », ne la retire jamais. Tout réussit ou rien n'est écrit.

use domain::audit::{AuditActor, AuditValue};
use domain::authz::CanAdministerBot;
use domain::bot::Label;
use domain::bot::graph::GraphDraft;
use domain::response::{AllowedLinks, ResponseScope, ResponseText, ResponseTitle};
use domain::rights::Right;
use domain::{BotOpId, Locale, ResponseId, Timestamp, limits};
use kb::bot_format::{self, CitedResponse, FormatError, GraphExchange};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};

use crate::bot::{self, BotStoreError, Live};
use crate::bot_key::{self, BotKey};
use crate::bot_live::{locked, record};
use crate::bot_review::{content_of, record_digest};
use crate::responses::{self, Editor, Response, ResponseState, ResponsesError};
use crate::sessions::ReauthPurpose;

/// Empreinte d'un fichier importé : ses octets, tels que reçus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileDigest([u8; 32]);

impl FileDigest {
    #[must_use]
    pub fn of(file: &[u8]) -> Self {
        Self(Sha256::digest(file).into())
    }
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
    /// L'empreinte annoncée avant l'envoi, que la clé d'accès signe ; l'import recalcule celle du fichier reçu.
    #[must_use]
    pub fn claimed(digest: [u8; 32]) -> Self {
        Self(digest)
    }
}

/// Un import demandé. `expected` : la révision des changements en attente montrée à la personne, `None` s'il n'y en a pas.
#[derive(Debug, Clone, Copy)]
pub struct Import<'a> {
    pub op: BotOpId,
    pub expected: Option<u64>,
    pub file: &'a [u8],
}

/// Nom interne de l'unique parcours d'un fichier au format 1, qui n'en porte pas.
const FLOW_NAME: &str = "Parcours principal";
/// Titre, dans un export, d'une réponse que le bot ne peut pas montrer : le sien est interne, comme son texte.
const HIDDEN_TITLE: &str = "Réponse non exportée";

/// Ce que l'import n'a pas repris d'une réponse du fichier : à régler à la main dans la bibliothèque. Un code, jamais un texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gap {
    /// Sans aucun texte dans le fichier.
    Empty,
    Archived,
    /// Réservée aux agents dans la bibliothèque.
    AgentsOnly,
    /// Un texte diffère, ou la bibliothèque a une langue que le fichier n'a pas.
    Texts,
    /// Elle a un texte d'email distinct, que le fichier ne porte pas : à relire face au texte du fichier.
    Email,
    Title,
    /// La marque « procédure officielle » diffère.
    Official,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Imported {
    /// Révision des changements en attente après l'import.
    pub revision: u64,
    pub created: usize,
    /// Réponses qui ont reçu au moins une révision ou la marque « procédure officielle ».
    pub revised: usize,
    /// Triés par réponse. Un import rejoué les relit : ce qui diffère encore du fichier.
    pub gaps: Vec<(ResponseId, Gap)>,
}

/// Importe le fichier ; `allowed` : liste des liens du serveur, hors de portée de l'écran. Rejoué (même identifiant, même fichier, même personne) : sans clé ni second effet.
pub async fn import(
    conn: &mut PgConnection,
    admin: &CanAdministerBot,
    key: BotKey<'_>,
    ask: Import<'_>,
    allowed: &AllowedLinks,
    now: Timestamp,
) -> Result<Imported, BotStoreError> {
    let file = {
        let name = Label::parse(FLOW_NAME).map_err(|_| BotStoreError::Corrupt)?;
        bot_format::read_graph(ask.file, allowed, &name).map_err(BotStoreError::File)?
    };
    // Les compteurs ne reculent jamais : un numéro énorme les épuiserait pour toujours.
    if file.draft().next_block().max(file.draft().next_flow()) > limits::BOT_FILE_ID_MAX {
        return Err(BotStoreError::File(FormatError::Ids));
    }
    let digest = FileDigest::of(ask.file);
    let ids: Vec<ResponseId> = file.responses().iter().map(|r| r.id).collect();
    let mut tx = conn.begin().await?;
    // Même verrou qu'une mise en ligne : la version désignée ne change pas pendant l'import.
    let live = match locked(&mut tx).await? {
        Live::Running { version } | Live::Stopped { version: Some(version) } => cited_by(&mut tx, version).await?,
        Live::Stopped { version: None } => Vec::new(),
    };
    if bot::imported(&mut tx, admin.agent(), ask.op, &digest).await? {
        let held = responses::read(&mut tx, &ids).await.map_err(BotStoreError::Response)?;
        let gaps = file.responses().iter().flat_map(|r| gaps(r, held.iter().find(|h| h.id == r.id))).collect();
        let revision = bot::draft(&mut tx).await?.ok_or(BotStoreError::NoDraft)?.revision();
        return Ok(Imported { revision, created: 0, revised: 0, gaps });
    }
    bot_key::require(&mut tx, admin.agent(), key, (Right::AdministerBot, ReauthPurpose::BotImport(digest)), now)
        .await?;
    let graph = bot::Import { author: admin.agent(), op: ask.op, expected: ask.expected, file: file.draft(), digest };
    let revision = bot::import(&mut tx, &graph, now).await?;
    responses::lock_all(&mut tx, &ids).await.map_err(BotStoreError::Response)?;
    let mut done = Imported { revision, created: 0, revised: 0, gaps: Vec::new() };
    store_responses(&mut tx, admin, file.responses(), &live, &mut done, now).await.map_err(BotStoreError::Response)?;
    let number = |n: usize| i64::try_from(n).map(AuditValue::Int).map_err(|_| BotStoreError::Corrupt);
    let details = vec![
        ("content", AuditValue::Digest(digest.0)),
        ("created", number(done.created)?),
        ("revised", number(done.revised)?),
        ("gaps", number(done.gaps.len())?),
    ];
    record(&mut tx, AuditActor::Agent(admin.agent()), "bot.imported", details).await?;
    tx.commit().await?;
    Ok(done)
}

/// Réponses que cite cette version. Illisible, elle n'en cite aucune : aucune réponse n'est alors modifiée.
async fn cited_by(tx: &mut PgConnection, version: u64) -> Result<Vec<ResponseId>, BotStoreError> {
    let (_, row) = version_at(tx, version).await?.ok_or(BotStoreError::Corrupt)?;
    let read = bot_format::read_graph_for_compare(row.texts.as_bytes());
    Ok(read.map(|(_, cited, _)| cited.into_iter().map(|(id, _)| id).collect()).unwrap_or_default())
}

/// Crée les réponses absentes, écrit celles que cite la version désignée (`live`), et relève ce qui diffère encore.
async fn store_responses(
    tx: &mut PgConnection,
    admin: &CanAdministerBot,
    cited: &[CitedResponse],
    live: &[ResponseId],
    done: &mut Imported,
    now: Timestamp,
) -> Result<(), ResponsesError> {
    let editor = Editor::BotImport(admin);
    let team = responses::team_source_lang(tx).await?;
    let french = Locale::parse("fr").map_err(|_| ResponsesError::Corrupt)?;
    let ids: Vec<ResponseId> = cited.iter().map(|r| r.id).collect();
    let mut held = responses::read(tx, &ids).await?;
    for r in cited {
        let Some(mine) = held.iter_mut().find(|h| h.id == r.id) else {
            // Original : la langue réglée pour l'équipe, sinon le français, sinon la première du fichier.
            let has = |l: &Locale| r.texts.iter().any(|(t, _)| t == l);
            match [team, french].into_iter().find(has).or(r.texts.first().map(|(l, _)| *l)) {
                Some(origin) => {
                    responses::create_cited(tx, editor, r, origin, now).await?;
                    done.created += 1;
                }
                None => done.gaps.push((r.id, Gap::Empty)),
            }
            continue;
        };
        let writable = mine.state == ResponseState::Active && mine.scope == ResponseScope::Public;
        if writable && live.contains(&r.id) {
            done.revised += usize::from(revise(tx, editor, r, mine, now).await?);
        }
        done.gaps.extend(gaps(r, Some(mine)));
    }
    done.gaps.sort_unstable();
    Ok(())
}

/// Écrit les textes du fichier et la marque « procédure officielle » dans une réponse ; `held` est relue. Dit si quelque
/// chose a changé.
async fn revise(
    tx: &mut PgConnection,
    editor: Editor<'_>,
    cited: &CitedResponse,
    held: &mut Response,
    now: Timestamp,
) -> Result<bool, ResponsesError> {
    let kept = |lang: &Locale| held.revisions.iter().find(|r| r.lang == *lang).map(|r| r.translation.common());
    let texts: Vec<(Locale, &ResponseText)> =
        cited.texts.iter().filter(|(lang, text)| kept(lang) != Some(text)).map(|(lang, text)| (*lang, text)).collect();
    let marked = cited.official && !held.official;
    if marked {
        responses::mark_official(tx, editor, held.id).await?;
    }
    if !texts.is_empty() {
        responses::revise_cited(tx, editor, held, &texts, now).await?;
    }
    if !marked && texts.is_empty() {
        return Ok(false);
    }
    *held = responses::read(tx, &[held.id]).await?.pop().ok_or(ResponsesError::UnknownResponse)?;
    Ok(true)
}

/// Ce qui diffère entre le fichier et la bibliothèque, dans l'ordre des codes.
fn gaps(cited: &CitedResponse, held: Option<&Response>) -> Vec<(ResponseId, Gap)> {
    let text = |lang: &Locale| cited.texts.iter().find(|(l, _)| l == lang).map(|(_, t)| t);
    let found = match held {
        _ if cited.texts.is_empty() => vec![Gap::Empty],
        None => Vec::new(),
        Some(held) if held.state != ResponseState::Active => vec![Gap::Archived],
        Some(held) if held.scope == ResponseScope::Agents => vec![Gap::AgentsOnly],
        Some(held) => {
            let same = held.revisions.len() == cited.texts.len()
                && held.revisions.iter().all(|r| text(&r.lang) == Some(r.translation.common()));
            let differs = [
                (Gap::Texts, !same),
                (Gap::Email, held.revisions.iter().any(|r| r.translation.email().is_some())),
                (Gap::Title, held.title != cited.title),
                (Gap::Official, held.official != cited.official),
            ];
            differs.into_iter().filter(|(_, differs)| *differs).map(|(gap, _)| gap).collect()
        }
    };
    found.into_iter().map(|gap| (cited.id, gap)).collect()
}

/// Ce qui s'exporte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportOf {
    /// Les changements en attente, avec les derniers textes de la bibliothèque.
    Pending,
    /// Une version, telle que mise en ligne.
    Version(u64),
}

/// Le fichier d'échange (format du jour), noté à l'audit. Dans l'export des changements en attente, une réponse que le bot ne
/// peut pas montrer (réservée aux agents, archivée) figure sans titre ni texte : importé ailleurs, le fichier la rendrait
/// publique. L'appelant ne met rien en cache.
pub async fn export(
    conn: &mut PgConnection,
    admin: &CanAdministerBot,
    key: BotKey<'_>,
    of: ExportOf,
    now: Timestamp,
) -> Result<Vec<u8>, BotStoreError> {
    let mut tx = conn.begin().await?;
    bot_key::require(&mut tx, admin.agent(), key, (Right::AdministerBot, ReauthPurpose::BotExport(of)), now).await?;
    let (bytes, details) = match of {
        ExportOf::Pending => {
            let bytes = bot_format::write_graph(&pending(&mut tx).await?).map_err(|e| match e {
                FormatError::TooLarge => BotStoreError::TooLarge,
                _ => BotStoreError::Corrupt,
            })?;
            (bytes, Vec::new())
        }
        ExportOf::Version(version) => {
            let (number, row) = version_at(&mut tx, version).await?.ok_or(BotStoreError::NoVersion)?;
            if !row.intact(number) {
                return Err(BotStoreError::Corrupt);
            }
            (row.texts.into_bytes(), vec![("version", AuditValue::Int(number))])
        }
    };
    record(&mut tx, AuditActor::Agent(admin.agent()), "bot.exported", details).await?;
    tx.commit().await?;
    Ok(bytes)
}

/// Les changements en attente avec les derniers textes de la bibliothèque ; les réponses citées restent verrouillées.
async fn pending(tx: &mut PgConnection) -> Result<GraphExchange, BotStoreError> {
    let draft = bot::draft(tx).await?.ok_or(BotStoreError::NoDraft)?;
    let ids = bot::cited(draft.graph());
    responses::lock_all(tx, &ids).await.map_err(BotStoreError::Response)?;
    if responses::read(tx, &ids).await.map_err(BotStoreError::Response)?.len() != ids.len() {
        return Err(BotStoreError::UnknownResponse);
    }
    with_library(tx, draft).await
}

/// `draft` avec les derniers textes de la bibliothèque. Portée et textes doivent être lus dans le même état, sinon une réponse
/// devenue interne entre les deux sortirait : réponses verrouillées, ou transaction en lecture répétable.
pub(crate) async fn with_library(tx: &mut PgConnection, draft: GraphDraft) -> Result<GraphExchange, BotStoreError> {
    let ids = bot::cited(draft.graph());
    let held = responses::read(tx, &ids).await.map_err(BotStoreError::Response)?;
    let hidden = ResponseTitle::parse(HIDDEN_TITLE).map_err(|_| BotStoreError::Corrupt)?;
    // Importée sans aucun texte, une réponse citée peut manquer à la bibliothèque : l'aperçu la dit absente.
    let missing = ids.iter().filter(|id| held.iter().all(|r| r.id != **id));
    let missing: Vec<_> = missing
        .map(|id| CitedResponse { id: *id, title: hidden.clone(), official: false, texts: Vec::new() })
        .collect();
    let cited = held.into_iter().map(|r| {
        let shown = r.scope == ResponseScope::Public && r.state == ResponseState::Active;
        let texts = r.revisions.iter().filter(|_| shown).map(|t| (t.lang, t.translation.common().clone())).collect();
        CitedResponse { id: r.id, title: if shown { r.title } else { hidden.clone() }, official: r.official, texts }
    });
    GraphExchange::new(draft, cited.chain(missing).collect()).map_err(|_| BotStoreError::Corrupt)
}

/// Une version telle qu'en base.
#[derive(sqlx::FromRow)]
struct Row {
    origin: String,
    languages: Vec<String>,
    texts: String,
    note: String,
    content_digest: Vec<u8>,
    record_digest: Vec<u8>,
    redacted: bool,
}

impl Row {
    /// Les deux empreintes de la ligne correspondent, comme l'historique l'exige pour la montrer.
    fn intact(&self, number: i64) -> bool {
        let codes: Vec<&str> = self.languages.iter().map(String::as_str).collect();
        let content = content_of(&codes, self.texts.as_bytes());
        content.as_bytes().as_slice() == self.content_digest
            && record_digest(number, &self.origin, &content, &self.note).as_slice() == self.record_digest
    }
}

/// `Redacted` si la version est caviardée.
async fn version_at(tx: &mut PgConnection, version: u64) -> Result<Option<(i64, Row)>, BotStoreError> {
    let number = i64::try_from(version).map_err(|_| BotStoreError::NoVersion)?;
    let row: Option<Row> = sqlx::query_as(
        "SELECT origin, languages, texts, note, content_digest, record_digest, redacted_at IS NOT NULL AS redacted
         FROM bot_versions WHERE number = $1",
    )
    .bind(number)
    .fetch_optional(tx)
    .await?;
    match row {
        Some(row) if row.redacted => Err(BotStoreError::Redacted),
        row => Ok(row.map(|row| (number, row))),
    }
}
