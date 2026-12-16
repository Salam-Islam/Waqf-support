//! ADR 0017 : le TLS sortant (IMAP et SMTP) passe par aws-lc-rs et propose d'abord l'échange de clés post-quantique.

use rustls::{NamedGroup, RootCertStore};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Le premier groupe proposé au serveur est X25519MLKEM768 (hybride classique + post-quantique) ; X25519 reste en repli.
#[test]
fn ac_p1_t1b_tls_prefers_post_quantum() -> TestResult {
    let config = mail::imap::tls_with_roots(RootCertStore::empty())?;
    let groups: Vec<NamedGroup> = config.crypto_provider().kx_groups.iter().map(|g| g.name()).collect();
    assert_eq!(groups.first(), Some(&NamedGroup::X25519MLKEM768), "groupes proposés : {groups:?}");
    assert!(groups.contains(&NamedGroup::X25519), "repli classique absent : {groups:?}");
    Ok(())
}
