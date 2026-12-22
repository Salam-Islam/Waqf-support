//! Le dépôt des conversations vu par la simulation (ARCHITECTURE §3, exception de P2-T1). Ce trait n'existe que dans
//! `sim` : partout ailleurs, le code garde `PgRepo` concret. Deux implémentations, une seule batterie de contrat :
//! `PgRepo` (vrai PostgreSQL) et `MemoryRepo`.

use std::future::Future;

use domain::decide::Conversation;
use domain::{ConversationId, Timestamp};
use store::conversation::{Aging, Change, Committed, Due, PgRepo, RepoError};

/// Mêmes méthodes, même sens que `PgRepo` (leur documentation fait foi).
pub trait Repo {
    fn load(&self, id: ConversationId) -> impl Future<Output = Result<Option<Conversation>, RepoError>>;
    fn due_snoozed(
        &self,
        now: Timestamp,
        after: Option<Due>,
        limit: u16,
    ) -> impl Future<Output = Result<Vec<Due>, RepoError>>;
    fn due_aged(
        &self,
        status: Aging,
        cutoff: Timestamp,
        after: Option<Due>,
        limit: u16,
    ) -> impl Future<Output = Result<Vec<Due>, RepoError>>;
    fn commit(&self, change: Change<'_>) -> impl Future<Output = Result<Committed, RepoError>>;
    fn commit_aged(&self, change: Change<'_>) -> impl Future<Output = Result<Option<Committed>, RepoError>>;
}

impl Repo for PgRepo {
    fn load(&self, id: ConversationId) -> impl Future<Output = Result<Option<Conversation>, RepoError>> {
        PgRepo::load(self, id)
    }
    fn due_snoozed(
        &self,
        now: Timestamp,
        after: Option<Due>,
        limit: u16,
    ) -> impl Future<Output = Result<Vec<Due>, RepoError>> {
        PgRepo::due_snoozed(self, now, after, limit)
    }
    fn due_aged(
        &self,
        status: Aging,
        cutoff: Timestamp,
        after: Option<Due>,
        limit: u16,
    ) -> impl Future<Output = Result<Vec<Due>, RepoError>> {
        PgRepo::due_aged(self, status, cutoff, after, limit)
    }
    fn commit(&self, change: Change<'_>) -> impl Future<Output = Result<Committed, RepoError>> {
        PgRepo::commit(self, change)
    }
    fn commit_aged(&self, change: Change<'_>) -> impl Future<Output = Result<Option<Committed>, RepoError>> {
        PgRepo::commit_aged(self, change)
    }
}
