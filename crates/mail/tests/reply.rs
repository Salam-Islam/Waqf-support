//! P1-T5c2 : clés des adresses de réponse signées (HMAC-SHA256), lues comme les secrets des boîtes. Clés de test
//! inventées, jamais une vraie clé.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use domain::ConversationId;
use domain::reply_token::{ReplySigner, format_reply_tag, parse_reply_tag};
use mail::SecretRefError;
use mail::reply::{ReplyKey, ReplyKeyError, ReplyKeys};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY_A: &str = "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f";
const KEY_B: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

fn dir(test: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("reply-keys").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn write(dir: &Path, name: &str, content: &str, mode: u32) -> TestResult {
    let path = dir.join(name);
    // Fichier en lecture seule (0440) : le remplacer, pas le réécrire (refusé hors de root, comme en CI).
    let _ = std::fs::remove_file(&path);
    std::fs::write(&path, content)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn conv() -> Result<ConversationId, Box<dyn std::error::Error>> {
    Ok(ConversationId::parse("01923456-789a-7bcd-8ef0-123456789abc")?)
}

/// Valeur attendue calculée hors du code : `printf 'r.waqf' | openssl dgst -sha256 -mac HMAC -macopt hexkey:0f…0f`.
#[test]
fn ac_p1_t5_signer_matches_hmac_sha256() -> TestResult {
    let key = ReplyKey::from_hex(KEY_A.as_bytes(), "reply_key")?;
    let hex: String = key.mac(b"r.waqf").iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "921b58f125bf3c8088ddd6aa0e5731810d2fe6db2310faf2322715baa16cb2d2");
    let upper = ReplyKey::from_hex(KEY_A.to_uppercase().as_bytes(), "reply_key")?;
    assert_eq!(upper.mac(b"r.waqf"), key.mac(b"r.waqf"));
    Ok(())
}

/// Fichier contrôlé comme les secrets des boîtes ; contenu de 64 caractères hexadécimaux exactement (fin de ligne
/// tolérée) ; sans `reply_key`, pas de clé ; `reply_key_previous` seule est refusée.
#[test]
fn ac_p1_t5_reply_key_file_checked() -> TestResult {
    let d = dir("checked")?;
    assert!(ReplyKeys::load(&d)?.is_none(), "aucune clé : le jeton est sauté");
    write(&d, "reply_key_previous", KEY_B, 0o440)?;
    assert_eq!(ReplyKeys::load(&d).err(), Some(ReplyKeyError::PreviousWithoutCurrent));
    std::fs::remove_file(d.join("reply_key_previous"))?;
    write(&d, "reply_key", &format!("{KEY_A}\n"), 0o440)?;
    assert!(ReplyKeys::load(&d)?.is_some());
    for bad in [&KEY_A[..63], &format!("{KEY_A}0"), &format!("+f{}", &KEY_A[2..]), &format!("0g{}", &KEY_A[2..])] {
        write(&d, "reply_key", bad, 0o440)?;
        assert_eq!(ReplyKeys::load(&d).err(), Some(ReplyKeyError::NotHex("reply_key")), "{bad}");
    }
    write(&d, "reply_key", KEY_A, 0o444)?;
    assert_eq!(ReplyKeys::load(&d).err(), Some(SecretRefError::WorldAccessible("reply_key".into()).into()));
    std::fs::remove_file(d.join("reply_key"))?;
    write(&d, "cible", KEY_A, 0o440)?;
    std::os::unix::fs::symlink(d.join("cible"), d.join("reply_key"))?;
    assert_eq!(ReplyKeys::load(&d).err(), Some(SecretRefError::NotRegular("reply_key".into()).into()));
    Ok(())
}

/// La clé précédente vérifie seulement : on signe toujours avec la courante ; sans elle, ses jetons sont refusés.
#[test]
fn ac_p1_t5_reply_key_rotation_accepts_previous() -> TestResult {
    let (a, b) = (|| ReplyKey::from_hex(KEY_A.as_bytes(), "reply_key"), || ReplyKey::from_hex(KEY_B.as_bytes(), "x"));
    let rotating = ReplyKeys::new(a()?, Some(b()?));
    let id = conv()?;
    let old_tag = format_reply_tag(&id, &b()?);
    let signed = format_reply_tag(&id, rotating.signer());
    assert_eq!(signed, format_reply_tag(&id, &a()?), "signé avec la clé courante");
    assert_ne!(signed, old_tag);
    assert_eq!(parse_reply_tag(&old_tag, &rotating.verifiers()), Some(id));
    assert_eq!(parse_reply_tag(&signed, &rotating.verifiers()), Some(id));
    let after = ReplyKeys::new(a()?, None);
    assert_eq!(parse_reply_tag(&old_tag, &after.verifiers()), None, "clé précédente retirée");
    Ok(())
}

#[test]
fn ac_p1_t5_reply_key_never_in_debug() -> TestResult {
    let keys = ReplyKeys::new(ReplyKey::from_hex(KEY_A.as_bytes(), "reply_key")?, None);
    let shown = format!("{keys:?}");
    assert!(shown.contains("<masquée>") && !shown.contains("0f") && !shown.contains("15"), "{shown}");
    Ok(())
}
