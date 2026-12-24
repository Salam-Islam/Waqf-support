//! Fichiers joints à une demande du formulaire (P3-T3d, SPEC F-WIDGET-3) : annoncés avec la demande (nom et taille), puis lus à
//! la suite. Le nombre et le poids se jugent sur l'annonce, avant de recevoir un seul octet ; le format, sur le contenu.

use std::fmt;

use crate::attachment::{FileKind, FileName, outgoing_kind};
use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FilesError {
    /// Plus de `WIDGET_MAX_ATTACHMENTS` fichiers, ou de `WIDGET_MAX_ATTACHMENTS_BYTES` en tout.
    #[error("trop de fichiers, ou trop lourds")]
    Limit,
    /// Vide, ou ni JPEG, ni PNG, ni GIF, ni WebP, ni PDF d'après son contenu.
    #[error("fichier refusé")]
    Refused,
    /// Le contenu reçu n'a pas la taille annoncée.
    #[error("contenu incomplet ou trop long")]
    Mismatch,
}

/// Fichiers annoncés, en nombre et poids admis. `Default` : aucun.
#[derive(Default)]
pub struct AnnouncedFiles {
    files: Vec<(String, usize)>,
    total: usize,
}

impl AnnouncedFiles {
    /// Nom donné par le navigateur et taille en octets de chaque fichier, dans l'ordre des contenus.
    pub fn parse(files: Vec<(String, usize)>) -> Result<Self, FilesError> {
        let total = files.iter().fold(0_usize, |total, (_, size)| total.saturating_add(*size));
        if files.len() > limits::WIDGET_MAX_ATTACHMENTS || total > limits::WIDGET_MAX_ATTACHMENTS_BYTES {
            return Err(FilesError::Limit);
        }
        if files.iter().any(|(_, size)| *size == 0) {
            return Err(FilesError::Refused);
        }
        Ok(Self { files, total })
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Octets attendus après la demande.
    pub fn total(&self) -> usize {
        self.total
    }

    /// Découpe `content`, les fichiers bout à bout, et reconnaît chacun à son contenu, jamais à son nom.
    pub fn read(self, content: &[u8]) -> Result<Vec<ContactFile>, FilesError> {
        if content.len() != self.total {
            return Err(FilesError::Mismatch);
        }
        let mut rest = content;
        let mut read = Vec::new();
        for (name, size) in self.files {
            let (content, after) = rest.split_at_checked(size).ok_or(FilesError::Mismatch)?;
            let kind = outgoing_kind(content).map_err(|_| FilesError::Refused)?;
            read.push(ContactFile { name: FileName::clean(Some(&name), kind), kind, content: content.to_vec() });
            rest = after;
        }
        Ok(read)
    }
}

/// Fichier admis : nom nettoyé, format de la liste fermée. `Debug` ne montre ni le nom ni le contenu.
#[derive(Clone, PartialEq, Eq)]
pub struct ContactFile {
    name: FileName,
    kind: FileKind,
    content: Vec<u8>,
}

impl ContactFile {
    pub fn name(&self) -> &FileName {
        &self.name
    }

    pub fn kind(&self) -> FileKind {
        self.kind
    }

    pub fn content(&self) -> &[u8] {
        &self.content
    }
}

impl fmt::Debug for ContactFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContactFile({:?}, {} octets)", self.kind, self.content.len())
    }
}
