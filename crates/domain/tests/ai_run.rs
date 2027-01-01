//! P6-T5b2 : mots fermés d'un passage de l'IA. La base refuse tout autre mot : les deux listes doivent rester égales.

use std::collections::BTreeSet;

use domain::ai_run::{Proposal, Reason, SandboxQuestion, SandboxQuestionError, borrows};
use domain::{AiRunId, AiSandboxId, IdError, limits};

/// Chaque raison se relit, et la base n'en connaît pas d'autre.
#[test]
fn ac_p6_t5_reasons_match_the_database() {
    // La dernière migration qui les écrit, pour `ai_runs` puis `ai_sandbox`.
    let sql = include_str!("../../store/migrations/0203_ai_topics.sql");
    let lists: Vec<&str> = sql.split("reason IN (").skip(1).filter_map(|rest| rest.split(')').next()).collect();
    assert_eq!(lists.len(), 2);
    for list in lists {
        let known: BTreeSet<&str> = list.split(',').map(|word| word.trim().trim_matches('\'')).collect();
        assert_eq!(known, Reason::ALL.map(Reason::as_str).into());
    }
    let sql = include_str!("../../store/migrations/0161_ai_runs.sql");
    for reason in Reason::ALL {
        assert_eq!(Reason::parse(reason.as_str()), Some(reason));
    }
    assert_eq!(Reason::parse("autre"), None);
    assert!(sql.contains("proposal IN ('answer', 'question')"));
    assert_eq!([Proposal::Answer, Proposal::Question].map(Proposal::as_str), ["answer", "question"]);
}

#[test]
fn ac_p6_t5_run_id_read_back() {
    let id = "0190a8f0-0000-7000-8000-0000000000e1";
    assert_eq!(AiRunId::parse(id).map(|id| id.as_uuid().to_string()), Ok(id.to_owned()));
    assert_eq!(AiRunId::parse("x"), Err(IdError::Malformed));
}

/// Une réponse vient d'un brouillon si elle en reprend huit mots de suite, ou tout quand il est plus court.
#[test]
fn ac_p6_t5_reply_borrows_from_a_draft() {
    let draft = "Un deux trois, quatre cinq **six** sept huit neuf.";
    for (sent, from) in [
        (draft, true),
        ("Salam ! UN DEUX TROIS QUATRE CINQ SIX SEPT HUIT", true),
        ("deux trois quatre cinq six sept huit neuf dix", true),
        ("un deux trois quatre cinq six sept", false),
        ("un deux trois quatre autre cinq six sept huit neuf", false),
        ("", false),
    ] {
        assert_eq!(borrows(sent, draft), from, "{sent}");
    }
    assert!(borrows("Bonjour. Quel modèle ? Merci", "Quel modele"));
    assert!(!borrows("Quel écran ?", "Quel modèle ?"));
    assert!(borrows("السلام عليكم، افصل الشاشة", "افصل الشاشة."));
    assert!(!borrows("Bonjour", " … "), "aucun mot : rien à reprendre");
}

/// Question d'un essai : entre 1 et 2 000 caractères, blancs de bord et caractères nuls retirés.
#[test]
fn ac_p6_t7_question_is_bounded() {
    let parse = |text: &str| SandboxQuestion::parse(text).map(|q| q.as_str().to_owned());
    assert_eq!(parse(" Mon écran\r\nest noir\0 "), Ok("Mon écran\nest noir".to_owned()));
    assert_eq!(parse(" \n\0"), Err(SandboxQuestionError::Empty));
    let most = "ش".repeat(limits::AI_SANDBOX_QUESTION_MAX_CHARS);
    assert_eq!(parse(&most), Ok(most.clone()));
    assert_eq!(parse(&format!("{most}ش")), Err(SandboxQuestionError::TooLong));
    // Le journal n'en dit que la taille.
    assert_eq!(format!("{:?}", SandboxQuestion::parse("secret")), "Ok(SandboxQuestion(6 octets))");
    let sql = include_str!("../../store/migrations/0201_ai_sandbox.sql");
    assert!(sql.contains(&format!("BETWEEN 1 AND {}", limits::AI_SANDBOX_QUESTION_MAX_CHARS)));
    let id = "0190a8f0-0000-7000-8000-0000000000e1";
    assert_eq!(AiSandboxId::parse(id).map(|id| id.as_uuid().to_string()), Ok(id.to_owned()));
}

#[test]
fn ac_p6_t3_text_id_reads_back() {
    let id = "0190a8f0-0000-7000-8000-000000000001";
    assert_eq!(domain::AiTextId::parse(id).map(|id| id.as_uuid().to_string()), Ok(id.to_owned()));
}

#[test]
fn ac_p6_t3_text_kind_reads_back() {
    use domain::ai_run::TextKind;
    for kind in [TextKind::Message, TextKind::Reply, TextKind::Summary] {
        assert_eq!(TextKind::parse(kind.as_str()), Some(kind));
    }
    assert_eq!(TextKind::parse("autre"), None);
}
