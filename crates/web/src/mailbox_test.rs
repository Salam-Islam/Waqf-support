//! « Tester » une boîte mail (P2-T38b, SPEC AC-ADMIN-5-1) : connexion, mot de passe et dossiers, tels qu'enregistrés. Rien
//! n'est lu, marqué ni envoyé. Chaque côté dit ce qui échoue ; les mots du serveur ne sont jamais montrés.

use std::path::Path;

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_change_settings;
use domain::inbox::neutralize_bidi;
use domain::mailbox::{SecretName, SourceError};
use domain::mailbox_setup::{SmtpPort, Typed, reply_domain};
use domain::ports::SendFailure;
use domain::{EmailAddress, limits};
use mail::imap::{Folder, FolderRole, readable, system_tls};
use mail::smtp::{SmtpSender, SmtpSettings};
use mail::{ImapIdleSource, ImapSettings, SecretRef};
use store::mailbox_setup::Mailbox;
use tokio::time::timeout;

use crate::admin_mailboxes::{named, read};
use crate::rate_limit::Verdict;
use crate::session::Signed;
use crate::{AppState, i18n, render};

/// Une ligne du résultat : réussie ou non, clé de traduction, nom de dossier s'il en faut un.
#[derive(Debug, PartialEq, Eq)]
struct Said {
    ok: bool,
    key: &'static str,
    name: Option<String>,
}

#[derive(Template)]
#[template(path = "mailbox_test.html")]
struct Answer<'a> {
    tr: i18n::Tr<'a>,
    said: Vec<Said>,
    /// Nom exact et nom lisible de chaque dossier.
    folders: Vec<(String, String)>,
    /// Pour le formulaire de la boîte : les noms lus sont proposés sous ses champs.
    offered: bool,
}

pub(crate) async fn run(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    body: String,
) -> Response {
    if can_change_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let form = read(Some(body));
    let found = match named(&state, &form).await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(status) => return status.into_response(),
    };
    let offered = form.contains_key("folders");
    let not_now = |key| {
        let said = vec![Said { ok: false, key, name: None }];
        render(&Answer { tr: state.i18n.negotiate(&headers), said, folders: Vec::new(), offered })
    };
    let Ok(_slot) = state.mailbox_tests.try_acquire() else { return not_now("mailbox-test-busy") };
    if state.mailbox_tries.hit(found.id, state.clock.now()) == Verdict::Limited {
        return not_now("mailbox-test-often");
    }
    let secrets = state.mail_secrets.as_deref();
    let reception = async {
        let attempt = timeout(limits::MAILBOX_TEST_TIMEOUT, receive(&found, secrets));
        attempt.await.unwrap_or(Err(SourceError::Unavailable))
    };
    let sending = async {
        let attempt = timeout(limits::MAILBOX_TEST_TIMEOUT, send(&found, secrets));
        attempt.await.unwrap_or(Err(SendTest::Refused(SendFailure::Network)))
    };
    let (reception, sending) = tokio::join!(reception, sending);
    let said = told(&found.settings, &reception, &sending);
    // Sans adresse, serveur ni mot du serveur.
    tracing::info!(mailbox = %found.id, received = reception.is_ok(), sent = sending.is_ok(), "essai d'une boîte mail");
    let folders = names(&reception.unwrap_or_default());
    render(&Answer { tr: state.i18n.negotiate(&headers), said, folders, offered })
}

/// Le nom exact, pour les réglages, et le nom lisible.
fn names(folders: &[Folder]) -> Vec<(String, String)> {
    let shown = folders.iter().take(limits::MAILBOX_FOLDERS_MAX);
    shown.map(|folder| (neutralize_bidi(&folder.name), neutralize_bidi(&readable(&folder.name)))).collect()
}

fn secret(name: &str, dir: Option<&Path>) -> Option<SecretRef> {
    SecretRef::check(SecretName::parse(name).ok()?, dir?).ok()
}

async fn receive(found: &Mailbox, dir: Option<&Path>) -> Result<Vec<Folder>, SourceError> {
    let secret = secret(&found.settings.secret, dir).ok_or(SourceError::SecretUnavailable)?;
    let settings = ImapSettings {
        host: found.settings.imap_host.clone(),
        port: found.imap_port,
        user: found.address.clone(),
        junk_folder: None,
        sent_folder: None,
    };
    ImapIdleSource::new(settings, secret, system_tls()?).try_out().await
}

#[derive(Debug)]
enum SendTest {
    /// Mot de passe d'envoi absent ou illisible sur le serveur : aucune connexion.
    NoSecret,
    Refused(SendFailure),
}

/// Réglages d'envoi et nom du mot de passe : ceux d'un service séparé s'il est réglé, sinon ceux de la boîte.
fn sending(found: &Mailbox) -> (SmtpSettings, &str) {
    let typed = &found.settings;
    let own = typed.send_user.is_empty();
    let (user, secret) = if own { (&found.address, &typed.secret) } else { (&typed.send_user, &typed.send_secret) };
    let port = typed.smtp_port.parse().unwrap_or(SmtpPort::Tls.number());
    let settings = SmtpSettings {
        host: typed.smtp_host.clone(),
        port,
        implicit_tls: port == SmtpPort::Tls.number(),
        user: user.clone(),
        hello_name: EmailAddress::parse(&found.address).map(|a| reply_domain(&a).to_owned()).unwrap_or_default(),
    };
    (settings, secret)
}

async fn send(found: &Mailbox, dir: Option<&Path>) -> Result<(), SendTest> {
    let (settings, name) = sending(found);
    let password = secret(name, dir).and_then(|secret| secret.read().ok()).ok_or(SendTest::NoSecret)?;
    let sender = SmtpSender::connect_tls(&settings, password.expose(), &[]).map_err(SendTest::Refused)?;
    sender.try_out().await.map_err(SendTest::Refused)
}

/// Le résultat en phrases : réception, dossiers réglés, envoi.
fn told(typed: &Typed, reception: &Result<Vec<Folder>, SourceError>, sending: &Result<(), SendTest>) -> Vec<Said> {
    let plain = |ok, key| Said { ok, key, name: None };
    let mut said = Vec::new();
    match reception {
        Ok(folders) => {
            said.push(plain(true, "mailbox-test-in-ok"));
            said.extend(folder(folders, &typed.junk_folder, FolderRole::Junk));
            said.extend(folder(folders, &typed.sent_folder, FolderRole::Sent));
        }
        Err(SourceError::Unavailable) => said.push(plain(false, "mailbox-test-in-unreachable")),
        Err(SourceError::AuthFailed) => said.push(plain(false, "mailbox-test-in-password")),
        Err(SourceError::SecretUnavailable) => said.push(plain(false, "mailbox-test-in-secret")),
        Err(_) => said.push(plain(false, "mailbox-test-in-odd")),
    }
    said.push(match sending {
        Ok(()) => plain(true, "mailbox-test-out-ok"),
        Err(SendTest::NoSecret) => plain(false, "mailbox-test-out-secret"),
        Err(SendTest::Refused(SendFailure::Network)) => plain(false, "mailbox-test-out-unreachable"),
        Err(SendTest::Refused(SendFailure::Tls)) => plain(false, "mailbox-test-out-tls"),
        Err(SendTest::Refused(SendFailure::Auth { .. })) => plain(false, "mailbox-test-out-password"),
        Err(SendTest::Refused(_)) => plain(false, "mailbox-test-out-odd"),
    });
    said
}

/// Le dossier réglé existe-t-il ? Pas réglé : celui que le serveur annonce, ou ce qui manque.
fn folder(folders: &[Folder], set: &str, role: FolderRole) -> Option<Said> {
    let junk = role == FolderRole::Junk;
    if !set.is_empty() {
        let there = folders.iter().any(|folder| folder.name == set);
        let key = match (junk, there) {
            (true, true) => "mailbox-test-junk-ok",
            (true, false) => "mailbox-test-junk-missing",
            (false, true) => "mailbox-test-sent-ok",
            (false, false) => "mailbox-test-sent-missing",
        };
        return Some(Said { ok: there, key, name: Some(neutralize_bidi(&readable(set))) });
    }
    let announced =
        folders.iter().find(|folder| folder.role == Some(role)).map(|folder| neutralize_bidi(&readable(&folder.name)));
    match (junk, announced) {
        // Indésirables non lus : un choix possible, dit sans être une faute.
        (true, Some(name)) => Some(Said { ok: true, key: "mailbox-test-junk-unread", name: Some(name) }),
        (true, None) => None,
        (false, Some(name)) => Some(Said { ok: true, key: "mailbox-test-sent-ok", name: Some(name) }),
        (false, None) => Some(Said { ok: false, key: "mailbox-test-sent-unset", name: None }),
    }
}

#[cfg(test)]
mod tests {
    use domain::ids::MailboxId;

    use super::*;

    fn folders() -> Vec<Folder> {
        let folder = |name: &str, role| Folder { name: name.to_owned(), role };
        vec![folder("INBOX", None), folder("Spam", Some(FolderRole::Junk)), folder("Envoyes", Some(FolderRole::Sent))]
    }

    fn keys(typed: &Typed, reception: Result<Vec<Folder>, SourceError>, sending: Result<(), SendTest>) -> Vec<String> {
        let said = told(typed, &reception, &sending).into_iter();
        said.map(|s| format!("{}{} {}", if s.ok { "+" } else { "-" }, s.key, s.name.unwrap_or_default())).collect()
    }

    /// AC-ADMIN-5-1 : chaque panne a sa phrase, de chaque côté, et un côté n'efface pas l'autre.
    #[test]
    fn ac_p2_t38_test_names_what_fails() {
        let typed = Typed::default();
        for (error, key) in [
            (SourceError::Unavailable, "unreachable"),
            (SourceError::AuthFailed, "password"),
            (SourceError::SecretUnavailable, "secret"),
            (SourceError::Protocol, "odd"),
            (SourceError::FolderMissing, "odd"),
        ] {
            assert_eq!(
                keys(&typed, Err(error), Ok(())),
                [format!("-mailbox-test-in-{key} "), "+mailbox-test-out-ok ".into()]
            );
        }
        for (error, key) in [
            (SendTest::NoSecret, "secret"),
            (SendTest::Refused(SendFailure::Network), "unreachable"),
            (SendTest::Refused(SendFailure::Tls), "tls"),
            (SendTest::Refused(SendFailure::Auth { code: Some(535) }), "password"),
            (SendTest::Refused(SendFailure::Permanent { code: Some(554) }), "odd"),
            (SendTest::Refused(SendFailure::Transient { code: Some(421) }), "odd"),
        ] {
            let said = keys(&typed, Err(SourceError::AuthFailed), Err(error));
            assert_eq!(said, ["-mailbox-test-in-password ".to_owned(), format!("-mailbox-test-out-{key} ")]);
        }
    }

    #[test]
    fn ac_p2_t38_folders_come_from_the_server() {
        let said = |junk: &str, sent: &str, folders: Vec<Folder>| {
            let typed = Typed { junk_folder: junk.into(), sent_folder: sent.into(), ..Typed::default() };
            let mut said = keys(&typed, Ok(folders), Ok(()));
            assert_eq!(said.remove(0), "+mailbox-test-in-ok ");
            assert_eq!(said.pop().as_deref(), Some("+mailbox-test-out-ok "));
            said
        };
        assert_eq!(said("Spam", "Envoyes", folders()), ["+mailbox-test-junk-ok Spam", "+mailbox-test-sent-ok Envoyes"]);
        // Le nom exact : la casse compte.
        assert_eq!(
            said("spam", "Sent", folders()),
            ["-mailbox-test-junk-missing spam", "-mailbox-test-sent-missing Sent"]
        );
        // Rien de réglé : ce que le serveur annonce.
        assert_eq!(said("", "", folders()), ["+mailbox-test-junk-unread Spam", "+mailbox-test-sent-ok Envoyes"]);
        assert_eq!(said("", "", folders().into_iter().take(1).collect()), ["-mailbox-test-sent-unset "]);
    }

    /// L'essai prend l'identifiant, le mot de passe, le port et le chiffrement de l'envoi réel.
    #[test]
    fn ac_p2_t38_test_uses_the_real_login() -> Result<(), Box<dyn std::error::Error>> {
        let settings = Typed { secret: "mailbox-a".into(), smtp_port: "587".into(), ..Typed::default() };
        let id = MailboxId::parse("0190a8f0-0000-7000-8000-000000000001")?;
        let mut found =
            Mailbox { id, address: "aide@example.org".into(), imap_port: 993, settings, held: false, version: 1 };
        let used = |found: &Mailbox| {
            let (smtp, secret) = sending(found);
            (smtp.user, secret.to_owned(), smtp.port, smtp.implicit_tls)
        };
        assert_eq!(used(&found), ("aide@example.org".into(), "mailbox-a".into(), 587, false));
        found.settings = Typed { send_user: "relais".into(), send_secret: "mailbox-b".into(), ..found.settings };
        assert_eq!(used(&found), ("relais".into(), "mailbox-b".into(), 587, false));
        found.settings.smtp_port = "465".into();
        assert_eq!(used(&found), ("relais".into(), "mailbox-b".into(), 465, true));
        Ok(())
    }

    /// Les dossiers lus sont montrés ; proposés sous les champs seulement dans le formulaire. Un nom reste du texte.
    #[test]
    fn ac_p2_t38_read_folders_are_offered_in_the_form() -> Result<(), Box<dyn std::error::Error>> {
        let i18n = i18n::I18n::load()?;
        let hostile = Folder { name: "<b>\"x".into(), role: None };
        let shown = |folders: Vec<Folder>, offered| {
            let said = told(&Typed::default(), &Ok(folders.clone()), &Ok(()));
            let folders = names(&folders);
            Answer { tr: i18n.negotiate(&HeaderMap::new()), said, folders, offered }.render()
        };
        let list = shown(folders().into_iter().chain([hostile]).collect(), false)?;
        assert!(list.contains(">Spam</bdi>") && list.contains("Réussi.") && !list.contains("<datalist"), "{list}");
        assert!(!list.contains("<b>"), "{list}");
        let form = shown(folders(), true)?;
        assert!(form.contains(r#"<option value="Envoyes">"#), "{form}");
        // Un nom accentué se lit ; les réglages gardent celui du serveur.
        let coded = Folder { name: "Envoy&AOk-s".into(), role: Some(FolderRole::Sent) };
        let form = shown(vec![coded; limits::MAILBOX_FOLDERS_MAX + 1], true)?;
        assert_eq!(form.matches(r#"<option value="Envoy&#38;AOk-s">Envoyés</option>"#).count(), 100, "{form}");
        assert!(form.contains("« Envoyés »"), "{form}");
        assert!(!shown(Vec::new(), true)?.contains("<datalist"));
        Ok(())
    }
}
