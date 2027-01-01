//! « Relire et mettre en ligne » (P5-T6c, BOT §6.1 et §13). `GET /bot/review` montre à qui suit le bot (D8) ce qui bloque, ce
//! qui est à vérifier et ce que les visiteurs verront de différent ; `POST /bot/publish` met ce contenu en ligne, signé par la
//! clé d'accès d'une personne qui en a le droit (D11). `POST /bot/approve` donne l'accord d'une deuxième personne (P5-T6e). Toutes les règles sont dans `store::bot_review`, qui refait la
//! relecture ; ici, seulement ce qui s'affiche.

use crate::admin_bot_rules::in_force;
use crate::{bot_fix, bot_take_back};
use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanFollowBot, Principal, can_edit_bot, can_follow_bot, can_publish_bot};
use domain::bot::Message;
use domain::bot::graph::risk::Shown;
use domain::bot::graph::second_person::SecondPerson;
use domain::bot::graph::{BlockId, Flow, Graph};
use domain::{AgentId, BotOpId, Locale, ResponseId, Role, limits};
use kb::bot_format::CitedResponse;
use serde::Deserialize;
use store::bot::BotStoreError;
use store::bot_approval::{self, Approval, SecondPersonPolicy};
use store::bot_history::{self, Kept};
use store::bot_key::BotKey;
use store::bot_proposal::{Proposal, Ready, propose};
use store::bot_review::{self, ContentDigest, Publish, Review, Rules};

use crate::bot_canvas::{Names, Reader};
use crate::bot_changes::{Change, Target, changes, separators, show_drawn};
use crate::bot_discarded::{Aside, Undo, asides, place, refusal_said};
use crate::bot_due::{Answer, Titles, late};
use crate::bot_faults::{Faults, Told, languages};
use crate::bot_history::{content, not_found};
use crate::bot_names::{Cited, ReadError, cited_responses};
use crate::bot_page::LANGUAGES;
use crate::bot_switch::{self, Switch};
use crate::help_history::parameter;
use crate::i18n::Tr;
use crate::inbox::{Nav, iso_minute};
use crate::login::refused;
use crate::reauth::token;
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Où aller corriger, dans l'éditeur.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    address: String,
    flow: String,
    /// `None` : le parcours lui-même.
    block: Option<String>,
}

/// Un endroit du bot et ce qu'on en dit ; sans `place`, le bot entier.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Spot {
    place: Option<Place>,
    says: Vec<String>,
}

/// Une langue que la mise en ligne peut servir.
struct Choice {
    code: &'static str,
    name: String,
    served: bool,
}

/// Où en est la mise en ligne.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Go {
    /// Rien ne change pour les visiteurs.
    Same,
    /// Le bouton reste visible ; la clé de la phrase qui dit pourquoi il ne sert pas.
    Blocked(&'static str),
    /// Ce compte relit, sans pouvoir mettre en ligne.
    ReadOnly,
    /// Jamais mis en ligne : la première version se crée sur le serveur, avec cette empreinte.
    First(ContentDigest),
    Sign(ContentDigest),
    /// Il manque l'accord d'une deuxième personne : ce compte peut donner le sien, qu'une autre mettra en ligne.
    Approve(ContentDigest),
    /// Son accord est donné : la suite est à une autre personne.
    Approved,
}

/// L'accord d'une deuxième personne : pourquoi il est demandé, et ceux déjà donnés.
pub(crate) struct Second {
    pub(crate) reasons: Vec<&'static str>,
    pub(crate) given: Vec<Given>,
}

pub(crate) struct Given {
    pub(crate) approval: Approval,
    pub(crate) datetime: Option<String>,
    pub(crate) mine: bool,
}

pub(crate) struct Sheet {
    pub(crate) s: Switch,
    pub(crate) revision: u64,
    /// Codes des langues servies, comme la requête les renvoie.
    codes: String,
    spoken: String,
    choices: Vec<Choice>,
    authors: Vec<String>,
    fix: Vec<Spot>,
    check: Vec<Spot>,
    late: Vec<Answer>,
    /// Changements écartés par un retour, à trancher d'abord.
    pub(crate) aside: Vec<Aside>,
    /// `None` : une personne suffit.
    second: Option<Second>,
    /// La version comparée ; `None` : tout le contenu est donné.
    since: Option<u64>,
    /// La version en ligne ; `None` : jamais mis en ligne.
    version: Option<u64>,
    /// Il y a une version en ligne, mais elle ne se lit plus.
    uncompared: bool,
    pub(crate) changes: Vec<Change>,
    /// Comparé à la version en ligne, rien ne change.
    same: bool,
    go: Go,
    note: String,
}

impl Sheet {
    /// Cette page, avec ses langues.
    pub(crate) fn here(&self) -> String {
        format!("/bot/review?{}", self.query())
    }

    pub(crate) fn query(&self) -> String {
        format!("lang={}", self.codes.replace(',', "&lang="))
    }
}

#[derive(Template)]
#[template(path = "bot_publish.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// `None` : rien n'est en préparation.
    sheet: Option<Sheet>,
    edits: bool,
    publishes: bool,
    error: Option<&'static str>,
    /// La personne vient de donner son accord : a-t-il été gardé pour ce qui est montré ?
    told: Option<&'static str>,
}

fn reason_key(reason: SecondPerson) -> &'static str {
    match reason {
        SecondPerson::Link => "publish-second-link",
        SecondPerson::Image => "publish-second-image",
        SecondPerson::Question => "publish-second-question",
        SecondPerson::Official => "publish-second-official",
        SecondPerson::Language => "publish-second-language",
        SecondPerson::Trigger => "publish-second-trigger",
        SecondPerson::FlowRemoved => "publish-second-flow-removed",
        SecondPerson::SharedFlow => "publish-second-shared-flow",
    }
}

fn spots(
    graph: &Graph,
    faults: &Faults,
    names: &Names,
    tr: &Tr<'_>,
    said: impl Fn(&Told) -> &Vec<String>,
) -> Vec<Spot> {
    let mut spots = vec![Spot { place: None, says: said(&faults.bot).clone() }];
    for flow in graph.flows() {
        let Some(reader) = Reader::new(graph, flow.id, names, tr) else { continue };
        let name = flow.name.as_str();
        let told = faults.flows.get(&flow.id).map(&said).cloned().unwrap_or_default();
        let place = Place { address: format!("/bot?flow={}", flow.id.get()), flow: name.to_owned(), block: None };
        spots.push(Spot { place: Some(place), says: told });
        for block in &flow.blocks {
            let told = faults.blocks.get(&block.id).map(&said).cloned().unwrap_or_default();
            let place = block_place(flow, block.id, reader.title(block));
            spots.push(Spot { place: Some(place), says: told });
        }
    }
    spots.retain(|spot| !spot.says.is_empty());
    spots
}

fn block_place(flow: &Flow, id: BlockId, title: String) -> Place {
    let address = format!("/bot?flow={}#ouvrir-{}", flow.id.get(), id.get());
    Place { address, flow: flow.name.as_str().to_owned(), block: Some(title) }
}

/// Un texte du bot changé dans une langue et pas dans les autres : sa traduction ne suit peut-être plus. Le graphe ne garde
/// pas la date de chaque langue, seule la comparaison avec la version en ligne le montre.
fn behind(changes: &[Change], graph: &Graph, served: &[Locale], tr: &Tr<'_>) -> Vec<Spot> {
    let mut spots = Vec::new();
    for change in changes {
        let Target::Block(id) = change.of else { continue };
        let Some(flow) = graph.flows().iter().find(|flow| flow.blocks.iter().any(|block| block.id == id)) else {
            continue;
        };
        let mut texts: Vec<(&str, Vec<&str>)> = Vec::new();
        for line in change.lines.iter().filter(|line| line.before.is_some() && line.after.is_some()) {
            let Some(lang) = line.lang.as_ref().filter(|lang| speaks(served, &lang.code)) else { continue };
            match texts.iter_mut().find(|(label, _)| *label == line.label) {
                Some((_, codes)) => codes.push(&lang.code),
                None => texts.push((&line.label, vec![&lang.code])),
            }
        }
        let says = texts.into_iter().filter_map(|(label, codes)| {
            let left: Vec<Locale> = served.iter().filter(|l| !codes.contains(&l.as_str())).copied().collect();
            (!left.is_empty())
                .then(|| format!("{label}{}{}", tr.colon(), tr.with("publish-behind", languages(&left, tr))))
        });
        let place = block_place(flow, id, change.title.clone());
        spots.push(Spot { place: Some(place), says: says.collect() });
    }
    spots.retain(|spot| !spot.says.is_empty());
    spots
}

fn speaks(served: &[Locale], code: &str) -> bool {
    served.iter().any(|locale| locale.as_str() == code)
}

/// Un texte dans une langue non servie est signé avec le reste, mais personne ne le verra : la page le dit.
pub(crate) fn mark_unserved(changes: &mut [Change], served: &[Locale], tr: &Tr<'_>) {
    for line in changes.iter_mut().flat_map(|change| &mut change.lines) {
        if line.lang.as_ref().is_some_and(|lang| !speaks(served, &lang.code)) {
            line.label = tr.with("publish-unserved", line.label.as_str());
        }
    }
}

/// Titres repris dans la note proposée, au plus.
const NOTE_TITLES: usize = 3;

/// La note proposée : les premiers éléments changés. Vide si elle ne suit pas les règles d'une note.
pub(crate) fn note(changes: &[Change], tr: &Tr<'_>) -> String {
    if changes.is_empty() {
        return String::new();
    }
    let titles: Vec<&str> = changes.iter().take(NOTE_TITLES).map(|change| change.title.as_str()).collect();
    let said = tr.with("publish-note-given", titles.join(separators(tr).1));
    let more = changes.len().saturating_sub(NOTE_TITLES);
    let said = if more > 0 { format!("{said} {}", tr.with("publish-note-more", more)) } else { said };
    Message::parse(&said).map_or_default(|note| note.as_str().to_owned())
}

/// Ce que l'accord d'une deuxième personne demande de lire ; `None` : la personne qui lit suffit, d'après son rôle.
pub(crate) fn second(ready: &Ready, (policy, reader): (SecondPersonPolicy, Role)) -> Option<Vec<&'static str>> {
    let Ready::Yes { second, .. } = ready else { return None };
    let reasons = match second {
        None => vec!["publish-second-unknown"],
        Some(reasons) => reasons.iter().copied().map(reason_key).collect(),
    };
    if !policy.asks(reader, !reasons.is_empty()) {
        return None;
    }
    Some(if reasons.is_empty() { vec!["publish-second-always"] } else { reasons })
}

/// `same` : comparé à la version en ligne, rien ne change. `needs` : l'accord d'une deuxième personne est demandé.
pub(crate) fn go(ready: &Ready, (version, same): (Option<u64>, bool), reader: Option<AgentId>, needs: bool) -> Go {
    match ready {
        Ready::No => Go::Blocked("publish-blocked-fix"),
        Ready::TooLarge => Go::Blocked("publish-blocked-large"),
        Ready::Unreadable => Go::Blocked("publish-unread"),
        Ready::Yes { digest, .. } if version.is_none() => Go::First(*digest),
        Ready::Yes { .. } if same => Go::Same,
        Ready::Yes { digest, approvals, .. } => match reader {
            None => Go::ReadOnly,
            Some(_) if !needs || approvals.iter().any(|a| a.counts) => Go::Sign(*digest),
            Some(reader) if approvals.iter().any(|a| a.by == reader) => Go::Approved,
            Some(_) => Go::Approve(*digest),
        },
    }
}

/// Ce que dit la page juste après un accord donné au contenu `approved` (l'adresse peut être envoyée à un collègue). Un
/// contenu changé pendant la signature en demande un autre.
pub(crate) fn told(go: &Go, approved: &str) -> Option<&'static str> {
    match go {
        Go::Approved => Some("approve-done"),
        Go::Approve(shown) if shown.to_hex() != approved => Some("approve-changed"),
        _ => None,
    }
}

pub(crate) fn given(ready: &Ready, reader: AgentId) -> Vec<Given> {
    let Ready::Yes { approvals, .. } = ready else { return Vec::new() };
    let one = |a: &Approval| Given { datetime: iso_minute(&a.at), mine: a.by == reader, approval: a.clone() };
    approvals.iter().map(one).collect()
}

pub(crate) struct Read {
    s: Switch,
    proposal: Proposal,
    /// L'accord demandé aujourd'hui.
    policy: SecondPersonPolicy,
    before: Option<Kept>,
    cited: Cited,
}

/// Les langues de la page publique, dans son ordre : celles d'une première mise en ligne.
fn first() -> Vec<Locale> {
    LANGUAGES.iter().filter_map(|(code, ..)| Locale::parse(code).ok()).collect()
}

pub(crate) async fn read(
    state: &AppState,
    cap: &CanFollowBot,
    principal: &Principal,
    asked: Option<&[Locale]>,
) -> Result<Option<Read>, ReadError> {
    let s = bot_switch::read(state, cap, principal).await?;
    let mut conn = state.pool.acquire().await?;
    let (links, now) = (state.links(&mut conn).await?, state.clock.now());
    let found = propose(&mut conn, cap, (asked, &first()), &links, now).await?;
    let Some(proposal) = found.filter(|p| !p.draft.graph().flows().is_empty()) else { return Ok(None) };
    let before = match proposal.version {
        Some(version) => bot_history::content(&mut conn, cap, version).await?,
        None => None,
    };
    let old = before.as_ref().and_then(content);
    // Celles que le bot en préparation ne cite plus, pour leur titre.
    let here = |id: &ResponseId| proposal.cited.iter().any(|c| c.id == *id);
    let gone: Vec<ResponseId> =
        old.iter().flat_map(|old| &old.responses).map(|(id, _)| *id).filter(|id| !here(id)).collect();
    let mut responses = proposal.cited.clone();
    // Un texte illisible n'empêche pas de relire le reste : la réponse retirée reste sans titre.
    match cited_responses(&mut conn, &gone).await {
        Ok(found) => responses.extend(found),
        Err(error) => tracing::warn!(%error, "relecture du bot : réponse retirée sans titre"),
    }
    let graphs: Vec<&Graph> = std::iter::once(proposal.draft.graph()).chain(old.map(|old| &old.graph)).collect();
    let cited = Cited::around(&mut conn, responses, &graphs).await?;
    let policy = in_force(state).await?.second;
    Ok(Some(Read { s, proposal, policy, before, cited }))
}

pub(crate) fn failed(error: &ReadError) -> Response {
    tracing::error!(%error, "relecture du bot : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn titles(cited: &[CitedResponse]) -> Titles {
    cited.iter().map(|c| (c.id, c.title.as_str().to_owned())).collect()
}

pub(crate) fn sheet(state: &AppState, read: Read, principal: &Principal, tr: &Tr<'_>) -> Result<Sheet, ReadError> {
    let Read { s, proposal: p, policy, before, cited } = read;
    let (graph, served) = (p.draft.graph(), p.languages.as_slice());
    let names = cited.names(tr);
    let faults = Faults::new(&p.findings, served, tr);
    let responses: Vec<(ResponseId, Vec<(Locale, String)>)> = p
        .cited
        .iter()
        .map(|c| (c.id, c.texts.iter().map(|(locale, text)| (*locale, text.authored())).collect()))
        .collect();
    let official: Vec<ResponseId> = p.cited.iter().filter(|c| c.official).map(|c| c.id).collect();
    let after = Shown { graph, languages: served, responses: &responses, official: &official };
    let old = before.as_ref().and_then(content);
    // Sans les textes de la bibliothèque, chaque réponse passerait pour retirée.
    let mut changes = match p.ready {
        Ready::Unreadable => Vec::new(),
        _ => changes(old.map(bot_history::Content::shown), after, &names, tr),
    };
    let mut check = spots(graph, &faults, &names, tr, |told| &told.advice);
    if old.is_some() {
        check.extend(behind(&changes, graph, served, tr));
    }
    mark_unserved(&mut changes, served, tr);
    let late_after = (state.service.get().reminders, state.clock.now());
    let second = second(&p.ready, (policy, principal.role())).filter(|_| p.version.is_some());
    let reader = can_publish_bot(principal).ok().map(|cap| cap.agent());
    let same = old.is_some() && changes.is_empty() && p.ready != Ready::Unreadable;
    let aside = asides(&p.discarded, &changes, tr);
    let go = match go(&p.ready, (p.version, same), reader, second.is_some()) {
        first @ (Go::Blocked(_) | Go::ReadOnly) => first,
        _ if !aside.is_empty() => Go::Blocked("publish-blocked-aside"),
        go => go,
    };
    let choices =
        LANGUAGES.iter().map(|(code, ..)| Choice { code, name: language_name(tr, code), served: speaks(served, code) });
    let mut sheet = Sheet {
        s,
        revision: p.draft.revision(),
        codes: served.iter().map(Locale::as_str).collect::<Vec<_>>().join(","),
        spoken: languages(served, tr),
        choices: choices.collect(),
        fix: spots(graph, &faults, &names, tr, |told| &told.errors),
        check,
        late: late(p.late.as_deref().unwrap_or_default(), served, late_after, &titles(&p.cited), tr),
        same,
        since: p.version.filter(|_| old.is_some()),
        version: p.version,
        uncompared: p.version.is_some() && old.is_none(),
        go,
        aside,
        second: second.map(|reasons| Second { reasons, given: given(&p.ready, principal.agent()) }),
        note: note(&changes, tr),
        changes,
        authors: p.authors,
    };
    if let Some(old) = old {
        show_drawn(&mut sheet.changes, "/bot?layer=changes", Some(&old.graph), graph);
        place(&mut sheet.aside, &sheet.changes, &old.graph, graph, tr);
    }
    if let (Some(old), Some(version), Ok(_)) = (old, p.version, can_edit_bot(principal)) {
        bot_take_back::offer(&mut sheet, version, (&old.graph, graph));
    }
    // Un changement parmi d'autres, ou que d'autres retiennent : il peut partir sans eux.
    if let (Some(old), Some(_)) = (old, reader)
        && (sheet.changes.len() > 1 || matches!(sheet.go, Go::Blocked(_)))
    {
        bot_fix::offer(&mut sheet.changes, old, graph);
    }
    Ok(sheet)
}

/// Les langues que demande l'adresse (`lang`, répété), dans l'ordre de la page publique ; aucune connue : `None`.
pub(crate) fn asked(query: Option<&str>) -> Option<Vec<Locale>> {
    let query = query.unwrap_or_default().as_bytes();
    let wants = |code: &str| url::form_urlencoded::parse(query).any(|(name, value)| name == "lang" && value == code);
    let found: Vec<Locale> = first().into_iter().filter(|locale| wants(locale.as_str())).collect();
    (!found.is_empty()).then_some(found)
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(cap) = can_follow_bot(&principal) else { return not_found() };
    let query = query.as_deref();
    let (approved, refused) = (parameter(query, "approved"), parameter(query, "refused"));
    let taken = parameter(query, "taken").is_some() && refused.is_none();
    let read = match read(&state, &cap, &principal, asked(query).as_deref()).await {
        Ok(read) => read,
        Err(error) => return failed(&error),
    };
    let (edits, publishes) = (can_edit_bot(&principal).is_ok(), can_publish_bot(&principal).is_ok());
    let error = refused.as_deref().and_then(refusal_said);
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        match read.map(|read| sheet(&state, read, &principal, &tr)).transpose() {
            Ok(sheet) => {
                let approves = sheet.as_ref().is_some_and(|sheet| matches!(sheet.go, Go::Approve(_)));
                let purpose = if approves { "bot_approve" } else { "bot_publish" };
                let told = sheet.as_ref().zip(approved.as_deref()).and_then(|(sheet, seen)| told(&sheet.go, seen));
                let told =
                    told.or(sheet.as_ref().filter(|_| taken).map(|sheet| bot_take_back::done(!sheet.fix.is_empty())));
                render(&Page { purpose, sheet, edits, publishes, error, told, tr, nav, csrf_token })
            }
            Err(error) => failed(&error),
        }
    })
    .await
}

/// Le code d'un échec et, pour un refus que la page explique, le nom de son message. Sans nom, un 409 veut dire que la page
/// n'est plus à jour.
fn failure(error: &BotStoreError) -> (StatusCode, Option<&'static str>) {
    let why = match error {
        BotStoreError::KeyRequired
        | BotStoreError::NoVersion
        | BotStoreError::NoDraft
        | BotStoreError::Conflict
        | BotStoreError::Changed
        | BotStoreError::Alone
        | BotStoreError::NotReady
        | BotStoreError::Redacted
        | BotStoreError::TooLarge => return (StatusCode::CONFLICT, None),
        BotStoreError::Denied => return (StatusCode::FORBIDDEN, None),
        BotStoreError::Busy => return (StatusCode::SERVICE_UNAVAILABLE, None),
        BotStoreError::KeyLocked => "locked",
        BotStoreError::Quota => "quota",
        BotStoreError::NeedsApproval => "approval",
        BotStoreError::Discarded => "discarded",
        BotStoreError::LinkRefused => "link",
        error => {
            tracing::error!(%error, "mise en ligne, accord ou retour du bot : erreur");
            return (StatusCode::INTERNAL_SERVER_ERROR, None);
        }
    };
    (StatusCode::CONFLICT, Some(why))
}

#[derive(Deserialize)]
pub(crate) struct PublishRequest {
    op: String,
    /// Empreinte et révision montrées.
    content: String,
    revision: String,
    languages: String,
    note: String,
}

impl PublishRequest {
    /// `Err` : la note seule est à corriger ; `None` : la page n'est pas la nôtre.
    fn read(&self) -> Option<Result<Publish, ()>> {
        let op = BotOpId::parse(&self.op).ok()?;
        let digest = Some(ContentDigest::parse_hex(&self.content).ok()?);
        let revision = self.revision.parse().ok()?;
        let served = self.languages.split(',').map(Locale::parse).collect::<Result<Vec<_>, _>>().ok()?;
        let seen = Review { revision, findings: Vec::new(), digest, late: None };
        Some(Message::parse(&self.note).map(|note| Publish { op, served, seen, note }).map_err(|_| ()))
    }
}

pub(crate) async fn publish(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<PublishRequest>,
) -> Response {
    let Ok(cap) = can_publish_bot(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let ask = match req.read() {
        Some(Ok(ask)) => ask,
        // Avant la clé : sa signature reste utilisable avec une note corrigée.
        Some(Err(())) => return (StatusCode::UNPROCESSABLE_ENTITY, [("X-Waqf-Refused", "note")]).into_response(),
        None => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
    };
    let Some(token) = token(&headers) else { return refused(&state, &headers) };
    let done = async {
        let (key, second) = (BotKey { session: &session, token: &token }, state.bot_second);
        let mut conn = state.pool.acquire().await?;
        let rules = Rules { allowed: &state.links(&mut conn).await?, second };
        bot_review::publish(&mut conn, &cap, key, ask, rules, state.clock.now()).await
    };
    answer(&state, &headers, done.await.map(|_| ()))
}

#[derive(Deserialize)]
pub(crate) struct ApproveRequest {
    /// La version en ligne montrée.
    live: String,
    /// Empreinte montrée.
    content: String,
}

/// L'accord au contenu relu. Il ne met rien en ligne et ne vaut que pour ce contenu.
pub(crate) async fn approve(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<ApproveRequest>,
) -> Response {
    let Ok(cap) = can_publish_bot(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let (Ok(seen), Ok(live)) = (ContentDigest::parse_hex(&req.content), req.live.parse()) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let Some(token) = token(&headers) else { return refused(&state, &headers) };
    let done = async {
        let key = BotKey { session: &session, token: &token };
        let mut conn = state.pool.acquire().await?;
        bot_approval::approve(&mut conn, &cap, key, (seen, live), state.clock.now()).await
    };
    answer(&state, &headers, done.await)
}

pub(crate) fn answer(state: &AppState, headers: &HeaderMap, done: Result<(), BotStoreError>) -> Response {
    let error = match done {
        Ok(()) => return no_store(StatusCode::NO_CONTENT.into_response()),
        Err(BotStoreError::KeyRequired) => return refused(state, headers),
        Err(error) => error,
    };
    let (status, why) = failure(&error);
    match why {
        Some(why) => (status, [("X-Waqf-Refused", why)]).into_response(),
        None => status.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use axum::http::StatusCode;
    use domain::bot::graph::second_person::SecondPerson;
    use store::bot::BotStoreError;
    use store::bot_approval::SecondPersonPolicy::{Always, Never, Risky, RiskyAgents};
    use store::bot_proposal::Ready;
    use store::bot_review::ContentDigest;

    use super::{AgentId, Approval, BlockId, Go, Role, asked, failure, go, note, reason_key, second, told};
    use crate::bot_changes::{Change, Target};
    use crate::i18n::I18n;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn digest() -> R<ContentDigest> {
        Ok(ContentDigest::parse_hex(&"ab".repeat(32))?)
    }

    #[test]
    fn ac_p5_t6_what_the_button_says() -> R {
        let yes = |approvals| -> R<Ready> { Ok(Ready::Yes { digest: digest()?, second: None, approvals }) };
        let me = AgentId::parse("0190a8f0-0000-7000-8000-00000000000a")?;
        let other = AgentId::parse("0190a8f0-0000-7000-8000-00000000000b")?;
        let approval =
            |by, counts| Approval { by, name: "Salma".to_owned(), at: "2026-12-27 10:00".to_owned(), counts };
        let (d, bare) = (digest()?, yes(vec![])?);
        let live = (Some(3), false);
        for (ready, key) in [
            (Ready::No, "publish-blocked-fix"),
            (Ready::TooLarge, "publish-blocked-large"),
            (Ready::Unreadable, "publish-unread"),
        ] {
            assert_eq!(go(&ready, live, Some(me), false), Go::Blocked(key));
            assert_eq!(go(&ready, (None, false), None, false), Go::Blocked(key));
        }
        assert_eq!(go(&bare, (None, false), None, false), Go::First(d));
        assert_eq!(go(&bare, (Some(3), true), Some(me), true), Go::Same);
        assert_eq!(go(&bare, live, None, true), Go::ReadOnly);
        assert_eq!(go(&bare, live, Some(me), false), Go::Sign(d));
        assert_eq!(go(&bare, live, Some(me), true), Go::Approve(d));
        // Son propre accord, ou celui d'une personne qu'on a invitée, ne suffit pas ; celui d'une autre, oui.
        assert_eq!(go(&yes(vec![approval(me, false)])?, live, Some(me), true), Go::Approved);
        assert_eq!(go(&yes(vec![approval(other, false)])?, live, Some(me), true), Go::Approve(d));
        assert_eq!(go(&yes(vec![approval(me, false), approval(other, true)])?, live, Some(me), true), Go::Sign(d));
        assert_eq!(told(&Go::Approved, &d.to_hex()), Some("approve-done"));
        assert_eq!(told(&Go::Approve(d), "x"), Some("approve-changed"));
        assert_eq!(told(&Go::Approve(d), &d.to_hex()), None, "l'adresse envoyée à qui doit encore donner le sien");
        assert_eq!(told(&Go::Sign(d), "x"), None);
        Ok(())
    }

    #[test]
    fn ac_p5_t6_second_person_follows_the_setting() -> R {
        let yes = |second| -> R<Ready> { Ok(Ready::Yes { digest: digest()?, second, approvals: vec![] }) };
        let (none, link) = (yes(Some(BTreeSet::new()))?, yes(Some(BTreeSet::from([SecondPerson::Link])))?);
        assert_eq!(second(&none, (Risky, Role::Owner)), None);
        assert_eq!(second(&none, (Always, Role::Owner)), Some(vec!["publish-second-always"]));
        assert_eq!(second(&link, (Always, Role::Owner)), Some(vec!["publish-second-link"]));
        assert_eq!(second(&link, (Risky, Role::Owner)), Some(vec!["publish-second-link"]));
        assert_eq!(second(&link, (Never, Role::Owner)), None);
        // Rien à comparer : demandé, comme à la mise en ligne.
        assert_eq!(second(&yes(None)?, (Risky, Role::Owner)), Some(vec!["publish-second-unknown"]));
        // « Sauf un administrateur » : l'agent demande, le propriétaire non.
        assert_eq!(second(&link, (RiskyAgents, Role::Owner)), None);
        assert_eq!(second(&link, (RiskyAgents, Role::Agent)), Some(vec!["publish-second-link"]));
        assert_eq!(second(&Ready::No, (Always, Role::Owner)), None);
        Ok(())
    }

    #[test]
    fn ac_p5_t6_every_reason_has_its_words() -> R {
        let all = [
            SecondPerson::Link,
            SecondPerson::Image,
            SecondPerson::Question,
            SecondPerson::Official,
            SecondPerson::Language,
            SecondPerson::Trigger,
            SecondPerson::FlowRemoved,
            SecondPerson::SharedFlow,
        ];
        let keys: BTreeSet<_> = all.into_iter().map(reason_key).collect();
        assert_eq!(keys.len(), all.len());
        let i18n = I18n::load()?;
        for lang in ["fr", "ar", "en"] {
            let tr = i18n.of_address(lang);
            assert!(keys.iter().all(|key| tr.msg(key) != *key), "{lang}");
        }
        Ok(())
    }

    #[test]
    fn ac_p5_t6_publish_failures_are_told_apart() {
        let conflict = |why| (StatusCode::CONFLICT, why);
        for (error, said) in [
            (BotStoreError::Conflict, conflict(None)),
            (BotStoreError::Changed, conflict(None)),
            (BotStoreError::Alone, conflict(None)),
            (BotStoreError::NotReady, conflict(None)),
            (BotStoreError::NoDraft, conflict(None)),
            (BotStoreError::KeyLocked, conflict(Some("locked"))),
            (BotStoreError::Quota, conflict(Some("quota"))),
            (BotStoreError::NeedsApproval, conflict(Some("approval"))),
            (BotStoreError::Discarded, conflict(Some("discarded"))),
            (BotStoreError::LinkRefused, conflict(Some("link"))),
            (BotStoreError::Redacted, conflict(None)),
            (BotStoreError::Denied, (StatusCode::FORBIDDEN, None)),
            (BotStoreError::Busy, (StatusCode::SERVICE_UNAVAILABLE, None)),
            (BotStoreError::Corrupt, (StatusCode::INTERNAL_SERVER_ERROR, None)),
        ] {
            assert_eq!(failure(&error), said, "{error:?}");
        }
    }

    #[test]
    fn ac_p5_t6_note_names_the_first_changes() -> R {
        let i18n = I18n::load()?;
        let tr = i18n.of_address("fr");
        let change = |n: u32| -> R<Change> {
            let of = Target::Block(BlockId::new(n)?);
            Ok(Change {
                of,
                title: format!("Bloc {n}"),
                state: "bot-log-changed",
                lines: vec![],
                quiet: "",
                take: None,
                alone: None,
                see: None,
            })
        };
        let some = |n: u32| (1..=n).map(change).collect::<R<Vec<_>>>();
        assert_eq!(note(&[], &tr), "");
        assert_eq!(note(&some(3)?, &tr), "Modifié : Bloc 1 ; Bloc 2 ; Bloc 3");
        assert_eq!(note(&some(5)?, &tr), "Modifié : Bloc 1 ; Bloc 2 ; Bloc 3 (et 2 de plus)");
        // Un titre qui ne peut pas être dans une note : la personne l'écrit.
        let mut told = some(1)?;
        told.iter_mut().for_each(|c| c.title = "test@example.org".to_owned());
        assert_eq!(note(&told, &tr), "");
        Ok(())
    }

    #[test]
    fn ac_p5_t6_asked_languages_are_known_ones() {
        let codes = |q| asked(q).map(|l| l.iter().map(|l| l.as_str().to_owned()).collect::<Vec<_>>());
        assert_eq!(codes(None), None);
        assert_eq!(codes(Some("lang=xx&other=fr")), None);
        assert_eq!(codes(Some("lang=ar&lang=fr&lang=ar")), Some(vec!["fr".to_owned(), "ar".to_owned()]));
    }
}
