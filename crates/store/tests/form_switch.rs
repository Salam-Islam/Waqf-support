//! P2-T37a : le formulaire de contact enregistré à l'écran, côté base.

use domain::authz::{can_change_sensitive_settings, can_change_settings};
use domain::public_site::{FormSettings, FormState};
use domain::service_settings::ServiceSettings;
use domain::{AgentId, EmailAddress, Role};
use store::mailboxes;
use store::service_settings::{self, Live, SaveError, Saved, ServerForm};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";

fn form(state: FormState, sites: &[&str], disposable: &[&str]) -> FormSettings {
    let list = |values: &[&str]| values.iter().map(|&value| value.to_owned()).collect();
    FormSettings { state, sites: list(sites), disposable: list(disposable) }
}

/// Ouvrir est au propriétaire, avec une boîte en service ; le journal dit ce qui a changé, sans aucun texte ; une lecture
/// tardive ne défait rien.
#[tokio::test]
async fn ac_p2_t37_form_saved_stale_and_opened_by_the_owner() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'o@example.org', 'O', 'owner')")
        .bind(OWNER)
        .execute(&pool)
        .await?;
    for (address, enabled, mode) in [
        ("b@example.org", true, "live"),
        ("a@example.org", true, "live"),
        ("c@example.org", true, "parallel"),
        ("d@example.org", false, "live"),
    ] {
        sqlx::query(
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled, send_mode)
             VALUES ($1, 'r.example.org', 'i.example.org', 993, 's.example.org', 587, 'mailbox-a', $2, $3)",
        )
        .bind(address)
        .bind(enabled)
        .bind(mode)
        .execute(&pool)
        .await?;
    }
    assert_eq!(mailboxes::live(&pool).await?, ["a@example.org", "b@example.org"]);

    let mut conn = pool.acquire().await?;
    let who = testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?;
    let (cap, owner) = (can_change_settings(&who)?, can_change_sensitive_settings(&who)?);
    let (admin, both) = ((&cap, None), (&cap, Some(&owner)));
    let (live, other) = (Live::new(ServiceSettings::default()), Live::new(ServiceSettings::default()));
    let (a, b) = (EmailAddress::parse("a@example.org")?, EmailAddress::parse("b@example.org")?);
    let server = |form: FormSettings| ServerForm { form, our_policy: false };
    let nothing = server(form(FormState::Closed(None), &[], &[]));

    let open = form(FormState::Open(a.clone()), &[], &[]);
    let refused = service_settings::save_contact_form(&mut conn, admin, &live, (&nothing, open.clone()), 0).await;
    assert!(matches!(refused, Err(SaveError::OwnerOnly)), "{refused:?}");
    // Le fichier l'ouvre déjà : l'enregistrer tel quel n'ouvre rien de plus, et compte.
    let file = server(open.clone());
    let same = service_settings::save_contact_form(&mut conn, admin, &live, (&file, open.clone()), 0).await?;
    assert_eq!((same, live.site().form.as_deref(), live.site().form_version), (Saved::Changed, Some(&open), 1));
    let again = service_settings::save_contact_form(&mut conn, admin, &live, (&nothing, open.clone()), 1).await?;
    assert_eq!(again, Saved::Unchanged);
    let stale = service_settings::save_contact_form(&mut conn, admin, &live, (&nothing, open.clone()), 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");

    for (seen, new) in [
        (1, form(FormState::Open(b.clone()), &[], &[])),
        (2, form(FormState::Open(b.clone()), &["https://a.example.org"], &[])),
        (3, form(FormState::Open(b.clone()), &["https://a.example.org"], &["jetable.example"])),
        (4, form(FormState::Closed(Some(a.clone())), &[], &[])),
    ] {
        let saved = service_settings::save_contact_form(&mut conn, admin, &live, (&nothing, new.clone()), seen).await?;
        assert_eq!((saved, live.site().form.as_deref()), (Saved::Changed, Some(&new)), "version {seen}");
    }
    for closed in ["c@example.org", "d@example.org", "inconnue@example.org"] {
        let new = form(FormState::Open(EmailAddress::parse(closed)?), &[], &[]);
        let refused = service_settings::save_contact_form(&mut conn, both, &live, (&nothing, new), 5).await;
        assert!(matches!(refused, Err(SaveError::Mailbox)), "{closed} : {refused:?}");
    }
    let reopened = service_settings::save_contact_form(&mut conn, both, &live, (&nothing, open.clone()), 5).await?;
    assert_eq!(reopened, Saved::Changed);

    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', details->>'from', details->>'to', details - '{setting,from,to}'::text[]) FROM audit.audit_log
         WHERE action = 'settings.changed' AND details->>'setting' = 'contact_form' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        journal,
        [
            "on on {}",
            r#"on on {"mailbox": "changed"}"#,
            r#"on on {"sites": "changed"}"#,
            r#"on on {"disposable": "changed"}"#,
            r#"on off {"sites": "changed", "mailbox": "changed", "disposable": "changed"}"#,
            "off on {}",
        ]
    );

    assert_eq!(other.site().form, None);
    other.reload(&pool).await?;
    assert_eq!((other.site().form.as_deref(), other.site().form_version), (Some(&open), 6));
    sqlx::query("UPDATE service_settings SET form_on = false, form_version = 5").execute(&pool).await?;
    other.reload(&pool).await?;
    assert_eq!(other.site().form.as_deref(), Some(&open), "plus ancienne que la mémoire : ignorée");
    Ok(())
}
