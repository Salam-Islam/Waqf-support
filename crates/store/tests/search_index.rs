//! P2-T5b : index de recherche (trigrammes sans extension, migration 0065) et mesure sur 100 000 messages. Données
//! inventées.

use std::time::{Duration, Instant};

use domain::search::{Query, SearchText};
use sqlx::{PgConnection, PgPool};
use store::search;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Dernière activité de la demande la plus récente du jeu, en secondes depuis l'epoch.
const NOW: i64 = 1_796_205_600;

/// Les quatre index de recherche, un par forme stockée.
const INDEXES: [&str; 4] = [
    "conversations_subject_trigrams_idx",
    "contacts_name_trigrams_idx",
    "contact_emails_email_trigrams_idx",
    "messages_body_trigrams_idx",
];

fn words(text: &str) -> TestResult<Query> {
    Ok(Query::parse(&SearchText::parse(text)?.ok_or("vide")?)?)
}

async fn numbers(conn: &mut PgConnection, text: &str) -> TestResult<Vec<i64>> {
    let page = search::find(conn, &words(text)?, None).await?;
    let mut numbers: Vec<i64> = page.rows.iter().map(|row| row.number).collect();
    numbers.sort_unstable();
    Ok(numbers)
}

#[sqlx::test]
async fn ac_p2_t5_trigrams_of_text(pool: PgPool) -> TestResult {
    let rows: Vec<(Option<Vec<String>>,)> = sqlx::query_as(
        "SELECT public.search_trigrams(t) FROM unnest(ARRAY['abcd', 'ab', '', 'مسجد', 'a b%', NULL]) WITH ORDINALITY AS x(t, n)
         ORDER BY n",
    )
    .fetch_all(&pool)
    .await?;
    let got: Vec<Option<Vec<String>>> = rows.into_iter().map(|(t,)| t).collect();
    let strings = |v: &[&str]| Some(v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    assert_eq!(
        got,
        [
            strings(&["abc", "bcd"]),
            strings(&[]),
            strings(&[]),
            strings(&["مسج", "سجد"]),
            strings(&["a b", " b%"]),
            None
        ]
    );
    Ok(())
}

/// Un mot de moins de trois lettres n'a pas de trigramme : il est cherché sans index, avec le même sens.
#[sqlx::test]
async fn ac_p2_t5_search_short_words_without_index(pool: PgPool) -> TestResult {
    let (tv,): (i64,) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Omar') RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, subject, updated_at)
         SELECT id, 'email', 'open', now(), 'La TV ne marche plus', to_timestamp($1) FROM c RETURNING number",
    )
    .bind(NOW)
    .fetch_one(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(numbers(&mut conn, "tv").await?, [tv]);
    assert_eq!(numbers(&mut conn, "tv ne").await?, [tv]);
    assert!(numbers(&mut conn, "vt").await?.is_empty());
    Ok(())
}

/// Le rôle de l'application écrit des lignes indexées et cherche (droits EXECUTE des fonctions de 0065).
#[sqlx::test]
async fn ac_p2_t5_app_role_searches_with_index(pool: PgPool) -> TestResult {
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
    assert_eq!(numbers(&mut tx, "مسجد").await?, [number]);
    Ok(())
}

/// `ANALYZE`, l'autovacuum et `REINDEX` calculent les trigrammes avec les droits du propriétaire des tables.
#[sqlx::test]
async fn ac_p2_t5_table_owner_analyzes_indexed_tables(pool: PgPool) -> TestResult {
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Bilal') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'bilal@example.net', id FROM c),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since, subject)
                    SELECT id, 'email', 'open', now(), 'Question' FROM c RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, 'شاشة المسجد سوداء' FROM v",
    )
    .execute(&pool)
    .await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL ROLE migrator").execute(&mut *tx).await?;
    sqlx::query("ANALYZE contacts, contact_emails, conversations, messages").execute(&mut *tx).await?;
    Ok(())
}

/// Médiane de cinq recherches de `text`, sur la même connexion.
async fn median(conn: &mut PgConnection, text: &str) -> TestResult<(Duration, usize)> {
    let query = words(text)?;
    let mut times = Vec::new();
    let mut found = 0;
    for _ in 0..5 {
        let start = Instant::now();
        let page = search::find(conn, &query, None).await?;
        times.push(start.elapsed());
        found = page.rows.len();
    }
    times.sort_unstable();
    Ok((times.get(2).copied().ok_or("aucune mesure")?, found))
}

/// SPEC AC-SEARCH-1-3 : 100 000 messages synthétiques (10 000 demandes de 10 messages, français et arabe), une
/// recherche répond en moins de 500 ms. Deux preuves, pour rester sûr en CI chargée : la médiane de cinq essais de
/// chaque recherche (un mot rare, un mot présent partout, une suite de mots, un mot arabe sans article ni hamza), et
/// les compteurs de la transaction qui montrent que les quatre index ont servi.
#[sqlx::test]
async fn ac_p2_t5_search_under_500ms_100k(pool: PgPool) -> TestResult {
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
    assert_eq!(numbers(&mut tx, "décalé de vingt").await?, [rare]);
    assert_eq!(numbers(&mut tx, "اقامه").await?, [rare]);
    let used: Vec<(String,)> = sqlx::query_as(
        "SELECT relname::text FROM pg_class WHERE relname = ANY($1) AND pg_stat_get_xact_numscans(oid) > 0 ORDER BY 1",
    )
    .bind(INDEXES.as_slice())
    .fetch_all(&mut *tx)
    .await?;
    let mut expected: Vec<String> = INDEXES.iter().map(|s| (*s).to_owned()).collect();
    expected.sort_unstable();
    assert_eq!(used.into_iter().map(|(name,)| name).collect::<Vec<_>>(), expected);
    tx.rollback().await?;

    let mut conn = pool.acquire().await?;
    for (text, expected) in
        [("décalé de vingt", 1), ("ecran", 200), ("mosquée affiche une heure", 200), ("مسجد", 200), ("introuvable", 0)]
    {
        let (time, found) = median(&mut conn, text).await?;
        assert_eq!(found, expected, "« {text} »");
        assert!(time < Duration::from_millis(500), "« {text} » : médiane {time:?}");
    }
    Ok(())
}
