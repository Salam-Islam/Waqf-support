//! Relecture avant mise en ligne (P5-T3b1, BOT §6.1) : le plan en attente et la dernière révision de chaque réponse
//! citée, lus dans un même état de la base ; les liens sont revérifiés avec la liste du jour ; la vérification du domaine
//! rend tous les constats ; l'empreinte du contenu n'existe que pour un plan prêt. La mise en ligne (P5-T3b2) refait le
//! même calcul dans sa transaction et refuse si l'empreinte diffère de celle montrée ici. Le texte commun d'une réponse
//! ne porte jamais de variable d'email (refusée à l'écriture) : `ResponseUse::EmailVariables` n'est donc pas produit ici.
//! Un texte stocké qui ne passe plus les règles du jour, autres que la liste des liens, rend le bot illisible (`Corrupt`).

use domain::bot::{Finding, Outline, ResponseUse, TopicKind, check, ready};
use domain::response::{AllowedLinks, ResponseError, ResponseScope, ResponseText, ResponseTitle, TextKind};
use domain::{Locale, ResponseId, limits};
use kb::bot_format::{self, CitedResponse, Exchange};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};

use crate::bot::{self, BotStoreError};

/// Empreinte du contenu d'une future version : langues servies, plan et textes des réponses citées dans ces langues.
/// Elle se répète pour un même contenu (retour arrière, BOT §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentDigest([u8; 32]);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub findings: Vec<Finding>,
    /// `None` tant qu'une erreur bloque la mise en ligne.
    pub digest: Option<ContentDigest>,
}

/// Relit les changements en attente avec l'état du jour de la bibliothèque, sans rien écrire.
pub async fn review(
    conn: &mut PgConnection,
    served: &[Locale],
    allowed: &AllowedLinks,
) -> Result<Review, BotStoreError> {
    // Au-delà, des textes manqueraient à la lecture bornée ci-dessous.
    if served.len() > limits::BOT_LANGUAGES_MAX {
        return Err(BotStoreError::TooLarge);
    }
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let draft = bot::draft(&mut tx).await?.ok_or(BotStoreError::NoDraft)?;
    let (uses, cited) = library(&mut tx, draft.outline(), served, allowed).await?;
    tx.commit().await?;
    let findings = check(draft.outline(), served, &uses);
    let digest = match ready(draft.outline(), served, &uses) {
        Ok(done) => Some(digest(
            done.served(),
            Exchange::new(done.outline().clone(), cited).map_err(|_| BotStoreError::Corrupt)?,
        )?),
        Err(_) => None,
    };
    Ok(Review { findings, digest })
}

/// Étiquette de l'encodage de l'empreinte : le fichier d'échange canonique du format 1. Changer de format ou de mise en
/// page change l'étiquette, et l'ancien encodage reste disponible pour recalculer l'empreinte des versions existantes.
const ENCODING: &[u8] = b"waqf-bot-content/format-1\n";

fn digest(served: &[Locale], exchange: Exchange) -> Result<ContentDigest, BotStoreError> {
    let mut hash = Sha256::new();
    hash.update(ENCODING);
    for locale in served {
        hash.update(locale.as_str().as_bytes());
        hash.update(b",");
    }
    hash.update(b"\n");
    hash.update(bot_format::write(&exchange).map_err(|_| BotStoreError::Corrupt)?);
    Ok(ContentDigest(hash.finalize().into()))
}

type Meta = (String, String, String, bool, bool);
type Text = (String, String, String, Vec<String>, Vec<String>);

/// État de chaque réponse citée et, pour celles que le bot peut montrer, leur texte commun dans les langues servies.
async fn library(
    conn: &mut PgConnection,
    outline: &Outline,
    served: &[Locale],
    allowed: &AllowedLinks,
) -> Result<(Vec<(ResponseId, ResponseUse)>, Vec<CitedResponse>), BotStoreError> {
    let mut ids: Vec<String> = outline
        .themes()
        .iter()
        .flat_map(|theme| theme.topics())
        .filter_map(|topic| match topic.kind {
            TopicKind::Answer(id) => Some(id.as_uuid().to_string()),
            TopicKind::Unanswered | TopicKind::Team => None,
        })
        .collect();
    ids.sort();
    ids.dedup();
    let langs: Vec<&str> = served.iter().map(Locale::as_str).collect();
    let metas: Vec<Meta> = sqlx::query_as(
        "SELECT id::text, title, scope, official, archived_at IS NOT NULL FROM responses WHERE id = ANY($1::uuid[])",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await?;
    let texts: Vec<Text> = sqlx::query_as(
        "SELECT DISTINCT ON (response_id, lang) response_id::text, lang, body,
                ARRAY(SELECT l->>'host' FROM jsonb_array_elements(body_links) WITH ORDINALITY AS t(l, i) ORDER BY i),
                ARRAY(SELECT l->>'path' FROM jsonb_array_elements(body_links) WITH ORDINALITY AS t(l, i) ORDER BY i)
         FROM response_revisions WHERE response_id = ANY($1::uuid[]) AND lang = ANY($2)
         ORDER BY response_id, lang, revision DESC LIMIT $3",
    )
    .bind(&ids)
    .bind(&langs)
    .bind(i64::try_from(limits::BOT_CITED_TEXTS_MAX).map_err(|_| BotStoreError::Corrupt)?)
    .fetch_all(&mut *conn)
    .await?;
    let (mut uses, mut cited) = (Vec::new(), Vec::new());
    for (id, title, scope, official, archived) in metas {
        let id = ResponseId::parse(&id).map_err(|_| BotStoreError::Corrupt)?;
        let scope = ResponseScope::parse(&scope).map_err(|_| BotStoreError::Corrupt)?;
        // Les textes d'une réponse que le bot ne montrera pas ne sont pas relus : un ancien texte ne la rend pas illisible.
        let shown = scope == ResponseScope::Public && !archived;
        let own = texts.iter().filter(|t| shown && ResponseId::parse(&t.0).ok() == Some(id));
        let (mut lengths, mut kept, mut refused) = (Vec::new(), Vec::new(), false);
        for (_, lang, body, hosts, paths) in own {
            let links: Vec<(String, String)> = hosts.iter().cloned().zip(paths.iter().cloned()).collect();
            let stored =
                ResponseText::from_stored(body, &links, TextKind::Common).map_err(|_| BotStoreError::Corrupt)?;
            let authored = stored.authored();
            match ResponseText::parse(&authored, TextKind::Common, allowed) {
                Ok(text) => {
                    let locale = Locale::parse(lang).map_err(|_| BotStoreError::Corrupt)?;
                    lengths.push((locale, authored.chars().count()));
                    kept.push((locale, text));
                }
                Err(ResponseError::LinkNotAllowed) => refused = true,
                Err(_) => return Err(BotStoreError::Corrupt),
            }
        }
        let state = match (scope, archived, refused, official) {
            (ResponseScope::Agents, _, _, _) => ResponseUse::AgentsOnly,
            (_, true, _, _) => ResponseUse::Archived,
            (_, _, true, _) => ResponseUse::LinkRefused,
            (_, _, _, true) => ResponseUse::Official { lengths },
            _ => ResponseUse::Usable { lengths },
        };
        let title = ResponseTitle::parse(&title).map_err(|_| BotStoreError::Corrupt)?;
        uses.push((id, state));
        cited.push(CitedResponse { id, title, official, texts: kept });
    }
    Ok((uses, cited))
}
