//! P2-T8b3 : export des données d'un contact (SPEC F-CONTACT-5). Ce que l'export contient, ce qu'il ne contient jamais
//! (test inverse), le dossier écrit, les refus et l'audit. Sous le rôle de l'application (`app_rw`), données inventées
//! (`testkit::erasure`).

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{ContactId, ConversationPrefix, EmailAddress, Timestamp};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool};
use store::contact_export::{Bounds, ExportError, Exported, Target, Who, export};
use testkit::erasure::{KARIM, NADIA, export_capability, seed};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Ce que le jeu commun n'a pas : un autre contact qui écrit dans la demande de Nadia, une réponse partie vers cet
/// autre contact, une réponse jamais partie, un email refusé venu de l'adresse de Nadia, une étiquette.
const MORE: &str = "
INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text) VALUES
  ('0190a8f0-0000-7000-8000-0000000002e9', '0190a8f0-0000-7000-8000-0000000000d1', 'inbound', '0190a8f0-0000-7000-8000-0000000000c2', 'karim-chez-nadia');
INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery) VALUES
  ('0190a8f0-0000-7000-8000-0000000002f8', '0190a8f0-0000-7000-8000-0000000000d1', 'public_reply', '0190a8f0-0000-7000-8000-0000000000a1', 'reponse-pour-karim', 'sent'),
  ('0190a8f0-0000-7000-8000-0000000002f9', '0190a8f0-0000-7000-8000-0000000000d1', 'public_reply', '0190a8f0-0000-7000-8000-0000000000a1', 'jamais-partie', 'failed');
INSERT INTO outbox (id, kind, idempotency_key, payload, message_id, recipient, sent_at) VALUES
  ('0190a8f0-0000-7000-8000-0000000003a8', 'send_email', 'send_email:f8', '{}', '0190a8f0-0000-7000-8000-0000000002f8', 'karim-perso@example.net', now());
INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at) VALUES
  ('0190a8f0-0000-7000-8000-0000000003a8', '0190a8f0-0000-7000-8000-0000000002f8', 'karim-perso@example.net', decode(repeat('dd', 32), 'hex'), 10, 1, now());
INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes) VALUES
  ('0190a8f0-0000-7000-8000-000000000103', '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 1, 3, 'stored', decode(repeat('03', 32), 'hex'), 100);
INSERT INTO inbound_outcomes (inbound_id, outcome, refuse_reason, sender_sha256) VALUES
  ('0190a8f0-0000-7000-8000-000000000103', 'refused', 'too_many_parts', sha256(convert_to('nadia-perso@example.net', 'UTF8')));
INSERT INTO tags (id, slug, label, color) VALUES
  ('0190a8f0-0000-7000-8000-0000000000e1', 'horaires', '{\"fr\": \"Horaires\", \"ar\": \"أوقات\", \"en\": \"Times\"}', '#112233');
INSERT INTO conversation_tags (conversation_id, tag_id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000e1');
";

/// Stockage de test : chaque contenu dit son empreinte et son propriétaire. `absent` : le contenu qui n'y est plus.
struct Blobs {
    absent: Option<u8>,
    broken: bool,
}

const BLOBS: Blobs = Blobs { absent: None, broken: false };

fn content(first: u8) -> String {
    let owner = if first == 0x04 { "karim" } else { "nadia" };
    format!("{owner}-contenu-{first:02x}")
}

impl BlobStore for Blobs {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        let first = key.as_bytes()[0];
        if self.broken {
            return Err(BlobError::Corrupted);
        }
        Ok((self.absent != Some(first)).then(|| content(first).into_bytes()))
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

/// Un dossier fermé aux autres, supprimé à la fin du test.
struct Room(PathBuf);

impl Room {
    fn new() -> TestResult<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("waqf-export-{}-{n}", std::process::id()));
        fs::create_dir(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        Ok(Self(dir))
    }
    fn out(&self) -> PathBuf {
        self.0.join("sortie")
    }
    fn entries(&self) -> TestResult<Vec<String>> {
        names(&self.0)
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn names(dir: &Path) -> TestResult<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

async fn base() -> TestResult<(PgPool, testkit::db::TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(MORE).execute(&pool).await?;
    Ok((pool, db))
}

fn contact(id: &str) -> TestResult<Who> {
    Ok(Who::Contact(ContactId::parse(id)?))
}

async fn run<B: BlobStore>(
    pool: &PgPool,
    blobs: &B,
    who: &Who,
    dir: &Path,
    bounds: Bounds,
) -> TestResult<Result<Exported, ExportError>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let cap = export_capability();
    let (prefix, now) = (ConversationPrefix::parse("WS")?, Timestamp::from_unix_micros(1_796_205_600_000_000)?);
    let done = export(&mut conn, blobs, &cap, who, &prefix, Target { dir, bounds }, now).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

fn read(dir: &Path) -> TestResult<Value> {
    Ok(serde_json::from_slice(&fs::read(dir.join("export.json"))?)?)
}

/// Le JSON sans ses dates (celles de la base de test) : seule leur forme est vérifiée.
fn undated(value: &Value) -> Value {
    match value {
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| {
                if matches!(key.as_str(), "at" | "created_at" | "received_at") {
                    let text = value.as_str().unwrap_or_default();
                    assert!(text.len() == 20 && text.ends_with('Z') && text.contains('T'), "{key} : {value}");
                    return (key.clone(), json!("date"));
                }
                (key.clone(), undated(value))
            })
            .collect(),
        Value::Array(items) => items.iter().map(undated).collect(),
        other => other.clone(),
    }
}

/// Tout ce qui concerne le contact : fiche, adresses, demandes, étiquettes, messages écrits (même dans la demande d'un
/// autre), réponses reçues, pièces jointes, fichiers joints aux réponses, bruts.
#[tokio::test]
async fn ac_p2_t8b_export_holds_everything_about_the_contact() -> TestResult {
    let (pool, _db) = base().await?;
    let room = Room::new()?;
    let numbers: Vec<i64> =
        sqlx::query_scalar("SELECT number FROM conversations ORDER BY contact_id").fetch_all(&pool).await?;
    let done = run(&pool, &BLOBS, &contact(NADIA)?, &room.out(), Bounds::default()).await??;
    let expected = Exported {
        contact: ContactId::parse(NADIA)?,
        messages: 3,
        files: 5,
        missing: 0,
        notes: 2,
        replies: 1,
        returned: 0,
    };
    assert_eq!(done, expected);
    let export = read(&room.out())?;
    assert_eq!(
        undated(&export),
        json!({
            "format": "contact-export-v1",
            "exported_at_unix_seconds": 1_796_205_600,
            "counts": {"messages": 3, "files_present": 5, "contents_expired": 0, "contents_absent": 0},
            "left_out": {"internal_notes": 2, "replies_not_sent_to_this_contact": 1, "replies_returned": 0},
            "contacts": [{
                "id": NADIA, "name": "nadia-nom", "locale": null, "mosque_ref": "nadia-mosquee",
                "unverified_email": "nadia-pro@example.org", "created_at": "date",
                "emails": [{"email": "nadia-perso@example.net", "status": "unverified", "bounced_at": null, "created_at": "date"}],
            }],
            "conversations": [{
                "number": format!("WS-{}", numbers[0]), "subject": "nadia-sujet", "channel": "email", "status": "open",
                "language": null, "attributes": {"ville": "nadia-ville"}, "tags": ["horaires"], "created_at": "date",
                "messages": [
                    {"from": "contact", "address": "nadia-perso@example.net", "at": "date", "language": null,
                     "text": "nadia-texte", "raw_email": {"state": "present", "file": "000004.eml"}, "files": [
                        {"name": "nadia-photo.png", "mime": "image/png", "size_bytes": 10, "scan": "clean", "state": "present", "file": "000001.bin"},
                        {"name": "nadia-commun.pdf", "mime": "application/pdf", "size_bytes": 10, "scan": "clean", "state": "present", "file": "000002.bin"}]},
                    {"from": "support", "address": null, "at": "date", "language": null, "text": "nadia-reponse",
                     "raw_email": null, "files": [
                        {"name": "nadia-facture.pdf", "mime": "application/pdf", "size_bytes": 10, "scan": null, "state": "present", "file": "000003.bin"}]},
                ],
            }],
            "messages_in_other_conversations": [
                {"conversation": format!("WS-{}", numbers[1]), "from": "contact", "address": null, "at": "date",
                 "language": null, "text": "nadia-chez-karim", "raw_email": null, "files": []},
            ],
            "emails_without_message": [{"outcome": "refused", "received_at": "date", "raw_email": {"state": "present", "file": "000005.eml"}}],
        })
    );
    for (name, first) in [("000001.bin", 0xa1), ("000003.bin", 0xf1), ("000004.eml", 0x01), ("000005.eml", 0x03)] {
        assert_eq!(fs::read_to_string(room.out().join(name))?, content(first), "{name}");
    }
    // La même personne, trouvée par son adresse : le même export.
    let other = Room::new()?;
    let who = Who::Email(EmailAddress::parse("NADIA-perso@example.net")?);
    run(&pool, &BLOBS, &who, &other.out(), Bounds::default()).await??;
    assert_eq!(read(&other.out())?, export);
    Ok(())
}

/// Test inverse : rien d'un autre contact, d'une note, d'un brouillon, d'une réponse jamais partie, d'un agent, ni du
/// stockage, dans aucun fichier ni aucun nom. L'email refusé d'une adresse seulement déclarée n'y est pas non plus.
#[tokio::test]
async fn ac_p2_t8b_export_leaks_nothing_else() -> TestResult {
    let (pool, _db) = base().await?;
    let room = Room::new()?;
    run(&pool, &BLOBS, &contact(NADIA)?, &room.out(), Bounds::default()).await??;
    let mut all = String::new();
    for name in names(&room.out())? {
        all.push_str(&name);
        all.push_str(&fs::read_to_string(room.out().join(&name))?.to_lowercase());
    }
    assert!(all.contains("nadia-texte"), "témoin");
    // Son propre texte, écrit chez Karim, porte ce nom : seule occurrence permise.
    let all = all.replacen("nadia-chez-karim", "", 1);
    let blobs = ["a1a1", "0101", "sha256", "secret", "mailbox-support", &room.0.display().to_string()];
    let private = ["karim", "nadia-note", "nadia-dans-la-note", "brouillon", "jamais-partie", "admin", "contenu-02"];
    for forbidden in private.iter().chain(&blobs) {
        assert!(!all.contains(forbidden), "« {forbidden} » est dans l'export");
    }
    Ok(())
}

/// Dossier en 0700, fichiers en 0600, noms faits d'un numéro ; rien d'autre ne reste à côté.
#[tokio::test]
async fn ac_p2_t8b_export_folder_is_private_and_numbered() -> TestResult {
    let (pool, _db) = base().await?;
    let room = Room::new()?;
    run(&pool, &BLOBS, &contact(NADIA)?, &room.out(), Bounds::default()).await??;
    assert_eq!(room.entries()?, ["sortie"]);
    assert_eq!(fs::metadata(room.out())?.permissions().mode() & 0o777, 0o700);
    let names = names(&room.out())?;
    assert_eq!(names, ["000001.bin", "000002.bin", "000003.bin", "000004.eml", "000005.eml", "export.json"]);
    for name in names {
        assert_eq!(fs::metadata(room.out().join(&name))?.permissions().mode() & 0o777, 0o600, "{name}");
    }
    Ok(())
}

/// Un dossier, un lien (même cassé) ou un reste d'export interrompu : refus, et rien n'est touché. Parent ouvert aux
/// autres comptes, absent ou lien : refus.
#[tokio::test]
async fn ac_p2_t8b_export_refuses_an_unsafe_folder() -> TestResult {
    let (pool, _db) = base().await?;
    let nadia = contact(NADIA)?;
    let room = Room::new()?;
    fs::create_dir(room.out())?;
    symlink("nulle-part", room.0.join("lien"))?;
    fs::create_dir(room.0.join("coupe.partiel"))?;
    for name in ["sortie", "lien", "coupe"] {
        let refused = run(&pool, &BLOBS, &nadia, &room.0.join(name), Bounds::default()).await?;
        assert!(matches!(refused, Err(ExportError::Exists)), "{name} : {refused:?}");
    }
    assert_eq!(room.entries()?, ["coupe.partiel", "lien", "sortie"]);
    symlink(&room.0, room.0.join("detour"))?;
    fs::create_dir(room.0.join("ouvert"))?;
    fs::set_permissions(room.0.join("ouvert"), fs::Permissions::from_mode(0o701))?;
    fs::create_dir(room.0.join("groupe"))?;
    fs::set_permissions(room.0.join("groupe"), fs::Permissions::from_mode(0o710))?;
    for parent in ["absent", "detour", "ouvert", "groupe"] {
        let refused = run(&pool, &BLOBS, &nadia, &room.0.join(parent).join("x"), Bounds::default()).await?;
        assert!(matches!(refused, Err(ExportError::Parent)), "{parent} : {refused:?}");
        assert!(!room.0.join(parent).join("x.partiel").exists(), "{parent} : reste");
    }
    // Un parent ouvert est refusé avant toute création : un `.partiel` déjà là n'est même pas regardé, ni vidé.
    let planted = room.0.join("ouvert").join("x.partiel");
    fs::create_dir(&planted)?;
    fs::write(planted.join("autre"), "x")?;
    let refused = run(&pool, &BLOBS, &nadia, &room.0.join("ouvert").join("x"), Bounds::default()).await?;
    assert!(matches!(refused, Err(ExportError::Parent)), "{refused:?}");
    assert!(planted.join("autre").exists(), "dossier d'un autre vidé");
    // Un nom sans chemin dépendrait du dossier courant.
    let refused = run(&pool, &BLOBS, &nadia, Path::new("sortie-relative"), Bounds::default()).await?;
    assert!(matches!(refused, Err(ExportError::Parent)), "{refused:?}");
    Ok(())
}

/// Une réponse tentée vers son adresse puis revenue (`failed`) n'est pas exportée, mais comptée à part. Celle d'un autre,
/// ou qui n'a jamais été tentée (sans ligne au registre), ne l'est pas ; en file, retenue ou annulée non plus.
#[tokio::test]
async fn ac_p2_t8b_export_counts_returned_replies() -> TestResult {
    let (pool, _db) = base().await?;
    let nadia = contact(NADIA)?;
    let set = "UPDATE messages SET delivery = $1::message_delivery WHERE kind = 'public_reply' AND body_text <> 'jamais-partie'";
    for (delivery, returned) in [("failed", 1), ("queued", 0), ("cancelled", 0), ("held", 0)] {
        sqlx::query(set).bind(delivery).execute(&pool).await?;
        let room = Room::new()?;
        let done = run(&pool, &BLOBS, &nadia, &room.out(), Bounds::default()).await??;
        assert_eq!((done.replies, done.returned), (0, returned), "{delivery}");
        let export = read(&room.out())?;
        assert_eq!(export["left_out"]["replies_returned"], json!(returned), "{delivery}");
        assert!(!export.to_string().contains("nadia-reponse"), "{delivery} : réponse exportée");
    }
    Ok(())
}

async fn exports_audited(pool: &PgPool) -> TestResult<Vec<String>> {
    let sql = "SELECT concat_ws('|', actor_kind, actor_id, target, details::text)
               FROM audit.audit_log WHERE action = 'contact.exported' ORDER BY seq";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

/// Complet ou rien : un contenu abîmé ou une borne dépassée ne laisse ni dossier ni ligne d'audit. Chaque borne
/// compte : juste atteinte, l'export passe.
#[tokio::test]
async fn ac_p2_t8b_export_is_whole_or_absent() -> TestResult {
    let (pool, _db) = base().await?;
    let nadia = contact(NADIA)?;
    let room = Room::new()?;
    let broken = Blobs { absent: None, broken: true };
    let refused = run(&pool, &broken, &nadia, &room.out(), Bounds::default()).await?;
    assert!(matches!(refused, Err(ExportError::Blob)), "{refused:?}");
    let text = u64::try_from("nadia-texte".len() + "nadia-reponse".len() + "nadia-chez-karim".len())?;
    let whole = Room::new()?;
    let exact = Bounds { messages: 3, text_bytes: text, files: 5, ..Bounds::default() };
    run(&pool, &BLOBS, &nadia, &whole.out(), exact).await??;
    let mut bytes = 0;
    for name in names(&whole.out())? {
        bytes += fs::metadata(whole.out().join(name))?.len();
    }
    let again = Room::new()?;
    run(&pool, &BLOBS, &nadia, &again.out(), Bounds { bytes, ..exact }).await??;
    for (what, bounds) in [
        ("messages", Bounds { messages: 2, ..exact }),
        ("demandes", Bounds { messages: 0, ..exact }),
        ("texte", Bounds { text_bytes: text - 1, ..exact }),
        ("fichiers", Bounds { files: 4, ..exact }),
        ("pièces", Bounds { files: 2, ..exact }),
        ("taille", Bounds { bytes: bytes - 1, ..exact }),
    ] {
        let refused = run(&pool, &BLOBS, &nadia, &room.out(), bounds).await?;
        assert!(matches!(refused, Err(ExportError::TooLarge)), "{what} : {refused:?}");
    }
    // Des demandes sans message exportable : comptées aussi, une liste coupée ne passe pas pour complète.
    let empty = "INSERT INTO conversations (contact_id, channel, status, status_since) VALUES ($1::uuid, 'email', 'open', now())";
    for demandes in 2..=5 {
        sqlx::query(empty).bind(NADIA).execute(&pool).await?;
        let other = Room::new()?;
        let done = run(&pool, &BLOBS, &nadia, &other.out(), Bounds { messages: 3, ..Bounds::default() }).await?;
        assert_eq!(matches!(done, Err(ExportError::TooLarge)), demandes > 3, "{demandes} demandes : {done:?}");
    }
    assert_eq!(room.entries()?, Vec::<String>::new());
    assert_eq!(exports_audited(&pool).await?.len(), 4, "seuls les exports faits");
    Ok(())
}

/// Stockage vidé : aucun fichier ne sera copié.
struct Empty;

impl BlobStore for Empty {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, _: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Ok(None)
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

/// La borne des fichiers compte aussi les contenus absents : la liste lue en base (trois pièces, un email refusé) n'est
/// jamais coupée en silence, que la borne soit dépassée d'une unité ou de plusieurs.
#[tokio::test]
async fn ac_p2_t8b_export_never_cuts_the_file_list() -> TestResult {
    let (pool, _db) = base().await?;
    let nadia = contact(NADIA)?;
    let room = Room::new()?;
    for files in 0..4 {
        let refused = run(&pool, &Empty, &nadia, &room.out(), Bounds { files, ..Bounds::default() }).await?;
        assert!(matches!(refused, Err(ExportError::TooLarge)), "borne {files} : {refused:?}");
    }
    let done = run(&pool, &Empty, &nadia, &room.out(), Bounds { files: 4, ..Bounds::default() }).await??;
    assert_eq!((done.files, done.missing), (0, 5), "trois pièces, le brut du message, l'email refusé");
    Ok(())
}

/// Un contenu expiré (purgé) ou absent (il devrait être là) est nommé dans le JSON avec son état, sans fichier, et compté.
#[tokio::test]
async fn ac_p2_t8b_export_names_missing_contents() -> TestResult {
    let (pool, _db) = base().await?;
    sqlx::query("UPDATE attachments SET purged_at = now(), rendered_sha256 = NULL WHERE filename = 'nadia-photo.png'")
        .execute(&pool)
        .await?;
    let nadia = contact(NADIA)?;
    let blobs = Blobs { absent: Some(0x01), broken: false };
    let room = Room::new()?;
    let done = run(&pool, &blobs, &nadia, &room.out(), Bounds::default()).await??;
    assert_eq!((done.files, done.missing), (3, 2));
    let export = read(&room.out())?;
    let message = &export["conversations"][0]["messages"][0];
    assert_eq!(message["raw_email"], json!({"state": "absent", "file": null}));
    let state = |file: &Value| json!([file["name"], file["state"], file["file"]]);
    assert_eq!(state(&message["files"][0]), json!(["nadia-photo.png", "expired", null]));
    assert_eq!(state(&message["files"][1]), json!(["nadia-commun.pdf", "present", "000001.bin"]));
    let counts = json!({"messages": 3, "files_present": 3, "contents_expired": 1, "contents_absent": 1});
    assert_eq!(export["counts"], counts);
    // Le brut purgé à la fin de sa durée de garde : expiré, même si le fichier traîne encore.
    sqlx::query(
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000101', 'retention')",
    )
    .execute(&pool)
    .await?;
    let room = Room::new()?;
    run(&pool, &BLOBS, &nadia, &room.out(), Bounds::default()).await??;
    let raw = &read(&room.out())?["conversations"][0]["messages"][0]["raw_email"];
    assert_eq!(raw, &json!({"state": "expired", "file": null}));
    // De même pour un fichier envoyé purgé par la rétention (P2-T8b4) : expiré, pas perdu.
    sqlx::raw_sql(
        "ALTER TABLE reply_files DISABLE TRIGGER reply_files_purge;
         UPDATE reply_files SET purged_at = now() WHERE message_id IS NOT NULL;",
    )
    .execute(&pool)
    .await?;
    let room = Room::new()?;
    run(&pool, &Blobs { absent: Some(0xf1), broken: false }, &nadia, &room.out(), Bounds::default()).await??;
    let counts = &read(&room.out())?["counts"];
    assert_eq!((&counts["contents_expired"], &counts["contents_absent"]), (&json!(3), &json!(0)));
    Ok(())
}

/// Une réponse n'est exportée que si le registre prouve qu'elle est partie à une adresse de sa fiche, et à aucune
/// autre : destinataire effacé, inconnu, en partie à lui seulement, ou envoi sans registre, elle est laissée de côté et comptée.
#[tokio::test]
async fn ac_p2_t8b_export_keeps_only_replies_sent_to_the_contact() -> TestResult {
    let (pool, _db) = base().await?;
    sqlx::query("SELECT erase_contact($1::uuid, now())").bind(KARIM).execute(&pool).await?;
    let nadia = contact(NADIA)?;
    let replies = async |what: &str| -> TestResult<(usize, i64)> {
        let room = Room::new()?;
        let done = run(&pool, &BLOBS, &nadia, &room.out(), Bounds::default()).await??;
        let text = fs::read_to_string(room.out().join("export.json"))?;
        assert!(!text.contains("reponse-pour-karim"), "{what} : réponse d'un autre");
        Ok((text.matches("nadia-reponse").count(), done.replies))
    };
    assert_eq!(replies("tiers effacé").await?, (1, 1));
    let second = "INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
                  VALUES ('0190a8f0-0000-7000-8000-0000000003a1', '0190a8f0-0000-7000-8000-0000000002f1', 'inconnu@example.net',
                          decode(repeat('ee', 32), 'hex'), 10, 2, now())";
    sqlx::query(second).execute(&pool).await?;
    assert_eq!(replies("partie aussi ailleurs").await?, (0, 2));
    sqlx::query("DELETE FROM outbound_emails").execute(&pool).await?;
    assert_eq!(replies("sans registre").await?, (0, 2));
    Ok(())
}

/// Contact inconnu, effacé, ou fusionné dans un autre : refus clair, rien d'écrit.
#[tokio::test]
async fn ac_p2_t8b_export_refuses_unknown_erased_or_merged() -> TestResult {
    let (pool, _db) = base().await?;
    let room = Room::new()?;
    let nobody = Who::Email(EmailAddress::parse("personne@example.net")?);
    for who in [contact("0190a8f0-0000-7000-8000-0000000000c9")?, nobody] {
        let refused = run(&pool, &BLOBS, &who, &room.out(), Bounds::default()).await?;
        assert!(matches!(refused, Err(ExportError::NotFound)), "{refused:?}");
    }
    sqlx::query("UPDATE contacts SET merged_into = $1::uuid WHERE id = $2::uuid")
        .bind(NADIA)
        .bind(KARIM)
        .execute(&pool)
        .await?;
    let refused = run(&pool, &BLOBS, &contact(KARIM)?, &room.out(), Bounds::default()).await?;
    assert!(matches!(&refused, Err(ExportError::MergedInto(id)) if id.to_string() == NADIA), "{refused:?}");
    sqlx::query("UPDATE contacts SET merged_into = NULL").execute(&pool).await?;
    sqlx::query("SELECT erase_contact($1::uuid, now())").bind(NADIA).execute(&pool).await?;
    let refused = run(&pool, &BLOBS, &contact(NADIA)?, &room.out(), Bounds::default()).await?;
    assert!(matches!(refused, Err(ExportError::Erased)), "{refused:?}");
    assert_eq!(room.entries()?, Vec::<String>::new());
    Ok(())
}

/// Le contact qui en a absorbé un autre : les deux fiches et les deux demandes, c'est une seule personne.
#[tokio::test]
async fn ac_p2_t8b_export_includes_merged_contacts() -> TestResult {
    let (pool, _db) = base().await?;
    sqlx::query("UPDATE contacts SET merged_into = $1::uuid WHERE id = $2::uuid")
        .bind(NADIA)
        .bind(KARIM)
        .execute(&pool)
        .await?;
    let room = Room::new()?;
    run(&pool, &BLOBS, &contact(NADIA)?, &room.out(), Bounds::default()).await??;
    let export = read(&room.out())?;
    assert_eq!((&export["contacts"][0]["id"], &export["contacts"][1]["id"]), (&json!(NADIA), &json!(KARIM)));
    assert_eq!(export["conversations"].as_array().map(Vec::len), Some(2));
    assert_eq!(export["messages_in_other_conversations"], json!([]));
    Ok(())
}

/// L'audit : le système, l'identifiant du contact et des nombres.
#[tokio::test]
async fn ac_p2_t8b_export_is_audited_without_personal_data() -> TestResult {
    let (pool, _db) = base().await?;
    let room = Room::new()?;
    run(&pool, &BLOBS, &contact(NADIA)?, &room.out(), Bounds::default()).await??;
    let line = format!("system|contact:{NADIA}|{{\"files\": 5, \"missing\": 0, \"messages\": 3}}");
    assert_eq!(exports_audited(&pool).await?, [line]);
    Ok(())
}

/// Stockage pendant la lecture duquel ce contact est effacé, sur une autre connexion.
struct ErasedMeanwhile(sqlx::postgres::PgConnectOptions, &'static str);

impl BlobStore for ErasedMeanwhile {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        let erase = async {
            let mut conn = PgConnection::connect_with(&self.0).await?;
            sqlx::query("SELECT erase_contact($1::uuid, now())").bind(self.1).execute(&mut conn).await
        };
        let done = std::thread::scope(|scope| {
            let work = scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
                runtime.block_on(erase).ok()
            });
            work.join().ok().flatten()
        });
        done.map(|_| Some(content(key.as_bytes()[0]).into_bytes())).ok_or(BlobError::Unavailable)
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

/// Le contact, ou une fiche fusionnée en lui, effacé pendant la copie des fichiers : l'export ne paraît pas.
#[tokio::test]
async fn ac_p2_t8b_export_dropped_if_erased_meanwhile() -> TestResult {
    for erased in [NADIA, KARIM] {
        let (pool, _db) = base().await?;
        sqlx::query("UPDATE contacts SET merged_into = $1::uuid WHERE id = $2::uuid")
            .bind(NADIA)
            .bind(KARIM)
            .execute(&pool)
            .await?;
        let room = Room::new()?;
        let blobs = ErasedMeanwhile(pool.connect_options().as_ref().clone(), erased);
        let refused = run(&pool, &blobs, &contact(NADIA)?, &room.out(), Bounds::default()).await?;
        assert!(matches!(refused, Err(ExportError::Erased)), "{erased} : {refused:?}");
        assert_eq!(room.entries()?, Vec::<String>::new());
        assert_eq!(exports_audited(&pool).await?, Vec::<String>::new());
    }
    Ok(())
}
