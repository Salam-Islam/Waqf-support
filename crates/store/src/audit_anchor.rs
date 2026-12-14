//! Empreinte de l'audit hors serveur (P2-T18, table `audit_anchors`). Le journal d'audit ne se lit qu'avec le rôle
//! `app_ro` : `head` et `missing` prennent un pool à ce rôle. Le relevé des envois s'écrit avec le rôle `app_rw`.

use domain::limits::AUDIT_ANCHORS_CHECKED;
use domain::timestamp::Timestamp;
use sqlx::PgPool;

use crate::conversation::RepoError;

/// La dernière ligne du journal d'audit : son numéro et son empreinte, qui engage toutes les lignes d'avant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub seq: i64,
    pub hash: [u8; 32],
}

impl Head {
    /// Relit le numéro et l'empreinte tels qu'un email reçu les porte (64 chiffres hexadécimaux). `None` si mal formé.
    pub fn parse(seq: &str, hash: &str) -> Option<Self> {
        let seq = seq.parse::<i64>().ok().filter(|seq| *seq > 0)?;
        let bytes = data_encoding::HEXLOWER_PERMISSIVE.decode(hash.as_bytes()).ok()?;
        Some(Self { seq, hash: bytes.try_into().ok()? })
    }
}

/// Le journal en service a-t-il une ligne de ce numéro avec cette empreinte ? Rôle `app_ro`. Ne recalcule rien :
/// pour vérifier un email reçu, passer par [`verify`].
pub async fn holds(ro: &PgPool, head: &Head) -> Result<bool, RepoError> {
    let found = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM audit.audit_log WHERE seq = $1 AND hash = $2)")
        .bind(head.seq)
        .bind(&head.hash[..])
        .fetch_one(ro)
        .await?;
    Ok(found)
}

/// Issue de la vérification d'un email d'empreinte reçu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verification {
    /// Le journal porte la ligne avec cette empreinte, et sa chaîne est intacte jusqu'à elle : rien n'a changé avant.
    Conforms,
    /// Aucune ligne de ce numéro avec cette empreinte : journal retouché ou raccourci depuis l'email, ou email faux.
    LineDiffers,
    /// La ligne est là, mais la chaîne est rompue à cette ligne-ci, avant elle ou sur elle : un contenu a été modifié.
    ChainBrokenAt(i64),
}

/// Vérifie un email reçu contre le journal en service (rôle `app_ro`) : la ligne y est avec cette empreinte, et les
/// empreintes recalculées par la base (`audit.verify_chain`) concordent jusqu'à elle. Sans ce recalcul, un contenu
/// modifié sous une empreinte laissée en place passerait.
pub async fn verify(ro: &PgPool, head: &Head) -> Result<Verification, RepoError> {
    if !holds(ro, head).await? {
        return Ok(Verification::LineDiffers);
    }
    let broken: Option<i64> = sqlx::query_scalar("SELECT audit.verify_chain()").fetch_one(ro).await?;
    Ok(match broken {
        Some(seq) if seq <= head.seq => Verification::ChainBrokenAt(seq),
        _ => Verification::Conforms,
    })
}

/// Tête du journal (rôle `app_ro`), `None` tant qu'il est vide.
pub async fn head(ro: &PgPool) -> Result<Option<Head>, RepoError> {
    let row: Option<(i64, Vec<u8>)> =
        sqlx::query_as("SELECT seq, hash FROM audit.audit_log ORDER BY seq DESC LIMIT 1").fetch_optional(ro).await?;
    row.map(|(seq, hash)| Ok(Head { seq, hash: hash.try_into().map_err(|_| RepoError::Corrupt)? })).transpose()
}

/// Nombre d'empreintes du relevé (les `AUDIT_ANCHORS_CHECKED` plus récentes) que le journal ne porte pas à l'identique.
/// Rôle `app_ro`. Autre que zéro : le journal a été retouché, ou le relevé faussé. Zéro ne prouve rien (qui réécrit le
/// journal peut réécrire le relevé) : la preuve est la comparaison avec les emails reçus.
pub async fn missing(ro: &PgPool) -> Result<u32, RepoError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT seq, hash FROM audit_anchors ORDER BY sent_at DESC, id DESC LIMIT $1) k
          WHERE NOT EXISTS (SELECT 1 FROM audit.audit_log a WHERE a.seq = k.seq AND a.hash = k.hash)",
    )
    .bind(i64::from(AUDIT_ANCHORS_CHECKED))
    .fetch_one(ro)
    .await?;
    u32::try_from(count).map_err(|_| RepoError::Corrupt)
}

/// Heure du dernier envoi réussi (rôle `app_rw`), sans compter une ligne datée après `now` (horloge qui a sauté, ou
/// ligne fausse) : elle retarderait les envois sans que rien ne le dise.
pub async fn last_sent(pool: &PgPool, now: Timestamp) -> Result<Option<Timestamp>, RepoError> {
    let micros: Option<i64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM max(sent_at)) * 1000000)::bigint FROM audit_anchors
          WHERE sent_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond'",
    )
    .bind(now.as_unix_micros())
    .fetch_one(pool)
    .await?;
    micros.map(Timestamp::from_unix_micros).transpose().map_err(|_| RepoError::Corrupt)
}

/// Inscrit une empreinte partie (rôle `app_rw`), après l'envoi réussi.
pub async fn record(pool: &PgPool, head: &Head, now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "INSERT INTO audit_anchors (seq, hash, sent_at)
         VALUES ($1, $2, 'epoch'::timestamptz + $3 * interval '1 microsecond')",
    )
    .bind(head.seq)
    .bind(&head.hash[..])
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}
