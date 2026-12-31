//! P2-T8b : témoin positif d'INV-7. Avant tout effacement, le détecteur `personal_data_left` doit trouver chaque trace
//! du jeu de données, table par table et fichier par fichier : un détecteur qui ne trouve rien ne prouve rien.

use std::path::{Path, PathBuf};

use testkit::erasure::{
    ADMIN, ADMIN_SESSION, ERASE_TOKEN, NADIA, SHAS, content, personal_data_left, reauthenticate_admin, seed,
    store_files,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn dir(test: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("erasure").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn file(sha: &str) -> String {
    let hex = sha.repeat(32);
    format!("sha256/{}/{}/{hex}", hex.get(..2).unwrap_or_default(), hex.get(2..4).unwrap_or_default())
}

/// Chaque table où le jeu met une donnée de Nadia, puis chacun de ses fichiers ; même chose pour Karim.
#[tokio::test]
async fn ac_p2_t8b_inv7_detector_finds_every_trace() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let dir = dir("witness")?;
    store_files(&dir)?;
    let nadia_tables = [
        "public.ai_drafts",
        "public.ai_texts",
        "public.attachments",
        "public.bot_answers",
        "public.bot_list_answers",
        "public.contact_emails",
        "public.contacts",
        "public.conversations",
        "public.drafts",
        "public.email_meta",
        "public.messages",
        "public.outbound_emails",
        "public.outbox",
        "public.reply_files",
    ];
    let mut nadia = personal_data_left(&pool, Some(&dir), "nadia").await?;
    nadia.sort();
    let mut expected: Vec<String> = nadia_tables.iter().map(|t| (*t).to_owned()).collect();
    expected.extend(["01", "02", "a1", "a2", "f1"].iter().map(|sha| file(sha)));
    expected.sort();
    assert_eq!(nadia, expected);
    let mut karim = personal_data_left(&pool, Some(&dir), "KARIM").await?;
    karim.sort();
    let mut expected: Vec<String> = [
        "public.ai_drafts",
        "public.ai_texts",
        "public.attachments",
        "public.bot_answers",
        "public.bot_list_answers",
        "public.contact_emails",
        "public.contacts",
        "public.conversations",
        "public.drafts",
        "public.email_meta",
        "public.messages",
        "public.outbound_emails",
        "public.outbox",
    ]
    .iter()
    .map(|t| (*t).to_owned())
    .collect();
    expected.extend(["04", "a3"].iter().map(|sha| file(sha)));
    expected.sort();
    assert_eq!(karim, expected, "majuscules ignorées");
    // Base seule : aucun fichier cité.
    assert!(personal_data_left(&pool, None, "nadia").await?.iter().all(|t| t.starts_with("public.")));
    Ok(())
}

/// Chaque fichier rangé porte le marqueur de son propriétaire, sous son empreinte.
#[test]
fn ac_p2_t8b_inv7_stored_files_carry_their_owner() -> TestResult {
    let dir = dir("files")?;
    store_files(&dir)?;
    for sha in SHAS {
        let owner = if matches!(sha, "04" | "a3") { "karim" } else { "nadia" };
        assert_eq!(content(sha), format!("{owner}-fichier-{sha}"));
        assert_eq!(std::fs::read_to_string(dir.join(file(sha)))?, content(sha));
    }
    Ok(())
}

/// La ré-authentification de l'administrateur pour l'effacement : session complète, jeton haché avec son geste, à
/// l'instant donné ; une seconde la renouvelle.
#[tokio::test]
async fn ac_p2_t8b_admin_reauthenticated_for_erasure() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    for at in [1_796_205_600_000_000_i64, 1_796_205_700_000_000] {
        reauthenticate_admin(&pool, NADIA, at).await?;
        let row: (String, bool, i64) = sqlx::query_as(
            "SELECT agent_id::text, reauth_token_hash = sha256('waqf:reauth:erase_person:'::bytea || uuid_send($3::uuid) || $2),
                    (extract(epoch FROM reauth_at) * 1000000)::bigint
             FROM sessions WHERE id_hash = sha256($1) AND kind = 'full' AND revoked_at IS NULL",
        )
        .bind(ADMIN_SESSION.as_slice())
        .bind(ERASE_TOKEN.as_slice())
        .bind(NADIA)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row, (ADMIN.to_owned(), true, at));
    }
    Ok(())
}
