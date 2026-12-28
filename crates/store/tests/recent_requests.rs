//! P1-T8d et P1-T15 : autres demandes de la même personne (panneau de détails et bandeau), au niveau de la requête :
//! même contact, ou contact qui porte une de ses adresses. Données inventées.

use sqlx::PgPool;
use store::inbox::{AddressRequests, address_requests};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Un contact `name` (identifiant renvoyé).
async fn contact(pool: &PgPool, name: &str) -> TestResult<String> {
    Ok(sqlx::query_scalar("INSERT INTO contacts (display_name) VALUES ($1) RETURNING id::text")
        .bind(name)
        .fetch_one(pool)
        .await?)
}

/// Une conversation du contact `contact` (identifiant renvoyé).
async fn conversation(pool: &PgPool, contact: &str, subject: &str) -> TestResult<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, channel, subject, status, status_since)
         VALUES ($1::uuid, 'email', $2, 'open', now()) RETURNING id::text",
    )
    .bind(contact)
    .bind(subject)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn ac_p1_t8d_recent_requests_same_contact_only() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let nadia = contact(&pool, "Nadia").await?;
    let omar = contact(&pool, "Omar").await?;
    let current = conversation(&pool, &nadia, "courante").await?;
    conversation(&pool, &nadia, "ordinaire").await?;
    conversation(&pool, &nadia, "changement-admin").await?;
    conversation(&pool, &omar, "autre-contact").await?;
    let mut conn = pool.acquire().await?;
    let AddressRequests::Listed { requests: all, .. } = address_requests(&mut conn, &current).await? else {
        return Err("liste attendue".into());
    };
    let mut subjects: Vec<&str> = all.iter().map(|r| r.subject.as_str()).collect();
    subjects.sort_unstable();
    // Jamais la conversation d'un autre contact, ni la conversation courante.
    assert_eq!(subjects, ["changement-admin", "ordinaire"], "{all:?}");
    Ok(())
}

/// Un contact `name` qui porte l'adresse `email` (fiche : ligne de `contact_emails`).
async fn with_email(pool: &PgPool, name: &str, email: &str) -> TestResult<String> {
    let id = contact(pool, name).await?;
    sqlx::query("INSERT INTO contact_emails (email, contact_id) VALUES ($1, $2::uuid)")
        .bind(email)
        .bind(&id)
        .execute(pool)
        .await?;
    Ok(id)
}

/// Un contact provisoire (SPEC F-WIDGET-4b) : adresse non confirmée, sans ligne dans `contact_emails`.
async fn provisional(pool: &PgPool, name: &str, email: &str) -> TestResult<String> {
    Ok(sqlx::query_scalar("INSERT INTO contacts (display_name, unverified_email) VALUES ($1, $2) RETURNING id::text")
        .bind(name)
        .bind(email)
        .fetch_one(pool)
        .await?)
}

fn subjects(found: &AddressRequests) -> Vec<String> {
    let AddressRequests::Listed { requests, .. } = found else { return Vec::new() };
    let mut all: Vec<String> = requests.iter().map(|r| r.subject.clone()).collect();
    all.sort_unstable();
    all
}

#[tokio::test]
async fn ac_p1_t15_same_address_lists_other_requests_across_contacts() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let nadia = with_email(&pool, "Nadia", "nadia@example.org").await?;
    let widget = provisional(&pool, "Nadia (widget)", "nadia@example.org").await?;
    let omar = with_email(&pool, "Omar", "omar@example.org").await?;
    let current = conversation(&pool, &nadia, "courante").await?;
    conversation(&pool, &nadia, "fiche").await?;
    conversation(&pool, &widget, "provisoire").await?;
    conversation(&pool, &omar, "autre-adresse").await?;
    let mut conn = pool.acquire().await?;
    let found = address_requests(&mut conn, &current).await?;
    // Les demandes de la fiche et du contact provisoire de la même adresse ; jamais une autre adresse ni la courante.
    assert_eq!(subjects(&found), ["fiche", "provisoire"], "{found:?}");
    let AddressRequests::Listed { total, in_progress, requests, .. } = found else {
        return Err("liste attendue".into());
    };
    // Celle du contact provisoire est marquée et ne compte pas parmi les demandes en cours de « cette personne ».
    assert_eq!((total, in_progress), (2, 1));
    let flags: Vec<(&str, bool)> = requests.iter().map(|r| (r.subject.as_str(), r.unconfirmed)).collect();
    assert_eq!(flags, [("fiche", false), ("provisoire", true)], "confirmées d'abord");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t15_address_match_is_case_insensitive_and_canonical() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    // Les adresses sont rangées en ASCII (domaine IDN en punycode, `EmailAddress::parse`) ; la casse ne compte pas.
    let nadia = with_email(&pool, "Nadia", "nadia@xn--mosque-6ua.example").await?;
    let widget = provisional(&pool, "Nadia (widget)", "Nadia@XN--MOSQUE-6UA.Example").await?;
    let current = conversation(&pool, &nadia, "courante").await?;
    conversation(&pool, &widget, "majuscules").await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(subjects(&address_requests(&mut conn, &current).await?), ["majuscules"]);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t15_unverified_contact_sees_count_only() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let nadia = with_email(&pool, "Nadia", "nadia@example.org").await?;
    let widget = provisional(&pool, "Inconnu", "NADIA@example.org").await?;
    conversation(&pool, &nadia, "secret-de-la-fiche").await?;
    conversation(&pool, &nadia, "autre-secret").await?;
    let current = conversation(&pool, &widget, "courante").await?;
    let mut conn = pool.acquire().await?;
    // Adresse non confirmée : le nombre seulement, aucun objet ni statut de la fiche existante.
    assert_eq!(address_requests(&mut conn, &current).await?, AddressRequests::Hidden { total: 2 });
    let alone = provisional(&pool, "Seul", "seul@example.org").await?;
    let solo = conversation(&pool, &alone, "seule").await?;
    assert_eq!(address_requests(&mut conn, &solo).await?, AddressRequests::Hidden { total: 0 });
    Ok(())
}

#[tokio::test]
async fn ac_p1_t15_in_progress_requests_come_first_with_assignee() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let nadia = with_email(&pool, "Nadia", "nadia@example.org").await?;
    let current = conversation(&pool, &nadia, "courante").await?;
    let agent: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('y@example.org', 'Yusuf', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let open = conversation(&pool, &nadia, "en-cours").await?;
    sqlx::query(
        "UPDATE conversations SET assignee_id = $1::uuid, updated_at = now() - interval '30 days' WHERE id = $2::uuid",
    )
    .bind(&agent)
    .bind(&open)
    .execute(&pool)
    .await?;
    for i in 0..6 {
        let done = conversation(&pool, &nadia, &format!("resolue-{i}")).await?;
        sqlx::query(
            "UPDATE conversations SET status = 'resolved', status_by_kind = 'system', updated_at = now() WHERE id = $1::uuid",
        )
        .bind(&done)
        .execute(&pool)
        .await?;
    }
    let mut conn = pool.acquire().await?;
    let AddressRequests::Listed { requests, total, in_progress, .. } = address_requests(&mut conn, &current).await?
    else {
        return Err("liste attendue".into());
    };
    // La demande en cours passe devant les résolues, même plus ancienne ; la liste reste bornée, le total exact.
    assert_eq!((total, in_progress, requests.len()), (7, 1, 5), "{requests:?}");
    let first = requests.first().ok_or("vide")?;
    assert_eq!((first.subject.as_str(), first.assignee_name.as_deref()), ("en-cours", Some("Yusuf")));
    Ok(())
}

/// P1-T15c : chaque autre demande dit à qui elle est assignée (identifiant) et si une réponse y attend son envoi
/// (`delivery = 'queued'` ; envoyée, annulée ou en échec ne compte pas).
#[tokio::test]
async fn ac_p1_t15_other_requests_carry_assignee_id_and_queued_reply() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let nadia = with_email(&pool, "Nadia", "nadia@example.org").await?;
    let current = conversation(&pool, &nadia, "courante").await?;
    let agent: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('k@example.org', 'Karim', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let assigned = conversation(&pool, &nadia, "assignee").await?;
    sqlx::query("UPDATE conversations SET assignee_id = $1::uuid WHERE id = $2::uuid")
        .bind(&agent)
        .bind(&assigned)
        .execute(&pool)
        .await?;
    let queued = conversation(&pool, &nadia, "en-file").await?;
    let sent = conversation(&pool, &nadia, "envoyee").await?;
    for (id, delivery) in [(&queued, "queued"), (&queued, "sent"), (&sent, "sent"), (&sent, "cancelled")] {
        sqlx::query(
            "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
             VALUES ($1::uuid, 'public_reply', $2::uuid, 'x', $3::message_delivery)",
        )
        .bind(id)
        .bind(&agent)
        .bind(delivery)
        .execute(&pool)
        .await?;
    }
    let mut conn = pool.acquire().await?;
    let AddressRequests::Listed { requests, .. } = address_requests(&mut conn, &current).await? else {
        return Err("liste attendue".into());
    };
    let mut seen: Vec<_> =
        requests.iter().map(|r| (r.subject.as_str(), r.assignee_id.map(|a| a.to_string()), r.reply_queued)).collect();
    seen.sort();
    assert_eq!(seen, vec![("assignee", Some(agent.clone()), false), ("en-file", None, true), ("envoyee", None, false)]);
    Ok(())
}

/// P1-T23b : `earlier` ne vaut que s'il existe une demande de la même personne plus ancienne que celle qu'on lit.
#[tokio::test]
async fn ac_p1_t23_earlier_request_is_known() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (nadia, omar) = (contact(&pool, "Nadia").await?, contact(&pool, "Omar").await?);
    conversation(&pool, &omar, "autre personne").await?;
    let first = conversation(&pool, &nadia, "première").await?;
    let second = conversation(&pool, &nadia, "deuxième").await?;
    let mut conn = pool.acquire().await?;
    for (id, expected) in [(first, false), (second, true)] {
        let AddressRequests::Listed { earlier, total, .. } = address_requests(&mut conn, &id).await? else {
            return Err("liste attendue".into());
        };
        assert_eq!((earlier, total), (expected, 1));
    }
    Ok(())
}

/// P1-T23c : le HTML des emails mis en page est lu, les plus récents d'abord, jusqu'au plafond de la page ; jamais celui d'un
/// email ordinaire, qui cite, ou dont le texte nouveau est séparé.
#[tokio::test]
async fn ac_p1_t23_letters_newest_first_within_budget() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let nadia = contact(&pool, "Nadia").await?;
    let id = conversation(&pool, &nadia, "lettres").await?;
    let budget = domain::limits::CONVERSATION_LETTERS_MAX_KIB * 1024;
    let letter = |size: usize| format!("<table></table>{}", " ".repeat(size - 15));
    let (ordinary, quoting) = ("<p>a</p><tablex>", "<h1>a</h1><blockquote>b</blockquote>");
    let left = budget - 100 - ordinary.len() - quoting.len();
    // Du plus récent au plus ancien : « plein » remplit exactement le plafond.
    let emails = [
        ("récent", None, letter(100)),
        ("ordinaire", None, ordinary.to_owned()),
        ("cite", None, quoting.to_owned()),
        ("séparé", Some("sé"), letter(100)),
        ("plein", None, letter(left)),
        ("ancien", None, "<h2>a</h2>".to_owned()),
    ];
    for (minutes, (text, new, html)) in emails.iter().enumerate() {
        sqlx::query(
            "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text, body_html_clean, created_at)
             VALUES ($1::uuid, 'inbound', $2::uuid, $3, $4, $5, now() - make_interval(mins => $6))",
        )
        .bind(&id)
        .bind(&nadia)
        .bind(text)
        .bind(new)
        .bind(html)
        .bind(i32::try_from(minutes)?)
        .execute(&pool)
        .await?;
    }
    let number: i64 =
        sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid").bind(&id).fetch_one(&pool).await?;
    let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
    let mut conn = pool.acquire().await?;
    let page = store::inbox::conversation(&mut conn, number, None).await?.ok_or("demande")?;
    let read: Vec<(&str, Option<usize>)> =
        page.messages.iter().map(|m| (m.body.as_str(), m.letter.as_ref().map(String::len))).collect();
    let none = |text| (text, None);
    let expected =
        [none("ancien"), ("plein", Some(left)), none("séparé"), none("cite"), none("ordinaire"), ("récent", Some(100))];
    assert_eq!(read, expected);
    Ok(())
}
