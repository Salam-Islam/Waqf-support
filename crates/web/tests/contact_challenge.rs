//! P3-T1a : preuve de travail du formulaire de contact avec les vrais HMAC-SHA256 et SHA-256. Le défi et sa solution
//! attendus viennent d'un calcul indépendant (Python, `hmac` et `hashlib`) : le navigateur devra trouver les mêmes.

use std::time::Duration;

use domain::proof_of_work::{Difficulty, ProofError, issue, verify};
use domain::{Timestamp, limits};
use web::IpHashKey;
use web::contact_challenge::ChallengeKey;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CHALLENGE: &str = "v1.07070707070707070707070707070707.1798000600000000.16.2602e2718674c5e348bfb85e87c08199";
const SOLUTION: u64 = 57699;

fn key(byte: &str) -> Result<ChallengeKey, Box<dyn std::error::Error>> {
    Ok(ChallengeKey::derive(&IpHashKey::from_hex(&byte.repeat(32))?).ok_or("clé refusée")?)
}

#[test]
fn ac_p3_t1_pow_matches_independent_vector() -> TestResult {
    let (key, now) = (key("11")?, Timestamp::from_unix_micros(1_798_000_000_000_000)?);
    assert_eq!(issue([7; 16], Difficulty::default(), now, &key)?, CHALLENGE);
    let solved = verify(CHALLENGE, &SOLUTION.to_string(), now, &key)?;
    assert_eq!(solved.expires_at(), now.checked_add(limits::WIDGET_POW_VALIDITY)?);
    // Première solution du calcul indépendant : la précédente ne suffit pas.
    assert_eq!(verify(CHALLENGE, &(SOLUTION - 1).to_string(), now, &key), Err(ProofError::Unsolved));
    let late = now.checked_add(limits::WIDGET_POW_VALIDITY + Duration::from_micros(1))?;
    assert_eq!(verify(CHALLENGE, &SOLUTION.to_string(), late, &key), Err(ProofError::Expired));
    Ok(())
}

/// Un autre serveur (autre `ip_hash_key`) n'accepte pas nos défis ; la clé ne se lit pas dans un journal.
#[test]
fn ac_p3_t1_pow_key_is_per_server_and_masked() -> TestResult {
    let now = Timestamp::from_unix_micros(1_798_000_000_000_000)?;
    assert_eq!(verify(CHALLENGE, &SOLUTION.to_string(), now, &key("22")?), Err(ProofError::Invalid));
    assert_eq!(format!("{:?}", key("11")?), "ChallengeKey(<masquée>)");
    Ok(())
}
