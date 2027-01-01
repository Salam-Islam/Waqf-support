//! Tâche `effacement` (P2-T8b) : ce qui suit l'effacement d'un contact, hors de sa transaction.
//!
//! 1. **Liste hors base** : chaque contact effacé et chaque empreinte de brut effacé est ajouté, une ligne signée par
//!    entrée (aucune donnée personnelle ; signature HMAC par une sous-clé d'un secret de l'application), au fichier
//!    `<blob_dir>/erasures.list` (0600), synchronisé sur le disque avant d'être noté en base. Ce fichier n'est pas dans
//!    l'export de la base : une base restaurée d'avant l'effacement le retrouve. Une ligne mal signée est ignorée.
//!    Pleine (`ERASURE_LIST_MAX_BYTES`), elle refuse l'ajout avec une alerte et se rejoue toujours.
//! 2. **Rejeu** : tout identifiant de la liste dont le contact existe sans être effacé (base restaurée) est effacé de
//!    nouveau, avec la ligne d'audit `contact.erasure.replayed`, dans l'ordre de la liste. Un refus passager (réponse en
//!    file, email pas encore traité) est sauté et repris au passage suivant ; refusé `ERASURE_BUSY_ALERT_PASSES` passages
//!    de suite, il lève une alerte. Un échec durable sur un contact est sauté avec une alerte, sans arrêter le reste.
//!    Puis les empreintes de bruts : remises en base, et tout brut enregistré qui en porte une est purgé.
//! 3. **Fiches liées** : les fiches « ombres » notées par un effacement (`store::erasure::followups`) sont effacées à la suite,
//!    au plus `ERASURE_FOLLOWUPS_MAX` par passage, avec la ligne d'audit `contact.erasure.followup` ; une fiche refusée ou en
//!    échec passe derrière les autres. La liste hors base n'y sert pas : inutilisable, elle ne les retient pas.
//! 4. **Stockage** : les contenus mis de côté par l'effacement (bruts purgés, pièces jointes et copies) sont supprimés
//!    s'ils ne servent plus à rien.
//!
//! La relève et le traitement attendent le premier passage (`Verdict::wait`) : sinon une base restaurée relirait et
//! traiterait des emails effacés. Une liste inutilisable ne les retient pas (l'association n'aurait plus de support,
//! alors qu'elle ne sert qu'après une restauration), ni une base qui refuse le passage plusieurs fois de suite sans être
//! coupée : `/tasksz` le dit jusqu'à la réparation (relecture de la PR 321).
//!
//! Les journaux ne citent que des nombres, jamais un identifiant ni une empreinte.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use domain::Timestamp;
use domain::authz::CanErasePerson;
use domain::limits;
use domain::ports::{BlobError, BlobStore, Clock, RawSha256};
use store::conversation::RepoError;
use store::erasure::{self, ErasureError, ListEntry, ListKey};

use crate::pass_log::{self, Task};
use crate::reception::Pause;

/// Nom du fichier de la liste, dans le dossier des bruts.
pub const LIST_FILE: &str = "erasures.list";
/// Noms rendus par `/tasksz` : dernier passage en échec (liste inutilisable ou pleine, lignes ignorées, base, contact en
/// échec), ou liste refaite il y a moins d'une heure ; message en service venu d'un brut effacé.
pub const BROKEN: &str = "effacement_en_panne";
pub const REVIVED: &str = "efface_revenu";

/// Ce que le reste du service lit de la tâche : le premier passage est fait, le dernier est en échec, la liste a été
/// refaite il y a moins d'une heure (passages restants), des effacés sont revenus.
#[derive(Debug, Default)]
pub struct Verdict {
    settled: AtomicBool,
    failures: AtomicU32,
    broken: AtomicBool,
    relisted: AtomicU32,
    revived: AtomicU32,
}

impl Verdict {
    /// Publie l'issue d'un passage. Il ouvre la relève et le traitement s'il est allé au bout, ou si seule la liste est
    /// inutilisable. La base le refuse : au `ERASURE_GATE_MAX_FAILURES`e échec seulement (une ligne corrompue ne doit pas
    /// arrêter le support pour toujours) ; une coupure ne compte pas. Sans la liste, le compte des revenus est partiel :
    /// il ne baisse pas ; sans la base, le dernier connu reste.
    pub fn set(&self, outcome: &Result<Pass, PassError>) {
        match outcome {
            Ok(done) => self.revived.store(done.revived, Ordering::Relaxed),
            Err(PassError::List { revived, .. }) => {
                self.revived.fetch_max(*revived, Ordering::Relaxed);
            }
            Err(PassError::Store(error)) if outage(error) => {}
            Err(PassError::Store(_) | PassError::Blob(_)) => {
                self.failures.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.relisted.store(self.relisted.load(Ordering::Relaxed).saturating_sub(1), Ordering::Relaxed);
        if outcome.as_ref().is_ok_and(|done| done.relisted > 0) {
            self.lost();
        }
        self.broken.store(!outcome.as_ref().is_ok_and(Pass::sound), Ordering::Relaxed);
        if matches!(outcome, Ok(_) | Err(PassError::List { .. }))
            || self.failures.load(Ordering::Relaxed) >= limits::ERASURE_GATE_MAX_FAILURES
        {
            self.settled.store(true, Ordering::Relaxed);
        }
    }

    /// Une liste perdue vient d'être refaite : l'alarme reste, même si la suite du passage a échoué.
    fn lost(&self) {
        self.relisted.store(limits::ERASURE_RELIST_ALERT_PASSES, Ordering::Relaxed);
    }

    pub fn broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed) || self.relisted.load(Ordering::Relaxed) > 0
    }

    pub fn revived(&self) -> u32 {
        self.revived.load(Ordering::Relaxed)
    }

    /// Attend le premier passage ; `false` si l'arrêt est demandé avant. Écrit sans négation : une pause qui rend la main
    /// tout de suite (arrêt demandé) termine toujours l'attente, elle ne la relance jamais.
    pub async fn wait<P: Pause>(&self, pause: &mut P) -> bool {
        loop {
            if self.settled.load(Ordering::Relaxed) {
                return true;
            }
            if pause.pause(limits::ERASURE_GATE_POLL_INTERVAL).await {
                continue;
            }
            return false;
        }
    }
}

/// Base injoignable ou qui s'arrête (sans code, connexion perdue, arrêt, plus de place) : elle reviendra.
pub(crate) fn outage(error: &RepoError) -> bool {
    match error {
        RepoError::Database { sqlstate: None } => true,
        RepoError::Database { sqlstate: Some(code) } => {
            code.starts_with("08") || matches!(code.as_str(), "57P01" | "57P02" | "57P03" | "53300")
        }
        _ => false,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ListError {
    #[error("liste des effacements illisible ou non écrite")]
    Io,
    /// Plus grande que `ERASURE_LIST_MAX_BYTES`, ou le deviendrait : ni ajout, ni lecture d'une liste tronquée.
    #[error("liste des effacements trop grande")]
    TooLarge,
    /// Pas de clé de signature (secret illisible) : la liste n'est ni écrite ni rejouée.
    #[error("liste des effacements sans clé")]
    NoKey,
}

#[derive(Debug, thiserror::Error)]
pub enum PassError {
    /// `revived` : messages revenus comptés sans la liste (empreintes de la base seulement).
    #[error("{error}")]
    List { error: ListError, revived: u32 },
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Blob(#[from] BlobError),
}

impl From<ListError> for PassError {
    fn from(error: ListError) -> Self {
        Self::List { error, revived: 0 }
    }
}

impl From<std::io::Error> for ListError {
    fn from(_: std::io::Error) -> Self {
        Self::Io
    }
}

/// La liste des contacts et des bruts effacés, hors de la base ; chaque ligne est signée (`ListKey`).
#[derive(Debug, Clone)]
pub struct ErasureList {
    path: PathBuf,
    key: Option<ListKey>,
}

impl ErasureList {
    #[must_use]
    pub fn in_dir(dir: &Path, key: Option<ListKey>) -> Self {
        Self { path: dir.join(LIST_FILE), key }
    }

    fn key(&self) -> Result<&ListKey, ListError> {
        self.key.as_ref().ok_or(ListError::NoKey)
    }

    /// Ajoute ces entrées en fin de fichier (créé en 0600, dans le dossier des bruts déjà vérifié au démarrage :
    /// rien pour les « autres »), puis synchronise le fichier et son dossier (comme `FsBlobStore::delete`) : au
    /// retour, elles sont sur le disque, et le nom du fichier créé survit à une coupure. Une dernière ligne coupée
    /// (écriture interrompue) ne mange pas la première ajoutée : un saut de ligne la précède. Un ajout qui ferait dépasser
    /// `ERASURE_LIST_MAX_BYTES` est refusé en entier : la liste reste lisible.
    pub fn append(&self, entries: &[ListEntry]) -> Result<(), ListError> {
        let key = self.key()?;
        let dir = self.path.parent().ok_or(ListError::Io)?;
        let mut text: String = entries.iter().map(|entry| format!("{}\n", key.seal(*entry))).collect();
        let mut file = OpenOptions::new().read(true).append(true).create(true).mode(0o600).open(&self.path)?;
        let size = file.metadata()?.len();
        if size > 0 {
            let mut last = [0_u8; 1];
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
            if last != *b"\n" {
                text.insert(0, '\n');
            }
        }
        let grown = usize::try_from(size).unwrap_or(usize::MAX).saturating_add(text.len());
        if grown > limits::ERASURE_LIST_MAX_BYTES {
            return Err(ListError::TooLarge);
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        File::open(dir)?.sync_all()?;
        Ok(())
    }

    /// Les entrées de la liste (vide si elle n'existe pas encore) et le nombre de lignes ignorées : illisibles ou
    /// mal signées.
    pub fn read(&self) -> Result<(Vec<ListEntry>, usize), ListError> {
        let key = self.key()?;
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok((Vec::new(), 0)),
            Err(_) => return Err(ListError::Io),
        };
        let max = u64::try_from(limits::ERASURE_LIST_MAX_BYTES).unwrap_or(u64::MAX);
        let mut text = String::new();
        file.take(max.saturating_add(1)).read_to_string(&mut text)?;
        if text.len() > limits::ERASURE_LIST_MAX_BYTES {
            return Err(ListError::TooLarge);
        }
        let mut entries = Vec::new();
        let mut unreadable = 0;
        for line in text.lines().filter(|line| !line.is_empty()) {
            match key.open(line) {
                Some(entry) => entries.push(entry),
                None => unreadable += 1,
            }
        }
        Ok((entries, unreadable))
    }
}

/// Ce qu'un passage a fait : lignes copiées dans la liste, contacts effacés de nouveau et empreintes remises en base, fiches
/// liées effacées à la suite, contacts refusés pour l'instant (réponse en file, email en cours, conflit de verrou) ou
/// en échec durable, contenus vérifiés ; et ce qui demande quelqu'un : lignes de la liste ignorées, entrées refusées par
/// une liste pleine, entrées perdues par la liste et à y réécrire, messages en service venus d'un brut effacé.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pass {
    pub listed: usize,
    pub replayed: usize,
    pub followed: usize,
    pub busy: usize,
    pub failed: usize,
    pub cleaned: usize,
    pub ignored: usize,
    pub refused: usize,
    pub relisted: usize,
    pub revived: u32,
}

impl Pass {
    /// Rien n'a échoué ni été laissé de côté (un refus passager se reprend tout seul, un revenu a sa propre alerte).
    fn sound(&self) -> bool {
        self.failed == 0 && self.ignored == 0 && self.refused == 0 && self.relisted == 0
    }

    /// Éléments traités, annoncés sur la ligne « passage ».
    pub fn items(&self) -> usize {
        self.listed + self.replayed + self.followed + self.cleaned
    }
}

/// Un passage : liste et rejeu, puis stockage. Un échec de la liste (illisible, trop grande, sans clé, base) n'arrête
/// pas la suppression des fichiers, ni, si la base répond, la purge des bruts et le compte des revenus d'après ses propres
/// empreintes : il est rendu à la fin (passage en échec, refait au suivant). Un contact retardé ou
/// en échec durable, ou un fichier qui résiste, est journalisé et les suivants sont traités.
pub async fn pass<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    list: &ErasureList,
    now: Timestamp,
) -> Result<Pass, PassError> {
    let mut done = Pass::default();
    pass_into(pool, blobs, list, now, &mut done).await.map(|()| done)
}

/// Comme `pass`, mais `done` dit aussi ce qui était fait avant un échec.
async fn pass_into<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    list: &ErasureList,
    now: Timestamp,
    done: &mut Pass,
) -> Result<(), PassError> {
    let listing = match replay(pool, list, now, done).await {
        Ok(shas) => sweep(pool, &shas, now).await.map(|revived| done.revived = revived),
        Err(PassError::List { error, .. }) => match sweep(pool, &[], now).await {
            Ok(revived) => Err(PassError::List { error, revived }),
            Err(base) => Err(base),
        },
        Err(error) => Err(error),
    };
    follow(pool, now, done).await?;
    for sha in erasure::due_blobs(pool).await? {
        match erasure::clean_blob(pool, sha, async |sha| remove(blobs, sha).await.map_err(PassError::from)).await {
            Ok(()) => done.cleaned += 1,
            // Un fichier qui résiste n'arrête pas les autres ; la base, si.
            Err(PassError::Blob(error)) => {
                tracing::warn!(%error, "contenu effacé non supprimé, nouvel essai au prochain passage")
            }
            Err(error) => return Err(error),
        }
    }
    listing
}

/// Copie dans la liste ce qui n'y est pas, puis la rejoue : contacts d'abord, dans l'ordre de la liste (l'empreinte du
/// message d'un contact pas encore effacé est refusée), puis empreintes. Rend les empreintes de la liste.
async fn replay(
    pool: &sqlx::PgPool,
    list: &ErasureList,
    now: Timestamp,
    done: &mut Pass,
) -> Result<Vec<RawSha256>, PassError> {
    let contacts = erasure::unlisted(pool).await?;
    let raws = erasure::unlisted_raws(pool).await?;
    let entries: Vec<ListEntry> =
        contacts.iter().map(|id| ListEntry::Contact(*id)).chain(raws.iter().map(|sha| ListEntry::Raw(*sha))).collect();
    if !entries.is_empty() {
        match list.append(&entries) {
            Ok(()) => {
                erasure::mark_listed(pool, &contacts, now).await?;
                erasure::mark_raws_listed(pool, &raws, now).await?;
                done.listed = entries.len();
            }
            // Pleine : ces effacements ne seraient pas rejoués après une restauration, mais les autres le sont toujours.
            Err(ListError::TooLarge) => {
                done.refused = entries.len();
                tracing::error!(refused = done.refused, "liste des effacements pleine : effacements non copiés");
            }
            Err(error) => return Err(error.into()),
        }
    }
    let (entries, unreadable) = list.read()?;
    done.ignored = unreadable;
    if unreadable > 0 {
        tracing::error!(unreadable, "liste des effacements : lignes illisibles ignorées");
    }
    let mut ids = Vec::new();
    let mut shas = Vec::new();
    for entry in entries {
        match entry {
            ListEntry::Contact(id) => ids.push(id),
            ListEntry::Raw(sha) => shas.push(sha),
        }
    }
    // Avant le rejeu, qui note des effacements déjà dans la liste. Réécrit au passage suivant.
    done.relisted = erasure::relist(pool, &ids, &shas).await?;
    if done.relisted > 0 {
        tracing::error!(
            missing = done.relisted,
            "liste des effacements incomplète ou perdue : refaite d'après la base"
        );
    }
    for contact in erasure::not_erased(pool, &ids).await? {
        let mut conn = pool.acquire().await.map_err(RepoError::from)?;
        let cap = CanErasePerson::for_erasure_replay();
        match erasure::erase(&mut conn, &cap, None, contact, now).await {
            Ok(_) => {
                // Déjà dans la liste : ne pas l'y recopier.
                erasure::mark_listed(pool, &[contact], now).await?;
                done.replayed += 1;
            }
            // Sauté : les suivants passent (pas de famine), repris au passage suivant.
            Err(ErasureError::Busy) => done.busy += 1,
            // Échec durable (base, audit) : ce contact est sauté avec une alerte, les suivants et le nettoyage passent.
            Err(error) => {
                done.failed += 1;
                tracing::error!(%error, "effacement à rejouer en échec : contact sauté, nouvel essai au prochain passage")
            }
        }
    }
    // Celles qu'un effacement rejoué vient d'inscrire sont déjà dans la liste : ne pas les y recopier.
    erasure::mark_raws_listed(pool, &shas, now).await?;
    done.replayed += erasure::restore_raws(pool, &shas, now).await?;
    Ok(shas)
}

/// Efface à la suite les fiches notées par un effacement (`followups`). Une base qui s'arrête arrête le passage ; toute autre
/// erreur fait passer la fiche derrière les autres, avec une seule alerte pour toutes.
async fn follow(pool: &sqlx::PgPool, now: Timestamp, done: &mut Pass) -> Result<(), PassError> {
    let mut failed = 0_usize;
    for contact in erasure::followups(pool).await? {
        let mut conn = pool.acquire().await.map_err(RepoError::from)?;
        match erasure::erase_followup(&mut conn, &CanErasePerson::for_erasure_replay(), contact, now).await {
            Ok(_) => {
                done.followed += 1;
                continue;
            }
            Err(ErasureError::Store(error)) if outage(&error) => return Err(error.into()),
            Err(ErasureError::Busy) => done.busy += 1,
            Err(_) => failed += 1,
        }
        drop(conn);
        erasure::postpone(pool, contact, now).await?;
    }
    if failed > 0 {
        done.failed += failed;
        tracing::error!(contacts = failed, "fiches liées à un effacé en échec, nouvel essai au prochain passage");
    }
    Ok(())
}

/// Purge les bruts dont l'empreinte est effacée et rend le nombre de messages revenus (`shas` : empreintes de la liste).
async fn sweep(pool: &sqlx::PgPool, shas: &[RawSha256], now: Timestamp) -> Result<u32, PassError> {
    erasure::sweep_raws(pool, now).await?;
    let revived = erasure::revived(pool, shas).await?;
    if revived > 0 {
        tracing::error!(messages = revived, "email d'une personne effacée revenu dans une demande : à effacer");
    }
    Ok(revived)
}

async fn remove<B: BlobStore + Clone + Send + 'static>(blobs: &B, sha: RawSha256) -> Result<(), BlobError> {
    let blobs = blobs.clone();
    tokio::task::spawn_blocking(move || blobs.delete(sha)).await.unwrap_or(Err(BlobError::Unavailable))
}

/// Un passage toutes les `ERASURE_POLL_INTERVAL`, son verdict publié, jusqu'à l'arrêt.
pub async fn run<B, C, P>(
    pool: &sqlx::PgPool,
    blobs: &B,
    list: &ErasureList,
    clock: &C,
    verdict: &Verdict,
    pause: &mut P,
) where
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
    P: Pause,
{
    let mut busy_passes: u32 = 0;
    loop {
        let mut done = Pass::default();
        let (timed, ended) = pass_log::watch(Task::Erasure, pass_into(pool, blobs, list, clock.now(), &mut done)).await;
        let outcome = ended.map(|()| done);
        verdict.set(&outcome);
        if done.relisted > 0 {
            verdict.lost();
        }
        match outcome {
            Ok(done) => {
                busy_passes = if done.busy > 0 { busy_passes.saturating_add(1) } else { 0 };
                if busy_passes > 0 && busy_passes.is_multiple_of(limits::ERASURE_BUSY_ALERT_PASSES) {
                    tracing::error!(
                        passes = busy_passes,
                        contacts = done.busy,
                        "effacement à rejouer bloqué : réponse en file, email en cours ou conflit de verrou"
                    );
                }
                let items = pass_log::count(done.items());
                // Un contact en échec durable, une ligne ignorée ou une liste pleine se voient aussi sur la ligne « passage ».
                if done.sound() { timed.done(items) } else { timed.failed(items) }
            }
            Err(error) => {
                tracing::error!(%error, "effacement : passage interrompu, nouvel essai");
                timed.failed(0);
            }
        }
        if !pause.pause(limits::ERASURE_POLL_INTERVAL).await {
            return;
        }
    }
}
