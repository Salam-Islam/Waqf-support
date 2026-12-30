//! Petits graphes du bot pour les tests du stockage (textes inventés).

use domain::bot::graph::{Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphOp};
use domain::bot::{Description, Label, Message, Texts};
use domain::{ArticleImageId, Locale, ResponseId};
use sqlx::PgPool;

type Fail = Box<dyn std::error::Error>;

/// Un même texte dans chaque langue donnée.
pub fn label(langs: &[Locale], text: &str) -> Result<Texts<Label>, Fail> {
    Ok(Texts::new(langs.iter().map(|l| Ok((*l, Label::parse(text)?))).collect::<Result<_, Fail>>()?)?)
}

pub fn message(langs: &[Locale], text: &str) -> Result<Texts<Message>, Fail> {
    Ok(Texts::new(langs.iter().map(|l| Ok((*l, Message::parse(text)?))).collect::<Result<_, Fail>>()?)?)
}

/// Cette image, décrite d'un même texte dans chaque langue donnée.
pub fn image(langs: &[Locale], id: &str, text: &str, next: u32) -> Result<BlockKind, Fail> {
    let text = Texts::new(langs.iter().map(|l| Ok((*l, Description::parse(text)?))).collect::<Result<_, Fail>>()?)?;
    Ok(BlockKind::Image { image: ArticleImageId::parse(id)?, text, next: Some(BlockId::new(next)?) })
}

/// Une image de la bibliothèque, sa copie `png` prête, envoyée par `author` à `at` (microsecondes).
pub async fn stored_image(pool: &PgPool, id: &str, author: &str, png: &[u8], at: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO article_images (id, state, png, width, height, author_id, created_at, settled_at)
         SELECT $1::uuid, 'ready', $2, 3, 2, $3::uuid, t, t
         FROM (SELECT to_timestamp(0) + $4 * interval '1 microsecond' AS t) AS at",
    )
    .bind(id)
    .bind(png)
    .bind(author)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Les blocs numérotés à partir de 1 (le premier est le Début), dans le seul parcours par défaut ; compteurs au plus juste.
pub fn single_flow(kinds: Vec<BlockKind>) -> Result<GraphDraft, Fail> {
    let next = u32::try_from(kinds.len())? + 1;
    let blocks =
        (1..next).zip(kinds).map(|(n, kind)| Ok(Block { id: BlockId::new(n)?, kind })).collect::<Result<_, Fail>>()?;
    let flow = Flow { id: FlowId::new(1)?, name: Label::parse("Accueil")?, kind: FlowKind::Default, blocks };
    Ok(GraphDraft::new(Graph::new(vec![flow])?, 0, next, 2)?)
}

/// Début (1), boutons « Connexion » et « Autre » (2), réponse citée (3), équipe (4), en français.
pub fn small(answer: &str) -> Result<GraphDraft, Fail> {
    let fr = [Locale::parse("fr")?];
    let to = |n| BlockId::new(n).map(Some);
    single_flow(vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Buttons {
            text: message(&fr, "Quel souci ?")?,
            buttons: vec![
                Button { label: label(&fr, "Connexion")?, next: to(3)? },
                Button { label: label(&fr, "Autre")?, next: to(4)? },
            ],
        },
        BlockKind::Answer(ResponseId::parse(answer)?),
        BlockKind::Team,
    ])
}

/// Une version écrite telle quelle en base et désignée en marche, sans passer par la mise en ligne (ses empreintes sont
/// fausses) : accueil (2) « Mon <compte> » vers une liste (3), « Autre » vers l'équipe (4) ; la liste mène à l'équipe.
/// Rend le début de l'empreinte qui la désigne, comme le lien vers le formulaire l'écrit.
pub async fn raw_running(pool: &PgPool) -> Result<String, Fail> {
    let texts = r#"{"format":2,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[
        {"id":1,"type":"start","next":2},
        {"id":2,"type":"buttons","text":{"fr":"Quel souci ?"},"buttons":[{"label":{"fr":"Mon <compte>"},"next":3},{"label":{"fr":"Autre"},"next":4}]},
        {"id":3,"type":"buttons","text":{"fr":"Lequel ?"},"buttons":[{"label":{"fr":"Accès"},"next":4},{"label":{"fr":"Fermer"},"next":4}]},
        {"id":4,"type":"team"}]}],"responses":[]}"#;
    raw_version(pool, texts).await
}

/// La même, qui pose des questions : prénom (2, passable), puis jour (3), qui cite le prénom ; puis l'équipe (4).
pub async fn raw_asking(pool: &PgPool) -> Result<String, Fail> {
    let texts = r#"{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[
        {"id":1,"type":"start","next":2},
        {"id":2,"type":"question","text":{"fr":"Votre <prénom> ?"},"name":"Prénom","answer":"short_text","fallback":{"fr":"ami"},"received":3,"skipped":3},
        {"id":3,"type":"question","text":{"ar":"منذ متى يا {{2}}؟","fr":"Depuis quel jour, {{2}} ?"},"name":"Jour","answer":"date","fallback":{},"received":4},
        {"id":4,"type":"team"}]}],"responses":[]}"#;
    raw_version(pool, texts).await
}

/// Étiquette que pose [`raw_filing`].
pub const FILED_TAG: &str = "0193b5f0-0000-7000-8000-0000000000c1";

/// La même, qui classe : « Panne » (2) montre une page (3) et une vidéo (4), puis pose une étiquette (5), la priorité haute (6) et
/// le produit « horloge » (7) avant l'équipe (8) ; « Autre » y mène tout droit. L'étiquette et le produit sont créés.
/// Depuis « /horloge », un autre parcours classe (même étiquette, priorité normale, même produit) et s'ouvre sur l'équipe (15).
pub async fn raw_filing(pool: &PgPool) -> Result<String, Fail> {
    sqlx::query("INSERT INTO tags (id, slug, label, color) VALUES ($1::uuid, 'panne', '{\"fr\":\"P\",\"ar\":\"P\",\"en\":\"P\"}', '#112233')")
        .bind(FILED_TAG)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position) VALUES ('product', 'horloge', 'H', 'H', 'H', 1), ('product', 'tableau', 'T', 'T', 'T', 2)")
        .execute(pool)
        .await?;
    let texts = r#"{"format":3,"flows":[{"id":2,"name":"Horloge","kind":"main","trigger":{"channels":["site"],"paths":["/horloge"],"locales":["fr"]},"blocks":[
        {"id":11,"type":"start","next":12},
        {"id":12,"type":"mark","tag":"0193b5f0-0000-7000-8000-0000000000c1","next":13},
        {"id":13,"type":"mark","priority":"normal","next":14},
        {"id":14,"type":"mark","product":"horloge","next":15},
        {"id":15,"type":"team"}]},
        {"id":1,"name":"Accueil","kind":"default","blocks":[
        {"id":1,"type":"start","next":2},
        {"id":2,"type":"buttons","text":{"fr":"Quel souci ?"},"buttons":[{"label":{"fr":"Panne"},"next":3},{"label":{"fr":"Autre"},"next":8}]},
        {"id":3,"type":"link","text":{"fr":"Régler l'heure"},"url":"https://example.org/aide/heure","next":4},
        {"id":4,"type":"video","text":{"fr":"Voir le réglage"},"url":"https://www.youtube.com/watch?v=dQw4w9_Wg-Q&t=90s","next":5},
        {"id":5,"type":"mark","tag":"0193b5f0-0000-7000-8000-0000000000c1","next":6},
        {"id":6,"type":"mark","priority":"high","next":7},
        {"id":7,"type":"mark","product":"horloge","next":8},
        {"id":8,"type":"team"}]}],"responses":[]}"#;
    raw_version(pool, texts).await
}

/// Liste sans demande où range [`raw_listing`].
pub const LIST: &str = "0193b5f0-0000-7000-8000-0000000000d1";

/// La même, qui demande un prénom (2, passable) et une idée (3, passable), puis les range dans la liste [`LIST`] (4), créée ici ;
/// le remerciement cite le prénom.
pub async fn raw_listing(pool: &PgPool) -> Result<String, Fail> {
    sqlx::query("INSERT INTO bot_lists (id, name, created_at) VALUES ($1::uuid, 'Idées', to_timestamp(0))")
        .bind(LIST)
        .execute(pool)
        .await?;
    let texts = r#"{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[
        {"id":1,"type":"start","next":2},
        {"id":2,"type":"question","text":{"fr":"Votre <prénom> ?"},"name":"Prénom","answer":"short_text","fallback":{"fr":"ami"},"received":3,"skipped":3},
        {"id":3,"type":"question","text":{"fr":"Votre idée ?"},"name":"Idée","answer":"long_text","fallback":{},"received":4,"skipped":4},
        {"id":4,"type":"list","text":{"fr":"Merci {{2}}, c'est <noté> !"},"list":"0193b5f0-0000-7000-8000-0000000000d1"}]}],"responses":[]}"#;
    raw_version(pool, texts).await
}

async fn raw_version(pool: &PgPool, texts: &str) -> Result<String, Fail> {
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, created_at)
         VALUES (1, 'first', '{fr}', $1, sha256('contenu'), sha256('version'), to_timestamp(0))",
    )
    .bind(texts)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = 1, state = 'running'").execute(pool).await?;
    Ok(sqlx::query_scalar("SELECT left(encode(record_digest, 'hex'), 16) FROM bot_versions").fetch_one(pool).await?)
}

/// Geste qui change le libellé français du bouton de rang `rank` du bloc `id`, le reste gardé.
pub fn relabel(draft: &GraphDraft, id: u32, rank: usize, text: &str) -> Result<GraphOp, Fail> {
    let (id, fr) = (BlockId::new(id)?, Locale::parse("fr")?);
    let found = draft.graph().flows().iter().flat_map(|f| &f.blocks).find(|b| b.id == id).ok_or("bloc absent")?;
    let mut kind = found.kind.clone();
    if let BlockKind::Buttons { buttons, .. } = &mut kind {
        let button = buttons.get_mut(rank).ok_or("bouton absent")?;
        let mut all: Vec<_> = button.label.entries().iter().filter(|(l, _)| *l != fr).cloned().collect();
        all.push((fr, Label::parse(text)?));
        button.label = Texts::new(all)?;
    }
    Ok(GraphOp::SetBlock { id, kind })
}

/// Session complète de cet agent, ré-authentifiée à `at` (microsecondes) pour le jeton d'empreinte `token`. Écrit en base
/// comme la cérémonie le ferait ; `session` et `token` sont des empreintes SHA-256.
pub async fn signed(
    pool: &sqlx::PgPool,
    agent: &str,
    session: &[u8],
    token: &[u8],
    at: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, reauth_at, reauth_token_hash)
         SELECT $1, $2::uuid, t, t, t + interval '1 hour', t, $3
         FROM (SELECT to_timestamp(0) + $4 * interval '1 microsecond' AS t) AS at
         ON CONFLICT (id_hash) DO UPDATE SET reauth_at = excluded.reauth_at, reauth_token_hash = excluded.reauth_token_hash",
    )
    .bind(session)
    .bind(agent)
    .bind(token)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Délai de sécurité coché par le propriétaire (P5-T17b), avec cet accord d'une deuxième personne : sans cet appel, rien
/// n'attend.
pub async fn delay(pool: &sqlx::PgPool, hours: i32, second: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE service_settings SET bot_lockout_on = true, bot_lockout_hours = $1, bot_second_person = $2")
        .bind(hours)
        .bind(second)
        .execute(pool)
        .await?;
    Ok(())
}
