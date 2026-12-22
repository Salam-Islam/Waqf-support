//! P1-T1 : types de la relève (lot borné, UID) et nom de secret sans traversée de chemin.

use domain::limits;
use domain::mailbox::{BatchRefused, FetchBatch, Fetched, ImapUid, SECRET_NAME_PREFIX, SecretName, UidValidity};
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn uid(n: u32) -> Result<ImapUid, &'static str> {
    ImapUid::new(n).ok_or("UID nul")
}

#[test]
fn ac_p1_t1_secret_name_rejects_traversal() {
    let base = ["", ".", "..", "../x", ".cache", "a/b", "/etc", "A", "a b", "é"];
    for bad in base.iter().map(|b| format!("mailbox-{b}")).chain([format!("mailbox-{}", "a".repeat(57))]) {
        assert!(SecretName::parse(&bad).is_err(), "{bad:?} accepté");
    }
    for good in [
        "mailbox-support.imap",
        "mailbox-imap_pass-2",
        "mailbox-a",
        "mailbox-a..b",
        &format!("mailbox-{}", "a".repeat(56)),
    ] {
        assert_eq!(SecretName::parse(good).map(|n| n.as_str().to_owned()), Ok(good.to_owned()));
    }
}

/// Relecture de l'architecte (PR #58) : une boîte ne désigne jamais un secret du serveur, qu'elle enverrait à son
/// serveur IMAP (hôte modifiable par un admin).
#[test]
fn ac_p1_t1_secret_name_never_server_secret() {
    for server in
        ["csrf_key", "csrf_key_previous", "db_password", "ip_hash_key", "migrator_password", "superuser_password"]
    {
        assert!(SecretName::parse(server).is_err(), "{server} accepté");
    }
}

proptest! {
    /// Aucun nom accepté ne peut sortir de `$CREDENTIALS_DIRECTORY` une fois joint à son chemin, ni désigner autre chose
    /// qu'un secret de boîte.
    #[test]
    fn prop_secret_name_stays_in_directory(input in "(mailbox-)?[a-z0-9_./-]{0,64}") {
        if let Ok(name) = SecretName::parse(&input) {
            let rest = name.as_str().strip_prefix(SECRET_NAME_PREFIX);
            prop_assert!(rest.is_some_and(|r| !r.is_empty() && !r.starts_with('.') && !r.contains('/')));
            prop_assert!(name.as_str().len() <= limits::SECRET_NAME_MAX_BYTES);
        }
    }
}

#[test]
fn ac_p1_t1_uid_and_validity_never_zero() {
    assert_eq!(ImapUid::new(0), None);
    assert_eq!(UidValidity::new(0), None);
    assert_eq!(ImapUid::new(u32::MAX).map(ImapUid::get), Some(u32::MAX));
}

#[test]
fn ac_p1_t1_fetch_batch_bounded() -> TestResult {
    let validity = UidValidity::new(1).ok_or("UIDVALIDITY nulle")?;
    // En nombre : 20 petits emails, le 21ᵉ attend le lot suivant.
    let mut batch = FetchBatch::new(validity);
    for n in 1..=u32::try_from(limits::INGEST_BATCH_MAX_MESSAGES)? {
        batch.push(Fetched::Message { uid: uid(n)?, raw: vec![b'x'; 10] }).map_err(|e| format!("{e:?}"))?;
    }
    assert_eq!(batch.push(Fetched::Message { uid: uid(100)?, raw: vec![] }), Err(BatchRefused::Full));
    // En octets : le premier email est toujours admis, le suivant seulement s'il tient dans les 32 Mio.
    let mut batch = FetchBatch::new(validity);
    let big = limits::MAX_RAW_EMAIL_BYTES;
    batch.push(Fetched::Message { uid: uid(1)?, raw: vec![0; big] }).map_err(|e| format!("{e:?}"))?;
    let rest = limits::INGEST_BATCH_MAX_BYTES - big;
    assert_eq!(batch.push(Fetched::Message { uid: uid(2)?, raw: vec![0; rest + 1] }), Err(BatchRefused::Full));
    batch.push(Fetched::Message { uid: uid(3)?, raw: vec![0; rest] }).map_err(|e| format!("{e:?}"))?;
    // UID strictement croissants.
    assert_eq!(batch.push(Fetched::TooLarge { uid: uid(3)?, size: 1 }), Err(BatchRefused::UidNotIncreasing));
    Ok(())
}

/// Un `Message` au-delà de la limite ne voyage jamais dans un lot : il devient `TooLarge`.
#[test]
fn ac_p1_t1_oversized_message_becomes_too_large() -> TestResult {
    let mut batch = FetchBatch::new(UidValidity::new(1).ok_or("UIDVALIDITY nulle")?);
    let raw = vec![0; limits::MAX_RAW_EMAIL_BYTES + 1];
    batch.push(Fetched::Message { uid: uid(1)?, raw }).map_err(|e| format!("{e:?}"))?;
    let size = u64::try_from(limits::MAX_RAW_EMAIL_BYTES + 1)?;
    assert_eq!(batch.items(), [Fetched::TooLarge { uid: uid(1)?, size }]);
    Ok(())
}

/// P2-T10 : le mode d'envoi d'une boîte ne connaît que deux mots, ceux de la colonne `mailboxes.send_mode`.
#[test]
fn ac_p2_t10_send_mode_parses_known_words_only() {
    use domain::mailbox::SendMode;
    assert_eq!(SendMode::parse("live"), Ok(SendMode::Live));
    assert_eq!(SendMode::parse("parallel"), Ok(SendMode::Parallel));
    for bad in ["", "Live", "PARALLEL", "off", "on", " live", "parallel "] {
        assert!(SendMode::parse(bad).is_err(), "{bad:?} accepté");
    }
    for mode in [SendMode::Live, SendMode::Parallel] {
        assert_eq!(SendMode::parse(mode.as_str()), Ok(mode), "aller-retour de {mode:?}");
    }
}
