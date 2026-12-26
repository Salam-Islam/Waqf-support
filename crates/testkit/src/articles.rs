//! Pages du centre d'aide pour les tests d'autres écrans (textes inventés).

use sqlx::PgPool;

/// Une page en ligne : son numéro, celui de son original (le même pour un original), sa langue, son adresse et son texte.
#[derive(Debug, Clone, Copy)]
pub struct Page<'a> {
    pub id: &'a str,
    pub original: &'a str,
    pub lang: &'a str,
    pub slug: &'a str,
    pub title: &'a str,
    pub body: &'a str,
}

/// Écrit cette page par `author` et la met en ligne, dans la collection « ecran », créée au besoin.
pub async fn publish(pool: &PgPool, author: &str, page: Page<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{\"fr\":\"Écran\"}') ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, source_version, author_id, updated_at)
         SELECT $1::uuid, c.id, $2::uuid, $3, $4, $5, $6, CASE WHEN $1 = $2 THEN NULL ELSE 1 END, $7::uuid, now()
         FROM kb_collections c WHERE c.slug = 'ecran'",
    )
    .bind(page.id)
    .bind(page.original)
    .bind(page.lang)
    .bind(page.slug)
    .bind(page.title)
    .bind(page.body)
    .bind(author)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO article_versions (article_id, number, title, body_md, source_version, author_id, created_at)
         SELECT id, 1, title, body_md, source_version, author_id, updated_at FROM articles WHERE id = $1::uuid",
    )
    .bind(page.id)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE articles SET status = 'published', live_version = 1 WHERE id = $1::uuid")
        .bind(page.id)
        .execute(pool)
        .await?;
    Ok(())
}
