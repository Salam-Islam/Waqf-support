//! P0-T8a1 : le jeton d'une invitation est tiré de l'aléa secret du système et n'est conservé qu'en empreinte SHA-256 (INV-9).

use std::error::Error;

use data_encoding::BASE64URL_NOPAD;
use store::invitations::TokenHash;
use web::invitation::{invitation_token_hash, new_invitation_token};

#[test]
fn ac_p0_t8a_invitation_token_random_and_stored_hashed() -> Result<(), Box<dyn Error>> {
    let (a, hash_a) = new_invitation_token()?;
    let (b, hash_b) = new_invitation_token()?;
    assert_ne!(a.as_str(), b.as_str(), "deux invitations, deux jetons");
    assert_ne!(hash_a, hash_b);

    // 32 octets aléatoires, en base64url sans remplissage : 43 caractères, sans rien à échapper dans un lien.
    let raw: [u8; 32] = BASE64URL_NOPAD.decode(a.as_str().as_bytes())?.try_into().map_err(|_| "pas 32 octets")?;
    assert_eq!(a.as_str().len(), 43);
    assert_eq!(hash_a, TokenHash::of_token(&raw), "seule l'empreinte est enregistrée (SHA-256 vérifié dans store)");
    assert_eq!(invitation_token_hash(a.as_str()), Some(hash_a.clone()), "le lien reçu retrouve la même empreinte");

    for bad in ["", "abc", &"A".repeat(44), &format!("{}=", a.as_str()), &a.as_str().replace(|_| true, "!")] {
        assert_eq!(invitation_token_hash(bad), None, "{bad:?}");
    }
    assert!(!format!("{a:?}").contains(a.as_str()), "Debug ne montre pas le jeton");
    assert_eq!(format!("{hash_a:?}"), "TokenHash(<masquée>)");
    Ok(())
}
