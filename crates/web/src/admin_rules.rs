//! Règles des nouvelles demandes (P1-T13f, SPEC F-COLLAB-6 ; priorité : P2-T23, F-CONV-3), sur la page « Répartition » : la
//! liste ordonnée, le formulaire d'une règle, les gestes (ordonner, couper, allumer) et « où irait cette demande ? ». Droit
//! « réglages » (D17) partout.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::Principal;
use domain::catalogue::CatalogueKind;
use domain::conversation::Priority;
use domain::inbox::neutralize_bidi;
use domain::report::Channel;
use domain::routing::{
    Arrival, Availability, Destination, Effect, Filters, Roster, Routing, RoutingName, Rule, Share, Shares, matching,
    rank,
};
use domain::{AgentId, CatalogueItemId, Locale, RuleId, TagId, TeamId, limits};
use store::agents::{Assignable, assignable};
use store::catalogue::{self, CatalogueItem};
use store::conversation::RepoError;
use store::routing::{Listed, listed, playing, roster, state as routing_state};
use store::routing_rules::{self, Move, RuleDraft, RuleError};
use store::tags::{self, CatalogueTag, TagState};
use store::teams::{self, Team};

use crate::admin_routing::{Settler, field, internal, saved, stale};
use crate::bot_canvas::priority_key;
use crate::conversation_page::{LANGUAGES, known_language, label_in, tag_label};
use crate::i18n::Tr;
use crate::inbox::Nav;
use crate::{AppState, assets, i18n, render, with_nav};

/// Ce que la liste, le formulaire et l'essai lisent.
pub(crate) struct Facts {
    pub agents: Vec<Assignable>,
    pub teams: Vec<Team>,
    tags: Vec<CatalogueTag>,
    /// Produits du catalogue, retirés compris.
    products: Vec<CatalogueItem>,
    rules: Vec<Listed>,
    roster: Roster,
    routing: Routing,
}

pub(crate) async fn facts(state: &AppState) -> Result<Facts, RepoError> {
    let mut conn = state.pool.acquire().await?;
    let conn = &mut *conn;
    let items = catalogue::list(conn).await.map_err(|_| RepoError::Corrupt)?;
    Ok(Facts {
        agents: assignable(conn).await?,
        teams: teams::list(conn).await.map_err(|_| RepoError::Corrupt)?,
        tags: tags::list(conn).await.map_err(|_| RepoError::Corrupt)?,
        products: items.into_iter().filter(|item| item.kind == CatalogueKind::Product).collect(),
        rules: listed(conn).await?,
        roster: roster(conn).await?,
        routing: routing_state(conn).await?,
    })
}

/// Valeur, libellé, choisi.
pub(crate) type Choice = (String, String, bool);

fn channel_key(channel: Channel) -> &'static str {
    match channel {
        Channel::Email => "reports-channel-email",
        Channel::Widget => "reports-channel-widget",
        Channel::Bot => "reports-channel-bot",
    }
}

fn hyphenated(id: uuid::Uuid) -> String {
    id.hyphenated().to_string()
}

/// Une destination dans un formulaire : `a:` et un agent, ou `t:` et une équipe.
fn destination_value(to: Destination) -> String {
    match to {
        Destination::Agent(agent) => format!("a:{agent}"),
        Destination::Team(team) => format!("t:{}", hyphenated(team.as_uuid())),
    }
}

fn parse_destination(text: &str) -> Option<Destination> {
    match text.split_once(':')? {
        ("a", id) => AgentId::parse(id).ok().map(Destination::Agent),
        ("t", id) => TeamId::parse(id).ok().map(Destination::Team),
        _ => None,
    }
}

impl Facts {
    /// Nom d'une destination ; `None` : le compte ne traite plus de demandes, ou l'équipe est retirée.
    fn name(&self, to: Destination) -> Option<&str> {
        match to {
            Destination::Agent(agent) => {
                let id = agent.to_string();
                self.agents.iter().find(|a| a.id == id).map(|a| a.display_name.as_str())
            }
            Destination::Team(team) => self.teams.iter().find(|t| t.id == team).map(|t| t.name.as_str()),
        }
    }

    fn languages(chosen: Option<Locale>) -> Vec<Choice> {
        let chosen = |code: &str| chosen.is_some_and(|l| l.as_str() == code);
        LANGUAGES.into_iter().map(|(code, name)| (code.to_owned(), name.to_owned(), chosen(code))).collect()
    }

    fn channels(tr: &Tr<'_>, chosen: Option<Channel>) -> Vec<Choice> {
        let choice = |c: &Channel| (c.as_str().to_owned(), tr.msg(channel_key(*c)), chosen == Some(*c));
        Channel::ALL.iter().map(choice).collect()
    }

    /// Étiquettes en service.
    fn tags(&self, tr: &Tr<'_>, chosen: Option<TagId>) -> Vec<Choice> {
        let active = self.tags.iter().filter(|t| t.state == TagState::Active);
        active.map(|t| (hyphenated(t.id.as_uuid()), tag_label(t, tr.lang()), chosen == Some(t.id))).collect()
    }

    /// Produits en service ; aucun : le critère ne se propose pas.
    fn products(&self, tr: &Tr<'_>, chosen: Option<CatalogueItemId>) -> Vec<Choice> {
        let active = self.products.iter().filter(|p| !p.retired);
        active.map(|p| (hyphenated(p.id.as_uuid()), product_name(p, tr), chosen == Some(p.id))).collect()
    }

    fn priorities(tr: &Tr<'_>, chosen: Option<Priority>) -> Vec<Choice> {
        let choice = |p: Priority| (p.as_str().to_owned(), tr.msg(priority_key(p)), chosen == Some(p));
        Priority::ALL.into_iter().map(choice).collect()
    }
}

fn product_name(product: &CatalogueItem, tr: &Tr<'_>) -> String {
    neutralize_bidi(label_in(&product.labels, tr.lang()))
}

/// Une règle dans la liste.
pub(crate) struct RuleLine {
    pub id: String,
    pub version: i64,
    pub name: String,
    pub enabled: bool,
    /// Ce qui est à revoir, s'il y a lieu.
    pub review: Option<&'static str>,
    /// Critère, puis sa valeur.
    pub filters: Vec<(&'static str, String)>,
    /// Destination (`None` : plus en service) et sa part.
    pub shares: Vec<(Option<String>, u8)>,
    /// Une part reste au hasard.
    pub rest: bool,
    pub priority: Option<&'static str>,
    pub first: bool,
    pub last: bool,
}

/// Un filtre perdu ou un contenu refusé arrête la règle entière ; des destinations perdues, seulement la répartition.
fn review(rule: Option<&Rule>, roster: &Roster) -> Option<&'static str> {
    let Some(rule) = rule.filter(|rule| !rule.filter_gone) else { return Some("routing-rule-review") };
    let nobody =
        if rule.effect.priority().is_some() { "routing-rule-review-rank" } else { "routing-rule-review-nobody" };
    rule.needs_review(roster).then_some(nobody)
}

pub(crate) fn lines(facts: &Facts, tr: &Tr<'_>) -> Vec<RuleLine> {
    let last = facts.rules.len().saturating_sub(1);
    let line = |(rank, listed): (usize, &Listed)| {
        let Filters { language, channel, tag, product } = listed.filters;
        let language = language.map(|l| {
            let name = known_language(l.as_str()).map_or(l.as_str(), |(_, name)| name);
            ("routing-filter-language", name.to_owned())
        });
        let tag = tag.and_then(|id| facts.tags.iter().find(|t| t.id == id)).map(|t| tag_label(t, tr.lang()));
        let product = product.and_then(|id| facts.products.iter().find(|p| p.id == id)).map(|p| product_name(p, tr));
        let shares = listed.effect.as_ref().map(Effect::shares).unwrap_or_default();
        let rule = listed.rule();
        RuleLine {
            id: hyphenated(listed.id.as_uuid()),
            version: listed.version,
            name: listed.name.clone(),
            enabled: listed.enabled,
            review: review(rule.as_ref(), &facts.roster),
            filters: language
                .into_iter()
                .chain(channel.map(|c| ("routing-filter-channel", tr.msg(channel_key(c)))))
                .chain(tag.map(|name| ("routing-filter-tag", name)))
                .chain(product.map(|name| ("details-product", name)))
                .collect(),
            shares: shares.iter().map(|s| (facts.name(s.to).map(ToOwned::to_owned), s.percent)).collect(),
            rest: rule.as_ref().is_some_and(Rule::leaves_a_rest),
            priority: listed.effect.as_ref().and_then(Effect::priority).map(priority_key),
            first: rank == 0,
            last: rank == last,
        }
    };
    facts.rules.iter().enumerate().map(line).collect()
}

/// « Où irait cette demande ? » : les choix de l'essai, et la réponse s'il est fait.
pub(crate) struct Trial {
    pub languages: Vec<Choice>,
    pub channels: Vec<Choice>,
    pub tags: Vec<Choice>,
    pub products: Vec<Choice>,
    /// Phrase, et la règle qu'elle nomme.
    pub answer: Option<(&'static str, Option<String>)>,
    /// Priorité qu'une règle fixerait, et cette règle.
    pub priority: Option<(&'static str, String)>,
}

pub(crate) fn trial(facts: &Facts, tr: &Tr<'_>, query: &[u8]) -> Trial {
    let filters = filters(query).unwrap_or_default();
    let arrival = filters.channel.map(|channel| Arrival {
        language: filters.language,
        channel,
        tags: filters.tag.into_iter().collect(),
        product: filters.product,
        // L'essai porte sur une demande nouvelle.
        before: None,
    });
    let rules = playing(&facts.rules);
    let named = |id| facts.rules.iter().find(|r| r.id == id).map(|r| r.name.clone());
    let ranked = arrival.as_ref().and_then(|arrival| rank(&rules, arrival));
    let answer = arrival.map(|arrival| {
        let present = facts.roster.agents.iter().any(|(_, a)| *a == Availability::Here);
        let Some(rule) = matching(&rules, &arrival, &facts.roster).filter(|_| facts.routing == Routing::On && present)
        else {
            return match (facts.routing, present) {
                (Routing::Off, _) => ("routing-trial-off", None),
                (Routing::On, false) => ("routing-trial-nobody", None),
                (Routing::On, true) => ("routing-trial-chance", None),
            };
        };
        let key = match (rule.has_present(&facts.roster), rule.leaves_a_rest()) {
            (false, _) => "routing-trial-absent",
            (true, true) => "routing-trial-part",
            (true, false) => "routing-trial-rule",
        };
        (key, named(rule.id))
    });
    Trial {
        languages: Facts::languages(filters.language),
        channels: Facts::channels(tr, filters.channel),
        tags: facts.tags(tr, filters.tag),
        products: facts.products(tr, filters.product),
        answer,
        priority: ranked.and_then(|r| Some((priority_key(r.priority), named(r.rule)?))),
    }
}

/// Les critères d'un formulaire, vides : ne filtrent pas. `None` : une valeur que les listes ne proposent pas.
fn filters(form: &[u8]) -> Option<Filters> {
    let chosen = |name| Some(field(form, name)).filter(|value| !value.is_empty());
    Some(Filters {
        language: match chosen("language") {
            Some(code) => Some(Locale::parse(known_language(&code)?.0).ok()?),
            None => None,
        },
        channel: chosen("channel").map(|c| Channel::parse(&c)).transpose().ok()?,
        tag: chosen("tag").map(|t| TagId::parse(&t)).transpose().ok()?,
        product: chosen("product").map(|p| CatalogueItemId::parse(&p)).transpose().ok()?,
    })
}

/// Les destinations d'un formulaire, dans l'ordre : `to` puis `percent`, telles que tapées. Une ligne sans destination ne
/// compte pas.
fn typed_shares(form: &[u8]) -> Vec<(String, String)> {
    let values = |name: &'static str| {
        url::form_urlencoded::parse(form)
            .take(limits::ROUTING_FORM_MAX_FIELDS)
            .filter(move |(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    values("to").zip(values("percent")).filter(|(to, _)| !to.is_empty()).collect()
}

/// Une ligne de destination : les personnes, les équipes, et la part tapée.
struct ShareRow {
    rank: usize,
    people: Vec<Choice>,
    teams: Vec<Choice>,
    percent: String,
}

fn share_rows(facts: &Facts, typed: &[(String, String)]) -> Vec<ShareRow> {
    // Deux lignes libres de plus que les destinations déjà choisies, trois au moins.
    let count = typed.len().saturating_add(2).clamp(3, limits::ROUTING_SHARES_MAX);
    (0..count)
        .map(|index| {
            let (to, percent) = typed.get(index).cloned().unwrap_or_default();
            let choice = |value: String, name: &str| (value.clone(), neutralize_bidi(name), value == to);
            ShareRow {
                rank: index.saturating_add(1),
                people: facts.agents.iter().map(|a| choice(format!("a:{}", a.id), &a.display_name)).collect(),
                teams: facts
                    .teams
                    .iter()
                    .map(|t| choice(destination_value(Destination::Team(t.id)), &t.name))
                    .collect(),
                percent,
            }
        })
        .collect()
}

#[derive(Template)]
#[template(path = "admin_rule.html")]
struct RulePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    /// Vide pour une nouvelle règle.
    id: String,
    version: i64,
    name: String,
    name_max: usize,
    languages: Vec<Choice>,
    channels: Vec<Choice>,
    tags: Vec<Choice>,
    products: Vec<Choice>,
    priorities: Vec<Choice>,
    shares: Vec<ShareRow>,
    error: Option<&'static str>,
}

/// Ce que le formulaire montre : la règle enregistrée, ou la saisie refusée.
#[derive(Default)]
struct Shown {
    rule: Option<(RuleId, i64)>,
    name: String,
    filters: Filters,
    priority: Option<Priority>,
    shares: Vec<(String, String)>,
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    facts: &Facts,
    shown: Shown,
    notice: Option<(StatusCode, &'static str)>,
) -> Response {
    let mut res = with_nav(state, headers, principal, "/admin/settings", |tr, csrf_token, nav| {
        let page = RulePage {
            languages: Facts::languages(shown.filters.language),
            channels: Facts::channels(&tr, shown.filters.channel),
            tags: facts.tags(&tr, shown.filters.tag),
            products: facts.products(&tr, shown.filters.product),
            priorities: Facts::priorities(&tr, shown.priority),
            shares: share_rows(facts, &shown.shares),
            id: shown.rule.map(|(id, _)| hyphenated(id.as_uuid())).unwrap_or_default(),
            version: shown.rule.map_or(0, |(_, version)| version),
            name: shown.name,
            name_max: limits::ROUTING_NAME_MAX_CHARS,
            error: notice.map(|(_, key)| key),
            tr,
            nav,
            csrf_token,
        };
        render(&page)
    })
    .await;
    if let Some((status, _)) = notice.filter(|_| res.status().is_success()) {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn new_page(
    State(state): State<AppState>,
    Settler(_, principal): Settler,
    headers: HeaderMap,
) -> Response {
    match facts(&state).await {
        Ok(facts) => show(&state, &headers, &principal, &facts, Shown::default(), None).await,
        Err(error) => internal(&error),
    }
}

pub(crate) async fn edit_page(
    State(state): State<AppState>,
    Settler(_, principal): Settler,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let facts = match facts(&state).await {
        Ok(facts) => facts,
        Err(error) => return internal(&error),
    };
    let known = RuleId::parse(&id).ok().and_then(|id| facts.rules.iter().find(|r| r.id == id));
    let Some(rule) = known else { return StatusCode::NOT_FOUND.into_response() };
    let shares = rule.effect.as_ref().map(Effect::shares).unwrap_or_default();
    // Une étiquette, un produit ou une destination plus en service n'est plus proposée : le dire, enregistrer tel quel élargirait la règle.
    let active = |id| facts.tags.iter().any(|t| t.id == id && t.state == TagState::Active);
    let retired = |id| !facts.products.iter().any(|p| p.id == id && !p.retired);
    let lost = rule.filters.tag.is_some_and(|id| !active(id))
        || rule.filters.product.is_some_and(retired)
        || shares.iter().any(|s| facts.name(s.to).is_none());
    let shown = Shown {
        rule: Some((rule.id, rule.version)),
        name: rule.name.clone(),
        filters: rule.filters,
        priority: rule.effect.as_ref().and_then(Effect::priority),
        shares: shares
            .iter()
            .filter(|s| facts.name(s.to).is_some())
            .map(|s| (destination_value(s.to), s.percent.to_string()))
            .collect(),
    };
    let notice = lost.then_some((StatusCode::OK, "routing-rule-lost"));
    show(&state, &headers, &principal, &facts, shown, notice).await
}

pub(crate) async fn create(state: State<AppState>, cap: Settler, headers: HeaderMap, form: Bytes) -> Response {
    save(state, cap, headers, None, form).await
}

pub(crate) async fn update(
    state: State<AppState>,
    cap: Settler,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = RuleId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    save(state, cap, headers, Some(id), form).await
}

async fn save(
    State(state): State<AppState>,
    Settler(cap, principal): Settler,
    headers: HeaderMap,
    id: Option<RuleId>,
    form: Bytes,
) -> Response {
    let priority = match field(&form, "priority").as_str() {
        "" => Some(None),
        code => Priority::parse(code).map(Some),
    };
    let (Some(filters), Some(priority)) = (filters(&form), priority) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    // Sans version lisible, la page est tenue pour périmée.
    let seen = field(&form, "version").parse().unwrap_or(-1);
    let (name, typed) = (field(&form, "name"), typed_shares(&form));
    let shares: Option<Vec<Share>> = typed
        .iter()
        .map(|(to, percent)| Some(Share { to: parse_destination(to)?, percent: percent.trim().parse().ok()? }))
        .collect();
    // Sans destination, la règle ne donne la demande à personne : il lui faut une priorité.
    let effect = match shares {
        Some(none) if none.is_empty() => Effect::of(None, priority).ok_or("routing-rule-nothing"),
        shares => shares
            .and_then(|shares| Effect::of(Some(Shares::new(shares).ok()?), priority))
            .ok_or("routing-rule-shares-wrong"),
    };
    let (status, error) = match (RoutingName::parse(&name), effect) {
        (None, _) => (StatusCode::UNPROCESSABLE_ENTITY, "routing-rule-name-wrong"),
        (_, Err(error)) => (StatusCode::UNPROCESSABLE_ENTITY, error),
        (Some(name), Ok(effect)) => {
            let draft = RuleDraft { name, filters, effect };
            let written = async {
                let mut conn = state.pool.acquire().await?;
                match id {
                    Some(id) => routing_rules::update(&mut conn, &cap, (id, seen), &draft).await,
                    None => routing_rules::create(&mut conn, &cap, &draft).await,
                }
            };
            match written.await {
                Ok(()) => return saved(),
                Err(RuleError::Stale) => return stale(&state, &headers, &principal).await,
                Err(RuleError::Full) => (StatusCode::CONFLICT, "routing-rule-full"),
                Err(RuleError::Unavailable) => (StatusCode::CONFLICT, "routing-rule-gone"),
                Err(error) => return internal(&error),
            }
        }
    };
    let facts = match facts(&state).await {
        Ok(facts) => facts,
        Err(error) => return internal(&error),
    };
    let shown = Shown { rule: id.map(|id| (id, seen)), name, filters, priority, shares: typed };
    show(&state, &headers, &principal, &facts, shown, Some((status, error))).await
}

/// Monter, descendre, couper ou allumer une règle, selon la fin de l'adresse.
pub(crate) async fn gesture(
    State(state): State<AppState>,
    Settler(cap, principal): Settler,
    headers: HeaderMap,
    Path((id, gesture)): Path<(String, String)>,
    form: Bytes,
) -> Response {
    let Ok(id) = RuleId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let rule = (id, field(&form, "version").parse().unwrap_or(-1));
    let done = async {
        let mut conn = state.pool.acquire().await?;
        match gesture.as_str() {
            "up" => routing_rules::shift(&mut conn, &cap, rule, Move::Up).await.map(Some),
            "down" => routing_rules::shift(&mut conn, &cap, rule, Move::Down).await.map(Some),
            "on" => routing_rules::set_enabled(&mut conn, &cap, rule, true).await.map(Some),
            "off" => routing_rules::set_enabled(&mut conn, &cap, rule, false).await.map(Some),
            _ => Ok(None),
        }
    };
    match done.await {
        Ok(Some(())) => saved(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(RuleError::Stale) => stale(&state, &headers, &principal).await,
        Err(error) => internal(&error),
    }
}
