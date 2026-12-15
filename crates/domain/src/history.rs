//! Historique d'une adresse email (P1-T15, SPEC F-CONV-2) : quelle autre demande de la même personne est un doublon
//! possible de la demande lue, et laquelle demande une confirmation avant d'envoyer une réponse (P1-T15c).

use crate::{AgentId, Timestamp, limits};

/// Pourquoi une autre demande de la même personne fait confirmer l'envoi d'une réponse (P1-T15c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendWarning {
    /// Assignée à un autre agent : il est peut-être en train de lui répondre.
    AssignedElsewhere,
    /// Une réponse y attend son envoi : la personne va déjà recevoir quelque chose.
    ReplyQueued,
}

/// Une autre demande de la même personne, vue au moment d'envoyer une réponse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtherForSend {
    /// Ouverte, en attente ou en pause.
    pub in_progress: bool,
    /// Demande d'un contact provisoire : rien ne prouve que c'est la même personne.
    pub unconfirmed: bool,
    pub assignee: Option<AgentId>,
    pub reply_queued: bool,
}

/// L'autre demande fait-elle confirmer l'envoi de `me` ? Seulement si elle est en cours et d'adresse confirmée ;
/// une réponse en file l'emporte sur l'assignation (c'est le risque le plus concret : deux emails).
#[must_use]
pub fn send_warning(other: OtherForSend, me: AgentId) -> Option<SendWarning> {
    if !other.in_progress || other.unconfirmed {
        return None;
    }
    if other.reply_queued {
        return Some(SendWarning::ReplyQueued);
    }
    other.assignee.filter(|agent| *agent != me).map(|_| SendWarning::AssignedElsewhere)
}

/// Doublon possible : l'autre demande a été reçue à moins de `limits::DUPLICATE_WINDOW` de celle-ci, ou porte le
/// même objet une fois retirés les préfixes de réponse et de transfert, la casse et les espaces en trop.
/// Un objet vide ne ressemble à rien.
#[must_use]
pub fn possible_duplicate(this: (Timestamp, &str), other: (Timestamp, &str)) -> bool {
    let (early, late) = if this.0 <= other.0 { (this.0, other.0) } else { (other.0, this.0) };
    if late.duration_since(early).is_some_and(|gap| gap <= limits::DUPLICATE_WINDOW) {
        return true;
    }
    let (a, b) = (bare_subject(this.1), bare_subject(other.1));
    !a.is_empty() && a == b
}

/// Préfixes de réponse ou de transfert retirés en tête d'objet (suivis de « : »).
const PREFIXES: [&str; 6] = ["re", "fw", "fwd", "tr", "aw", "رد"];

/// Objet sans préfixes de tête, en minuscules, espaces réduits à un seul.
fn bare_subject(subject: &str) -> String {
    let mut rest = subject.trim();
    while let Some((head, tail)) = rest.split_once(':') {
        if !PREFIXES.contains(&head.trim().to_lowercase().as_str()) {
            break;
        }
        rest = tail.trim_start();
    }
    rest.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hours: i64) -> Timestamp {
        Timestamp::from_unix_micros(1_796_000_000_000_000 + hours * 3_600_000_000).unwrap()
    }

    #[test]
    fn ac_p1_t15_send_warning_only_for_confirmed_in_progress_requests() {
        let me = AgentId::parse("00000000-0000-7000-8000-000000000001").unwrap();
        let other = AgentId::parse("00000000-0000-7000-8000-000000000002").unwrap();
        let base = OtherForSend { in_progress: true, unconfirmed: false, assignee: None, reply_queued: false };
        assert_eq!(send_warning(base, me), None, "non assignée, rien en file");
        assert_eq!(send_warning(OtherForSend { assignee: Some(me), ..base }, me), None, "assignée à moi");
        let elsewhere = OtherForSend { assignee: Some(other), ..base };
        assert_eq!(send_warning(elsewhere, me), Some(SendWarning::AssignedElsewhere));
        let queued = OtherForSend { reply_queued: true, ..base };
        assert_eq!(send_warning(queued, me), Some(SendWarning::ReplyQueued));
        assert_eq!(send_warning(OtherForSend { assignee: Some(other), ..queued }, me), Some(SendWarning::ReplyQueued));
        assert_eq!(send_warning(OtherForSend { assignee: Some(me), ..queued }, me), Some(SendWarning::ReplyQueued));
        // Terminée, ou d'une adresse non confirmée : jamais.
        for done in [OtherForSend { in_progress: false, ..elsewhere }, OtherForSend { in_progress: false, ..queued }] {
            assert_eq!(send_warning(done, me), None);
        }
        for unsure in [OtherForSend { unconfirmed: true, ..elsewhere }, OtherForSend { unconfirmed: true, ..queued }] {
            assert_eq!(send_warning(unsure, me), None);
        }
    }

    #[test]
    fn ac_p1_t15_possible_duplicate_within_window_or_same_subject() {
        // Reçues à moins de 24 h, dans un sens comme dans l'autre.
        assert!(possible_duplicate((at(0), "a"), (at(23), "b")));
        assert!(possible_duplicate((at(23), "a"), (at(0), "b")));
        assert!(possible_duplicate((at(0), "a"), (at(24), "b")), "24 h pile compte encore");
        assert!(!possible_duplicate((at(0), "a"), (at(25), "b")));
        assert!(!possible_duplicate((at(25), "a"), (at(0), "b")));
        // Même objet, quel que soit l'écart.
        assert!(possible_duplicate((at(0), "Horaires faux"), (at(500), "RE: Fwd:  horaires   FAUX ")));
        assert!(possible_duplicate((at(0), "tr: Horaires"), (at(500), "Fw:horaires")));
        assert!(possible_duplicate((at(0), "رد: الأذان"), (at(500), "الأذان")));
        assert!(!possible_duplicate((at(0), "Horaires faux"), (at(500), "Horaires justes")));
        // Un préfixe seul ne se retire qu'en tête ; un objet vide (ou fait de préfixes) ne ressemble à rien.
        assert!(!possible_duplicate((at(0), "Horaires re: faux"), (at(500), "Horaires faux")));
        assert!(!possible_duplicate((at(0), ""), (at(500), "  ")));
        assert!(!possible_duplicate((at(0), "Re:"), (at(500), "Fwd:")));
        // « reçu » commence par « re » sans être un préfixe.
        assert!(!possible_duplicate((at(0), "reçu"), (at(500), "çu")));
    }
}
