//! P1-T4a : catégorie d'un email reçu et ses effets automatiques (EMAIL §2 étape 5, décisions D1 à D5 de P1-T4).
//! Emails synthétiques, domaines `example.org` (protégé, boîte `support@example.org`) et `example.net`.

use std::path::Path;

use domain::Timestamp;
use domain::auth::AuthservId;
use domain::classify::{AgentNotice, AutoAck, AutoReplySignal, Category, Effects, StatusEffect, classify, effects};
use domain::conversation::{ConversationStatus, Outcome, Sensitivity, Trigger, transition};
use domain::limits;
use domain::mailbox::MailFolder;
use domain::parsed::{ParseOutcome, ParsedEmail};
use mail::parse::parse;
use proptest::prelude::*;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

fn own() -> Vec<String> {
    vec!["support@example.org".to_owned()]
}

fn parsed(raw: &str) -> Result<ParsedEmail, Error> {
    let trusted = AuthservId::parse("mx.example.org")?;
    match parse(raw.as_bytes(), Some(&trusted), &["example.org".to_owned()]) {
        ParseOutcome::Parsed(email) => Ok(*email),
        ParseOutcome::Refused(refusal) => Err(format!("refusé : {refusal:?}").into()),
    }
}

/// Email minimal : `headers` (lignes terminées par CRLF) avant le corps.
fn email(from: &str, subject: &str, headers: &str) -> String {
    format!(
        "From: {from}\r\nTo: support@example.org\r\nSubject: {subject}\r\nMessage-ID: <c1@example.net>\r\n{headers}\
         Content-Type: text/plain; charset=utf-8\r\n\r\nBonjour.\r\n"
    )
}

fn category(raw: &str) -> Result<Category, Error> {
    Ok(classify(&parsed(raw)?, MailFolder::Inbox, &own(), 0))
}

fn human(subject: &str, headers: &str) -> Result<Category, Error> {
    category(&email("Nadia <nadia@example.net>", subject, headers))
}

/// Ce que l'email fait à une conversation `Pending` : le déclencheur n'est envoyé que si la catégorie rouvre.
fn on_pending(category: Category) -> Result<ConversationStatus, Error> {
    let pending = ConversationStatus::Pending { since: Timestamp::from_unix_micros(1)? };
    if effects(category).status != StatusEffect::Reopen {
        return Ok(pending);
    }
    match transition(&pending, &Trigger::MessageReceived, Sensitivity::Normal, Timestamp::from_unix_micros(2)?)? {
        Outcome::Status(status) => Ok(status),
        Outcome::NewLinkedConversation => Err("conversation liée inattendue".into()),
    }
}

/// AC-MAIL-IN-3 : une auto-réponse (`Auto-Submitted: auto-replied`) ne change pas le statut d'une conversation `Pending`.
#[test]
fn ac_p1_t4_autoreply_keeps_pending() -> TestResult {
    let auto = human("Re: Question", "Auto-Submitted: auto-replied\r\n")?;
    assert_eq!(auto, Category::AutoReply(AutoReplySignal::Header));
    assert!(matches!(on_pending(auto)?, ConversationStatus::Pending { .. }));
    assert_eq!(on_pending(human("Re: Question", "")?)?, ConversationStatus::Open);
    Ok(())
}

#[test]
fn ac_p1_t4_rfc3834_headers() -> TestResult {
    let header = Category::AutoReply(AutoReplySignal::Header);
    for headers in [
        "Auto-Submitted: auto-replied\r\n",
        "Auto-Submitted: Auto-Generated (vacation)\r\n",
        "X-Autoreply: yes\r\n",
        "X-Autorespond: Ja\r\n",
        "Precedence: auto_reply\r\n",
    ] {
        assert_eq!(human("Question", headers)?, header, "{headers:?}");
    }
    for headers in
        ["Precedence: bulk\r\n", "Precedence: List\r\n", "Precedence: junk\r\n", "List-Id: <l.example.net>\r\n"]
    {
        assert_eq!(human("Lettre", headers)?, Category::Bulk, "{headers:?}");
    }
    // `no` n'est pas automatique ; `X-Auto-Response-Suppress` demande seulement de ne pas répondre (Outlook le pose aussi
    // sur des emails écrits par des humains) : il ne fait jamais taire un vrai message.
    for headers in ["Auto-Submitted: no\r\n", "Auto-Submitted: No (manual)\r\n", "X-Auto-Response-Suppress: All\r\n"] {
        assert_eq!(human("Question", headers)?, Category::Human, "{headers:?}");
    }
    Ok(())
}

#[test]
fn ac_p1_t4_subject_patterns_multilingual() -> TestResult {
    let subject = Category::AutoReply(AutoReplySignal::Subject);
    for title in [
        "Réponse automatique : Re: [WS-12] Horaires",
        "Absent du bureau",
        "Automatic reply: Question",
        "Out of Office: Question",
        "=?utf-8?B?2LHYryDYqtmE2YLYp9im2Yo6INiz2KTYp9mE?=",
        "Automatische Antwort: Frage",
        "=?utf-8?Q?Otomatik_yan=C4=B1t:_Soru?=",
        "=?utf-8?B?2K7ZiNiv2qnYp9ixINis2YjYp9io?=",
        "Balasan otomatis: Pertanyaan",
    ] {
        assert_eq!(human(title, "")?, subject, "{title:?}");
    }
    // Sujets humains proches : jamais pris pour une auto-réponse.
    for title in [
        "Absence de l'imam vendredi",
        "Re: Réponse automatique : Re: [WS-12] Horaires",
        "Question sur la réponse automatique",
        "Out of officeXYZ",
        "Automatically replying is broken",
    ] {
        assert_eq!(human(title, "")?, Category::Human, "{title:?}");
    }
    Ok(())
}

/// D2 : reconnue par le seul sujet, une auto-réponse ne reçoit pas d'accusé mais rouvre la conversation.
#[test]
fn ac_p1_t4_subject_only_still_reopens() -> TestResult {
    let by_subject = human("Out of office", "")?;
    assert_eq!(effects(by_subject).ack, AutoAck::Never);
    assert_eq!(on_pending(by_subject)?, ConversationStatus::Open);
    Ok(())
}

fn report(kind: &str, from: &str, extra: &str) -> String {
    format!(
        "From: {from}\r\nTo: support@example.org\r\nSubject: Rapport\r\nMessage-ID: <r1@mx.example.net>\r\n{extra}\
         MIME-Version: 1.0\r\nContent-Type: multipart/report; report-type={kind}; boundary=\"b\"\r\n\r\n--b\r\n\
         Content-Type: text/plain\r\n\r\nRapport.\r\n--b\r\nContent-Type: message/{kind}\r\n\r\nAction: failed\r\n--b--\r\n"
    )
}

#[test]
fn ac_p1_t4_dsn_is_bounce() -> TestResult {
    assert_eq!(category(&report("delivery-status", "mailer-daemon@mx.example.net", ""))?, Category::Bounce);
    // Bounce non standard : expéditeur système et sujet de non-remise connu, les deux.
    let classic =
        email("Mail Delivery Subsystem <MAILER-DAEMON@mx.example.net>", "Undelivered Mail Returned to Sender", "");
    assert_eq!(category(&classic)?, Category::Bounce);
    let postmaster = email("postmaster@example.net", "Mail delivery failed: returning message to sender", "");
    assert_eq!(category(&postmaster)?, Category::Bounce);
    assert_eq!(category(&email("postmaster@example.net", "Question sur l'écran", ""))?, Category::Human);
    assert_eq!(human("Undelivered Mail Returned to Sender", "")?, Category::Human);
    assert_eq!(
        effects(Category::Bounce),
        Effects { ack: AutoAck::Never, status: StatusEffect::Keep, notice: AgentNotice::Notify }
    );
    Ok(())
}

#[test]
fn ac_p1_t4_mdn_is_read_receipt() -> TestResult {
    assert_eq!(category(&report("disposition-notification", "Nadia <nadia@example.net>", ""))?, Category::ReadReceipt);
    let effect = effects(Category::ReadReceipt);
    assert_eq!((effect.ack, effect.status, effect.notice), (AutoAck::Never, StatusEffect::Keep, AgentNotice::Silent));
    Ok(())
}

#[test]
fn ac_p1_t4_loop_header_own_address_and_rate() -> TestResult {
    assert_eq!(human("Question", "X-Waqf-Loop: 1a2b3c\r\n")?, Category::Loop);
    // Notre propre boîte, authentifiée par notre serveur : une boucle. Sans DMARC pass, c'est une usurpation : pas une boucle.
    let ours = email("support@example.org", "Re: Question", "");
    let signed = format!("Authentication-Results: mx.example.org; dmarc=pass header.from=example.org\r\n{ours}");
    assert_eq!(category(&signed)?, Category::Loop);
    let forged = parsed(&ours)?;
    assert!(forged.is_suspicious());
    assert_eq!(classify(&forged, MailFolder::Inbox, &own(), 0), Category::Human);
    // Plus de 20 emails du même expéditeur en une heure : `recent` compte ceux d'avant celui-ci.
    let plain = parsed(&email("Nadia <nadia@example.net>", "Question", ""))?;
    let max = limits::LOOP_MAX_PER_SENDER_PER_HOUR;
    assert_eq!(classify(&plain, MailFolder::Inbox, &own(), max - 1), Category::Human, "le 20e");
    assert_eq!(classify(&plain, MailFolder::Inbox, &own(), max), Category::Loop, "le 21e");
    assert_eq!(effects(Category::Loop).notice, AgentNotice::Silent);
    Ok(())
}

/// D3 : seulement les signaux du fournisseur, jamais une heuristique de contenu.
#[test]
fn ac_p1_t4_spam_only_from_provider_signals() -> TestResult {
    let plain = parsed(&email("Promo <promo@example.net>", "Gagnez un iPhone gratuit !!!", ""))?;
    assert_eq!(classify(&plain, MailFolder::Inbox, &own(), 0), Category::Human);
    assert_eq!(classify(&plain, MailFolder::Junk, &own(), 0), Category::Spam);
    assert_eq!(human("Lot", "X-Spam-Flag: YES\r\n")?, Category::Spam);
    assert_eq!(human("Lot", "X-Spam-Status: Yes, score=9.1 required=5.0\r\n")?, Category::Spam);
    assert_eq!(human("Lot", "X-Spam-Flag: NO\r\nX-Spam-Status: No, score=0.1\r\n")?, Category::Human);
    assert_eq!(effects(Category::Spam).status, StatusEffect::MarkSpam);
    Ok(())
}

/// Audit du 9 déc. 2026 (M2) : un en-tête qu'un expéditeur pose lui-même (`List-Id`, `Precedence`, `X-Waqf-Loop`,
/// `Auto-Submitted`) ne fait pas sortir un email des indésirables ni d'un signal de spam du fournisseur. Seule une vraie
/// boucle (notre boîte authentifiée, ou le débit d'un expéditeur) passe avant le spam.
#[test]
fn ac_p1_t4_spam_signal_beats_sender_headers() -> TestResult {
    for headers in [
        "List-Id: <promo.example.net>\r\n",
        "Precedence: bulk\r\n",
        "X-Waqf-Loop: 1a2b3c\r\n",
        "Auto-Submitted: auto-replied\r\n",
    ] {
        let mail = parsed(&email("Promo <promo@example.net>", "Gagnez un iPhone", headers))?;
        assert_eq!(classify(&mail, MailFolder::Junk, &own(), 0), Category::Spam, "indésirables : {headers}");
        let flagged = email("Promo <promo@example.net>", "Gagnez un iPhone", &format!("X-Spam-Flag: YES\r\n{headers}"));
        assert_eq!(category(&flagged)?, Category::Spam, "signal du fournisseur : {headers}");
    }
    let plain = parsed(&email("Nadia <nadia@example.net>", "Question", ""))?;
    let max = limits::LOOP_MAX_PER_SENDER_PER_HOUR;
    assert_eq!(classify(&plain, MailFolder::Junk, &own(), max), Category::Loop, "le débit reste une boucle");
    Ok(())
}

/// Le corpus `fixtures/mail/` : catégorie attendue juste à 100 %.
#[test]
fn ac_p1_t4_corpus_categories() -> TestResult {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail");
    let expected = std::fs::read_to_string(dir.join("expected-category.txt"))?;
    let mut got = String::new();
    for line in expected.lines() {
        let name = line.split(' ').next().unwrap_or_default();
        let raw = String::from_utf8_lossy(&std::fs::read(dir.join(name))?).into_owned();
        got.push_str(&format!("{name} {:?}\n", category(&raw)?));
    }
    assert_eq!(got, expected, "\n{got}");
    let count = std::fs::read_dir(&dir)?
        .filter(|e| e.as_ref().is_ok_and(|e| e.path().extension().is_some_and(|x| x == "eml")))
        .count();
    assert_eq!(expected.lines().count(), count, "chaque .eml a sa catégorie attendue");
    Ok(())
}

fn header_line() -> impl Strategy<Value = String> {
    let names = prop::sample::select(vec![
        "Auto-Submitted",
        "X-Autoreply",
        "X-Autorespond",
        "Precedence",
        "List-Id",
        "X-Spam-Flag",
        "X-Spam-Status",
        "X-Waqf-Loop",
        "X-Auto-Response-Suppress",
    ]);
    (names, "[ -~]{0,30}").prop_map(|(name, value)| format!("{name}: {value}\r\n"))
}

proptest! {
    /// Toute entrée donne une catégorie, toujours la même ; jamais de panique.
    #[test]
    fn prop_classify_total_and_deterministic(
        headers in prop::collection::vec(header_line(), 0..6),
        subject in "\\PC{0,60}",
        junk in any::<bool>(),
        recent in any::<u32>(),
    ) {
        let raw = email("Nadia <nadia@example.net>", &subject, &headers.concat());
        if let Ok(parsed) = parsed(&raw) {
            let folder = if junk { MailFolder::Junk } else { MailFolder::Inbox };
            prop_assert_eq!(classify(&parsed, folder, &own(), recent), classify(&parsed, folder, &own(), recent));
        }
    }

    /// Aucun accusé automatique hors `Human`, et seul `Human`, `Bulk` ou le sujet seul rouvrent.
    #[test]
    fn prop_auto_ack_only_for_human(headers in prop::collection::vec(header_line(), 0..6), subject in "\\PC{0,60}") {
        if let Ok(parsed) = parsed(&email("Nadia <nadia@example.net>", &subject, &headers.concat())) {
            let category = classify(&parsed, MailFolder::Inbox, &own(), 0);
            prop_assert_eq!(effects(category).ack == AutoAck::Allowed, category == Category::Human);
        }
    }

    /// Un signal d'en-tête ne se perd jamais à cause du sujet.
    #[test]
    fn prop_header_signal_beats_body_noise(subject in "\\PC{0,60}") {
        if let Ok(parsed) = parsed(&email("Nadia <nadia@example.net>", &subject, "Auto-Submitted: auto-replied\r\n")) {
            prop_assert_eq!(classify(&parsed, MailFolder::Inbox, &own(), 0), Category::AutoReply(AutoReplySignal::Header));
        }
    }
}
