//! P1-T21e1 : recherche de demandes (SPEC F-SEARCH-2), au niveau de la requête. Données inventées.

use domain::search::{Query, SearchText};
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::search;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-0000000000a1";
/// Dernière activité des demandes du jeu, en secondes depuis l'epoch ; la plus ancienne date de 40 jours avant.
const NOW: i64 = 1_796_205_600;

/// Une demande de `name` (`email` : son adresse), avec cet objet et ce statut, active `age` secondes avant `NOW`.
async fn conv(
    pool: &PgPool,
    name: &str,
    email: &str,
    subject: &str,
    status: &str,
    age: i64,
) -> TestResult<(i64, String)> {
    let (number, id): (i64, String) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES (NULLIF($1, '')) RETURNING id),
         e AS (INSERT INTO contact_emails (email, contact_id) SELECT $2, id FROM c WHERE $2 <> '')
         INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind, subject, updated_at)
         SELECT c.id, 'email', $3::conv_status, now(), CASE WHEN $3 IN ('resolved', 'spam') THEN 'system' END, $4,
                to_timestamp($5::bigint) FROM c RETURNING number, id::text",
    )
    .bind(name)
    .bind(email)
    .bind(status)
    .bind(subject)
    .bind(NOW - age)
    .fetch_one(pool)
    .await?;
    Ok((number, id))
}

async fn message(pool: &PgPool, conversation: &str, kind: &str, delivery: &str, body: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery)
         SELECT c.id, $2::message_kind, CASE WHEN $2 = 'inbound' THEN c.contact_id END,
                CASE WHEN $2 <> 'inbound' THEN $5::uuid END, $3, $4::message_delivery
         FROM conversations c WHERE c.id = $1::uuid",
    )
    .bind(conversation)
    .bind(kind)
    .bind(body)
    .bind(delivery)
    .bind(AGENT)
    .execute(pool)
    .await?;
    Ok(())
}

fn words(text: &str) -> TestResult<Query> {
    Ok(Query::parse(&SearchText::parse(text)?.ok_or("vide")?)?)
}

async fn found(pool: &PgPool, text: &str, since: Option<i64>) -> TestResult<Vec<i64>> {
    let query = SearchText::parse(text)?.map(|t| Query::parse(&t)).transpose()?.unwrap_or_default();
    let since = since.map(|s| Timestamp::from_unix_micros(s * 1_000_000)).transpose()?;
    let mut conn = pool.acquire().await?;
    let page = search::find(&mut conn, &query, since).await?;
    let mut numbers: Vec<i64> = page.rows.iter().map(|row| row.number).collect();
    numbers.sort_unstable();
    Ok(numbers)
}

#[tokio::test]
async fn ac_p1_t21_search_matches_subject_contact_and_messages() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'agent@example.org', 'Agent', 'agent')",
    )
    .bind(AGENT)
    .execute(&pool)
    .await?;
    let (subject, _) = conv(&pool, "Omar", "omar@example.net", "ÉCRAN éteint depuis hier", "open", 60).await?;
    let (name, _) = conv(&pool, "Mosquée An-Nour", "", "Question", "resolved", 120).await?;
    let (address, _) = conv(&pool, "", "Imam.Lille@Example.org", "Question", "pending", 180).await?;
    let (inbound, id) = conv(&pool, "Bilal", "bilal@example.net", "Panne", "open", 240).await?;
    message(&pool, &id, "inbound", "none", "Le boîtier ne s'allume plus, l'écran reste noir").await?;
    // Un tiers écrit ensuite dans la même demande : l'aperçu reste le dernier message du contact.
    sqlx::query(
        "WITH t AS (INSERT INTO contacts (display_name) VALUES ('Tiers') RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         SELECT $1::uuid, 'inbound', t.id, 'Message du tiers', now() + interval '1 hour' FROM t",
    )
    .bind(&id)
    .execute(&pool)
    .await?;
    let (reply, id) = conv(&pool, "Inès", "ines@example.net", "Merci", "open", 300).await?;
    message(&pool, &id, "public_reply", "sent", "Débranchez l'écran puis rebranchez-le").await?;
    let (queued, id) = conv(&pool, "Hafsa", "hafsa@example.net", "Merci", "open", 330).await?;
    message(&pool, &id, "public_reply", "queued", "Rallumez l'écran").await?;
    // Ne font pas trouver : une note interne, une réponse annulée (elle n'a pas atteint le contact), un indésirable.
    let (_, id) = conv(&pool, "Salma", "salma@example.net", "Autre", "open", 360).await?;
    message(&pool, &id, "internal_note", "none", "écran à vérifier").await?;
    message(&pool, &id, "public_reply", "cancelled", "écran annulé").await?;
    message(&pool, &id, "public_reply", "failed", "écran en échec").await?;
    conv(&pool, "Spam", "spam@example.net", "Écran pas cher", "spam", 420).await?;
    // Plus vieille que la période : trouvée seulement sur toute la période.
    let (old, _) =
        conv(&pool, "Yanis", "yanis@example.net", "écran d'il y a longtemps", "resolved", 40 * 86_400).await?;
    let recent = Some(NOW - 30 * 86_400);
    assert_eq!(found(&pool, "écran", recent).await?, [subject, inbound, reply, queued]);
    assert_eq!(found(&pool, "Écran", None).await?, [subject, inbound, reply, queued, old]);
    assert_eq!(found(&pool, "an-nour", recent).await?, [name]);
    assert_eq!(found(&pool, "IMAM.LILLE@", recent).await?, [address]);
    assert_eq!(found(&pool, "boîtier ne", recent).await?, [inbound]);
    // Les signes de LIKE ne sont que des caractères.
    assert!(found(&pool, "%", None).await?.is_empty());
    assert!(found(&pool, "_", None).await?.is_empty());
    // Rien à chercher : toute la période, sans les indésirables.
    assert_eq!(found(&pool, "", recent).await?.len(), 7);
    // La ligne porte de quoi l'afficher et la ranger.
    // … et la version qu'un geste en lot devra retrouver (P1-T21e2).
    sqlx::query("UPDATE conversations SET version = 7 WHERE number = $1").bind(inbound).execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    let page = search::find(&mut conn, &words("boîtier")?, None).await?;
    let row = page.rows.first().ok_or("aucune ligne")?;
    assert_eq!((row.contact_name.as_deref(), row.contact_email.as_deref()), (Some("Bilal"), Some("bilal@example.net")));
    assert_eq!(
        (row.status.as_str(), row.messages, row.preview.as_deref()),
        ("open", 2, Some("Le boîtier ne s'allume plus, l'écran reste noir"))
    );
    assert!(row.tags.is_empty() && row.assignee_id.is_none() && !page.more);
    assert_eq!(row.version, 7);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t21_search_results_bounded_newest_first() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let total = i64::from(limits::SEARCH_RESULTS_MAX) + 1;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) SELECT 'Contact ' || n FROM generate_series(1, $1) AS n RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, subject, updated_at)
         SELECT id, 'email', 'open', now(), 'Écran', to_timestamp($2 - row_number() OVER (ORDER BY id)) FROM c",
    )
    .bind(i32::try_from(total)?)
    .bind(NOW)
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let page = search::find(&mut conn, &words("écran")?, None).await?;
    assert_eq!(page.rows.len(), usize::from(limits::SEARCH_RESULTS_MAX));
    assert!(page.more);
    // Les plus récentes : seule la plus ancienne manque.
    let oldest = page.rows.iter().map(|row| row.updated_us).min();
    assert_eq!(oldest, Some((NOW - i64::from(limits::SEARCH_RESULTS_MAX)) * 1_000_000));
    assert!(page.rows.windows(2).all(|w| matches!(w, [a, b] if a.updated_us >= b.updated_us)));
    // Juste la borne : tout est là, rien d'autre n'est annoncé.
    sqlx::query("UPDATE conversations SET subject = 'Autre' WHERE number = (SELECT min(number) FROM conversations)")
        .execute(&pool)
        .await?;
    let page = search::find(&mut conn, &words("écran")?, None).await?;
    assert_eq!((page.rows.len(), page.more), (usize::from(limits::SEARCH_RESULTS_MAX), false));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t5_search_ignores_harakat_both_ways() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (voweled, _) = conv(&pool, "Bilal", "bilal@example.net", "المَسْجِدُ مُغْلَق", "open", 60).await?;
    let (plain, id) = conv(&pool, "Omar", "omar@example.net", "سؤال", "open", 120).await?;
    message(&pool, &id, "inbound", "none", "متى يفتح المسجد؟").await?;
    assert_eq!(found(&pool, "المسجد", None).await?, [voweled, plain]);
    assert_eq!(found(&pool, "المَسْجِد", None).await?, [voweled, plain]);
    assert_eq!(found(&pool, "مسـجد", None).await?, [voweled, plain]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t5_search_word_finds_with_article() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (article, _) = conv(&pool, "Bilal", "bilal@example.net", "شاشة المسجد سوداء", "open", 60).await?;
    conv(&pool, "Omar", "omar@example.net", "سؤال آخر", "open", 120).await?;
    assert_eq!(found(&pool, "مسجد", None).await?, [article]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t5_search_hamza_forms_match() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (hamza, _) = conv(&pool, "Bilal", "bilal@example.net", "وقت الأذان خطأ", "open", 60).await?;
    let (bare, _) = conv(&pool, "Omar", "omar@example.net", "وقت الاذان خطا", "open", 120).await?;
    assert_eq!(found(&pool, "أذان", None).await?, [hamza, bare]);
    assert_eq!(found(&pool, "اذان", None).await?, [hamza, bare]);
    // ة et ه, ى et ي, chiffres arabes-indiens et occidentaux.
    let (marbuta, _) = conv(&pool, "Inès", "ines@example.net", "الصلاة على الساعة ١٢", "open", 180).await?;
    assert_eq!(found(&pool, "الصلاه علي الساعه 12", None).await?, [marbuta]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t5_search_latin_accents_ignored() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (accent, _) = conv(&pool, "Bilal", "bilal@example.net", "Écran de la Mosquée", "open", 60).await?;
    let (plain, _) = conv(&pool, "Aïcha", "aicha@example.net", "ecran de la mosquee", "open", 120).await?;
    assert_eq!(found(&pool, "mosquee", None).await?, [accent, plain]);
    assert_eq!(found(&pool, "MOSQUÉE", None).await?, [accent, plain]);
    // Le nom du contact aussi.
    assert_eq!(found(&pool, "aicha", None).await?, [plain]);
    // `%` et `_` restent de simples caractères.
    assert!(found(&pool, "%", None).await?.is_empty());
    assert!(found(&pool, "_", None).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t5_search_filters_tag_lang_from() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (tagged, id) = conv(&pool, "Bilal", "bilal@example.net", "Écran noir", "open", 60).await?;
    sqlx::query(
        "WITH t AS (INSERT INTO tags (slug, label, color)
                    VALUES ('panne-ecran', '{\"fr\": \"Panne\", \"ar\": \"عطل\", \"en\": \"Fault\"}', '#aa0000') RETURNING id)
         INSERT INTO conversation_tags (conversation_id, tag_id) SELECT $1::uuid, id FROM t",
    )
    .bind(&id)
    .execute(&pool)
    .await?;
    let (arabic, id) = conv(&pool, "Omar", "omar@example.net", "Écran", "open", 120).await?;
    sqlx::query("UPDATE conversations SET language = 'ar' WHERE id = $1::uuid").bind(&id).execute(&pool).await?;
    let (from, _) = conv(&pool, "Inès", "Ines.Lille@Example.org", "Écran", "open", 180).await?;
    assert_eq!(found(&pool, "écran", None).await?, [tagged, arabic, from]);
    assert_eq!(found(&pool, "écran tag:panne-ecran", None).await?, [tagged]);
    assert_eq!(found(&pool, "tag:panne-ecran", None).await?, [tagged]);
    assert!(found(&pool, "tag:inconnue", None).await?.is_empty());
    assert_eq!(found(&pool, "lang:ar", None).await?, [arabic]);
    assert_eq!(found(&pool, "from:ines.lille@example.org", None).await?, [from]);
    assert!(found(&pool, "from:ines.lille@example.org tag:panne-ecran", None).await?.is_empty());
    assert!(found(&pool, "from:ines@example.org", None).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t5_search_finds_across_invisibles_and_line_breaks() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (marked, _) = conv(&pool, "Bilal", "bilal@example.net", "شاشة\u{200F} سوداء", "open", 60).await?;
    let (lines, id) = conv(&pool, "Omar", "omar@example.net", "Question", "open", 120).await?;
    message(&pool, &id, "inbound", "none", "Bonjour,\r\nl'écran\n\néteint\u{00A0}depuis hier").await?;
    assert_eq!(found(&pool, "شاشة سوداء", None).await?, [marked]);
    assert_eq!(found(&pool, "ecran eteint depuis", None).await?, [lines]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t5_search_spam_never_found_by_filters() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, id) = conv(&pool, "Spam", "spam@example.net", "Écran pas cher", "spam", 60).await?;
    sqlx::query(
        "WITH t AS (INSERT INTO tags (slug, label, color)
                    VALUES ('promo', '{\"fr\": \"Promo\", \"ar\": \"عرض\", \"en\": \"Promo\"}', '#aa0000') RETURNING id)
         INSERT INTO conversation_tags (conversation_id, tag_id) SELECT $1::uuid, id FROM t",
    )
    .bind(&id)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE conversations SET language = 'ar' WHERE id = $1::uuid").bind(&id).execute(&pool).await?;
    assert!(found(&pool, "tag:promo", None).await?.is_empty());
    assert!(found(&pool, "lang:ar", None).await?.is_empty());
    assert!(found(&pool, "from:spam@example.net", None).await?.is_empty());
    Ok(())
}

/// Mesure grossière : 1 000 demandes de 4 400 caractères chacune, un mot absent partout. La forme normalisée est
/// stockée à l'écriture (colonnes générées, migration 0062) : la recherche ne la recalcule pas. Recalculée à la
/// lecture, elle prend environ 1,8 s sur ces données, contre 3 ms stockée (mesure de la PR 274, PostgreSQL 18.7 de dev).
#[tokio::test]
async fn ac_p2_t5_search_reads_stored_forms() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) SELECT 'Contact ' || n FROM generate_series(1, 1000) AS n RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since, subject, updated_at)
                    SELECT id, 'email', 'open', now(), 'Écran', to_timestamp($1) FROM c RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, repeat('المَسْجِدُ Mosquée écran ', 200) FROM v",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
         JOIN contacts ct ON ct.id = c.contact_id
         WHERE m.body_search = public.search_normalize(m.body_text) AND c.subject_search = 'ecran'
           AND ct.name_search = public.search_normalize(ct.display_name)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored, 1000);
    let mut conn = pool.acquire().await?;
    let start = std::time::Instant::now();
    let page = search::find(&mut conn, &words("introuvable")?, None).await?;
    let elapsed = start.elapsed();
    assert!(page.rows.is_empty());
    assert!(elapsed < std::time::Duration::from_secs(1), "recherche en {elapsed:?}");
    Ok(())
}

/// La forme stockée se calcule avec les droits de qui écrit : le rôle de l'application peut écrire une ligne (droit
/// EXECUTE de `search_normalize`), et rien de plus que ce que la table lui permet déjà.
#[tokio::test]
async fn ac_p2_t5_app_role_writes_stored_forms() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL ROLE app_rw").execute(&mut *tx).await?;
    let stored: Option<String> =
        sqlx::query_scalar("INSERT INTO contacts (display_name) VALUES ('Aïcha ٱلْمُؤذِّن') RETURNING name_search")
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(stored.as_deref(), Some("aicha الموذن"));
    // Une forme stockée ne s'écrit jamais à la main.
    let refused = sqlx::query("UPDATE contacts SET name_search = 'x'").execute(&mut *tx).await;
    assert!(refused.is_err(), "{refused:?}");
    Ok(())
}

/// P1-T22j : le numéro d'une demande la fait trouver, hors de la période aussi, sans les indésirables ; les autres filtres
/// s'appliquent, et les mots restent cherchés dans les textes.
#[tokio::test]
async fn ac_p1_t22_search_finds_a_request_by_number() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (old, _) = conv(&pool, "Omar", "omar@example.net", "Écran noir", "resolved", 40 * 86_400).await?;
    let (spam, _) = conv(&pool, "Spam", "spam@example.net", "Promo", "spam", 60).await?;
    let (quoted, _) = conv(&pool, "Inès", "ines@example.net", &format!("Suite de WS-{old}"), "open", 120).await?;
    conv(&pool, "Bilal", "bilal@example.net", "Autre", "open", 180).await?;
    let prefix = domain::ConversationPrefix::parse("WS")?;
    let since = Some(Timestamp::from_unix_micros((NOW - 30 * 86_400) * 1_000_000)?);
    for (text, expected) in [
        // La demande cherchée d'abord, même plus ancienne que celle qui la cite.
        (format!("ws-{old}"), vec![old, quoted]),
        (format!("ws-{old} from:omar@example.net"), vec![old]),
        (format!("ws-{old} from:bilal@example.net"), vec![]),
        (format!("ws-{spam}"), vec![]),
    ] {
        let mut conn = pool.acquire().await?;
        let page = search::find(&mut conn, &words(&text)?.or_number(&prefix), since).await?;
        let numbers: Vec<i64> = page.rows.iter().map(|row| row.number).collect();
        assert_eq!(numbers, expected, "{text}");
    }
    // Plus de demandes récentes citent ce numéro que la page n'en montre : la demande cherchée n'est pas coupée.
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Hafsa') RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, subject, updated_at)
         SELECT c.id, 'email', 'open', now(), 'Suite de WS-' || $1, to_timestamp($2::bigint)
         FROM c, generate_series(1, $3)",
    )
    .bind(old.to_string())
    .bind(NOW)
    .bind(i32::from(domain::limits::SEARCH_RESULTS_MAX) + 1)
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let page = search::find(&mut conn, &words(&format!("ws-{old}"))?.or_number(&prefix), None).await?;
    assert!(page.more && page.rows.first().is_some_and(|row| row.number == old), "{:?}", page.rows.first());
    Ok(())
}
