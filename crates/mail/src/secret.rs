//! Secret d'une boîte mail (mot de passe d'application IMAP/SMTP), lu dans `$CREDENTIALS_DIRECTORY` (systemd) par son
//! seul nom (`mailboxes.secret_ref`). Pas de repli sur une variable d'environnement (lisible dans `/proc/<pid>/environ`).
//! Les erreurs nomment le secret, jamais sa valeur.

use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use domain::limits;
use domain::mailbox::SecretName;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecretRefError {
    #[error("secret « {0} » introuvable ou illisible")]
    Missing(String),
    #[error("secret « {0} » : ni lien symbolique ni dossier, un fichier ordinaire est exigé")]
    NotRegular(String),
    #[error("secret « {0} » accessible aux autres utilisateurs (droits « autres » non nuls)")]
    WorldAccessible(String),
    #[error("secret « {0} » vide ou plus grand que la limite")]
    BadSize(String),
    #[error("secret « {0} » remplacé pendant sa lecture")]
    Replaced(String),
}

/// Un secret dont le fichier a été trouvé valide au démarrage. Relu à chaque usage, avec les mêmes contrôles,
/// pour suivre une rotation sans redémarrer.
#[derive(Debug)]
pub struct SecretRef {
    name: SecretName,
    dir: PathBuf,
}

/// La valeur d'un secret. Ni `Clone`, ni `Display`, ni `Serialize` ; `Debug` la masque.
/// Pas d'effacement de la mémoire pour l'instant (`zeroize`, ADR 0015 en préparation).
pub struct Secret(Vec<u8>);

impl Secret {
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<masqué>)")
    }
}

impl SecretRef {
    /// Au démarrage : le secret nommé existe, est un fichier ordinaire, n'est pas accessible aux « autres » et a une
    /// taille admise. Un démarrage avec un secret manquant échoue tout de suite, pas à la première relève.
    pub fn check(name: SecretName, credentials_dir: &Path) -> Result<Self, SecretRefError> {
        let secret = Self { dir: credentials_dir.to_owned(), name };
        secret.read().map(|_| secret)
    }

    pub fn name(&self) -> &SecretName {
        &self.name
    }

    /// Les espaces et retours à la ligne au début et à la fin sont retirés (OPERATIONS : secrets « sans espace final »).
    /// Lit le secret sans course : le fichier **ouvert** (fstat) doit être celui contrôlé par son chemin (même `dev` et
    /// même `ino`), un fichier ordinaire aux droits admis, et la lecture s'arrête à la limite + 1 octet.
    pub fn read(&self) -> Result<Secret, SecretRefError> {
        // Celui que pose `mailbox-secret.sh` (P2-T38c) passe avant celui monté seul, parfois vide. Cherché à chaque lecture : posé
        // pendant que la boîte est relevée, il sert à la connexion suivante.
        let name = self.name.as_str();
        let placed = self.dir.join("mailboxes").join(name);
        let path = if fs::symlink_metadata(&placed).is_ok() { placed } else { self.dir.join(name) };
        read_file(&path, name)
    }
}

/// Lecture d'un fichier de secret nommé `name` (boîtes mail, clés de réponse) : mêmes contrôles pour tous.
pub(crate) fn read_file(path: &Path, name: &str) -> Result<Secret, SecretRefError> {
    let name = || name.to_owned();
    let by_path = fs::symlink_metadata(path).map_err(|_| SecretRefError::Missing(name()))?;
    inspect(&by_path).map_err(|e| e(name()))?;
    let file = File::open(path).map_err(|_| SecretRefError::Missing(name()))?;
    let opened = file.metadata().map_err(|_| SecretRefError::Missing(name()))?;
    if (opened.dev(), opened.ino()) != (by_path.dev(), by_path.ino()) {
        return Err(SecretRefError::Replaced(name()));
    }
    inspect(&opened).map_err(|e| e(name()))?;
    let mut value = Vec::new();
    let max = u64::try_from(limits::SECRET_FILE_MAX_BYTES).unwrap_or(u64::MAX);
    file.take(max.saturating_add(1)).read_to_end(&mut value).map_err(|_| SecretRefError::Missing(name()))?;
    let trimmed = value.trim_ascii();
    if trimmed.is_empty() || value.len() > limits::SECRET_FILE_MAX_BYTES {
        return Err(SecretRefError::BadSize(name()));
    }
    Ok(Secret(trimmed.to_vec()))
}

/// Contrôles communs au chemin et au fichier ouvert.
fn inspect(meta: &Metadata) -> Result<(), fn(String) -> SecretRefError> {
    if !meta.file_type().is_file() {
        return Err(SecretRefError::NotRegular);
    }
    if meta.permissions().mode() & 0o007 != 0 {
        return Err(SecretRefError::WorldAccessible);
    }
    let size = usize::try_from(meta.len()).unwrap_or(usize::MAX);
    if !(1..=limits::SECRET_FILE_MAX_BYTES).contains(&size) {
        return Err(SecretRefError::BadSize);
    }
    Ok(())
}
