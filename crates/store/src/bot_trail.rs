//! Parcours du bot joint à une demande du formulaire (P5-T4c2, F-BOT-4, BOT §9) et réponses du visiteur (P5-T15d, F-BOT-14, BOT
//! §17) : jugés à la création, relus pour l'agent et pour l'export d'une personne. Du bot, la base garde la version, le dernier
//! bloc, les sorties prises (`bot_path`) et le numéro des questions, jamais un texte.

use domain::bot::graph::joined::{Listed, Told, asked_as};
use domain::bot::graph::trail::{VersionMark, chosen, last_read, way};
use domain::bot::graph::walk::{Origin, Tap};
use domain::bot::graph::{BlockId, Graph};
use domain::bot::list::AdmittedEntry;
use domain::bot::{Label, Texts};
use domain::contact_form::AdmittedRequest;
use domain::{Locale, Timestamp, limits};
use kb::bot_format;
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;

/// Ce qu'une demande garde du bot.
#[derive(Default)]
pub(crate) struct Judged {
    /// Version suivie, en service, si un visiteur a pu y écrire depuis le bloc déclaré ; `None` : parcours forgé ou périmé.
    pub followed: Option<i64>,
    /// Version que la page désigne, en service ou non : les intitulés s'y lisent.
    pub version: Option<i64>,
    /// Les réponses ont été jugées sur leur version.
    pub verified: bool,
    pub told: Told,
}

impl Judged {
    /// Les sorties prises, comme la base les garde ; vide si le chemin n'est pas vérifié, ou s'il n'a demandé aucun geste.
    pub(crate) fn path(&self) -> Vec<String> {
        self.told.taps.iter().flatten().filter_map(|tap| tap.code()).collect()
    }
}

/// La version que la page désigne : son numéro, et si elle est en service : ni caviardée, le bot en marche, et elle est la sienne ou
/// remplacée depuis moins de `BOT_TRAIL_KEPT`. `None` : inconnue.
pub(crate) async fn in_service(
    conn: &mut PgConnection,
    mark: VersionMark,
    now: Timestamp,
) -> Result<Option<(i64, bool)>, RepoError> {
    let since = now.checked_sub(limits::BOT_TRAIL_KEPT).map_err(|_| RepoError::Corrupt)?;
    // Une version est remplacée quand la suivante est créée : retour arrière compris, les numéros se suivent.
    Ok(sqlx::query_as(
        "SELECT v.number, v.redacted_at IS NULL AND EXISTS (SELECT 1 FROM bot_live WHERE id = 1 AND state = 'running')
             AND (n.number IS NULL OR n.created_at > 'epoch'::timestamptz + $2::bigint * interval '1 microsecond')
         FROM bot_versions v LEFT JOIN bot_versions n ON n.number = v.number + 1
         WHERE substr(v.record_digest, 1, 8) = $1 ORDER BY v.number DESC LIMIT 1",
    )
    .bind(mark.as_bytes())
    .bind(since.as_unix_micros())
    .fetch_optional(conn)
    .await?)
}

/// La même, avec ses textes si elle est en service.
async fn version(pool: &PgPool, mark: VersionMark, now: Timestamp) -> Result<Option<(i64, Option<String>)>, RepoError> {
    let mut conn = pool.acquire().await?;
    Ok(match in_service(&mut conn, mark, now).await? {
        Some((number, true)) => Some((number, texts(&mut conn, number).await?)),
        Some((number, false)) => Some((number, None)),
        None => None,
    })
}

/// L'envoi vers une liste, jugé sur sa version ([`Joined::listed`]), et le numéro de celle-ci. `None` : version hors service ou
/// illisible, ou envoi que son parcours n'explique pas.
pub(crate) async fn listed(
    pool: &PgPool,
    entry: &AdmittedEntry,
    now: Timestamp,
) -> Result<Option<(i64, Listed)>, RepoError> {
    let trail = *entry.trail();
    let Some((number, Some(texts))) = version(pool, trail.version, now).await? else { return Ok(None) };
    let joined = entry.joined().clone();
    let listed = in_graph(texts, move |graph| joined.listed(graph, trail.origin.at())).await;
    Ok(listed.flatten().map(|listed| (number, listed)))
}

/// Version hors service, ou illisible : pas de parcours, et des réponses « non vérifiées ». Rien ici ne fait refuser la demande.
pub(crate) async fn judge(pool: &PgPool, request: &AdmittedRequest, now: Timestamp) -> Result<Judged, RepoError> {
    let joined = request.joined();
    let unverified = |version| Judged { version, told: joined.unverified(), ..Judged::default() };
    let Some(trail) = request.trail() else { return Ok(unverified(None)) };
    let Some((number, texts)) = version(pool, trail.version, now).await? else { return Ok(unverified(None)) };
    let Some(texts) = texts else { return Ok(unverified(Some(number))) };
    let (origin, sent) = (trail.origin, joined.clone());
    let judged = in_graph(texts, move |graph| Judged {
        followed: way(graph, origin).map(|_| number),
        version: Some(number),
        verified: true,
        told: sent.check(graph, origin),
    });
    Ok(judged.await.unwrap_or_else(|| unverified(Some(number))))
}

/// Écrit les réponses de la demande qui vient d'être créée.
pub(crate) async fn insert(tx: &mut PgConnection, conversation: &str, judged: &Judged) -> Result<(), RepoError> {
    let (questions, values): (Vec<i64>, Vec<&str>) =
        judged.told.answers.iter().map(|(id, value)| (i64::from(id.get()), value.as_str())).unzip();
    if questions.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO bot_answers (conversation_id, rank, version, question, verified, value)
         SELECT $1::uuid, a.rank, $2, a.question, $3, a.value
         FROM unnest($4::bigint[], $5::text[]) WITH ORDINALITY AS a (question, value, rank)",
    )
    .bind(conversation)
    .bind(judged.version)
    .bind(judged.verified)
    .bind(questions)
    .bind(values)
    .execute(tx)
    .await?;
    Ok(())
}

/// Ce que le visiteur a fait dans le bot, et d'où il est venu écrire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Journey {
    /// Boutons choisis, dans l'ordre et dans chaque langue servie ; `None` : chemin inconnu.
    pub labels: Option<Vec<Texts<Label>>>,
    pub origin: Origin,
    /// Le dernier bloc qu'il a lu ; `None` : rien avant le formulaire, ou cela ne se sait pas.
    pub last_read: Option<BlockId>,
}

/// `path` : les sorties prises ([`Judged::path`]). Une demande d'avant n'en a pas : son chemin est inconnu. `None` : version
/// caviardée depuis, ou illisible.
pub async fn read(
    conn: &mut PgConnection,
    version: i64,
    from: &str,
    path: &[String],
) -> Result<Option<Journey>, RepoError> {
    let Some(texts) = texts(conn, version).await? else { return Ok(None) };
    let (from, path) = (from.to_owned(), path.to_vec());
    Ok(in_graph(texts, move |graph| journey(graph, &from, &path)).await.flatten())
}

fn journey(graph: &Graph, from: &str, path: &[String]) -> Option<Journey> {
    let origin = Origin::parse(from)?;
    // Un bloc que personne n'atteint : rien à montrer.
    way(graph, origin)?;
    let taps: Option<Vec<Tap>> = path.iter().map(|code| Tap::parse(code)).collect();
    let labels = taps.as_ref().and_then(|taps| chosen(graph, origin, taps));
    let labels = labels.map(|labels| labels.into_iter().cloned().collect());
    Some(Journey { labels, origin, last_read: last_read(graph, origin, &taps.unwrap_or_default()) })
}

/// Pour la page d'une demande : [`read`] et [`answers`] ensemble. Le même envoi écrit le parcours et les réponses, avec la même
/// version : elle ne se lit qu'une fois (P2-T56e). Des réponses d'une autre version resteraient sans intitulé.
pub async fn of_request(
    conn: &mut PgConnection,
    conversation: &str,
    bot: Option<(i64, &str, &[String])>,
) -> Result<(Option<Journey>, Vec<GivenAnswer>), RepoError> {
    let (rows, asked) = given(conn, conversation).await?;
    let told = version_of(&rows);
    let Some(version) = bot.map(|(version, ..)| version).or(told) else { return Ok((None, shown(rows, Vec::new()))) };
    let Some(texts) = texts(conn, version).await? else { return Ok((None, shown(rows, Vec::new()))) };
    let trail = bot.map(|(_, from, path)| (from.to_owned(), path.to_vec()));
    let both = move |graph: &Graph| {
        let titles = if told == Some(version) { asked_in(graph, &asked) } else { Vec::new() };
        (trail.and_then(|(from, path)| journey(graph, &from, &path)), titles)
    };
    let (journey, titles) = in_graph(texts, both).await.unwrap_or_default();
    Ok((journey, shown(rows, titles)))
}

/// L'intitulé d'une question dans chaque langue de la version.
pub(crate) type Titles = Vec<(Locale, String)>;

/// Une réponse donnée au bot, déclarée par le visiteur. Pas de `Debug` : donnée personnelle.
#[derive(Clone, PartialEq, Eq)]
pub struct GivenAnswer {
    /// L'intitulé que le visiteur a lu, dans chaque langue de la version ; vide : question effacée, ou version inconnue.
    pub titles: Titles,
    pub value: String,
    /// Faux : bot arrêté ou version remplacée pendant la visite, la valeur est gardée telle quelle.
    pub verified: bool,
}

/// Les réponses données au bot avant cette demande, dans l'ordre du parcours.
pub async fn answers(conn: &mut PgConnection, conversation: &str) -> Result<Vec<GivenAnswer>, RepoError> {
    let (rows, asked) = given(conn, conversation).await?;
    let titles = match version_of(&rows) {
        Some(version) => titles(conn, version, vec![asked]).await?.into_iter().next().unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(shown(rows, titles))
}

/// Une réponse en base : version (la même pour toutes, écrites ensemble), question, vérifiée, valeur.
type Stored = (Option<i64>, i64, bool, String);

/// Les réponses de la demande, et ce qu'il faut pour retrouver leurs intitulés.
async fn given(
    conn: &mut PgConnection,
    conversation: &str,
) -> Result<(Vec<Stored>, Vec<(BlockId, String)>), RepoError> {
    let rows: Vec<Stored> = sqlx::query_as(
        "SELECT version, question, verified, value FROM bot_answers WHERE conversation_id = $1::uuid ORDER BY rank",
    )
    .bind(conversation)
    .fetch_all(conn)
    .await?;
    let question = |id: i64| u32::try_from(id).ok().and_then(|id| BlockId::new(id).ok()).ok_or(RepoError::Corrupt);
    let asked = rows.iter().map(|(_, id, _, value)| Ok((question(*id)?, value.clone())));
    let asked = asked.collect::<Result<_, RepoError>>()?;
    Ok((rows, asked))
}

fn version_of(rows: &[Stored]) -> Option<i64> {
    rows.first().and_then(|(version, ..)| *version)
}

fn shown(rows: Vec<Stored>, titles: Vec<Titles>) -> Vec<GivenAnswer> {
    let mut titles = titles.into_iter();
    let one = |(_, _, verified, value)| GivenAnswer { titles: titles.next().unwrap_or_default(), value, verified };
    rows.into_iter().map(one).collect()
}

/// L'intitulé de chaque question d'un envoi, tel que le visiteur l'a lu.
fn asked_in(graph: &Graph, given: &[(BlockId, String)]) -> Vec<Titles> {
    given.iter().map(|(id, _)| asked_as(graph, *id, given).unwrap_or_default()).collect()
}

/// Pour chaque envoi fait depuis cette version, l'intitulé de chacune de ses questions, tel que le visiteur l'a lu. Vide : version
/// caviardée ou illisible. Tous ensemble : une version se lit une seule fois.
pub(crate) async fn titles(
    conn: &mut PgConnection,
    version: i64,
    sent: Vec<Vec<(BlockId, String)>>,
) -> Result<Vec<Vec<Titles>>, RepoError> {
    let Some(texts) = texts(conn, version).await? else { return Ok(Vec::new()) };
    let titled = move |graph: &Graph| sent.iter().map(|given| asked_in(graph, given)).collect::<Vec<_>>();
    Ok(in_graph(texts, titled).await.unwrap_or_default())
}

/// Les textes d'une version, sauf caviardée.
pub(crate) async fn texts(conn: &mut PgConnection, version: i64) -> Result<Option<String>, RepoError> {
    Ok(sqlx::query_scalar("SELECT texts FROM bot_versions WHERE number = $1 AND redacted_at IS NULL")
        .bind(version)
        .fetch_optional(conn)
        .await?)
}

/// `read` sur le graphe d'une version (jusqu'à 4 Mio à lire), hors du fil des requêtes ; les liens des réponses ne servent pas.
/// `None` : illisible.
pub(crate) async fn in_graph<T: Send + 'static>(
    texts: String,
    read: impl FnOnce(&Graph) -> T + Send + 'static,
) -> Option<T> {
    let read = move || {
        let (graph, ..) = bot_format::read_graph_for_compare(texts.as_bytes()).ok()?;
        Some(read(&graph))
    };
    tokio::task::spawn_blocking(read).await.ok().flatten()
}
