//! P1-T13f (F-COLLAB-6) : règles de répartition changées en base, au journal. Données inventées.

use domain::authz::{CanChangeSettings, can_change_settings};
use domain::conversation::Priority;
use domain::report::Channel;
use domain::role::Role;
use domain::routing::{Destination, Effect, Filters, RoutingName, Share, Shares};
use domain::{AgentId, CatalogueItemId, Locale, RuleId, TagId, TeamId, limits};
use sqlx::{PgConnection, PgPool};
use store::routing::{Listed, listed, playing};
use store::routing_rules::{self, Move, RuleDraft, RuleError};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn agent(pool: &PgPool, name: &str, role: &str) -> R<AgentId> {
    let insert = "INSERT INTO agents (email, display_name, role)
                  VALUES ($1 || '@example.org', $1, $2::agent_role) RETURNING id::text";
    let id: String = sqlx::query_scalar(insert).bind(name).bind(role).fetch_one(pool).await?;
    Ok(AgentId::parse(&id)?)
}

fn cap(admin: AgentId) -> R<CanChangeSettings> {
    Ok(can_change_settings(&testkit::active_principal(admin, Role::Admin)?)?)
}

fn draft(name: &str, filters: Filters, shares: &[(Destination, u8)]) -> R<RuleDraft> {
    let shares = shares.iter().map(|(to, percent)| Share { to: *to, percent: *percent }).collect();
    Ok(RuleDraft {
        name: RoutingName::parse(name).ok_or("nom refusé")?,
        filters,
        effect: Effect::Give(Shares::new(shares)?),
    })
}

async fn names(conn: &mut PgConnection) -> R<String> {
    Ok(listed(conn).await?.into_iter().map(|r| r.name).collect::<Vec<_>>().join(" "))
}

async fn only(conn: &mut PgConnection, name: &str) -> R<Listed> {
    Ok(listed(conn).await?.into_iter().find(|r| r.name == name).ok_or("règle absente")?)
}

async fn journal(pool: &PgPool) -> R<Vec<(String, serde_json::Value)>> {
    let read = "SELECT action, details FROM audit.audit_log WHERE action LIKE 'settings.rule.%' ORDER BY seq";
    Ok(sqlx::query_as(read).fetch_all(pool).await?)
}

#[tokio::test]
async fn ac_p1_t13f_rule_saved_changed_and_cut() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (a, admin, viewer) =
        (agent(&pool, "a", "agent").await?, agent(&pool, "c", "admin").await?, agent(&pool, "v", "viewer").await?);
    let team: String =
        sqlx::query_scalar("INSERT INTO teams (name) VALUES ('t') RETURNING id::text").fetch_one(&pool).await?;
    let tag: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color) VALUES ('ecran', '{\"fr\":\"x\",\"ar\":\"x\",\"en\":\"x\"}', '#2e7d32')
         RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let (cap, mut conn) = (cap(admin)?, pool.acquire().await?);
    let filters = Filters {
        language: Some(Locale::parse("ar")?),
        channel: Some(Channel::Widget),
        tag: Some(TagId::parse(&tag)?),
        product: None,
    };
    let shares = [(Destination::Agent(a), 50), (Destination::Team(TeamId::parse(&team)?), 30)];
    let first = draft("Arabe", filters, &shares)?;
    routing_rules::create(&mut conn, &cap, &first).await?;
    let rule = only(&mut conn, "Arabe").await?;
    let expected = Listed {
        id: rule.id,
        name: "Arabe".into(),
        version: 1,
        enabled: true,
        filters,
        filter_gone: false,
        effect: Some(first.effect.clone()),
    };
    assert_eq!(rule, expected);
    assert_eq!(playing(std::slice::from_ref(&rule)), [rule.rule().ok_or("règle lisible")?]);

    let away = draft("Arabe", Filters::default(), &[(Destination::Agent(viewer), 10)])?;
    for refused in [
        routing_rules::create(&mut conn, &cap, &away).await,
        routing_rules::update(&mut conn, &cap, (rule.id, 1), &away).await,
    ] {
        assert!(matches!(refused, Err(RuleError::Unavailable)), "{refused:?}");
    }
    sqlx::query("UPDATE tags SET archived_at = now()").execute(&pool).await?;
    let archived = routing_rules::update(&mut conn, &cap, (rule.id, 1), &first).await;
    assert!(matches!(archived, Err(RuleError::Unavailable)), "{archived:?}");
    for stale in [
        routing_rules::update(&mut conn, &cap, (rule.id, 2), &first).await,
        routing_rules::set_enabled(&mut conn, &cap, (rule.id, 2), false).await,
        routing_rules::shift(&mut conn, &cap, (rule.id, 2), Move::Up).await,
        routing_rules::set_enabled(&mut conn, &cap, (RuleId::parse(&team)?, 1), false).await,
    ] {
        assert!(matches!(stale, Err(RuleError::Stale)), "{stale:?}");
    }
    assert_eq!(listed(&mut conn).await?, [Listed { filter_gone: true, ..rule.clone() }], "rien d'écrit");

    let second = draft("Tout", Filters::default(), &[(Destination::Agent(a), 100)])?;
    routing_rules::update(&mut conn, &cap, (rule.id, 1), &second).await?;
    routing_rules::set_enabled(&mut conn, &cap, (rule.id, 2), true).await?;
    assert_eq!(only(&mut conn, "Tout").await?.version, 2, "déjà allumée");
    routing_rules::set_enabled(&mut conn, &cap, (rule.id, 2), false).await?;
    let cut = only(&mut conn, "Tout").await?;
    assert_eq!(
        (cut.enabled, cut.version, cut.filters, cut.effect.clone()),
        (false, 3, Filters::default(), Some(second.effect))
    );
    assert_eq!(playing(&[cut]), [], "coupée");
    routing_rules::set_enabled(&mut conn, &cap, (rule.id, 3), true).await?;
    let expected = [
        (
            "settings.rule.created",
            serde_json::json!({"language": "ar", "channel": "widget", "tag": tag, "to_a": a.to_string(), "to_b": team, "percent": 80}),
        ),
        ("settings.rule.updated", serde_json::json!({"to_a": a.to_string(), "percent": 100})),
        ("settings.rule.disabled", serde_json::json!({})),
        ("settings.rule.enabled", serde_json::json!({})),
    ];
    assert_eq!(journal(&pool).await?, expected.map(|(action, details)| (action.to_owned(), details)));
    Ok(())
}

/// P2-T23 : une règle fixe une priorité, avec ou sans destination, et filtre par produit ; le journal le dit. Un produit retiré
/// se refuse à l'enregistrement et met la règle à revoir ; ni priorité ni destination : la règle ne joue pas.
#[tokio::test]
async fn ac_p2_t23_priority_and_product_saved() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = agent(&pool, "c", "admin").await?;
    let items: Vec<String> = sqlx::query_scalar(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired)
         VALUES ('product', 'ecran', 'x', 'x', 'x', 1, false), ('product', 'vieux', 'x', 'x', 'x', 2, true),
                ('theme', 'panne', 'x', 'x', 'x', 1, false) RETURNING id::text",
    )
    .fetch_all(&pool)
    .await?;
    let [screen, old, theme] = items.as_slice() else { return Err("trois entrées".into()) };
    let (cap, mut conn) = (cap(admin)?, pool.acquire().await?);
    let about =
        |id: &str| -> R<Filters> { Ok(Filters { product: Some(CatalogueItemId::parse(id)?), ..Filters::default() }) };
    let shares = Shares::new(vec![Share { to: Destination::Agent(admin), percent: 40 }])?;
    let rule = |filters, effect| -> R<RuleDraft> {
        Ok(RuleDraft { name: RoutingName::parse("Écran").ok_or("nom refusé")?, filters, effect })
    };
    for refused in [old, theme] {
        let refused =
            routing_rules::create(&mut conn, &cap, &rule(about(refused)?, Effect::Rank(Priority::High))?).await;
        assert!(matches!(refused, Err(RuleError::Unavailable)), "{refused:?}");
    }
    routing_rules::create(&mut conn, &cap, &rule(about(screen)?, Effect::Rank(Priority::High))?).await?;
    let saved = only(&mut conn, "Écran").await?;
    assert_eq!((saved.filters, saved.effect.clone()), (about(screen)?, Some(Effect::Rank(Priority::High))));
    let both = rule(Filters::default(), Effect::Both(shares, Priority::Urgent))?;
    routing_rules::update(&mut conn, &cap, (saved.id, 1), &both).await?;
    let saved = only(&mut conn, "Écran").await?;
    assert_eq!(
        (saved.filters, saved.filter_gone, saved.effect.as_ref()),
        (Filters::default(), false, Some(&both.effect))
    );
    let expected = [
        ("settings.rule.created", serde_json::json!({"product": screen, "priority": "high"})),
        ("settings.rule.updated", serde_json::json!({"to_a": admin.to_string(), "percent": 40, "priority": "urgent"})),
    ];
    assert_eq!(journal(&pool).await?, expected.map(|(action, details)| (action.to_owned(), details)));

    for (item, gone) in [(screen, false), (old, true)] {
        sqlx::query("UPDATE routing_rules SET product_id = $1::uuid").bind(item).execute(&pool).await?;
        assert_eq!(only(&mut conn, "Écran").await?.filter_gone, gone, "{item}");
    }
    // Plus de 100 % en tout : la règle entière est à revoir, sa priorité comprise.
    sqlx::query("INSERT INTO routing_shares (rule_id, agent_id, percent) SELECT id, $1::uuid, 70 FROM routing_rules")
        .bind(agent(&pool, "d", "agent").await?.to_string())
        .execute(&pool)
        .await?;
    assert_eq!(only(&mut conn, "Écran").await?.effect, None);
    sqlx::query("DELETE FROM routing_shares").execute(&pool).await?;
    assert_eq!(only(&mut conn, "Écran").await?.effect, Some(Effect::Rank(Priority::Urgent)));
    sqlx::query("UPDATE routing_rules SET priority = NULL").execute(&pool).await?;
    let nothing = only(&mut conn, "Écran").await?;
    assert_eq!((nothing.effect.clone(), playing(&[nothing])), (None, vec![]));
    Ok(())
}

/// La règle la plus chargée (quatre filtres, dix destinations, une priorité) tient dans une entrée du journal.
#[tokio::test]
async fn ac_p2_t23_fullest_rule_fits_the_journal() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = agent(&pool, "c", "admin").await?;
    let tag: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color) VALUES ('ecran', '{\"fr\":\"x\",\"ar\":\"x\",\"en\":\"x\"}', '#2e7d32')
         RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let product: String = sqlx::query_scalar(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position)
         VALUES ('product', 'ecran', 'x', 'x', 'x', 1) RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let mut shares = Vec::new();
    for n in 0..limits::ROUTING_SHARES_MAX {
        shares.push(Share { to: Destination::Agent(agent(&pool, &format!("a{n}"), "agent").await?), percent: 10 });
    }
    let filters = Filters {
        language: Some(Locale::parse("ar")?),
        channel: Some(Channel::Widget),
        tag: Some(TagId::parse(&tag)?),
        product: Some(CatalogueItemId::parse(&product)?),
    };
    let effect = Effect::Both(Shares::new(shares)?, Priority::Low);
    let full = RuleDraft { name: RoutingName::parse("Tout").ok_or("nom refusé")?, filters, effect };
    routing_rules::create(&mut *pool.acquire().await?, &cap(admin)?, &full).await?;
    let written = journal(&pool).await?.pop().ok_or("journal vide")?.1;
    assert_eq!(written.as_object().map(serde_json::Map::len), Some(limits::AUDIT_DETAILS_MAX_ENTRIES));
    Ok(())
}

/// L'ordre change d'un rang à la fois ; au bout, rien n'est écrit. Au plus `ROUTING_RULES_MAX` règles, coupées comprises.
#[tokio::test]
async fn ac_p1_t13f_rules_shifted_one_by_one_and_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = agent(&pool, "c", "admin").await?;
    let (cap, mut conn) = (cap(admin)?, pool.acquire().await?);
    let to = [(Destination::Agent(admin), 100)];
    for name in ["a", "b", "c"] {
        routing_rules::create(&mut conn, &cap, &draft(name, Filters::default(), &to)?).await?;
    }
    for (name, way, order) in [
        ("b", Move::Up, "b a c"),
        ("b", Move::Up, "b a c"),
        ("b", Move::Down, "a b c"),
        ("b", Move::Down, "a c b"),
        ("b", Move::Down, "a c b"),
    ] {
        let rule = only(&mut conn, name).await?;
        routing_rules::shift(&mut conn, &cap, (rule.id, rule.version), way).await?;
        assert_eq!(names(&mut conn).await?, order, "{way:?}");
    }
    let moved: Vec<_> =
        journal(&pool).await?.into_iter().filter(|(action, _)| action == "settings.rule.moved").collect();
    let ways: Vec<_> = moved.iter().map(|(_, details)| details["to"].as_str().unwrap_or_default()).collect();
    assert_eq!(ways, ["up", "down", "down"]);

    let left = limits::ROUTING_RULES_MAX - 4;
    sqlx::query("INSERT INTO routing_rules (name, position, enabled) SELECT 'r' || n, 9 + n, false FROM generate_series(1, $1) n")
        .bind(i32::try_from(left)?)
        .execute(&pool)
        .await?;
    routing_rules::create(&mut conn, &cap, &draft("fin", Filters::default(), &to)?).await?;
    assert_eq!(listed(&mut conn).await?.last().map(|r| r.name.as_str()), Some("fin"), "lue après les autres");
    let full = routing_rules::create(&mut conn, &cap, &draft("trop", Filters::default(), &to)?).await;
    assert!(matches!(full, Err(RuleError::Full)), "{full:?}");
    Ok(())
}
