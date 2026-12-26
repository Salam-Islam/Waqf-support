//! Pages de test du centre d'aide.

use testkit::articles::{Page, publish};

/// P5-T15g : l'original et sa traduction sont en ligne, dans la même collection et le même groupe.
#[tokio::test]
async fn ac_p5_t15_test_pages_are_live() -> Result<(), Box<dyn std::error::Error>> {
    let (pool, _db) = testkit::db::fresh().await?;
    let agent = "0190a8f0-0000-7000-8000-00000000000a";
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'agent')")
        .bind(agent)
        .execute(&pool)
        .await?;
    let original = "0193b5f0-0000-7000-8000-0000000000a1";
    let fr = Page { id: original, original, lang: "fr", slug: "veille", title: "Veille", body: "Un." };
    publish(&pool, agent, fr).await?;
    let id = "0193b5f0-0000-7000-8000-0000000000a2";
    publish(&pool, agent, Page { id, lang: "ar", slug: "sukun", title: "سكون", body: "واحد.", ..fr }).await?;
    let live: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT a.translation_group::text, a.locale, c.slug || '/' || a.slug, v.title, v.body_md
         FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
         JOIN kb_collections c ON c.id = a.collection_id ORDER BY a.id",
    )
    .fetch_all(&pool)
    .await?;
    let row = |lang: &str, path: &str, title: &str, body: &str| {
        (original.to_owned(), lang.to_owned(), path.to_owned(), title.to_owned(), body.to_owned())
    };
    assert_eq!(live, [row("fr", "ecran/veille", "Veille", "Un."), row("ar", "ecran/sukun", "سكون", "واحد.")]);
    Ok(())
}
