//! Journal d'audit : écriture dans la transaction de l'appelant (P0-T6b), export JSONL signé (HMAC-SHA-256, clé dédiée,
//! jamais la clé CSRF) et vérification hors de la base (P0-T6c). L'immuabilité vient de l'Object Lock (P2-T14).

use std::fmt;

use data_encoding::HEXLOWER;
use domain::audit::{AuditEntry, AuditValue};
use domain::limits::{AUDIT_EXPORT_MAX_BYTES, AUDIT_EXPORT_MAX_ROWS, AUDIT_EXPORT_PAGE_ROWS};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

/// Version du format, écrite dans l'en-tête signé. Contexte de domaine : la clé ne signe rien d'autre que ce format.
const FORMAT: &str = "audit-export-v1";
const EXPORT_CONTEXT: &[u8] = b"audit-export-v1\n";
/// Contexte de la sous-clé tirée d'un autre secret du serveur.
const DERIVED_KEY_CONTEXT: &[u8] = b"waqf:audit-export:v1";
const SIGNATURE_PREFIX: &str = "hmac-sha256:";
const KEY_MIN_BYTES: usize = 32;
/// Place gardée pour la ligne de fin et la signature (moins de 200 octets) dans la borne d'un fichier.
const TRAILER_MAX_BYTES: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum AuditStoreError {
    #[error("clé d'export d'audit trop courte (256 bits au minimum)")]
    KeyTooShort,
    /// La ligne où l'export précédent s'est arrêté n'existe plus : fin de chaîne supprimée, alerte.
    #[error("ancre de l'export absente du journal")]
    AnchorMissing,
    /// Seul le SQLSTATE est gardé : le message et le DETAIL de PostgreSQL peuvent répéter une ligne refusée.
    #[error("base de données (SQLSTATE {})", sqlstate.as_deref().unwrap_or("inconnu"))]
    Database { sqlstate: Option<String> },
}

impl From<sqlx::Error> for AuditStoreError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        Self::Database { sqlstate: error.as_database_error().and_then(|e| e.code()).map(|c| c.into_owned()) }
    }
}

/// Pourquoi un export est refusé. `line` compte à partir de 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExportError {
    #[error("signature d'export absente")]
    MissingSignature,
    #[error("signature d'export invalide")]
    BadSignature,
    #[error("export mal formé à la ligne {line}")]
    Malformed { line: usize },
    #[error("chaîne d'audit rompue à la ligne {line}")]
    BrokenChain { line: usize },
    /// L'export ne part pas de la dernière empreinte de l'export précédent.
    #[error("export non raccroché au précédent")]
    Detached,
    #[error("export trop grand")]
    TooLarge,
}

/// Clé secrète de l'export (au moins 256 bits), lue comme les autres secrets. Jamais affichée. `kid` (8 octets
/// d'empreinte, en hexadécimal) dit quelle clé a signé, pour vérifier les anciens exports après une rotation.
#[derive(Clone)]
pub struct AuditExportKey {
    mac: Hmac<Sha256>,
    kid: String,
}

impl AuditExportKey {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AuditStoreError> {
        if bytes.len() < KEY_MIN_BYTES {
            return Err(AuditStoreError::KeyTooShort);
        }
        let digest = Sha256::new().chain_update(b"audit-export-kid\n").chain_update(bytes).finalize();
        let kid = HEXLOWER.encode(digest.get(..8).unwrap_or_default());
        let mac = Hmac::new_from_slice(bytes).map_err(|_| AuditStoreError::KeyTooShort)?;
        Ok(Self { mac, kid })
    }

    /// Sous-clé du secret en hexadécimal `ip_hash_key`, qui suit déjà un déménagement (OPERATIONS §3) : elle ne signe que
    /// ces exports. Un secret illisible est dit trop court.
    pub fn derive_from_hex(hex: &str) -> Result<Self, AuditStoreError> {
        Self::derive(&data_encoding::HEXLOWER_PERMISSIVE.decode(hex.trim().as_bytes()).unwrap_or_default())
    }

    /// La même sous-clé, depuis les octets de ce secret.
    pub fn derive(secret: &[u8]) -> Result<Self, AuditStoreError> {
        if secret.len() < KEY_MIN_BYTES {
            return Err(AuditStoreError::KeyTooShort);
        }
        let parent = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| AuditStoreError::KeyTooShort)?;
        Self::from_bytes(&parent.chain_update(DERIVED_KEY_CONTEXT).finalize().into_bytes())
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    fn mac(&self, body: &str) -> Hmac<Sha256> {
        let mut mac = self.mac.clone();
        mac.update(EXPORT_CONTEXT);
        mac.update(body.as_bytes());
        mac
    }
}

impl fmt::Debug for AuditExportKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuditExportKey(…)")
    }
}

fn detail_value(value: &AuditValue) -> Value {
    match value {
        AuditValue::Int(n) => json!(n),
        AuditValue::Bool(b) => json!(b),
        AuditValue::Code(code) => json!(code.as_str()),
        AuditValue::Id(id) => json!(id.to_string()),
        AuditValue::Digest(bytes) => json!(data_encoding::HEXLOWER.encode(bytes)),
        AuditValue::Lang(lang) => json!(lang.as_str()),
    }
}

/// Ajoute une ligne d'audit dans la transaction de l'appelant (rôle `app_rw`) et renvoie son numéro.
pub async fn append(conn: &mut PgConnection, entry: &AuditEntry) -> Result<i64, AuditStoreError> {
    let details: Map<String, Value> =
        entry.details.iter().map(|(k, v)| (k.as_str().to_owned(), detail_value(v))).collect();
    let seq = sqlx::query_scalar("SELECT audit.audit_append($1, $2::uuid, $3, $4, $5, $6::jsonb)")
        .bind(entry.actor.kind())
        .bind(entry.actor.id().map(|id| id.to_string()))
        .bind(entry.action.as_str())
        .bind(entry.target.as_ref().map(ToString::to_string))
        .bind(entry.ip_hash.map(|h| h.as_bytes().to_vec()))
        .bind(Value::Object(details).to_string())
        .fetch_one(conn)
        .await?;
    Ok(seq)
}

/// Fichier JSONL : en-tête, lignes, ligne de fin, signature. `last_seq` (`after_seq` si rien de neuf) est le point de départ
/// de l'export suivant ; `complete` est faux si une borne a coupé l'export (le job reprend alors à `last_seq`).
#[derive(Debug, Clone)]
pub struct AuditExport {
    pub jsonl: String,
    pub rows: usize,
    pub last_seq: i64,
    pub complete: bool,
}

/// Une ligne d'export, telle que la base la hache, et son `seq`.
fn export_line(row: &PgRow) -> Result<(String, i64), sqlx::Error> {
    let seq = row.try_get::<i64, _>("seq")?;
    let mut line = Map::new();
    line.insert("seq".into(), json!(seq));
    line.insert("at_us".into(), json!(row.try_get::<i64, _>("at_us")?));
    for column in ["actor_kind", "actor_id", "action", "target", "ip_hash", "details", "prev_hash", "hash"] {
        line.insert(column.into(), json!(row.try_get::<Option<String>, _>(column)?));
    }
    Ok((format!("{}\n", Value::Object(line)), seq))
}

/// Exporte (rôle `app_ro`) les lignes qui suivent `after_seq`, page par page, dans la limite de `AUDIT_EXPORT_MAX_ROWS` lignes
/// et de `max_bytes` octets (plafonné à `AUDIT_EXPORT_MAX_BYTES`). L'en-tête signé porte l'ancre : l'empreinte actuelle de la
/// ligne `after_seq` (32 octets nuls pour 0) ; si cette ligne a disparu, l'export est refusé.
pub async fn export_after(
    conn: &mut PgConnection,
    after_seq: i64,
    max_bytes: usize,
    key: &AuditExportKey,
) -> Result<AuditExport, AuditStoreError> {
    let anchor = if after_seq == 0 {
        vec![0; 32]
    } else {
        sqlx::query_scalar("SELECT hash FROM audit.audit_log WHERE seq = $1")
            .bind(after_seq)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or(AuditStoreError::AnchorMissing)?
    };
    let header =
        json!({ "format": FORMAT, "kid": key.kid, "after_seq": after_seq, "anchor": HEXLOWER.encode(&anchor) });
    let mut export = AuditExport { jsonl: format!("{header}\n"), rows: 0, last_seq: after_seq, complete: false };
    let max_bytes = max_bytes.min(AUDIT_EXPORT_MAX_BYTES);
    let page_rows = i64::try_from(AUDIT_EXPORT_PAGE_ROWS).unwrap_or(i64::MAX);
    'pages: for _ in 0..=AUDIT_EXPORT_MAX_ROWS / AUDIT_EXPORT_PAGE_ROWS {
        let page = sqlx::query(
            "SELECT seq, (extract(epoch FROM at) * 1000000)::bigint AS at_us, actor_kind, actor_id::text AS actor_id, action,
                    target, encode(ip_hash, 'hex') AS ip_hash, details::text AS details,
                    encode(prev_hash, 'hex') AS prev_hash, encode(hash, 'hex') AS hash
             FROM audit.audit_log WHERE seq > $1 ORDER BY seq LIMIT $2",
        )
        .bind(export.last_seq)
        .bind(page_rows)
        .fetch_all(&mut *conn)
        .await?;
        for row in &page {
            let (line, seq) = export_line(row)?;
            if export.rows >= AUDIT_EXPORT_MAX_ROWS || export.jsonl.len() + line.len() + TRAILER_MAX_BYTES > max_bytes {
                break 'pages;
            }
            export.jsonl.push_str(&line);
            (export.rows, export.last_seq) = (export.rows + 1, seq);
        }
        if page.len() < AUDIT_EXPORT_PAGE_ROWS {
            export.complete = true;
            break;
        }
    }
    let end = json!({ "end": true, "rows": export.rows, "complete": export.complete });
    export.jsonl.push_str(&format!("{end}\n"));
    export.jsonl = sign_export(export.jsonl, key);
    Ok(export)
}

/// Ajoute à `body` (lignes terminées par `\n`) sa ligne de signature, sans recopier le corps.
pub fn sign_export(mut body: String, key: &AuditExportKey) -> String {
    let signature = HEXLOWER.encode(&key.mac(&body).finalize().into_bytes());
    body.push_str(&format!("{}\n", signature_line(&signature)));
    body
}

fn signature_line(hex: &str) -> String {
    json!({ "signature": format!("{SIGNATURE_PREFIX}{hex}") }).to_string()
}

/// Export vérifié. `last_hash` (l'ancre si l'export est vide) est l'ancre attendue de l'export suivant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedExport {
    pub rows: usize,
    pub last_hash: [u8; 32],
    pub last_seq: i64,
    pub complete: bool,
}

struct ExportRow {
    seq: i64,
    prev_hash: [u8; 32],
    hash: [u8; 32],
    /// Ligne canonique (DATA_MODEL, `audit_log`), identique à celle que hache `audit_hash` dans la base.
    canonical: String,
}

fn hex32(v: &Value, key: &str) -> Option<[u8; 32]> {
    HEXLOWER.decode(v.get(key)?.as_str()?.as_bytes()).ok()?.try_into().ok()
}

fn parse_row(v: &Value) -> Option<ExportRow> {
    let text = |k: &str| v.get(k)?.as_str();
    let optional = |k: &str| match v.get(k)? {
        Value::Null => Some(""),
        Value::String(s) => Some(s.as_str()),
        _ => None,
    };
    let at_us = v.get("at_us")?.as_i64()?.to_string();
    let fields = [
        "audit-v1",
        &at_us,
        text("actor_kind")?,
        optional("actor_id")?,
        text("action")?,
        optional("target")?,
        optional("ip_hash")?,
        text("details")?,
    ];
    Some(ExportRow {
        seq: v.get("seq")?.as_i64()?,
        prev_hash: hex32(v, "prev_hash")?,
        hash: hex32(v, "hash")?,
        canonical: fields.join("\n"),
    })
}

/// Vérifie un export hors de la base : taille, signature, en-tête, raccord à `anchor` (le `last_hash` du dernier export
/// vérifié, ou 32 octets nuls pour le tout premier), puis la chaîne ligne à ligne et la ligne de fin.
pub fn verify_export(file: &str, key: &AuditExportKey, anchor: &[u8; 32]) -> Result<VerifiedExport, ExportError> {
    if file.len() > AUDIT_EXPORT_MAX_BYTES {
        return Err(ExportError::TooLarge);
    }
    let content = file.strip_suffix('\n').ok_or(ExportError::MissingSignature)?;
    let body_len = content.rfind('\n').map_or(0, |i| i + 1);
    let (body, last_line) = content.split_at_checked(body_len).ok_or(ExportError::MissingSignature)?;
    let signature = serde_json::from_str::<Value>(last_line)
        .ok()
        .and_then(|v| v.get("signature")?.as_str()?.strip_prefix(SIGNATURE_PREFIX).map(str::to_owned))
        .ok_or(ExportError::MissingSignature)?;
    // La signature ne couvre pas sa propre ligne : rien d'autre n'y est admis.
    if last_line != signature_line(&signature) {
        return Err(ExportError::BadSignature);
    }
    let signature = HEXLOWER.decode(signature.as_bytes()).map_err(|_| ExportError::BadSignature)?;
    key.mac(body).verify_slice(&signature).map_err(|_| ExportError::BadSignature)?;

    let mut lines = body.lines().map(|l| serde_json::from_str::<Value>(l).ok()).zip(1..);
    let header = lines.next().and_then(|(v, _)| v).ok_or(ExportError::Malformed { line: 1 })?;
    let after_seq = header.get("after_seq").and_then(Value::as_i64);
    let (Some(after_seq), Some(FORMAT), Some(header_anchor)) =
        (after_seq, header.get("format").and_then(Value::as_str), hex32(&header, "anchor"))
    else {
        return Err(ExportError::Malformed { line: 1 });
    };
    if header_anchor != *anchor {
        return Err(ExportError::Detached);
    }
    let mut verified = VerifiedExport { rows: 0, last_hash: *anchor, last_seq: after_seq, complete: false };
    for (value, line) in lines {
        let value = value.ok_or(ExportError::Malformed { line })?;
        if value.get("end").is_some() {
            let rows = value.get("rows").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
            verified.complete =
                value.get("complete").and_then(Value::as_bool).ok_or(ExportError::Malformed { line })?;
            return if rows == Some(verified.rows) && line == body.lines().count() {
                Ok(verified)
            } else {
                Err(ExportError::Malformed { line })
            };
        }
        let row = parse_row(&value).ok_or(ExportError::Malformed { line })?;
        if row.prev_hash != verified.last_hash {
            return Err(ExportError::BrokenChain { line });
        }
        let expected: [u8; 32] =
            Sha256::new().chain_update(row.prev_hash).chain_update(row.canonical.as_bytes()).finalize().into();
        if expected != row.hash || row.seq <= verified.last_seq {
            return Err(ExportError::BrokenChain { line });
        }
        (verified.rows, verified.last_hash, verified.last_seq) = (verified.rows + 1, row.hash, row.seq);
    }
    Err(ExportError::Malformed { line: verified.rows + 2 })
}
