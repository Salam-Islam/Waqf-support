//! P2-T20 : budget de vitesse des écrans, sur un jeu de volume (`fixtures/volume.sql`, une année d'activité inventée).
//!
//! Deux mesures par écran. Le nombre de requêtes SQL est exact : il ne doit pas grandir avec la base. Le temps de
//! réponse dépend de la machine : le test garde le meilleur de plusieurs essais et le compare à un plafond large.

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// L'instant du test, en secondes depuis l'epoch.
const NOW_SECS: i64 = 1_796_000_000;

/// Compte les requêtes SQL finies sur ce fil : sqlx en signale chacune par un événement de cible `sqlx::query`.
#[derive(Clone, Default)]
struct SqlCount(Arc<AtomicU32>);

impl tracing::Subscriber for SqlCount {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.target() == "sqlx::query"
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

fn app(pool: &PgPool) -> R<Router> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW_SECS * 1_000_000)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

/// Joue le jeu de volume avec `conversations` demandes, puis ouvre la session de l'agent n° 1 ; renvoie son cookie.
async fn volume(pool: &PgPool, conversations: u32) -> R<String> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('waqf.volume', $1, false), set_config('waqf.volume_now', $2, false)")
        .bind(conversations.to_string())
        .bind(NOW_SECS.to_string())
        .execute(&mut *conn)
        .await?;
    sqlx::raw_sql(include_str!("fixtures/volume.sql")).execute(&mut *conn).await?;
    sqlx::raw_sql("RESET waqf.volume; RESET waqf.volume_now").execute(&mut *conn).await?;
    drop(conn);
    let agent = AgentId::parse("00000000-0000-7000-8000-000000000001")?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, agent, Timestamp::from_unix_micros(NOW_SECS * 1_000_000)?).await?;
    tx.commit().await?;
    Ok(format!("__Host-sid={}", token.as_str()))
}

/// Une lecture de `uri` : le nombre de requêtes SQL qu'elle a coûté et son temps de réponse, corps lu en entier.
async fn read(app: &Router, uri: &str, cookie: &str) -> R<(u32, Duration)> {
    let count = SqlCount::default();
    let guard = tracing::subscriber::set_default(count.clone());
    let start = Instant::now();
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, cookie).body(Body::empty())?).await?;
    let status = res.status();
    let body = to_bytes(res.into_body(), 1 << 24).await?;
    let elapsed = start.elapsed();
    drop(guard);
    if status != StatusCode::OK || body.is_empty() {
        return Err(format!("{uri} : {status}, {} octets", body.len()).into());
    }
    Ok((count.0.load(Ordering::Relaxed), elapsed))
}

/// Plafond du temps de réponse d'un écran sur le jeu de volume, meilleur de `TRIES` essais (`docs/TESTING.md`).
const BUDGET: Duration = Duration::from_millis(200);
const TRIES: usize = 5;
/// Une année d'activité : ≈ 3 000 demandes par mois.
const YEAR: u32 = 36_000;

/// Requêtes SQL de la liste (session, retards de toute l'équipe, à part pour servir plusieurs écrans d'un calcul, P2-T56c,
/// compteurs, liste, agents, nom de l'agent, étiquettes, incidents en cours P4-T4d,
/// produits et thèmes du catalogue, P2-T29b, une table à part et bornée), une de plus avec un filtre par étiquette, et de la page d'une demande (la liste à côté, plus la demande, le catalogue pour y choisir, ses détails et le brouillon de
/// l'agent, P1-T12f2, les mentions marquées lues, P1-T10c, et les pièces jointes des messages affichés, P1-T7c1, en
/// une seule requête avec les fichiers partis avec nos réponses, P1-T7d3, et les fichiers joints à la réponse de
/// l'agent, P1-T7d1, et les événements de la tranche de messages affichée, P2-T30 : une lecture à part, car leur période
/// dépend des messages lus et ils n'ont ni les mêmes colonnes ni la même borne).
const LIST_SQL: u32 = 9;
const TAGGED_LIST_SQL: u32 = 10;
const REQUEST_SQL: u32 = 20;

/// Les écrans mesurés et leur budget de requêtes SQL. `{page2}` : la demande qui finit la première page de la vue
/// *Résolues* triée par dernière activité, d'où part la page suivante. `{last}` et `{last_recent}` : la demande d'où
/// part la dernière page de cette vue, dans chacun des deux tris (la page la plus loin du début).
const SCREENS: [(&str, u32); 22] = [
    ("/inbox", LIST_SQL),
    ("/inbox?view=mentions", LIST_SQL),
    ("/inbox?view=open", LIST_SQL),
    ("/inbox?view=late", LIST_SQL),
    ("/inbox?view=soon", LIST_SQL),
    ("/inbox?view=mine", LIST_SQL),
    ("/inbox?view=pending", LIST_SQL),
    ("/inbox?view=resolved", LIST_SQL),
    ("/inbox?view=spam", LIST_SQL),
    ("/inbox?view=open&sort=recent", LIST_SQL),
    ("/inbox?view=resolved&sort=recent", LIST_SQL),
    ("/inbox?view=resolved&sort=recent&after={page2}", LIST_SQL),
    ("/inbox?view=resolved&after={last}", LIST_SQL),
    ("/inbox?view=resolved&sort=recent&after={last_recent}", LIST_SQL),
    ("/inbox?view=open&reply=awaited", LIST_SQL),
    ("/inbox?view=resolved&language=ar", LIST_SQL),
    ("/inbox?view=open&language=und", LIST_SQL),
    ("/inbox?view=resolved&channel=email", LIST_SQL),
    ("/inbox?view=resolved&tag=sujet-4", TAGGED_LIST_SQL),
    ("/c/{page2}", REQUEST_SQL),
    ("/c/WS-2", REQUEST_SQL),
    // La longue discussion : 300 messages, dont les 200 derniers sont affichés.
    ("/c/WS-1", REQUEST_SQL),
];

/// Une mesure : l'écran, ses requêtes SQL, son budget de requêtes, son meilleur temps.
type Measure = (String, u32, u32, Duration);

/// Lit chaque écran `TRIES` fois sur une base de `conversations` demandes et garde le meilleur temps : le bruit de
/// la machine ne fait qu'allonger un essai, le plus court est donc le plus proche du coût réel.
async fn measure(pool: &PgPool, conversations: u32) -> R<Vec<Measure>> {
    let cookie = volume(pool, conversations).await?;
    let app = app(pool)?;
    // Les curseurs : la 50ᵉ demande résolue par dernière activité, puis la 30ᵉ avant la fin dans chacun des deux tris.
    let (page2, last, last_recent): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT number FROM conversations WHERE status = 'resolved' ORDER BY updated_at DESC, id DESC OFFSET 49 LIMIT 1),
                (SELECT number FROM conversations WHERE status = 'resolved' ORDER BY priority, updated_at DESC, id DESC OFFSET 29 LIMIT 1),
                (SELECT number FROM conversations WHERE status = 'resolved' ORDER BY updated_at, id OFFSET 29 LIMIT 1)",
    )
    .fetch_one(pool)
    .await?;
    let mut measures = Vec::new();
    for (screen, sql_budget) in SCREENS {
        let uri = screen
            .replace("{page2}", &format!("WS-{page2}"))
            .replace("{last_recent}", &format!("WS-{last_recent}"))
            .replace("{last}", &format!("WS-{last}"));
        // Le compte gardé est celui du dernier essai, connexions et plans déjà en place : le coût d'un écran en service.
        let (mut sql, mut best) = (0, Duration::MAX);
        for _ in 0..TRIES {
            let (queries, elapsed) = read(&app, &uri, &cookie).await?;
            (sql, best) = (queries, best.min(elapsed));
        }
        measures.push((uri, sql, sql_budget, best));
    }
    Ok(measures)
}

/// Le relevé, pour le message d'échec et pour qui lance le test avec `--nocapture`.
fn report(conversations: u32, measures: &[Measure]) -> String {
    let lines =
        measures.iter().map(|(uri, sql, _, best)| format!("{uri} : {sql} requêtes SQL, {} ms", best.as_millis()));
    format!("{conversations} demandes\n{}", lines.collect::<Vec<_>>().join("\n"))
}

/// Sur une année d'activité, la liste (chaque vue, les deux tris, la page suivante, les filtres) et une demande
/// (courte ou longue) répondent sous le budget. `WAQF_SPEED_VOLUME` remplace le nombre de demandes, pour mesurer à la
/// main une base plus grosse (`docs/TESTING.md`).
#[tokio::test]
async fn ac_p2_t20_screens_answer_within_the_budget_on_a_year_of_requests() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let conversations = match std::env::var("WAQF_SPEED_VOLUME") {
        Ok(volume) => volume.parse().map_err(|_| "WAQF_SPEED_VOLUME : un nombre de demandes attendu")?,
        Err(_) => YEAR,
    };
    let measures = measure(&pool, conversations).await?;
    let report = report(conversations, &measures);
    println!("{report}");
    for (uri, sql, sql_budget, best) in &measures {
        assert!(*best <= BUDGET, "{uri} : {} ms, budget {} ms\n{report}", best.as_millis(), BUDGET.as_millis());
        assert_eq!(sql, sql_budget, "{uri}\n{report}");
    }
    Ok(())
}

/// Le nombre de requêtes SQL d'un écran est fixe : le même avec 300 demandes (des vues presque vides) qu'avec une
/// année (des pages pleines). Une requête par ligne affichée ferait grandir ce nombre.
#[tokio::test]
async fn ac_p2_t20_sql_queries_do_not_grow_with_the_data() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let measures = measure(&pool, 300).await?;
    for (uri, sql, budget, _) in &measures {
        assert_eq!(sql, budget, "{uri}\n{}", report(300, &measures));
    }
    Ok(())
}

/// P2-T56e : le parcours du bot et les réponses qu'il a reçues se lisent dans la même version, lue une seule fois : sans
/// réponse, la page coûte autant de requêtes.
#[tokio::test]
async fn ac_p2_t56_bot_version_read_once_per_request_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = volume(&pool, 300).await?;
    testkit::bot::raw_asking(&pool).await?;
    sqlx::raw_sql(
        "UPDATE conversations SET channel = 'widget', bot_version = 1, bot_from = '1.4.0.b', bot_path = '{r,r}' WHERE number = 2;
         INSERT INTO bot_answers (conversation_id, rank, version, question, verified, value)
         SELECT id, 1, 1, 2, true, 'Amina' FROM conversations WHERE number = 2",
    )
    .execute(&pool)
    .await?;
    let app = app(&pool)?;
    read(&app, "/c/WS-2", &cookie).await?;
    let (answered, _) = read(&app, "/c/WS-2", &cookie).await?;
    sqlx::query("DELETE FROM bot_answers").execute(&pool).await?;
    let (silent, _) = read(&app, "/c/WS-2", &cookie).await?;
    assert_eq!(answered, silent);
    Ok(())
}

/// Le jeu de volume a la forme annoncée : sinon le budget mesurerait autre chose que ce qu'il dit.
#[tokio::test]
async fn ac_p2_t20_volume_set_has_the_announced_shape() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    volume(&pool, 300).await?;
    let by_status: Vec<(String, i64)> =
        sqlx::query_as("SELECT status::text, count(*) FROM conversations GROUP BY status ORDER BY status::text")
            .fetch_all(&pool)
            .await?;
    let expected = [("open", 15), ("pending", 6), ("resolved", 267), ("snoozed", 3), ("spam", 9)];
    assert_eq!(by_status, expected.map(|(status, count)| (status.to_owned(), count)));
    let (contacts, tagged, long, messages, span_days): (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM contact_emails), (SELECT count(*) FROM conversation_tags),
                (SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.number = 1),
                (SELECT count(*) FROM messages),
                (SELECT extract(day FROM max(updated_at) - min(updated_at))::bigint FROM conversations)",
    )
    .fetch_one(&pool)
    .await?;
    // Six demandes ouvertes (n° 2, 4, 102, 104, 202, 204) n'ont que deux messages.
    assert_eq!((contacts, tagged, long, messages), (101, 100, 300, 293 * 3 + 6 * 2 + 300));
    assert_eq!(span_days, 3, "une demande toutes les 15 minutes : 300 demandes en un peu plus de 3 jours");
    // Trois demandes ouvertes sur cinq finissent par un message du contact et attendent une réponse ; les autres non.
    let awaited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM conversations c WHERE c.status = 'open' AND 'inbound' =
           (SELECT m.kind::text FROM messages m WHERE m.conversation_id = c.id ORDER BY m.created_at DESC LIMIT 1)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(awaited, 9);
    Ok(())
}
