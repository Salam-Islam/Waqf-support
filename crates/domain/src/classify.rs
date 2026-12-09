//! Classification d'un email reçu (P1-T4a, EMAIL §2 étape 5, F-MAIL-IN-5). Une catégorie ne fait **jamais** perdre ni
//! cacher un email (décision D1) : elle ne règle que les effets automatiques (`effects`). Signaux d'en-têtes et de
//! rapport MIME seulement ; aucune heuristique sur le contenu (D3).

use crate::limits;
use crate::mailbox::MailFolder;
use crate::parsed::ParsedEmail;

/// Débuts de sujet d'auto-réponse (FR, EN, DE, AR, TR, UR, ID), en minuscules. Expressions entières seulement :
/// un mot seul (« Absence ») prendrait un vrai message pour une auto-réponse. Ce signal faible ne garde jamais un
/// statut (D2).
const AUTO_REPLY_SUBJECTS: [&str; 22] = [
    "réponse automatique",
    "reponse automatique",
    "répondeur automatique",
    "absent du bureau",
    "absence du bureau",
    "message d'absence",
    "automatic reply",
    "auto reply",
    "auto-reply",
    "autoreply",
    "auto response",
    "out of office",
    "automatische antwort",
    "abwesenheitsnotiz",
    "رد تلقائي",
    "الرد التلقائي",
    "خارج المكتب",
    "otomatik yanıt",
    "otomatik cevap",
    "خودکار جواب",
    "balasan otomatis",
    "di luar kantor",
];

/// Débuts de sujet d'un avis de non-remise, pour un expéditeur système sans rapport standard (D5).
const BOUNCE_SUBJECTS: [&str; 8] = [
    "undelivered mail",
    "undeliverable",
    "mail delivery failed",
    "delivery status notification",
    "returned mail",
    "failure notice",
    "non remis",
    "unzustellbar",
];

/// Type de `multipart/report` (RFC 6522) de la partie principale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    DeliveryStatus,
    DispositionNotification,
    Other,
}

/// `Header` : RFC 3834, posé par le logiciel d'envoi ; `Subject` : signal faible (D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoReplySignal {
    Header,
    Subject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Loop,
    Bounce,
    ReadReceipt,
    AutoReply(AutoReplySignal),
    Bulk,
    Spam,
    Human,
}

/// Une seule catégorie, par ordre de priorité. `own` : adresses de nos boîtes. `recent_from_sender` : emails du même
/// expéditeur reçus dans l'heure **avant** celui-ci (calculé par P1-T5, décision D4).
pub fn classify(email: &ParsedEmail, folder: MailFolder, own: &[String], recent_from_sender: u32) -> Category {
    let header = |name: &str| -> Vec<String> {
        let values = email.classification_headers.iter().filter(|(n, _)| n == name);
        values.map(|(_, v)| v.trim().to_lowercase()).collect()
    };
    let from = email.from.raw.as_deref().unwrap_or_default().to_ascii_lowercase();
    let local = from.split('@').next().unwrap_or_default();
    // Notre boîte n'est une boucle que si notre serveur l'a authentifiée ; sinon c'est une usurpation, signalée suspecte.
    let ours = !email.is_suspicious() && own.iter().any(|o| o.eq_ignore_ascii_case(&from));
    let subject = email.subject.trim().to_lowercase();
    let starts = |patterns: &[&str]| {
        patterns.iter().any(|p| {
            subject.strip_prefix(p).is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_alphanumeric()))
        })
    };
    let yes = |value: &String| value.starts_with("yes");
    let auto = header("auto-submitted").iter().any(|v| v.split([';', '(', ' ']).next() != Some("no"))
        || [header("x-autoreply"), header("x-autorespond")].concat().iter().any(|v| v != "no")
        || header("precedence").iter().any(|v| v == "auto_reply");
    // Signal de spam du fournisseur (dossier indésirables, en-têtes posés par son filtre) : avant tout en-tête que
    // l'expéditeur choisit lui-même (`List-Id`, `Precedence`, `Auto-Submitted`, `X-Waqf-Loop`), sinon un spam en sort
    // en en posant un (audit du 9 déc. 2026, M2). Une vraie boucle (notre boîte authentifiée, débit) passe avant.
    let spam =
        folder == MailFolder::Junk || header("x-spam-flag").iter().any(yes) || header("x-spam-status").iter().any(yes);
    if ours || recent_from_sender >= limits::LOOP_MAX_PER_SENDER_PER_HOUR {
        Category::Loop
    } else if spam {
        Category::Spam
    } else if !header("x-waqf-loop").is_empty() {
        Category::Loop
    } else if email.report == Some(ReportKind::DeliveryStatus)
        || (matches!(local, "mailer-daemon" | "postmaster") && starts(&BOUNCE_SUBJECTS))
    {
        Category::Bounce
    } else if email.report == Some(ReportKind::DispositionNotification) {
        Category::ReadReceipt
    } else if auto {
        Category::AutoReply(AutoReplySignal::Header)
    } else if header("precedence").iter().any(|v| matches!(v.as_str(), "bulk" | "junk" | "list"))
        || !header("list-id").is_empty()
    {
        Category::Bulk
    } else if starts(&AUTO_REPLY_SUBJECTS) {
        Category::AutoReply(AutoReplySignal::Subject)
    } else {
        Category::Human
    }
}

/// `Allowed` : l'accusé reste soumis aux règles d'EMAIL §4 (nouvelle conversation, 1 par 24 h…).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoAck {
    Allowed,
    Never,
}

/// `Reopen` : déclencheur `MessageReceived` ; `Keep` : aucun déclencheur (AC-MAIL-IN-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusEffect {
    Reopen,
    Keep,
    MarkSpam,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentNotice {
    Notify,
    Silent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effects {
    pub ack: AutoAck,
    pub status: StatusEffect,
    pub notice: AgentNotice,
}

/// Effets automatiques de chaque catégorie (table du plan de P1-T4). `MarkSpam` vaut pour une nouvelle conversation :
/// un email des indésirables qui se rattache à une conversation existante y entre sans la changer (D3, P1-T5), et une
/// conversation sensible ne passe jamais en spam système.
pub fn effects(category: Category) -> Effects {
    use AgentNotice::{Notify, Silent};
    use StatusEffect::{Keep, MarkSpam, Reopen};
    let (status, notice) = match category {
        Category::Human | Category::Bulk | Category::AutoReply(AutoReplySignal::Subject) => (Reopen, Notify),
        Category::AutoReply(AutoReplySignal::Header) | Category::ReadReceipt | Category::Loop => (Keep, Silent),
        Category::Bounce => (Keep, Notify),
        Category::Spam => (MarkSpam, Silent),
    };
    let ack = if category == Category::Human { AutoAck::Allowed } else { AutoAck::Never };
    Effects { ack, status, notice }
}
