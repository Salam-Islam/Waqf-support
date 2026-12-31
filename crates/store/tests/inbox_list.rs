//! P1-T14 : filtres de la liste de l'inbox par agent, par ancienneté et par langue, au niveau de la requête.
//! Données inventées.

use domain::inbox::{AssigneeFilter, ChannelFilter, CodeFilter, InboxSort, InboxView, LanguageFilter, ReplyFilter};
use domain::{AgentId, Locale, Timestamp};
use sqlx::PgPool;
use store::inbox::{self, ListFilter};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ME: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_796_205_600_000_000;

/// Une demande ouverte, assignée ou non, créée `age` secondes avant `NOW` ; renvoie son numéro.
async fn conv(pool: &PgPool, assignee: Option<&str>, age: i64) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, assignee_id, created_at)
         SELECT c.id, 'email', 'open', now(), $1::uuid, to_timestamp($2::bigint) FROM c RETURNING number",
    )
    .bind(assignee)
    .bind(NOW / 1_000_000 - age)
    .fetch_one(pool)
    .await?)
}

/// Échéances lues à `NOW`, objectifs par défaut.
fn sla() -> TestResult<inbox::SlaClock> {
    Ok(inbox::SlaClock {
        policy: domain::sla::SlaPolicy::default(),
        soon: domain::service_settings::Reminders::default().soon(),
        now: Timestamp::from_unix_micros(NOW)?,
    })
}

async fn numbers(pool: &PgPool, filter: ListFilter) -> TestResult<Vec<i64>> {
    let mut conn = pool.acquire().await?;
    let page = inbox::list(&mut conn, InboxView::Open, AgentId::parse(ME)?, None, filter, sla()?).await?;
    let mut numbers: Vec<i64> = page.rows.iter().map(|row| row.number).collect();
    numbers.sort_unstable();
    Ok(numbers)
}

#[tokio::test]
async fn ac_p1_t14_list_filters_by_agent_and_age() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    for (id, email) in [(ME, "moi@example.org"), (OTHER, "autre@example.org")] {
        sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $2, 'Agent', 'agent')")
            .bind(id)
            .bind(email)
            .execute(&pool)
            .await?;
    }
    let mine = conv(&pool, Some(ME), 10).await?;
    let hers = conv(&pool, Some(OTHER), 3600).await?;
    let nobody = conv(&pool, None, 7200).await?;
    // Nommable dans le filtre : un rôle qui traite les demandes, même désactivé ; jamais un lecteur ni un inconnu.
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role, disabled_at) VALUES
         ('0190a8f0-0000-7000-8000-00000000000c', 'lecteur@example.org', 'Lecteur', 'viewer', NULL),
         ('0190a8f0-0000-7000-8000-00000000000d', 'partie@example.org', 'Partie', 'agent', now())",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let mut names = Vec::new();
    for id in [
        ME,
        "0190a8f0-0000-7000-8000-00000000000c",
        "0190a8f0-0000-7000-8000-00000000000d",
        "0190a8f0-0000-7000-8000-00000000000e",
    ] {
        names.push(store::agents::assignee_name(&mut conn, AgentId::parse(id)?).await?);
    }
    assert_eq!(names, [Some("Agent".to_owned()), None, Some("Partie".to_owned()), None]);
    drop(conn);
    let by = |assignee| ListFilter { assignee: Some(assignee), ..ListFilter::default() };
    assert_eq!(numbers(&pool, ListFilter::default()).await?, [mine, hers, nobody]);
    assert_eq!(numbers(&pool, by(AssigneeFilter::Me)).await?, [mine]);
    assert_eq!(numbers(&pool, by(AssigneeFilter::Unassigned)).await?, [nobody]);
    assert_eq!(numbers(&pool, by(AssigneeFilter::Agent(AgentId::parse(OTHER)?))).await?, [hers]);
    assert_eq!(numbers(&pool, by(AssigneeFilter::Agent(AgentId::parse(ME)?))).await?, [mine]);
    // Créée strictement avant l'instant donné : l'instant exact n'est pas « plus ancien ».
    let before = |age: i64| -> TestResult<ListFilter> {
        let at = Timestamp::from_unix_micros(NOW - age * 1_000_000)?;
        Ok(ListFilter { created_before: Some(at), ..ListFilter::default() })
    };
    assert_eq!(numbers(&pool, before(3600)?).await?, [nobody]);
    assert_eq!(numbers(&pool, before(3599)?).await?, [hers, nobody]);
    assert_eq!(numbers(&pool, before(0)?).await?, [mine, hers, nobody]);
    let both = ListFilter { assignee: Some(AssigneeFilter::Unassigned), ..before(7200)? };
    assert!(numbers(&pool, both).await?.is_empty());
    Ok(())
}

/// Le dernier message public d'une demande : reçu du contact, ou réponse envoyée par l'agent.
async fn message(pool: &PgPool, number: i64, inbound: bool) -> TestResult {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery, created_at)
         SELECT id, CASE WHEN $2 THEN 'inbound' ELSE 'public_reply' END::message_kind,
                CASE WHEN $2 THEN contact_id END, CASE WHEN NOT $2 THEN $3::uuid END, 'Texte',
                CASE WHEN $2 THEN 'none' ELSE 'sent' END::message_delivery,
                now() + (SELECT count(*) FROM messages) * interval '1 second'
         FROM conversations WHERE number = $1",
    )
    .bind(number)
    .bind(inbound)
    .bind(ME)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn ac_p1_t14_list_filters_awaiting_and_sorts_recent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'moi@example.org', 'Agent', 'agent')",
    )
    .bind(ME)
    .execute(&pool)
    .await?;
    let awaited = conv(&pool, None, 10).await?;
    let answered = conv(&pool, None, 20).await?;
    let silent = conv(&pool, None, 30).await?;
    message(&pool, awaited, true).await?;
    message(&pool, answered, true).await?;
    message(&pool, answered, false).await?;
    let reply = ListFilter { reply: Some(ReplyFilter::Awaited), ..ListFilter::default() };
    assert_eq!(numbers(&pool, reply).await?, [awaited]);
    assert_eq!(numbers(&pool, ListFilter::default()).await?, [awaited, answered, silent]);
    // Tri : par défaut la priorité puis la plus ancienne activité ; « récentes » : la dernière activité d'abord, sans
    // regarder la priorité. Cinq demandes, dans l'ordre de leur activité : a, puis b, c, d à la même seconde, puis e ;
    // c est urgente. Les égalités se départagent par identifiant, dans le sens du tri.
    let (a, e) = (awaited, conv(&pool, None, 40).await?);
    let later = conv(&pool, None, 50).await?;
    sqlx::query(
        "UPDATE conversations SET updated_at = to_timestamp(1796000000 + CASE WHEN number = $1 THEN 0 WHEN number = $2 THEN 120 ELSE 60 END),
                priority = 'normal'",
    )
    .bind(a)
    .bind(later)
    .execute(&pool)
    .await?;
    let tied: Vec<i64> =
        sqlx::query_scalar("SELECT number FROM conversations WHERE number NOT IN ($1, $2) ORDER BY id")
            .bind(a)
            .bind(later)
            .fetch_all(&pool)
            .await?;
    assert_eq!(tied.len(), 3, "{e} compris");
    let (b, c, d) = (tied[0], tied[1], tied[2]);
    sqlx::query("UPDATE conversations SET priority = 'urgent' WHERE number = $1").bind(c).execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    let me = AgentId::parse(ME)?;
    let recent = ListFilter { sort: Some(InboxSort::Recent), ..ListFilter::default() };
    // Chaque ordre complet, puis la suite après chacune de ses demandes : ni saut ni doublon, même entre égalités.
    for (filter, full) in [(ListFilter::default(), [c, a, b, d, later]), (recent, [later, d, c, b, a])] {
        let page = inbox::list(&mut conn, InboxView::Open, me, None, filter.clone(), sla()?).await?;
        assert_eq!(page.rows.iter().map(|row| row.number).collect::<Vec<_>>(), full, "{filter:?}");
        for (at, number) in full.iter().enumerate() {
            let after = Some(domain::ConversationNumber::new(u64::try_from(*number)?)?);
            let page = inbox::list(&mut conn, InboxView::Open, me, after, filter.clone(), sla()?).await?;
            let rest = page.rows.iter().map(|row| row.number).collect::<Vec<_>>();
            assert_eq!(Some(rest.as_slice()), full.get(at + 1..), "après {number}, {filter:?}");
        }
    }
    Ok(())
}

/// Langue : une demande dont la langue est ce code exact ; « inconnue » : une demande sans langue, jamais une demande
/// d'une autre langue. Le filtre se cumule avec les autres.
#[tokio::test]
async fn ac_p1_t14_list_filters_by_language() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'moi@example.org', 'Agent', 'agent')",
    )
    .bind(ME)
    .execute(&pool)
    .await?;
    let french = conv(&pool, Some(ME), 10).await?;
    let arabic = conv(&pool, None, 20).await?;
    let arabic_mine = conv(&pool, Some(ME), 30).await?;
    let unknown = conv(&pool, None, 40).await?;
    let russian = conv(&pool, None, 50).await?;
    for (number, code) in [(french, "fr"), (arabic, "ar"), (arabic_mine, "ar"), (russian, "ru")] {
        sqlx::query("UPDATE conversations SET language = $2 WHERE number = $1")
            .bind(number)
            .bind(code)
            .execute(&pool)
            .await?;
    }
    let by = |language| ListFilter { language: Some(language), ..ListFilter::default() };
    let is = |code: &str| -> TestResult<ListFilter> { Ok(by(LanguageFilter::Is(Locale::parse(code)?))) };
    assert_eq!(numbers(&pool, ListFilter::default()).await?, [french, arabic, arabic_mine, unknown, russian]);
    assert_eq!(numbers(&pool, is("fr")?).await?, [french]);
    assert_eq!(numbers(&pool, is("ar")?).await?, [arabic, arabic_mine]);
    assert_eq!(numbers(&pool, is("ru")?).await?, [russian]);
    assert!(numbers(&pool, is("en")?).await?.is_empty());
    assert_eq!(numbers(&pool, by(LanguageFilter::Unknown)).await?, [unknown]);
    let mine_in_arabic = ListFilter { assignee: Some(AssigneeFilter::Me), ..is("ar")? };
    assert_eq!(numbers(&pool, mine_in_arabic).await?, [arabic_mine]);
    let unknown_mine = ListFilter { assignee: Some(AssigneeFilter::Me), ..by(LanguageFilter::Unknown) };
    assert!(numbers(&pool, unknown_mine).await?.is_empty());
    Ok(())
}

/// P1-T22c : « À moi » est ce que j'ai à traiter (ouvertes) ; mes demandes en attente et en pause ont leur onglet. Chaque
/// compteur dit la longueur de sa liste, et rien n'est à un collègue.
#[tokio::test]
async fn ac_p1_t22_my_tabs_list_and_count_the_same() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    for (id, email) in [(ME, "moi@example.org"), (OTHER, "autre@example.org")] {
        sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $2, 'Agent', 'agent')")
            .bind(id)
            .bind(email)
            .execute(&pool)
            .await?;
    }
    let mut mine = Vec::new();
    // Autant de demandes que le rang du statut : trois nombres différents.
    for (status, many) in [("open", 1), ("pending", 2), ("snoozed", 3), ("resolved", 4)] {
        for (who, extra) in [(Some(ME), 0), (Some(OTHER), 1), (None, 0)] {
            for _ in 0..many + extra {
                let number = conv(&pool, who, 60).await?;
                sqlx::query(
                    "UPDATE conversations SET status = $2::conv_status,
                            snoozed_until = CASE WHEN $2 = 'snoozed' THEN now() + interval '1 day' END,
                            status_by_kind = CASE WHEN $2 = 'resolved' THEN 'system' END
                     WHERE number = $1",
                )
                .bind(number)
                .bind(status)
                .execute(&pool)
                .await?;
                if who == Some(ME) {
                    mine.push((status, number));
                }
            }
        }
    }
    let mut conn = pool.acquire().await?;
    let me = AgentId::parse(ME)?;
    let counts = inbox::counts(&mut conn, me, store::inbox::LateCounts::default()).await?;
    for (view, status, count) in [
        (InboxView::Mine, "open", counts.mine),
        (InboxView::MinePending, "pending", counts.mine_pending),
        (InboxView::MineSnoozed, "snoozed", counts.mine_snoozed),
    ] {
        let page = inbox::list(&mut conn, view, me, None, ListFilter::default(), sla()?).await?;
        let mut listed: Vec<i64> = page.rows.iter().map(|row| row.number).collect();
        listed.sort_unstable();
        let expected: Vec<i64> = mine.iter().filter(|(s, _)| *s == status).map(|(_, n)| *n).collect();
        assert_eq!(listed, expected, "{view:?}");
        assert_eq!(count, i64::try_from(expected.len())?, "{view:?}");
    }
    Ok(())
}

/// Filtre par canal (F-INBOX-2, P3-T3), seul puis cumulé avec un autre.
#[tokio::test]
async fn ac_p3_t3_list_filters_by_channel() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'moi@example.org', 'Agent', 'agent')",
    )
    .bind(ME)
    .execute(&pool)
    .await?;
    let email = conv(&pool, None, 10).await?;
    let (form, mine) = (conv(&pool, None, 20).await?, conv(&pool, Some(ME), 30).await?);
    sqlx::query("UPDATE conversations SET channel = 'widget' WHERE number IN ($1, $2)")
        .bind(form)
        .bind(mine)
        .execute(&pool)
        .await?;
    let by = |channel| ListFilter { channel: Some(channel), ..ListFilter::default() };
    assert_eq!(numbers(&pool, ListFilter::default()).await?, [email, form, mine]);
    assert_eq!(numbers(&pool, by(ChannelFilter::Email)).await?, [email]);
    assert_eq!(numbers(&pool, by(ChannelFilter::Widget)).await?, [form, mine]);
    let both = ListFilter { assignee: Some(AssigneeFilter::Me), ..by(ChannelFilter::Widget) };
    assert_eq!(numbers(&pool, both).await?, [mine]);
    Ok(())
}

/// Filtres par produit et par thème (F-INBOX-2, P2-T29b) : un code, ou rien de choisi ; seuls, ensemble et avec un autre.
#[tokio::test]
async fn ac_p2_t29_list_filters_by_product_and_theme() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'moi@example.org', 'Agent', 'agent')",
    )
    .bind(ME)
    .execute(&pool)
    .await?;
    let mut all = Vec::new();
    for (assignee, product, theme) in [
        (None, Some("tv"), Some("son")),
        (Some(ME), Some("tv"), None),
        (None, Some("app"), Some("son")),
        (None, None, None),
    ] {
        let number = conv(&pool, assignee, 10).await?;
        sqlx::query("UPDATE conversations SET product = $2, topic = $3 WHERE number = $1")
            .bind(number)
            .bind(product)
            .bind(theme)
            .execute(&pool)
            .await?;
        all.push(number);
    }
    let code = |name: &str| CodeFilter::parse(name).ok_or("filtre refusé");
    let by = |product: Option<&str>, theme: Option<&str>| -> TestResult<ListFilter> {
        let (product, theme) = (product.map(code).transpose()?, theme.map(code).transpose()?);
        Ok(ListFilter { product, theme, ..ListFilter::default() })
    };
    for (product, theme, kept) in [
        (Some("tv"), None, vec![0, 1]),
        (Some("app"), None, vec![2]),
        (Some("-"), None, vec![3]),
        (Some("autre"), None, vec![]),
        (None, Some("son"), vec![0, 2]),
        (None, Some("-"), vec![1, 3]),
        (None, Some("tv"), vec![]),
        (Some("tv"), Some("son"), vec![0]),
        (Some("tv"), Some("-"), vec![1]),
    ] {
        let kept: Vec<i64> = kept.into_iter().filter_map(|at: usize| all.get(at).copied()).collect();
        assert_eq!(numbers(&pool, by(product, theme)?).await?, kept, "{product:?} {theme:?}");
    }
    let mine = ListFilter { assignee: Some(AssigneeFilter::Unassigned), ..by(Some("tv"), None)? };
    assert_eq!(numbers(&pool, mine).await?, all.get(..1).ok_or("vide")?);
    Ok(())
}

/// P1-T24 : les demandes d'un collègue absent sont marquées, filtrées et
/// comptées ; jamais les miennes, même en absence, ni celles d'un présent. Une demande finie n'est plus à reprendre : pas de marque.
#[tokio::test]
async fn ac_p1_t24_requests_of_an_absent_colleague_marked_filtered_counted() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let away = "0190a8f0-0000-7000-8000-00000000000c";
    for (id, available) in [(ME, false), (OTHER, true), (away, false)] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, available)
             VALUES ($1::uuid, $1 || '@example.org', 'Agent', 'agent', $2)",
        )
        .bind(id)
        .bind(available)
        .execute(&pool)
        .await?;
    }
    let mine = conv(&pool, Some(ME), 1).await?;
    let hers = conv(&pool, Some(OTHER), 2).await?;
    let nobody = conv(&pool, None, 3).await?;
    let kept = [conv(&pool, Some(away), 4).await?, conv(&pool, Some(away), 5).await?];
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let me = AgentId::parse(ME)?;
    let filter = ListFilter { assignee: Some(AssigneeFilter::Away), ..ListFilter::default() };
    let mut found = Vec::new();
    for filter in [ListFilter::default(), filter.clone()] {
        let page = inbox::list(&mut conn, InboxView::Open, me, None, filter, sla()?).await?;
        let mut rows: Vec<_> = page.rows.iter().map(|row| (row.number, row.absent)).collect();
        rows.sort_unstable_by_key(|(number, _)| *number);
        found.push(rows);
    }
    let marked = kept.map(|number| (number, true)).into_iter();
    let present = [mine, hers, nobody].map(|number| (number, false));
    assert_eq!(found, [present.into_iter().chain(marked.clone()).collect::<Vec<_>>(), marked.collect()]);
    assert_eq!(inbox::counts(&mut conn, me, store::inbox::LateCounts::default()).await?.absent, 2);
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    // Résolue : le filtre la retrouve dans sa vue, sans marque, et le compteur ne la compte plus.
    let done = "UPDATE conversations SET status = 'resolved', status_by_kind = 'system' WHERE number = $1";
    sqlx::query(done).bind(kept[0]).execute(&pool).await?;
    let page = inbox::list(&mut conn, InboxView::Resolved, me, None, filter, sla()?).await?;
    assert_eq!(page.rows.iter().map(|r| (r.number, r.absent)).collect::<Vec<_>>(), [(kept[0], false)]);
    assert_eq!(inbox::counts(&mut conn, me, store::inbox::LateCounts::default()).await?.absent, 1);
    let head = async |number: i64| -> TestResult<bool> {
        let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
        let page = inbox::conversation(&mut *pool.acquire().await?, number, None).await?;
        Ok(page.ok_or("demande")?.head.assignee_absent)
    };
    assert_eq!((head(kept[0]).await?, head(kept[1]).await?), (false, true));
    assert_eq!((head(hers).await?, head(nobody).await?), (false, false));
    let there = store::agents::assignable(&mut conn).await?;
    let there: Vec<_> = there.iter().map(|a| (a.id.as_str(), a.available)).collect();
    assert_eq!(there, [(ME, false), (OTHER, true), (away, false)]);
    Ok(())
}
