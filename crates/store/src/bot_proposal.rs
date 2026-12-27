//! Ce que la page « Relire et mettre en ligne » montre (P5-T6c, BOT §6.1 et §13) : les changements en attente, les textes cités
//! du jour, ce qui bloque et l'empreinte à signer, lus dans un même état de la base. L'empreinte vaut donc pour ce qui est
//! montré ; [`bot_review::publish`] la recalcule et refuse si quelque chose a changé depuis.

use std::collections::BTreeSet;

use domain::authz::CanFollowBot;
use domain::bot::graph::GraphDraft;
use domain::bot::graph::second_person::SecondPerson;
use domain::bot::graph_ready::{GraphFinding, check_graph};
use domain::response::AllowedLinks;
use domain::{Locale, Timestamp};
use domain::{ResponseId, limits};
use kb::bot_format::CitedResponse;
use sqlx::{Connection, PgConnection};

use crate::bot::{self, BotStoreError};
use crate::bot_approval::{self, Approval};
use crate::bot_review::{self, ContentDigest, content, library, number_u64, second_person_reasons};
use crate::bot_rollback::{self, Waiting};
use crate::responses::LateTranslation;

/// Peut-on mettre ce contenu en ligne ?
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ready {
    Yes {
        digest: ContentDigest,
        /// Pourquoi l'accord d'une deuxième personne est demandé (V1) ; vide : il ne l'est pas. `None` : la version en
        /// ligne manque ou ne se compare pas.
        second: Option<BTreeSet<SecondPerson>>,
        /// Les accords valables sur ce contenu, pour la personne qui lit.
        approvals: Vec<Approval>,
    },
    /// Des constats bloquent.
    No,
    /// Le bot, ou un parcours dans une langue, dépasse la taille permise.
    TooLarge,
    /// Un texte cité de la bibliothèque ne se lit plus : ni constats, ni textes.
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub draft: GraphDraft,
    /// La version désignée ; `None` : jamais mis en ligne.
    pub version: Option<u64>,
    /// Les langues que cette mise en ligne servirait.
    pub languages: Vec<Locale>,
    /// Les réponses citées, avec leurs textes du jour dans ces langues ; sans texte si le bot ne peut pas les montrer.
    pub cited: Vec<CitedResponse>,
    pub findings: Vec<GraphFinding>,
    pub ready: Ready,
    /// Comme dans [`bot_review::late`].
    pub late: Option<Vec<LateTranslation>>,
    /// Qui a fait les changements en attente.
    pub authors: Vec<String>,
    /// Écarts d'un retour arrière à annuler ou à confirmer avant cette mise en ligne.
    pub discarded: Vec<Waiting>,
}

/// `None` : aucun changement en attente. `asked` : les langues demandées, sinon celles de la version désignée, sinon `first`.
pub async fn propose(
    conn: &mut PgConnection,
    reader: &CanFollowBot,
    (asked, first): (Option<&[Locale]>, &[Locale]),
    allowed: &AllowedLinks,
    now: Timestamp,
) -> Result<Option<Proposal>, BotStoreError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let Some(draft) = bot::draft(&mut tx).await? else { return Ok(None) };
    let live: Option<(i64, Vec<String>)> = sqlx::query_as(
        "SELECT v.number, v.languages FROM bot_live l JOIN bot_versions v ON v.number = l.version WHERE l.id = 1",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let version = live.as_ref().map(|(number, _)| number_u64(*number)).transpose()?;
    let languages: Vec<Locale> = match (asked, live) {
        (Some(asked), _) => asked.to_vec(),
        (None, Some((_, codes))) => {
            codes.iter().map(|c| Locale::parse(c)).collect::<Result<_, _>>().map_err(|_| BotStoreError::Corrupt)?
        }
        (None, None) => first.to_vec(),
    };
    if languages.len() > limits::BOT_LANGUAGES_MAX {
        return Err(BotStoreError::TooLarge);
    }
    let authors: Vec<String> = sqlx::query_scalar(
        "SELECT a.display_name FROM agents a WHERE a.id IN (SELECT author_id FROM bot_draft_ops) ORDER BY a.display_name, a.id",
    )
    .fetch_all(&mut *tx)
    .await?;
    let (state, cited) = match library(&mut tx, draft.graph(), &languages, allowed).await {
        Ok(read) => read,
        Err(BotStoreError::Corrupt) => {
            let (cited, findings, ready) = (Vec::new(), Vec::new(), Ready::Unreadable);
            return Ok(Some(Proposal {
                draft,
                version,
                languages,
                cited,
                findings,
                ready,
                late: None,
                authors,
                discarded: Vec::new(),
            }));
        }
        Err(error) => return Err(error),
    };
    let shown: Vec<ResponseId> = cited.iter().filter(|c| !c.texts.is_empty()).map(|c| c.id).collect();
    let late = bot_review::late(&mut tx, &shown, &languages).await?;
    let findings = check_graph(draft.graph(), &state);
    let ready = match content(&draft, &state, cited.clone()) {
        Ok((copy, digest)) => Ready::Yes {
            digest,
            second: second_person_reasons(&mut tx, &copy).await?,
            approvals: bot_approval::given(&mut tx, reader.agent(), &digest, now).await?,
        },
        Err(BotStoreError::NotReady) => Ready::No,
        Err(BotStoreError::TooLarge) => Ready::TooLarge,
        Err(error) => return Err(error),
    };
    let (discarded, ready) = match bot_rollback::blocking(&mut tx, &languages).await {
        Ok(discarded) => (discarded, ready),
        // La version en ligne ne se lit plus : rien ne dit ce que le retour a écarté, et la mise en ligne serait refusée.
        Err(BotStoreError::Corrupt) => (Vec::new(), Ready::Unreadable),
        Err(error) => return Err(error),
    };
    tx.commit().await?;
    Ok(Some(Proposal { draft, version, languages, cited, findings, ready, late, authors, discarded }))
}
