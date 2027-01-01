//! Trancher les changements écartés par un retour arrière (P5-T6d, BOT §6.5). La page « Relire et mettre en ligne » les liste ;
//! chacun reprend la valeur en ligne d'un geste (`POST /bot/discarded/{écart}`, D10), ou se garde, signé par la clé d'accès
//! (`GET /bot/discarded/{écart}` puis `POST /bot/confirm`, D11). Toutes les règles sont dans `store::bot_rollback`.

use askama::Template;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use domain::authz::{can_edit_bot, can_edit_shared_responses, can_follow_bot, can_publish_bot};
use domain::bot::graph::{BlockId, Button, Flow, FlowId, Graph, became};
use domain::ports::SecretRng;
use domain::{BotOpId, Locale, ResponseId};
use serde::Deserialize;
use store::bot::BotStoreError;
use store::bot_key::BotKey;
use store::bot_rollback::{self, Discarded, Waiting};
use store::responses::{Editor, ResponsesError};

use crate::admin_tags::field;
use crate::bot_changes::{Change, Target, separators};
use crate::bot_history::not_found;
use crate::bot_publish::{answer, asked, failed, read, sheet};
use crate::bot_switch::Lock;
use crate::i18n::Tr;
use crate::inbox::Nav;
use crate::login::refused;
use crate::os_rng::OsSecretRng;
use crate::reauth::token;
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Reprendre la valeur en ligne : un geste, ou la phrase qui dit quoi faire à la place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Undo {
    Yes,
    No(Option<&'static str>),
}

/// Un changement écarté, en mots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Aside {
    pub(crate) id: i64,
    pub(crate) title: String,
    /// Ce qui diffère de la version en ligne.
    pub(crate) what: String,
    pub(crate) undo: Undo,
    /// Révision du texte de la réponse.
    pub(crate) seen: Option<u32>,
    of: Option<Target>,
    /// Le libellé d'un bouton : son rang dans la version en ligne, et sa langue.
    button: Option<(usize, Option<String>)>,
    /// Où le voir sur le dessin.
    pub(crate) see: Option<String>,
}

/// Où est chaque écart : sa place sur le dessin, et son parcours, car deux blocs peuvent porter le même titre. Un bloc « retiré » qui n'a fait que changer de parcours le dit.
pub(crate) fn place(asides: &mut [Aside], changes: &[Change], before: &Graph, after: &Graph, tr: &Tr<'_>) {
    let home = |graph: &Graph, id: BlockId| {
        let holds = |flow: &&Flow| flow.blocks.iter().any(|block| block.id == id);
        graph.flows().iter().find(holds).map(|flow| (flow.id, flow.name.as_str().to_owned()))
    };
    for aside in asides {
        aside.see = changes.iter().find(|change| Some(change.of) == aside.of).and_then(|change| change.see.clone());
        let Some(Target::Block(id)) = aside.of else { continue };
        let (was, is) = (home(before, id), home(after, id));
        let moved = was.as_ref().zip(is.as_ref()).is_some_and(|((was, _), (is, _))| was != is);
        if moved && aside.what == tr.msg("aside-block-removed") {
            aside.what = tr.msg("aside-block-moved");
        }
        // Comme la comparaison plus bas, le rang qu'il a maintenant ; si ce n'est pas lui qui diffère, son rang égarerait.
        if let Some((rank, lang)) = &aside.button
            && let (Some(old), Some(new)) = (buttons(before, id), buttons(after, id))
        {
            let said = |list: &[Button], rank: usize| {
                let button = list.get(rank)?;
                let text = button.label.entries().iter().find(|(l, _)| Some(l.as_str()) == lang.as_deref());
                text.map(|(_, text)| text.as_str().to_owned())
            };
            let now = became(old, new).get(*rank).copied().filter(|now| *now < new.len());
            let now = now.filter(|now| said(old, *rank) != said(new, *now));
            aside.what = match now {
                Some(now) => button(now, lang.as_deref(), tr),
                None => spoken(tr.msg("aside-button-any"), lang.as_deref(), tr),
            };
        }
        if let Some((_, name)) = is.or(was) {
            aside.what.push_str(separators(tr).1);
            aside.what.push_str(&tr.with("bot-log-flow-title", name));
        }
    }
}

fn buttons(graph: &Graph, id: BlockId) -> Option<&[Button]> {
    graph.flows().iter().flat_map(|flow| &flow.blocks).find(|block| block.id == id).map(|block| block.kind.buttons())
}

/// Le libellé du bouton de ce rang, dans cette langue.
fn button(rank: usize, lang: Option<&str>, tr: &Tr<'_>) -> String {
    spoken(tr.with("aside-button", rank + 1), lang, tr)
}

fn spoken(said: String, lang: Option<&str>, tr: &Tr<'_>) -> String {
    match lang {
        Some(lang) => format!("{said} ({})", language_name(tr, lang)),
        None => said,
    }
}

fn target(mark: &Discarded) -> Option<Target> {
    let number = |n: i64| u32::try_from(n).ok();
    if mark.change == "language" {
        return Some(Target::Languages);
    }
    if let Some(response) = &mark.response {
        return ResponseId::parse(response).ok().map(Target::Response);
    }
    match (mark.block, mark.flow) {
        (Some(block), _) => BlockId::new(number(block)?).ok().map(Target::Block),
        (None, Some(flow)) => FlowId::new(number(flow)?).ok().map(Target::Flow),
        (None, None) => None,
    }
}

/// Clé de la phrase qui dit ce qui diffère.
fn what_key(change: &str) -> &'static str {
    match change {
        "flow_added" => "aside-flow-added",
        "flow_removed" => "aside-flow-removed",
        "flow_moved" => "aside-flow-moved",
        "flow_name" => "aside-flow-name",
        "flow_kind" => "aside-flow-kind",
        "block_order" => "aside-block-order",
        "block_added" => "aside-block-added",
        "block_removed" => "aside-block-removed",
        "kind" => "aside-kind",
        "links" => "aside-links",
        "text" => "aside-text",
        "response" => "aside-response",
        _ => "aside-language",
    }
}

fn what(mark: &Discarded, tr: &Tr<'_>) -> String {
    let lang = mark.lang.as_deref();
    match rank(mark) {
        Some(rank) => button(rank, lang, tr),
        None => spoken(tr.msg(what_key(&mark.change)), lang, tr),
    }
}

fn rank(mark: &Discarded) -> Option<usize> {
    mark.button.and_then(|rank| usize::try_from(rank).ok())
}

/// Les écarts à trancher, avec le titre que leur donne la comparaison montrée plus bas.
pub(crate) fn asides(waiting: &[Waiting], changes: &[Change], tr: &Tr<'_>) -> Vec<Aside> {
    let aside = |Waiting { mark, undo, revision }: &Waiting| {
        let of = target(mark);
        let change = changes.iter().find(|change| Some(change.of) == of);
        Aside {
            id: mark.id,
            title: change.map_or_else(|| tr.msg("aside-unnamed"), |change| change.title.clone()),
            what: what(mark, tr),
            undo: match mark.change.as_str() {
                "block_order" => Undo::No(None),
                "language" => Undo::No(Some("aside-choose")),
                _ if *undo => Undo::Yes,
                _ => Undo::No(Some("aside-no-undo")),
            },
            seen: *revision,
            of,
            button: rank(mark).map(|rank| (rank, mark.lang.clone())),
            see: None,
        }
    };
    waiting.iter().map(aside).collect()
}

#[derive(Template)]
#[template(path = "bot_keep.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    aside: Aside,
    changes: Vec<Change>,
    revision: u64,
    lock: Option<Lock>,
    /// La page de relecture, avec ses langues.
    next: String,
}

/// Garder un changement écarté : ce qu'il remettrait en ligne, puis la clé d'accès.
pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let (Ok(cap), Ok(_)) = (can_follow_bot(&principal), can_publish_bot(&principal)) else { return not_found() };
    let Ok(id) = id.parse::<i64>() else { return not_found() };
    let found = match read(&state, &cap, &principal, asked(query.as_deref()).as_deref()).await {
        Ok(Some(found)) => found,
        Ok(None) => return not_found(),
        Err(error) => return failed(&error),
    };
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let sheet = match sheet(&state, found, &principal, &tr) {
            Ok(sheet) => sheet,
            Err(error) => return failed(&error),
        };
        let next = sheet.here();
        // Déjà tranché, ou plus rien ne diffère : la relecture dit où l'on en est.
        let Some(aside) = sheet.aside.into_iter().find(|aside| aside.id == id) else {
            return no_store(Redirect::to(&next).into_response());
        };
        let changes = sheet.changes.into_iter().filter(|change| Some(change.of) == aside.of);
        // Cette page garde le changement : elle ne propose pas de l'annuler.
        let changes = changes.map(|change| Change { take: None, alone: None, see: None, ..change }).collect();
        render(&Page {
            purpose: "bot_confirm",
            aside,
            changes,
            revision: sheet.revision,
            lock: sheet.s.lock,
            next,
            tr,
            nav,
            csrf_token,
        })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct ConfirmRequest {
    mark: String,
    revision: String,
}

pub(crate) async fn confirm(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<ConfirmRequest>,
) -> Response {
    let Ok(cap) = can_publish_bot(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let (Ok(mark), Ok(revision)) = (req.mark.parse(), req.revision.parse()) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let Some(token) = token(&headers) else { return refused(&state, &headers) };
    let done = async {
        let key = BotKey { session: &session, token: &token };
        let mut conn = state.pool.acquire().await?;
        bot_rollback::confirm(&mut conn, &cap, key, mark, revision, state.clock.now()).await
    };
    answer(&state, &headers, done.await)
}

/// Les phrases d'un refus, que la page relue montre (`refused`).
const REFUSALS: [&str; 7] =
    ["take-first", "aside-stale", "aside-first", "aside-link", "aside-archived", "aside-busy", "gesture-too-many"];

/// Une adresse ne fait dire à la page que l'une de ces phrases.
pub(crate) fn refusal_said(asked: &str) -> Option<&'static str> {
    REFUSALS.into_iter().find(|key| *key == asked)
}

/// La phrase d'un refus ; `None` : une panne, journalisée.
pub(crate) fn refusal(error: &BotStoreError) -> Option<&'static str> {
    Some(match error {
        BotStoreError::Conflict | BotStoreError::NoVersion | BotStoreError::NoDraft => "aside-stale",
        BotStoreError::Response(ResponsesError::Conflict) => "aside-stale",
        BotStoreError::NoUndo => "aside-first",
        BotStoreError::LinkRefused => "aside-link",
        BotStoreError::Response(ResponsesError::Archived) => "aside-archived",
        BotStoreError::TooManyGestures => "gesture-too-many",
        BotStoreError::Busy | BotStoreError::Response(ResponsesError::Busy) => "aside-busy",
        _ => return None,
    })
}

/// Reprendre la valeur en ligne : dans les changements en attente, ou dans la bibliothèque pour le texte d'une réponse.
pub(crate) async fn undo(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let (Ok(cap), Ok(kb)) = (can_edit_bot(&principal), can_edit_shared_responses(&principal)) else {
        return not_found();
    };
    let (Ok(id), Ok(revision)) = (id.parse::<i64>(), field(&form, "revision").parse::<u64>()) else {
        return not_found();
    };
    let (seen, languages) = (field(&form, "seen").parse::<u32>().ok(), asked(std::str::from_utf8(&form).ok()));
    let Some(op) = fresh_op() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    let done = async {
        let mut conn = state.pool.acquire().await?;
        let (links, now) = (state.links(&mut conn).await?, state.clock.now());
        match seen {
            Some(seen) => {
                bot_rollback::undo_response(&mut conn, Editor::Kb(&kb), id, seen, &links, now).await.map(|_| ())
            }
            None => bot_rollback::undo(&mut conn, &cap, op, id, revision, now).await.map(|_| ()),
        }
    };
    let told = match done.await {
        Ok(()) => None,
        Err(error) => match refusal(&error) {
            Some(told) => Some(format!("refused={told}")),
            None => {
                tracing::error!(%error, "changement écarté du bot : erreur");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        },
    };
    reread(languages.as_deref(), told)
}

/// Un geste que la page n'a pas numéroté ; `None` : pas d'aléa, journalisé.
pub(crate) fn fresh_op() -> Option<BotOpId> {
    let mut random = [0; 16];
    let op = OsSecretRng.fill_secret(&mut random).ok().map(|()| uuid::Builder::from_random_bytes(random).into_uuid());
    let op = op.and_then(|op| BotOpId::parse(&op.to_string()).ok());
    if op.is_none() {
        tracing::error!("aléa indisponible : geste du bot refusé");
    }
    op
}

/// Refusé ou fait, la page se recharge entière : ce qu'elle propose de signer a pu changer, et son script le lit au départ.
pub(crate) fn reread(languages: Option<&[Locale]>, told: Option<String>) -> Response {
    let languages = languages.into_iter().flatten().map(|l| format!("lang={}", l.as_str()));
    let next: Vec<String> = languages.chain(told).collect();
    no_store([("HX-Redirect", format!("/bot/review?{}", next.join("&")))].into_response())
}

#[cfg(test)]
mod tests {
    use domain::bot::graph::{BlockId, FlowId};
    use store::bot::BotStoreError;
    use store::bot_rollback::{Discarded, Waiting};
    use store::responses::ResponsesError;

    use super::{ResponseId, Target, Undo, asides, place, refusal, refusal_said, target};
    use crate::bot_changes::Change;
    use crate::i18n::I18n;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const ANSWER: &str = "0190a8f0-0000-7000-8000-00000000000a";

    fn mark(change: &str) -> Discarded {
        let (flow, block, place, button, response, lang) = (None, None, None, None, None, None);
        Discarded { id: 7, version: 4, change: change.to_owned(), flow, block, place, button, response, lang }
    }

    #[test]
    fn ac_p5_t6_discarded_change_is_named() -> R {
        assert_eq!(target(&mark("language")), Some(Target::Languages));
        assert_eq!(target(&Discarded { flow: Some(2), ..mark("flow_name") }), Some(Target::Flow(FlowId::new(2)?)));
        assert_eq!(target(&Discarded { block: Some(3), ..mark("kind") }), Some(Target::Block(BlockId::new(3)?)));
        let answer = Discarded { response: Some(ANSWER.to_owned()), ..mark("response") };
        assert_eq!(target(&answer), Some(Target::Response(ResponseId::parse(ANSWER)?)));
        assert_eq!(target(&mark("text")), None);
        assert_eq!(refusal_said("autre"), None);
        Ok(())
    }

    /// Chaque sorte d'écart a sa phrase dans les trois langues ; l'ordre des blocs et une langue ne se reprennent pas ici.
    #[test]
    fn ac_p5_t6_every_discarded_change_has_its_words() -> R {
        let all = [
            "flow_added",
            "flow_removed",
            "flow_moved",
            "flow_name",
            "flow_kind",
            "block_order",
            "block_added",
            "block_removed",
            "kind",
            "links",
            "text",
            "response",
            "language",
        ];
        let i18n = I18n::load()?;
        for lang in ["fr", "ar", "en"] {
            let tr = i18n.of_address(lang);
            let waiting: Vec<Waiting> =
                all.iter().map(|c| Waiting { mark: mark(c), undo: true, revision: None }).collect();
            let found = asides(&waiting, &[], &tr);
            let said: std::collections::BTreeSet<_> = found.iter().map(|a| a.what.clone()).collect();
            assert_eq!(said.len(), all.len(), "{lang}");
            assert!(said.iter().all(|s| !s.starts_with("aside-")), "{lang} : {said:?}");
            let kept: Vec<_> = all.iter().zip(&found).filter(|(_, a)| a.undo != Undo::Yes).map(|(c, _)| *c).collect();
            assert_eq!(kept, ["block_order", "language"]);
        }
        let tr = i18n.of_address("fr");
        let button = Discarded { button: Some(1), lang: Some("ar".to_owned()), ..mark("text") };
        let changed = |id: u32| -> R<Change> {
            let (of, title) = (Target::Block(BlockId::new(id)?), format!("Bloc {id}"));
            Ok(Change {
                of,
                title,
                state: "bot-log-changed",
                lines: Vec::new(),
                quiet: "",
                take: None,
                alone: None,
                see: None,
            })
        };
        let undo = false;
        let waiting = [
            Waiting { mark: Discarded { block: Some(3), ..button.clone() }, undo, revision: None },
            Waiting { mark: Discarded { block: Some(9), ..mark("language") }, undo, revision: None },
            Waiting { mark: Discarded { block: Some(9), ..button }, undo, revision: None },
        ];
        let found = asides(&waiting, &[changed(2)?, changed(3)?], &tr);
        // Chacun porte le titre de son propre bloc ; sans contenu à reprendre, la page dit quoi faire à la place.
        assert_eq!(
            found.iter().map(|a| (a.title.as_str(), a.what.as_str(), a.undo)).collect::<Vec<_>>(),
            [
                ("Bloc 3", "bouton 2 (Arabe)", Undo::No(Some("aside-no-undo"))),
                ("Un élément du bot", "langue servie ou non", Undo::No(Some("aside-choose"))),
                ("Un élément du bot", "bouton 2 (Arabe)", Undo::No(Some("aside-no-undo"))),
            ]
        );
        Ok(())
    }

    /// Deux blocs de même titre se distinguent : le parcours de chacun, et un lien vers lui. Un bloc passé dans un autre
    /// parcours n'est pas « retiré ».
    #[test]
    fn ac_p5_t18_set_aside_changes_say_where_they_are() -> R {
        let graph = |inside: u32| -> R<_> {
            let team = r#",{"id":3,"type":"team"},{"id":9,"type":"team"}"#;
            let (one, two) = if inside == 1 { (team, "") } else { ("", team) };
            let file = format!(
                r#"{{"format":3,"flows":[
                {{"id":1,"name":"Un","kind":"main","trigger":{{"channels":["site"],"paths":[],"locales":[]}},"blocks":[{{"id":1,"type":"start","next":null}}{one}]}},
                {{"id":2,"name":"Deux","kind":"default","blocks":[{{"id":5,"type":"start","next":null}}{two}]}}],"responses":[]}}"#
            );
            Ok(kb::bot_format::read_graph_for_compare(file.as_bytes())?.0)
        };
        let (before, after) = (graph(1)?, graph(2)?);
        let change = Change {
            of: Target::Block(BlockId::new(3)?),
            title: "Écrire à l’équipe".to_owned(),
            state: "bot-log-changed",
            lines: Vec::new(),
            quiet: "",
            take: None,
            alone: None,
            see: Some("/bot?flow=2#ouvrir-3".to_owned()),
        };
        let of = |change: &str, block| Waiting {
            mark: Discarded { block: Some(block), ..mark(change) },
            undo: true,
            revision: None,
        };
        let waiting = [of("block_removed", 3), of("kind", 9), of("block_removed", 8)];
        let i18n = I18n::load()?;
        let tr = i18n.of_address("fr");
        let mut found = asides(&waiting, std::slice::from_ref(&change), &tr);
        place(&mut found, &[change], &before, &after, &tr);
        assert_eq!(
            found.iter().map(|a| (a.what.as_str(), a.see.as_deref())).collect::<Vec<_>>(),
            [
                ("bloc passé dans un autre parcours ; Parcours « Deux »", Some("/bot?flow=2#ouvrir-3")),
                ("sorte ou réglages du bloc ; Parcours « Deux »", None),
                ("bloc retiré", None),
            ]
        );
        // Resté dans le sien : pas dit déplacé.
        let mut found = asides(&[of("block_removed", 3)], &[], &tr);
        place(&mut found, &[], &after, &after, &tr);
        assert_eq!(found.first().map(|a| a.what.as_str()), Some("bloc retiré ; Parcours « Deux »"));
        Ok(())
    }

    /// Un bouton retiré devant : le libellé d'un suivant se dit au rang qu'il a maintenant, comme dans la comparaison.
    #[test]
    fn ac_p5_t18_set_aside_button_says_its_rank_of_today() -> R {
        let graph = |labels: &[&str]| -> R<_> {
            let buttons = labels.iter().map(|said| format!(r#"{{"label":{{"fr":"{said}"}},"next":3}}"#));
            let file = format!(
                r#"{{"format":3,"flows":[{{"id":1,"name":"Un","kind":"default","blocks":[{{"id":1,"type":"start","next":2}},{{"id":2,"type":"buttons","text":{{"fr":"Quoi ?"}},"buttons":[{}]}},{{"id":3,"type":"team"}}]}}],"responses":[]}}"#,
                buttons.collect::<Vec<_>>().join(",")
            );
            Ok(kb::bot_format::read_graph_for_compare(file.as_bytes())?.0)
        };
        let i18n = I18n::load()?;
        let tr = i18n.of_address("fr");
        let said = |rank| {
            let mark = Discarded { block: Some(2), button: Some(rank), lang: Some("fr".to_owned()), ..mark("text") };
            Waiting { mark, undo: true, revision: None }
        };
        let mut found = asides(&[said(2), said(0)], &[], &tr);
        place(&mut found, &[], &graph(&["Compte", "Son", "Autre"])?, &graph(&["Son", "Reste"])?, &tr);
        let told: Vec<_> = found.iter().map(|aside| aside.what.as_str()).collect();
        // Retiré, son rang désignerait un autre bouton.
        assert_eq!(told, ["bouton 2 (Français) ; Parcours « Un »", "libellé d’un bouton (Français) ; Parcours « Un »"]);
        Ok(())
    }

    #[test]
    fn ac_p5_t6_undo_refusals_are_told_apart() {
        for (error, said) in [
            (BotStoreError::Conflict, Some("aside-stale")),
            (BotStoreError::Response(ResponsesError::Conflict), Some("aside-stale")),
            (BotStoreError::NoUndo, Some("aside-first")),
            (BotStoreError::LinkRefused, Some("aside-link")),
            (BotStoreError::Response(ResponsesError::Archived), Some("aside-archived")),
            (BotStoreError::TooManyGestures, Some("gesture-too-many")),
            (BotStoreError::Busy, Some("aside-busy")),
            (BotStoreError::Response(ResponsesError::Busy), Some("aside-busy")),
            (BotStoreError::Corrupt, None),
        ] {
            assert_eq!(refusal(&error), said, "{error:?}");
            assert_eq!(said.and_then(refusal_said), said, "{said:?}");
        }
    }
}
