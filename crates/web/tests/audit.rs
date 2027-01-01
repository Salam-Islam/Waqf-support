//! P2-T24 : page `/admin/audit` (droit D18), lue au rôle `app_ro`. Données inventées, domaines example.*.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, Response, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue, IpHash};
use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::audit::{self, AuditExportKey};
use store::sessions::{self, ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_790_000_000_000_000;

async fn app(pool: &PgPool, reader: bool) -> R<Router> {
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
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    if !reader {
        return Ok(web::router(settings, pool.clone(), clock)?);
    }
    let options = pool.connect_options().as_ref().clone().options([("role", "app_ro")]);
    let ro = PgPoolOptions::new().max_connections(2).connect_with(options).await?;
    Ok(web::router_with_reports(settings, pool.clone(), clock, ro)?)
}

/// Compte `name` de rôle `role` : identifiant et cookie de session.
async fn signed_in(pool: &PgPool, name: &str, role: &str) -> R<(String, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role)
         VALUES (gen_random_uuid()::text || '@example.org', $1, $2::agent_role) RETURNING id::text",
    )
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok((id, format!("__Host-sid={}", token.as_str())))
}

async fn open(app: &Router, path: &str, cookie: &str, lang: &str) -> R<(StatusCode, String)> {
    let req =
        Request::get(path).header(header::COOKIE, cookie).header(header::ACCEPT_LANGUAGE, lang).body(Body::empty())?;
    let (parts, body) = app.clone().oneshot(req).await?.into_parts();
    Ok((parts.status, String::from_utf8(to_bytes(body, 1 << 22).await?.to_vec())?))
}

async fn write(pool: &PgPool, actor: AuditActor, action: &'static str, details: AuditDetails) -> R {
    let target = AuditTarget::new("agent", actor.id().unwrap_or(uuid::Uuid::from_u128(7)))?;
    let entry = AuditEntry {
        actor,
        action: AuditCode::from_static(action)?,
        target: Some(target),
        ip_hash: Some(IpHash::from_bytes([0xAB; 32])),
        details,
    };
    let mut tx = pool.begin().await?;
    audit::append(&mut tx, &entry).await?;
    Ok(tx.commit().await?)
}

fn detail(key: &'static str, value: AuditValue) -> R<AuditDetails> {
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static(key)?, value)?;
    Ok(details)
}

/// Les codes d'action des lignes du tableau, dans l'ordre de la page.
fn shown(page: &str) -> Vec<&str> {
    page.split("data-action=\"").skip(1).filter_map(|part| part.split_once('"').map(|p| p.0)).collect()
}

#[tokio::test]
async fn ac_p2_t24_only_d18_reads_the_journal() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    for (role, expected) in [
        ("viewer", StatusCode::NOT_FOUND),
        ("agent", StatusCode::NOT_FOUND),
        ("admin", StatusCode::OK),
        ("owner", StatusCode::OK),
    ] {
        let (_, cookie) = signed_in(&pool, role, role).await?;
        assert_eq!(open(&app, "/admin/audit", &cookie, "fr").await?.0, expected, "{role}");
        let (status, home) = open(&app, "/admin", &cookie, "fr").await?;
        assert_eq!((status, home.contains("href=\"/admin/audit\"")), (expected, expected == StatusCode::OK), "{role}");
    }
    let out = open(&app, "/admin/audit", "", "fr").await?.0;
    assert_eq!(out, StatusCode::SEE_OTHER);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t24_entries_are_readable_and_carry_no_address() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (id, cookie) = signed_in(&pool, "Amina <b>", "admin").await?;
    let me = AuditActor::Agent(AgentId::parse(&id)?);
    write(&pool, me, "tag.created", detail("size", AuditValue::Int(42))?).await?;
    write(&pool, AuditActor::System, "bot.version.first", detail("digest", AuditValue::Digest([0xCD; 32]))?).await?;
    write(&pool, AuditActor::Bot, "zzz.unknown", AuditDetails::new()).await?;
    let (status, page) = open(&app, "/admin/audit", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown(&page), ["zzz.unknown", "bot.version.first", "tag.created"], "les plus récentes d'abord");
    assert!(page.contains("<bdi dir=\"ltr\">zzz.unknown</bdi>"), "code inconnu montré brut");
    assert!(page.contains("Étiquette créée"));
    // Au téléphone, chaque case dit son nom.
    for name in ["Date", "Qui", "Action", "Sur quoi", "Détails"] {
        assert_eq!(page.matches(&format!("<td role=\"cell\" data-nom='{name}'>")).count(), 3, "{name} : {page}");
    }
    assert!(page.contains("Amina &#60;b&#62;"), "nom affiché, échappé");
    assert!(page.contains("size") && page.contains("42"));
    assert!(page.contains("datetime=\"20"), "heure relisible par le navigateur");
    assert!(page.contains("cdcdcdcd…") && !page.contains(&"cd".repeat(32)), "empreinte raccourcie");
    assert!(!page.contains(&"ab".repeat(4)), "l'empreinte d'IP ne sort jamais");
    let arabic = open(&app, "/admin/audit", &cookie, "ar").await?.1;
    assert!(arabic.contains("إنشاء وسم") && arabic.contains("dir=\"rtl\""));
    let english = open(&app, "/admin/audit", &cookie, "en").await?.1;
    assert!(english.contains("Tag created"));
    Ok(())
}

/// L'accord d'une deuxième personne (P5-T17, profils) se lit en mots dans les trois langues, jamais « risky_agents ».
#[tokio::test]
async fn ac_p2_t23_rule_priority_reads_in_words() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, cookie) = signed_in(&pool, "Aïcha", "owner").await?;
    let by = || Ok::<_, Box<dyn std::error::Error>>(AuditActor::Agent(AgentId::parse(&id)?));
    let mut details = detail("product", AuditValue::Int(1))?;
    details.insert(AuditCode::from_static("priority")?, AuditValue::Code(AuditCode::from_static("low")?))?;
    write(&pool, by()?, "settings.rule.created", details).await?;
    for level in ["normal", "high", "urgent"] {
        let level = AuditValue::Code(AuditCode::from_static(level)?);
        write(&pool, by()?, "settings.rule.updated", detail("priority", level)?).await?;
    }
    let app = app(&pool, true).await?;
    for (lang, words) in [
        ("fr", ["priorité", "produit", "basse", "normale", "haute", "urgente"]),
        ("en", ["priority", "product", "low", "normal", "high", "urgent"]),
        ("ar", ["الأولوية", "المنتج", "منخفضة", "عادية", "عالية", "عاجلة"]),
    ] {
        let page = open(&app, "/admin/audit", &cookie, lang).await?.1;
        let [priority, product, levels @ ..] = words;
        assert!(page.contains(&format!("<bdi>{product}</bdi> : ")), "{product} : {page}");
        for level in levels {
            assert!(page.contains(&format!("<bdi>{priority}</bdi> : <bdi>{level}</bdi>")), "{level} : {page}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t22_second_person_rule_reads_in_words() -> R {
    use domain::bot_rules::SecondPersonPolicy::{Always, Never, Risky, RiskyAgents};
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, cookie) = signed_in(&pool, "Amina", "owner").await?;
    for policy in [Always, Risky, RiskyAgents, Never] {
        let value = AuditValue::Code(AuditCode::from_static(policy.as_str())?);
        write(&pool, AuditActor::System, "settings.changed", detail("to", value)?).await?;
    }
    for (lang, never) in [("fr", "<bdi>jamais</bdi>"), ("ar", "<bdi>أبدًا</bdi>"), ("en", "<bdi>never</bdi>")] {
        let page = open(&app, "/admin/audit", &cookie, lang).await?.1;
        assert!(page.contains(never), "{lang} : {page}");
        for policy in [Always, Risky, RiskyAgents, Never] {
            assert!(!page.contains(&format!("<bdi dir=\"ltr\">{}</bdi>", policy.as_str())), "{lang} : {policy:?}");
        }
    }
    Ok(())
}

/// Un réglage modifié se lit dans l'ordre : lequel, avant, après, puis le reste (P1-T22o).
#[tokio::test]
async fn ac_p1_t22_setting_change_reads_before_then_after() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, cookie) = signed_in(&pool, "Amina", "owner").await?;
    let mut details = detail("setting", AuditValue::Code(AuditCode::from_static("languages")?))?;
    details.insert(AuditCode::from_static("from")?, AuditValue::Int(12))?;
    details.insert(AuditCode::from_static("to")?, AuditValue::Int(8))?;
    details.insert(AuditCode::from_static("count")?, AuditValue::Int(3))?;
    write(&pool, AuditActor::System, "settings.changed", details).await?;
    let page = open(&app, "/admin/audit", &cookie, "fr").await?.1;
    // La page seule : la navigation et « Demander » ont leurs propres mots.
    let page = page.split_once("<main").ok_or("main")?.1;
    let at = |word: &str| page.find(word).ok_or_else(|| format!("{word} : {page}"));
    let places = [at("réglage")?, at("avant")?, at("après")?, at("nombre")?];
    assert!(places.is_sorted(), "{places:?}");
    Ok(())
}

/// Un réglage enregistré sans changer de valeur ne se lit pas « avant 0, après 0 » : la valeur est dite une fois.
#[tokio::test]
async fn ac_p1_t22_unchanged_setting_is_said_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, cookie) = signed_in(&pool, "Amina", "owner").await?;
    let mut details = detail("setting", AuditValue::Code(AuditCode::from_static("bot_lockout_hours")?))?;
    for key in ["from", "to"] {
        details.insert(AuditCode::from_static(key)?, AuditValue::Int(0))?;
    }
    write(&pool, AuditActor::System, "settings.changed", details).await?;
    for (lang, once) in [
        ("fr", "<bdi>valeur inchangée</bdi> : <bdi>0</bdi>"),
        ("en", "<bdi>value unchanged</bdi> : <bdi>0</bdi>"),
        ("ar", "<bdi>القيمة دون تغيير</bdi>"),
    ] {
        let page = open(&app, "/admin/audit", &cookie, lang).await?.1;
        assert!(page.contains(once), "{lang} : {page}");
        assert!(!page.contains("<bdi>avant</bdi>") && !page.contains("<bdi>après</bdi>"), "{lang} : {page}");
    }
    // Service gardé, clé remplacée : rien ne se dit « inchangé ».
    let mut details = detail("setting", AuditValue::Code(AuditCode::from_static("ai_service")?))?;
    for (key, value) in [("from", "set"), ("to", "set"), ("api_key", "changed")] {
        details.insert(AuditCode::from_static(key)?, AuditValue::Code(AuditCode::from_static(value)?))?;
    }
    write(&pool, AuditActor::System, "settings.changed", details).await?;
    let page = open(&app, "/admin/audit", &cookie, "fr").await?.1;
    assert!(page.contains("<bdi>état</bdi> : <bdi>enregistré</bdi>"), "{page}");
    assert_eq!(page.matches("inchangée").count(), 1, "{page}");
    Ok(())
}

/// Un droit donné, retiré ou en attente, et tout réglage ou toute cible que le code écrit, se lisent en mots.
#[tokio::test]
async fn ac_p1_t22_every_setting_and_target_has_a_word() -> R {
    let store = Path::new(env!("CARGO_MANIFEST_DIR")).join("../store/src");
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let domain = Path::new(env!("CARGO_MANIFEST_DIR")).join("../domain/src");
    let (mut settings, mut targets) = (BTreeSet::new(), BTreeSet::new());
    let words = |line: &str| line.split('"').skip(1).step_by(2).map(str::to_owned).collect::<Vec<_>>();
    for dir in [store.clone(), store.join("service_settings"), web, domain] {
        for file in std::fs::read_dir(dir)? {
            let path = file?.path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            for line in std::fs::read_to_string(&path)?.lines() {
                if let Some((_, rest)) = line.split_once("AuditTarget::new(\"") {
                    targets.extend(rest.split('"').next().map(str::to_owned));
                } else if let Some((_, rest)) = line.split_once("Field::new(\"") {
                    settings.extend(rest.split('"').next().map(str::to_owned));
                } else if line.contains("(\"setting\"") {
                    settings.extend(
                        words(line).into_iter().nth(1).filter(|w| !["cancelled", "from"].contains(&w.as_str())),
                    );
                }
            }
        }
    }
    settings.extend(["signature_fr", "signature_ar", "signature_en", "given", "removed", "waits"].map(str::to_owned));
    assert!(
        settings.len() > 30 && settings.contains("logo") && targets.contains("mailbox"),
        "{settings:?} {targets:?}"
    );
    for lang in ["fr", "ar", "en"] {
        let source = std::fs::read_to_string(format!("{}/locales/{lang}.ftl", env!("CARGO_MANIFEST_DIR")))?;
        let missing = |prefix: &str, names: &BTreeSet<String>| {
            let known = |name: &&String| !source.contains(&format!("\n{prefix}-{name} = "));
            names.iter().filter(known).cloned().collect::<Vec<_>>()
        };
        assert_eq!((missing("audit-v", &settings), missing("audit-t", &targets)), (vec![], vec![]), "{lang}");
    }
    Ok(())
}

/// Les détails et la cible se lisent en mots : rôle, comptes nommés, dates, oui et non ; l'inconnu reste tel quel.
#[tokio::test]
async fn ac_p2_t24_details_and_target_read_in_words() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (id, cookie) = signed_in(&pool, "Amina", "owner").await?;
    let team = uuid::Uuid::from_u128(0x1234_5678_0000_4000_8000_0000_0000_0001);
    let mut details = AuditDetails::new();
    let code = |text| AuditCode::from_static(text);
    for (key, value) in [
        ("role", AuditValue::Code(code("viewer")?)),
        ("approver", AuditValue::Id(uuid::Uuid::try_parse(&id)?)),
        ("owner", AuditValue::Id(uuid::Uuid::from_u128(0xfeed_beef_0000_4000_8000_0000_0000_0002))),
        ("kb_edit", AuditValue::Int(NOW)),
        ("end", AuditValue::Int(NOW / 1_000_000)),
        ("official", AuditValue::Bool(true)),
        ("cancelled", AuditValue::Bool(false)),
        ("language", AuditValue::Lang(domain::Locale::parse("ar")?)),
        ("to_b", AuditValue::Code(code("face")?)),
        ("renamed", AuditValue::Int(0)),
        ("kept", AuditValue::Int(3)),
        // 32 caractères hexadécimaux : un code, pas un identifiant (36) ni une empreinte (64).
        ("reason", AuditValue::Code(code("a123456789abcdef0123456789abcdef")?)),
        ("content", AuditValue::Digest([0xAB; 32])),
        ("mystery", AuditValue::Int(5)),
    ] {
        details.insert(code(key)?, value)?;
    }
    let entry = AuditEntry {
        actor: AuditActor::System,
        action: code("team.group.updated")?,
        target: Some(AuditTarget::new("team", team)?),
        ip_hash: None,
        details,
    };
    let mut tx = pool.begin().await?;
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    // Le même nom `kept` compte des langues quand l'original d'une réponse change.
    write(&pool, AuditActor::System, "response.origin_changed", detail("kept", AuditValue::Int(2))?).await?;
    let page = open(&app, "/admin/audit", &cookie, "fr").await?.1;
    for shown in [
        "<bdi>Équipe (réf. 00000001)</bdi>",
        "<bdi>rôle</bdi> : <bdi>observateur</bdi>",
        "<bdi>accord donné par</bdi> : <bdi>Amina</bdi>",
        "<bdi>responsable</bdi> : <bdi>réf. 00000002</bdi>",
        "<bdi>droit « modifier le centre d&#39;aide »</bdi> : <bdi>21 septembre 2026</bdi>",
        "<bdi>dernier jour compté</bdi> : <bdi>21 septembre 2026</bdi>",
        "<bdi>officielle</bdi> : <bdi>oui</bdi>",
        "<bdi>annulé</bdi> : <bdi>non</bdi>",
        "<bdi>langue</bdi> : <bdi>Arabe</bdi>",
        "<bdi>destinataire</bdi> : <bdi dir=\"ltr\">face</bdi>",
        "<bdi>renommée</bdi> : <bdi>non</bdi>",
        "<bdi>fiches laissées intactes</bdi> : <bdi>3</bdi>",
        "<bdi>langues restées à jour</bdi> : <bdi>2</bdi>",
        "<bdi>raison</bdi> : <bdi dir=\"ltr\">a123456789abcdef0123456789abcdef</bdi>",
        "<bdi dir=\"ltr\">abababab…</bdi>",
        "<bdi dir=\"ltr\">mystery</bdi> : <bdi>5</bdi>",
    ] {
        assert!(page.contains(shown), "{shown} absent : {page}");
    }
    assert!(!page.contains("team:") && !page.contains(&team.to_string()), "{page}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t24_filters_by_actor_and_family() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (id, cookie) = signed_in(&pool, "Amina", "owner").await?;
    let (other, _) = signed_in(&pool, "Badr", "agent").await?;
    let (me, other_actor) = (AuditActor::Agent(AgentId::parse(&id)?), AuditActor::Agent(AgentId::parse(&other)?));
    write(&pool, me, "tag.created", AuditDetails::new()).await?;
    write(&pool, other_actor, "reply.held", AuditDetails::new()).await?;
    write(&pool, other_actor, "article.created", AuditDetails::new()).await?;
    write(&pool, me, "kb_collection.created", AuditDetails::new()).await?;
    let codes = async |query: String| -> R<Vec<String>> {
        let (status, page) = open(&app, &format!("/admin/audit{query}"), &cookie, "fr").await?;
        assert_eq!(status, StatusCode::OK, "{query}");
        Ok(shown(&page).into_iter().map(str::to_owned).collect())
    };
    assert_eq!(codes("?family=help".into()).await?, ["kb_collection.created", "article.created"]);
    assert_eq!(codes("?family=requests".into()).await?, ["reply.held"]);
    assert_eq!(codes(format!("?actor={other}")).await?, ["article.created", "reply.held"]);
    assert_eq!(codes(format!("?actor={id}&family=tags")).await?, ["tag.created"]);
    assert_eq!(codes("?actor=&family=".into()).await?.len(), 4, "filtres vides : tout");
    let (_, page) = open(&app, &format!("/admin/audit?actor={id}&family=tags"), &cookie, "fr").await?;
    let kept: Vec<&str> =
        page.split("<option").filter(|o| o.split('>').next().is_some_and(|t| t.contains("selected"))).collect();
    assert_eq!(kept.len(), 2, "un compte, une famille : {kept:?}");
    assert!(kept.iter().any(|o| o.contains(&id)) && kept.iter().any(|o| o.contains("\"tags\"")), "{kept:?}");
    for bad in ["?family=nope", "?actor=1", "?before=x", "?before=0", "?before=-3"] {
        let status = open(&app, &format!("/admin/audit{bad}"), &cookie, "fr").await?.0;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t24_pages_are_bounded_and_follow_the_cursor() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, cookie) = signed_in(&pool, "Amina", "owner").await?;
    let size = usize::from(limits::AUDIT_PAGE_MAX);
    for _ in 0..size {
        write(&pool, AuditActor::System, "tag.created", AuditDetails::new()).await?;
    }
    let page = open(&app, "/admin/audit?family=tags", &cookie, "fr").await?.1;
    assert_eq!(shown(&page).len(), size);
    assert!(!page.contains("before="), "pile une page : pas de suite");
    write(&pool, AuditActor::System, "tag.updated", AuditDetails::new()).await?;
    let page = open(&app, "/admin/audit?family=tags", &cookie, "fr").await?.1;
    assert_eq!(shown(&page).len(), size);
    assert_eq!(shown(&page).first(), Some(&"tag.updated"));
    let (_, next) = page.split_once("href=\"/admin/audit?family=tags&#38;before=").ok_or("suite absente")?;
    let (before, _) = next.split_once('"').ok_or("lien")?;
    let last = open(&app, &format!("/admin/audit?family=tags&before={before}"), &cookie, "fr").await?.1;
    assert_eq!(shown(&last), ["tag.created"]);
    assert!(!last.contains("before="));
    assert!(last.contains("href=\"/admin/audit?family=tags\""), "retour aux plus récentes");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t24_without_the_read_role_the_page_says_so() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, false).await?;
    let (id, cookie) = signed_in(&pool, "Amina", "owner").await?;
    write(&pool, AuditActor::Agent(AgentId::parse(&id)?), "tag.created", AuditDetails::new()).await?;
    let (status, page) = open(&app, "/admin/audit", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(shown(&page).is_empty());
    assert!(page.contains("secret de lecture"));
    Ok(())
}

/// Littéraux en forme de code (`a.b`) qui ne sont pas des actions du journal.
const NOT_ACTIONS: [&str; 9] = [
    "agent.prenom",
    "contact.prenom",
    "conversation.numero", // variables de réponse type
    "agent.recovery_code",
    "agent.recovery_codes",
    "agent.sessions_revoked", // clés d'alerte de l'outbox
    "header.from",            // en-tête d'email
    "youtu.be",               // site de vidéos
    "api.eu.mistral.ai",      // service d'IA connu
];
/// Fins de noms de fichiers et de domaines.
const NOT_CODES: [&str; 9] = ["html", "toml", "json", "jsonl", "css", "rs", "list", "org", "com"];

fn is_code(text: &str) -> bool {
    let segment = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_lowercase())
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    text.contains('.')
        && text.split('.').all(segment)
        && !text.rsplit('.').next().is_some_and(|e| NOT_CODES.contains(&e))
}

fn literals(dir: &Path, found: &mut BTreeSet<String>) -> R {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            literals(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            let source = std::fs::read_to_string(&path)?;
            found.extend(
                source.lines().flat_map(|l| l.split('"').skip(1).step_by(2)).filter(|t| is_code(t)).map(str::to_owned),
            );
        }
    }
    Ok(())
}

/// Tout littéral en forme de code dans les sources est une action (ou une exception nommée) : chacune a sa phrase dans les
/// trois langues et une famille du filtre ; aucune phrase ne reste sans code.
#[tokio::test]
async fn ac_p2_t24_every_action_written_by_the_code_has_a_sentence() -> R {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut codes = BTreeSet::new();
    for name in ["app", "authn", "domain", "jobs", "store", "web"] {
        literals(&crates.join(name).join("src"), &mut codes)?;
    }
    codes.retain(|c| !NOT_ACTIONS.contains(&c.as_str()));
    assert!(codes.len() > 60, "extraction cassée : {}", codes.len());

    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, cookie) = signed_in(&pool, "Amina", "owner").await?;
    let families =
        ["account", "team", "requests", "contacts", "settings", "reports", "tags", "responses", "help", "bot"];
    for code in &codes {
        let code: &'static str = Box::leak(code.clone().into_boxed_str());
        write(&pool, AuditActor::System, code, AuditDetails::new()).await?;
    }
    let mut grouped = BTreeSet::new();
    for family in families {
        let mut path = format!("/admin/audit?family={family}");
        loop {
            let page = open(&app, &path, &cookie, "fr").await?.1;
            grouped.extend(shown(&page).into_iter().map(str::to_owned));
            let Some((_, next)) = page.split_once("&#38;before=") else { break };
            let before = next.split_once('"').ok_or("lien")?.0;
            path = format!("/admin/audit?family={family}&before={before}");
        }
    }
    assert_eq!(grouped, codes, "chaque code a sa famille");
    for lang in ["fr", "ar", "en"] {
        let source = std::fs::read_to_string(crates.join(format!("web/locales/{lang}.ftl")))?;
        let phrases: BTreeSet<&str> = source
            .lines()
            .filter_map(|l| l.split_once(" = ").map(|p| p.0))
            .filter(|id| id.starts_with("audit-a-"))
            .collect();
        let wanted: BTreeSet<String> = codes.iter().map(|c| format!("audit-a-{}", c.replace('.', "-"))).collect();
        assert_eq!(phrases, wanted.iter().map(String::as_str).collect(), "{lang}");
    }
    Ok(())
}

const EXPORT: &str = "/admin/audit/export";
const REAUTH: [u8; 32] = [7; 32];

/// État laissé par une ré-authentification réussie à NOW de la session de `agent`, pour `purpose`.
async fn confirmed(pool: &PgPool, agent: &str, purpose: ReauthPurpose) -> R {
    sqlx::query(
        "UPDATE sessions SET reauth_at = to_timestamp($1::bigint / 1000000), reauth_token_hash = $2
         WHERE agent_id = $3::uuid",
    )
    .bind(NOW)
    .bind(ReauthTokenHash::of(&REAUTH, purpose).as_bytes().as_slice())
    .bind(agent)
    .execute(pool)
    .await?;
    Ok(())
}

/// Demande un export, avec le jeton CSRF et celui de la clé.
async fn take(app: &Router, cookie: &str, body: &str) -> R<Response<Body>> {
    take_with(app, cookie, body, &BASE64URL_NOPAD.encode(&REAUTH)).await
}

async fn take_with(app: &Router, cookie: &str, body: &str, token: &str) -> R<Response<Body>> {
    let req = Request::get("/login").header(header::COOKIE, cookie).body(Body::empty())?;
    let res = app.clone().oneshot(req).await?;
    let set = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let set = set.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let req = Request::post(EXPORT)
        .header(header::COOKIE, format!("{set}; {cookie}"))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .header("X-Waqf-Reauth", token)
        .body(Body::from(body.to_owned()))?;
    Ok(app.clone().oneshot(req).await?)
}

async fn exports_written(pool: &PgPool) -> R<i64> {
    let sql = "SELECT count(*) FROM audit.audit_log WHERE action = 'audit.exported'";
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// D21 : ni page, ni lien, ni fichier sans le droit, même pour un administrateur qui lit le journal.
#[tokio::test]
async fn ac_p2_t24_only_the_owner_exports_the_journal() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    for role in ["viewer", "agent", "admin"] {
        let (id, cookie) = signed_in(&pool, role, role).await?;
        confirmed(&pool, &id, ReauthPurpose::ExportAudit).await?;
        assert_eq!(open(&app, EXPORT, &cookie, "fr").await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(take(&app, &cookie, r#"{"after":0}"#).await?.status(), StatusCode::NOT_FOUND, "{role}");
        assert!(!open(&app, "/admin/audit", &cookie, "fr").await?.1.contains(EXPORT), "{role}");
    }
    let (_, cookie) = signed_in(&pool, "Amina", "owner").await?;
    assert!(open(&app, "/admin/audit", &cookie, "fr").await?.1.contains(&format!("href=\"{EXPORT}\"")));
    for (lang, title) in
        [("fr", "Exporter le journal d'audit"), ("en", "Export the audit log"), ("ar", "تصدير سجل التدقيق")]
    {
        let (status, page) = open(&app, EXPORT, &cookie, lang).await?;
        assert_eq!(status, StatusCode::OK, "{lang}");
        assert!(page.contains(title) || page.contains(&title.replace('\'', "&#39;")), "{lang} : {page}");
        assert!(!page.contains("audit-export-"), "phrase manquante, {lang} : {page}");
        assert!(page.contains(r#"data-purpose="export_audit""#) && page.contains(r#"id="export-audit""#));
        assert!(page.contains(r#"<input type="hidden" name="after" value="0">"#), "rien à continuer : {page}");
    }
    assert_eq!(exports_written(&pool).await?, 0);
    Ok(())
}

/// Le fichier est signé et vérifiable, son nom ne dit que des numéros de ligne, sa ligne d'audit est écrite ; la page
/// propose ensuite la suite.
#[tokio::test]
async fn ac_p2_t24_the_owner_downloads_a_signed_file_with_the_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (id, cookie) = signed_in(&pool, "Amina", "owner").await?;
    write(&pool, AuditActor::System, "tag.created", AuditDetails::new()).await?;
    let all = r#"{"after":0}"#;
    assert_eq!(take(&app, &cookie, all).await?.status(), StatusCode::UNAUTHORIZED, "sans clé");
    confirmed(&pool, &id, ReauthPurpose::ExportEverything).await?;
    assert_eq!(take(&app, &cookie, all).await?.status(), StatusCode::UNAUTHORIZED, "clé d'un autre geste");
    confirmed(&pool, &id, ReauthPurpose::ExportAudit).await?;
    assert_eq!(take_with(&app, &cookie, all, "").await?.status(), StatusCode::UNAUTHORIZED, "jeton illisible");
    for bad in [r#"{"after":-1}"#, r#"{"after":"0"}"#, "{}"] {
        assert_eq!(take(&app, &cookie, bad).await?.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert_eq!(take(&app, &cookie, r#"{"after":999}"#).await?.status(), StatusCode::CONFLICT, "ligne absente");
    assert_eq!(exports_written(&pool).await?, 0, "aucun refus n'est écrit");

    let res = take(&app, &cookie, all).await?;
    assert_eq!(res.status(), StatusCode::OK, "la clé des refus sert encore");
    let head = |name: &str| res.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    assert_eq!(head("content-type"), "application/x-ndjson");
    assert_eq!((head("cache-control"), head("x-waqf-complete")), ("no-store".into(), "true".into()));
    let name = head("content-disposition");
    let file = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let key = AuditExportKey::derive_from_hex(&"21".repeat(32))?;
    let verified = audit::verify_export(&file, &key, &[0; 32])?;
    assert_eq!(name, format!("attachment; filename=\"journal-audit-0-{}.jsonl\"", verified.last_seq));
    assert!(verified.complete && file.contains("tag.created") && !file.contains("audit.exported"));
    assert_eq!(exports_written(&pool).await?, 1);
    assert_eq!(take(&app, &cookie, all).await?.status(), StatusCode::UNAUTHORIZED, "la clé ne sert qu'une fois");

    let page = open(&app, EXPORT, &cookie, "fr").await?.1;
    let next = format!(r#"<input type="radio" name="after" value="{}">"#, verified.last_seq);
    assert!(page.contains(r#"name="after" value="0" checked>"#) && page.contains(&next), "{page}");
    let journal = open(&app, "/admin/audit?family=settings", &cookie, "fr").await?.1;
    assert!(journal.contains("Journal d&#39;audit exporté") && journal.contains("dernière ligne"), "{journal}");
    Ok(())
}

/// Un journal illisible est une panne, jamais un fichier vide ; la clé sert encore ensuite.
#[tokio::test]
async fn ac_p2_t24_an_unreadable_journal_is_an_error() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (id, cookie) = signed_in(&pool, "Amina", "owner").await?;
    confirmed(&pool, &id, ReauthPurpose::ExportAudit).await?;
    sqlx::raw_sql("ALTER TABLE audit.audit_log RENAME TO absente").execute(&pool).await?;
    assert_eq!(open(&app, EXPORT, &cookie, "fr").await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    let all = r#"{"after":0}"#;
    assert_eq!(take(&app, &cookie, all).await?.status(), StatusCode::INTERNAL_SERVER_ERROR);
    sqlx::raw_sql("ALTER TABLE audit.absente RENAME TO audit_log").execute(&pool).await?;
    assert_eq!(take(&app, &cookie, all).await?.status(), StatusCode::OK);
    Ok(())
}

/// Un fichier coupé par la borne : la page propose d'abord la suite.
#[tokio::test]
async fn ac_p2_t24_a_cut_file_is_continued_first() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (id, cookie) = signed_in(&pool, "Amina", "owner").await?;
    let mut details = detail("last", AuditValue::Int(41))?;
    details.insert(AuditCode::from_static("complete")?, AuditValue::Bool(false))?;
    write(&pool, AuditActor::Agent(AgentId::parse(&id)?), "audit.exported", details).await?;
    let page = open(&app, EXPORT, &cookie, "fr").await?.1;
    assert!(page.contains(r#"name="after" value="41" checked>"#), "{page}");
    assert!(page.contains(r#"<input type="radio" name="after" value="0">"#), "{page}");
    Ok(())
}

/// Un fichier à la fois, gardé jusqu'à la fin de son envoi ; dix par heure et par compte ; rien sans le rôle de lecture.
#[tokio::test]
async fn ac_p2_t24_exports_are_paced_and_need_the_read_role() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, cookie) = signed_in(&pool, "Amina", "owner").await?;
    let all = r#"{"after":0}"#;
    let blind = app(&pool, false).await?;
    confirmed(&pool, &id, ReauthPurpose::ExportAudit).await?;
    assert_eq!(take(&blind, &cookie, all).await?.status(), StatusCode::SERVICE_UNAVAILABLE);
    let page = open(&blind, EXPORT, &cookie, "fr").await?.1;
    assert!(page.contains("secret de lecture") && !page.contains("export-audit"), "{page}");

    let app = app(&pool, true).await?;
    let sending = take(&app, &cookie, all).await?;
    assert_eq!(sending.status(), StatusCode::OK);
    confirmed(&pool, &id, ReauthPurpose::ExportAudit).await?;
    assert_eq!(take(&app, &cookie, all).await?.status(), StatusCode::LOCKED, "le premier n'est pas fini d'envoyer");
    drop(sending);
    for n in 2..=limits::AUDIT_EXPORT_MAX_PER_WINDOW {
        confirmed(&pool, &id, ReauthPurpose::ExportAudit).await?;
        assert_eq!(take(&app, &cookie, all).await?.status(), StatusCode::OK, "{n}");
    }
    confirmed(&pool, &id, ReauthPurpose::ExportAudit).await?;
    assert_eq!(take(&app, &cookie, all).await?.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(exports_written(&pool).await?, i64::from(limits::AUDIT_EXPORT_MAX_PER_WINDOW));
    let (other, second) = signed_in(&pool, "Badr", "owner").await?;
    confirmed(&pool, &other, ReauthPurpose::ExportAudit).await?;
    assert_eq!(take(&app, &second, all).await?.status(), StatusCode::OK, "compté par compte");
    Ok(())
}
