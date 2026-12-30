//! Demandes anciennes rendues anonymes (P2-T8b5, SPEC F-GDPR-1) : une option du propriétaire, éteinte au départ. Une personne dont
//! tout est fini depuis la durée réglée (`aged_contact`, migration 0190) est effacée par `erase_contact`, comme à la main : ses
//! demandes restent, vides, avec leur numéro, leurs dates, leur langue et leurs étiquettes. Rien ne se défait.
//!
//! Elle n'entre pas dans la liste hors base (`erasures.list`) : cette liste est bornée et sert aux effacements demandés. Après une
//! restauration, la règle, relue dans la base restaurée, la rend anonyme de nouveau.

use domain::audit::AuditActor;
use domain::authz::{CanErasePerson, Eraser};
use domain::service_settings::anonymise_after;
use domain::{ContactId, Timestamp, limits};
use sqlx::{Connection, PgConnection, PgPool};

use crate::conversation::RepoError;
use crate::erasure::{ErasureError, Links, contact_ids, erase_one, lock_contact, mail_waiting, merged_into};

/// Les suivants à rendre anonymes, après `after`, au plus `ANONYMISE_BATCH_MAX`. Le premier filtre évite de tout lire d'une personne
/// qui a une demande en cours.
pub async fn aged(pool: &PgPool, before: Timestamp, after: Option<ContactId>) -> Result<Vec<ContactId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT c.id::text FROM contacts c
          WHERE c.erased_at IS NULL AND c.merged_into IS NULL AND ($2::uuid IS NULL OR c.id > $2::uuid)
            AND NOT EXISTS (SELECT 1 FROM conversations v WHERE v.contact_id = c.id
                             AND v.status_since >= 'epoch'::timestamptz + $1 * interval '1 microsecond')
            AND aged_contact(c.id, 'epoch'::timestamptz + $1 * interval '1 microsecond')
          ORDER BY c.id LIMIT $3",
    )
    .bind(before.as_unix_micros())
    .bind(after.map(|id| id.to_string()))
    .bind(i64::from(limits::ANONYMISE_BATCH_MAX))
    .fetch_all(pool)
    .await?;
    contact_ids(ids)
}

/// Demandes que la règle viderait à cet instant. Lecture seule.
pub async fn due(pool: &PgPool, before: Timestamp) -> Result<i64, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM conversations o JOIN contacts c ON c.id = o.contact_id
          WHERE c.id IN (SELECT k.id FROM contacts k
            WHERE k.erased_at IS NULL AND k.merged_into IS NULL
              AND NOT EXISTS (SELECT 1 FROM conversations v WHERE v.contact_id = k.id
                               AND v.status_since >= 'epoch'::timestamptz + $1 * interval '1 microsecond')
              AND aged_contact(k.id, 'epoch'::timestamptz + $1 * interval '1 microsecond'))",
    )
    .bind(before.as_unix_micros())
    .fetch_one(pool)
    .await?)
}

/// Rend une personne anonyme, dans une transaction, avec les fiches rangées dans la sienne et une ligne d'audit chacune. Faux, sans rien
/// changer, si le réglage ou la règle, relus ici, ne le permettent plus : option décochée ou durée allongée, message arrivé, fiche déjà
/// effacée. Une autre fiche à la même adresse a son propre tour.
pub async fn anonymise(
    conn: &mut PgConnection,
    cap: &CanErasePerson,
    contact: ContactId,
    now: Timestamp,
) -> Result<bool, ErasureError> {
    if cap.by() != Eraser::Age {
        return Err(ErasureError::Reauth);
    }
    let mut tx = conn.begin().await?;
    // Tenu jusqu'à la fin : décocher attend cette personne, et arrête la suivante.
    let months: i32 =
        sqlx::query_scalar("SELECT anonymise_months FROM service_settings FOR SHARE").fetch_one(&mut *tx).await?;
    let keep = anonymise_after(u32::try_from(months).map_err(|_| RepoError::Corrupt)?);
    let Some(before) = keep.and_then(|keep| now.checked_sub(keep).ok()) else { return Ok(false) };
    lock_contact(&mut tx, contact).await?;
    if mail_waiting(&mut tx).await? {
        return Err(ErasureError::Busy);
    }
    let aged: bool =
        sqlx::query_scalar("SELECT aged_contact($1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond')")
            .bind(contact.to_string())
            .bind(before.as_unix_micros())
            .fetch_one(&mut *tx)
            .await?;
    if !aged {
        return Ok(false);
    }
    let by = || (AuditActor::System, "contact.anonymised");
    let merged = merged_into(&mut tx, contact).await?;
    if !erase_one(&mut tx, by(), contact, Links { following: merged.len(), kept: 0 }, now).await? {
        return Ok(false);
    }
    for card in merged {
        erase_one(&mut tx, by(), card, Links::default(), now).await?;
    }
    // Hors de la liste : notés comme déjà traités, seulement ce que cette transaction vient d'écrire (`xmin`), jamais un effacement
    // demandé au même moment.
    for noted in [
        "UPDATE contact_erasures SET listed_at = 'epoch'::timestamptz + $1 * interval '1 microsecond'
          WHERE listed_at IS NULL AND xmin = pg_current_xact_id()::xid",
        "UPDATE erased_raws SET listed_at = 'epoch'::timestamptz + $1 * interval '1 microsecond'
          WHERE listed_at IS NULL AND xmin = pg_current_xact_id()::xid",
    ] {
        sqlx::query(noted).bind(now.as_unix_micros()).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(true)
}
