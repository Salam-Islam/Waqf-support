//! P2-T5b : index de recherche (`pg_trgm`, migration 0065, ADR 0023), même sens que la recherche sans index, et mesure
//! sur 100 000 messages. Données inventées.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use domain::Timestamp;
use domain::search::{Query, SearchText, normalize};
use sqlx::{PgConnection, PgPool};
use store::search;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Dernière activité de la demande la plus récente du jeu, en secondes depuis l'epoch.
const NOW: i64 = 1_796_205_600;

/// Un message du jeu : sorte, état d'envoi, texte.
type Message<'a> = (&'a str, &'a str, &'a str);

const AGENT: &str = "0190a8f0-0000-7000-8000-0000000000a1";

fn words(text: &str) -> TestResult<Query> {
    Ok(Query::parse(&SearchText::parse(text)?.ok_or("vide")?)?)
}

async fn numbers(conn: &mut PgConnection, query: &Query) -> TestResult<Vec<i64>> {
    let page = search::find(conn, query, None).await?;
    let mut numbers: Vec<i64> = page.rows.iter().map(|row| row.number).collect();
    numbers.sort_unstable();
    Ok(numbers)
}

/// La recherche d'avant l'index (P2-T5a, `strpos`), gardée ici comme référence : mêmes sources, mêmes exclusions.
async fn reference(conn: &mut PgConnection, words: &str) -> TestResult<Vec<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT c.number FROM conversations c
         WHERE c.status <> 'spam'
           AND (strpos(c.subject_search, $1) > 0
                OR EXISTS (SELECT 1 FROM contacts ct WHERE ct.id = c.contact_id AND strpos(ct.name_search, $1) > 0)
                OR EXISTS (SELECT 1 FROM contact_emails ce WHERE ce.contact_id = c.contact_id
                           AND strpos(ce.email_search, $1) > 0)
                OR EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = c.id
                           AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent')))
                           AND strpos(m.body_search, $1) > 0))
         ORDER BY c.number",
    )
    .bind(words)
    .fetch_all(&mut *conn)
    .await?)
}

/// Une demande de `name` (`email`), avec cet objet et ce statut, et des messages `(sorte, état d'envoi, texte)`.
async fn conv(
    pool: &PgPool,
    name: &str,
    email: &str,
    subject: &str,
    status: &str,
    messages: &[(&str, &str, &str)],
) -> TestResult {
    let (id,): (String,) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES (NULLIF($1, '')) RETURNING id),
         e AS (INSERT INTO contact_emails (email, contact_id) SELECT $2, id FROM c WHERE $2 <> '')
         INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind, subject, updated_at)
         SELECT c.id, 'email', $3::conv_status, now(), CASE WHEN $3 IN ('resolved', 'spam') THEN 'system' END, $4, to_timestamp($5)
         FROM c RETURNING id::text",
    )
    .bind(name)
    .bind(email)
    .bind(status)
    .bind(subject)
    .bind(NOW)
    .fetch_one(pool)
    .await?;
    for (kind, delivery, body) in messages {
        sqlx::query(
            "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery)
             SELECT c.id, $2::message_kind, CASE WHEN $2 = 'inbound' THEN c.contact_id END,
                    CASE WHEN $2 <> 'inbound' THEN $5::uuid END, $3, $4::message_delivery
             FROM conversations c WHERE c.id = $1::uuid",
        )
        .bind(&id)
        .bind(kind)
        .bind(body)
        .bind(delivery)
        .bind(AGENT)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// SPEC AC-SEARCH-1-3 : la recherche par l'index trouve exactement ce que trouvait la recherche sans index, pour chaque
/// suite de 1 à 4 caractères tirée des textes du jeu (dont exactement 3), et pour `%`, `_`, `\`, des emoji, de l'arabe
/// avec harakat ; une demande indésirable, une note interne, une réponse annulée ou en échec ne font rien trouver.
#[tokio::test]
async fn ac_p2_t5_search_index_same_results_as_strpos() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'agent@example.org', 'Agent', 'agent')",
    )
    .bind(AGENT)
    .execute(&pool)
    .await?;
    let inbound = |body| ("inbound", "none", body);
    let corpus: [(&str, &str, &str, &str, Vec<Message>); 12] = [
        ("Bilal", "bilal@example.net", "abc", "open", vec![inbound("Écran noir à 100% depuis hier")]),
        ("Mosquée An-Nour", "", "Prière_du_vendredi", "open", vec![inbound("a_b c\\d e%f")]),
        (
            "",
            "Imam.Lille@Example.org",
            "50% de remise",
            "pending",
            vec![("public_reply", "sent", "Débranchez l'écran")],
        ),
        ("أذان", "adhan@example.net", "المَسْجِدُ مُغْلَق", "open", vec![inbound("متى يفتح المسجد؟ الأذان خطأ")]),
        (
            "Omar",
            "omar@example.net",
            "🕌 horaires 🕌🕌🕌",
            "open",
            vec![("public_reply", "queued", "Rallumez 📺 l'écran")],
        ),
        ("Inès", "ines@example.net", "x", "resolved", vec![inbound("ab")]),
        ("Hafsa", "hafsa@example.net", "back\\slash", "open", vec![inbound("C:\\Windows\\écran.txt")]),
        (
            "Salma",
            "salma@example.net",
            "Autre",
            "open",
            vec![
                ("internal_note", "none", "notesecrete écran"),
                ("public_reply", "cancelled", "annulee écran"),
                ("public_reply", "failed", "echouee écran"),
            ],
        ),
        ("Spam", "spam@example.net", "Écran pas cher 100%", "spam", vec![inbound("indesirable abc 🕌🕌🕌")]),
        ("Yanis", "yanis@example.net", "aaa aaaa", "open", vec![inbound("ـــ tatweel مسـجد")]),
        ("Zakaria", "zak@example.net", "a b c", "open", vec![inbound("x  y\tz\nw")]),
        (
            "Nour",
            "nour@example.net",
            "Question",
            "open",
            vec![inbound("Le boîtier ne s'allume plus, l'écran reste noir")],
        ),
    ];
    let mut sources = Vec::new();
    for (name, email, subject, status, messages) in &corpus {
        conv(&pool, name, email, subject, status, messages).await?;
        sources.extend([*name, *email, *subject]);
        sources.extend(messages.iter().map(|(_, _, body)| *body));
    }
    let mut texts: BTreeSet<String> =
        ["%", "_", "\\", "%%%", "a%b", "_b", "\\d", "🕌🕌🕌", "zzz", "abcd"].iter().map(|s| (*s).to_owned()).collect();
    for source in sources {
        let chars: Vec<char> = normalize(source).chars().collect();
        for len in 1..=4 {
            for window in chars.windows(len) {
                texts.insert(window.iter().collect());
            }
        }
    }
    // Le jeu est si petit que PostgreSQL le lirait en entier : l'index est imposé, puis son usage vérifié à la fin (audit
    // du 22 déc. 2026, T4). Une seule transaction : le compteur de lectures est celui de la transaction en cours.
    let mut conn = pool.begin().await?;
    sqlx::query("SET LOCAL enable_seqscan = off").execute(&mut *conn).await?;
    let (mut compared, mut three, mut found) = (0, 0, 0);
    for text in &texts {
        let Ok(Some(search_text)) = SearchText::parse(text) else { continue };
        let Ok(query) = Query::parse(&search_text) else { continue };
        let Some(words) = query.words() else { continue };
        let expected = reference(&mut conn, words).await?;
        assert_eq!(numbers(&mut conn, &query).await?, expected, "« {words} »");
        compared += 1;
        three += usize::from(words.chars().count() == 3);
        found += usize::from(!expected.is_empty());
    }
    assert!(
        compared > 500 && three > 150 && found > 400,
        "{compared} comparées, {three} de 3 caractères, {found} trouvées"
    );
    // L'index du sujet n'y est pas : la condition sur le sujet, prise dans un `OR`, se lit sur chaque demande.
    for index in ["messages_body", "contacts_name", "contact_emails_email"] {
        let scans: i64 = sqlx::query_scalar("SELECT pg_stat_get_xact_numscans(($1 || '_trgm_idx')::regclass)")
            .bind(index)
            .fetch_one(&mut *conn)
            .await?;
        assert!(scans > 0, "la recherche n'est jamais passée par l'index {index}");
    }
    Ok(())
}

/// Le rôle de l'application écrit des lignes indexées et cherche.
#[tokio::test]
async fn ac_p2_t5_app_role_searches_with_index() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL ROLE app_rw").execute(&mut *tx).await?;
    let (number,): (i64,) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Bilal') RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since, subject, updated_at)
                    SELECT id, 'email', 'open', now(), 'Question', to_timestamp($1) FROM c RETURNING id, contact_id, number),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, 'شاشة المسجد سوداء' FROM v)
         SELECT number FROM v",
    )
    .bind(NOW)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(numbers(&mut tx, &words("مسجد")?).await?, [number]);
    Ok(())
}

/// La base coupe la compilation JIT pour chaque nouvelle connexion (migration 0065) : sans cela, la recherche était
/// compilée à chaque fois (environ 0,6 s).
#[tokio::test]
async fn ac_p2_t5_database_jit_off() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let jit: String = sqlx::query_scalar("SHOW jit").fetch_one(&pool).await?;
    assert_eq!(jit, "off");
    Ok(())
}

/// Médiane de cinq recherches de `text` depuis `since` (secondes), sur la même connexion.
async fn median(conn: &mut PgConnection, text: &str, since: Option<i64>) -> TestResult<(Duration, usize)> {
    let query = words(text)?;
    let since = since.map(|s| Timestamp::from_unix_micros(s * 1_000_000)).transpose()?;
    let mut times = Vec::new();
    let mut found = 0;
    for _ in 0..5 {
        let start = Instant::now();
        let page = search::find(conn, &query, since).await?;
        times.push(start.elapsed());
        found = page.rows.len();
    }
    times.sort_unstable();
    Ok((times.get(2).copied().ok_or("aucune mesure")?, found))
}

/// SPEC AC-SEARCH-1-3 : 100 000 messages synthétiques (10 000 demandes de 10 messages, français et arabe), une
/// recherche répond en moins de 500 ms. La preuve robuste en CI chargée est le compteur de la transaction qui montre que
/// l'index des messages a servi ; la borne de temps (médiane de cinq essais) garde une marge large (mesures en dev :
/// 5 à 85 ms). Même borne pour lire 100 000 lignes par l'index quand la mémoire de travail est minuscule et que le
/// bitmap devient à pertes (chaque ligne de chaque page revérifiée par `LIKE`).
#[tokio::test]
async fn ac_p2_t5_search_under_500ms_100k() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) SELECT 'Contact ' || n FROM generate_series(1, 10000) AS n
                    RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'contact-' || id || '@example.org', id FROM c),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since, subject, updated_at)
                    SELECT id, 'email', 'open', now(), 'Écran de la mosquée',
                           to_timestamp($1 - 360 * row_number() OVER (ORDER BY id)) FROM c RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT v.id, 'inbound', v.contact_id,
                'السلام عليكم، شاشة المسجد لا تعرض أوقات الصلاة. Bonjour, l''écran de la mosquée affiche une heure '
                || 'fausse depuis ce matin, message ' || v.id || '-' || n
         FROM v CROSS JOIN generate_series(1, 10) AS n",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    let (rare,): (i64,) = sqlx::query_as(
        "WITH v AS (SELECT id, contact_id, number FROM conversations ORDER BY updated_at LIMIT 1),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, 'Le Fajr est décalé de vingt minutes ; الإقامة متأخرة' FROM v)
         SELECT number FROM v",
    )
    .fetch_one(&pool)
    .await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM messages").fetch_one(&pool).await?;
    assert_eq!(total, 100_001);
    // Comme après le passage de l'autovacuum : statistiques à jour, liste d'attente des index GIN vidée.
    sqlx::query("VACUUM ANALYZE contacts, contact_emails, conversations, messages").execute(&pool).await?;

    let mut tx = pool.begin().await?;
    assert_eq!(numbers(&mut tx, &words("décalé de vingt")?).await?, [rare]);
    assert_eq!(numbers(&mut tx, &words("اقامه")?).await?, [rare]);
    let scans: i64 = sqlx::query_scalar("SELECT pg_stat_get_xact_numscans('public.messages_body_trgm_idx'::regclass)")
        .fetch_one(&mut *tx)
        .await?;
    assert!(scans >= 2, "index des messages lu {scans} fois");
    tx.rollback().await?;

    let mut conn = pool.acquire().await?;
    let hour = Some(NOW - 3600);
    for (text, since, expected) in [
        ("décalé de vingt", None, 1),
        ("introuvable", None, 0),
        ("ecran", None, 200),
        ("mosquée affiche une heure", None, 200),
        ("مسجد", None, 200),
        ("affiche une heure", hour, 10),
    ] {
        let (time, found) = median(&mut conn, text, since).await?;
        assert_eq!(found, expected, "« {text} »");
        assert!(time < Duration::from_millis(500), "« {text} » : médiane {time:?}");
    }

    // La falaise relevée en relecture de la première version (fonction de trigrammes en plpgsql) : un bitmap à pertes
    // fait revérifier chaque ligne de chaque page ; avec `pg_trgm`, la revérification est un `LIKE` en C.
    let mut lossy = pool.begin().await?;
    sqlx::query("SET LOCAL work_mem = '64kB'").execute(&mut *lossy).await?;
    sqlx::query("SET LOCAL enable_seqscan = off").execute(&mut *lossy).await?;
    let plan: Vec<String> = sqlx::query_scalar(
        "EXPLAIN (ANALYZE, COSTS off, BUFFERS off) SELECT count(*) FROM messages WHERE body_search LIKE '%affiche une heure%'",
    )
    .fetch_all(&mut *lossy)
    .await?;
    assert!(plan.iter().any(|line| line.contains("lossy=")), "{plan:#?}");
    let start = Instant::now();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE body_search LIKE '%affiche une heure%'")
        .fetch_one(&mut *lossy)
        .await?;
    let time = start.elapsed();
    assert_eq!(count, 100_000);
    assert!(time < Duration::from_millis(500), "bitmap à pertes : {time:?}");
    Ok(())
}
