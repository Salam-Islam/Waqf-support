//! Page `/admin` (P2-T36a, SPEC F-ADMIN-4) : tous les réglages au même endroit, rangés par sujet, chacun avec son état. Chaque
//! ligne n'apparaît que pour qui a le droit de la page où elle mène ; cette page refait son contrôle.

use askama::Template;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{
    Principal, can_change_sensitive_settings, can_change_settings, can_export_everything, can_manage_tags,
    can_manage_team, can_read_audit, can_reception,
};
use domain::bot_rules::BotRules;
use domain::inbox::neutralize_bidi;
use domain::outgoing::Sending;
use domain::profile::Profile;
use domain::routing::Routing;
use domain::search::{SearchText, Words, normalize};
use domain::service_settings::{
    BOT_REVIEW, Everyday, Field, ImageRoom, Lasting, Reminders, ServiceSettings, SessionRule,
};
use domain::team_hours::TeamHours;
use domain::time_zone::TimeZone;
use domain::updates::{UpdateMode, Waiting};
use store::bot::{BotStoreError, Live};
use store::conversation::RepoError;
use store::inbound::{self, InboundError};
use store::mailboxes;
use store::service_settings::{Overview, overview, updates};

use crate::admin_bot_rules::{delay, in_force, second_key};
use crate::admin_mailboxes;
use crate::admin_profiles;
use crate::admin_settings::{internal, label};
use crate::admin_team::owner_warning;
use crate::admin_updates::{in_effect, mode_key, still_waiting};
use crate::bot_page::{Door, Source, today};
use crate::first_setup;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::triage::spoken_pause;
use crate::{AppState, HelpCenter, Version, assets, i18n, render, with_nav};

/// Comme `spoken`, mais des jours pleins se disent en jours : « 7 jours », pas « 168 heures ».
fn plainly(tr: &i18n::Tr<'_>, field: &Field, value: u32) -> String {
    match field.name.ends_with("_hours") && value >= 48 && value.is_multiple_of(24) {
        true => tr.with("settings-days", value.div_euclid(24)),
        false => spoken(tr, field, value),
    }
}

/// Un réglage : son nom, son état, et où il se change. `None` : sur le serveur.
struct Item {
    href: Option<String>,
    label: String,
    state: String,
    /// Sert à peu de monde : rangé sous une ligne nommée.
    rare: bool,
    /// Demande qu'on le regarde : redit en haut de la page, jamais rangé.
    watch: bool,
}

struct Topic {
    /// Clé de traduction du sujet ; celle de son repli la suit de `-more`.
    key: &'static str,
    title: String,
    items: Vec<Item>,
    /// Le nom du repli, qui dit ce qu'il contient, et ses réglages.
    more: Option<(String, Vec<Item>)>,
}

impl Topic {
    /// Range les réglages rares, s'ils sont au moins deux : un repli pour une seule ligne ne fait rien gagner.
    fn fold(&mut self, name: String) {
        let (rare, items): (Vec<_>, Vec<_>) = self.items.drain(..).partition(|item| item.rare && !item.watch);
        if rare.len() > 1 && !items.is_empty() {
            (self.items, self.more) = (items, Some((name, rare)));
        } else {
            self.items = items.into_iter().chain(rare).collect();
        }
    }
}

/// Un réglage qui sert rarement.
fn rare(item: Option<Item>) -> Option<Item> {
    item.map(|item| Item { rare: true, ..item })
}

/// Un réglage dont l'état demande qu'on le regarde, si `watch`.
fn watched(item: Option<Item>, watch: bool) -> Option<Item> {
    item.map(|item| Item { watch, ..item })
}

#[derive(Template)]
#[template(path = "admin_home.html")]
struct HomePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    typed: String,
    /// Réglages trouvés, pour une recherche.
    found: Option<usize>,
    too_long: bool,
    topics: Vec<Topic>,
    /// Ce qui demande qu'on le regarde : adresse, nom et état.
    watch: Vec<(Option<String>, String, String)>,
    version: Version,
    /// Avertissement G13, pour qui gère l'équipe.
    owner_warning: Option<&'static str>,
}

/// Une de ces pages au moins s'ouvre pour cette personne.
pub(crate) fn has_settings(principal: &Principal) -> bool {
    [
        can_change_settings(principal).is_ok(),
        can_manage_tags(principal).is_ok(),
        can_manage_team(principal).is_ok(),
        can_read_audit(principal).is_ok(),
        can_reception(principal).is_ok(),
    ]
    .contains(&true)
}

/// Ce que la page lit en base.
struct Read {
    settings: ServiceSettings,
    overview: Overview,
    /// Quand est arrivé le dernier email que l'outil n'a pas pu traiter, pour qui a le droit de les voir (D23).
    unprocessed: Option<String>,
    /// Clé de traduction : ce que le public trouve à l'adresse du bot.
    bot: &'static str,
    /// Protections de la mise en ligne du bot qui valent maintenant (P5-T17).
    rules: BotRules,
    /// Jours entre deux revues du bot.
    review: u32,
    /// Fuseau de l'organisation.
    zone: TimeZone,
    /// Images gardées, et la place qu'elles ont.
    images: (u32, ImageRoom),
    hours: TeamHours,
    /// Profil que suivent les réglages.
    profile: Option<Profile>,
    /// Sites que les réponses et le bot peuvent citer.
    links: usize,
    /// Boîtes mail en service.
    mailboxes: usize,
    /// Une boîte au moins ne peut envoyer aucun accusé de réception.
    no_acks: bool,
    /// Durée des connexions.
    sessions: SessionRule,
    /// Mises à jour : le choix, et la version qui attend.
    updates: (UpdateMode, Option<Waiting>),
    /// État des brouillons de l'IA, en clé de traduction.
    ai: &'static str,
    /// Avertissement G13, pour qui gère l'équipe.
    owner_warning: Option<&'static str>,
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error(transparent)]
    Inbound(#[from] InboundError),
    #[error(transparent)]
    Bot(#[from] BotStoreError),
    #[error(transparent)]
    Mailbox(#[from] mailboxes::MailboxError),
}

async fn read(state: &AppState, principal: &Principal) -> Result<Read, ReadError> {
    let settings = state.service.reload(&state.pool).await?.settings;
    let unprocessed = match can_reception(principal) {
        Ok(cap) => inbound::unprocessed(&state.pool, &cap, 1).await?.pop().map(|email| email.received_at),
        Err(_) => None,
    };
    let rules = in_force(state).await?;
    let profile = admin_profiles::current(state).await?;
    let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
    let review = store::bot_reviews::every(&mut conn).await?.days();
    let images =
        (store::article_images::held(&mut *conn).await?, store::service_settings::image_room(&mut *conn).await?.0);
    let ai = match (
        store::service_settings::ai_drafts(&mut conn).await?.0.on(),
        state.ai.is_some() || state.voice.is_some(),
    ) {
        (true, true) => "hub-on",
        (true, false) => "hub-ai-no-model",
        (false, _) => "hub-off",
    };
    let (sessions, _) = store::service_settings::session_rule(&mut conn).await?;
    let updates = (
        in_effect(state, updates::rule(&mut conn).await?.0.mode()),
        still_waiting(updates::seen(&mut conn).await?, &state.version),
    );
    let ((hours, zone), _) = store::service_settings::team_hours::team_hours(&mut *conn).await?;
    let links = state.links(&mut conn).await?.entries().len();
    let owner_warning = match can_manage_team(principal) {
        Ok(cap) => owner_warning(store::team::owners(&mut conn, &cap).await.map_err(RepoError::from)?),
        Err(_) => None,
    };
    drop(conn);
    Ok(Read {
        owner_warning,
        links,
        mailboxes: admin_mailboxes::in_use(state).await?,
        no_acks: mailboxes::gaps(&state.pool).await?.iter().any(|gap| gap.no_acks),
        settings,
        overview: overview(&state.pool).await?,
        unprocessed,
        bot: bot(state).await,
        rules,
        review,
        images,
        zone,
        hours,
        profile,
        sessions,
        updates,
        ai,
    })
}

/// Même règle que « Qui voit quoi ? » (`bot_who`) : sans formulaire de contact, la page publique du bot n'existe pas.
async fn bot(state: &AppState) -> &'static str {
    match (state.bot(), &state.desk()) {
        (None, _) | (_, None) => "hub-off",
        (Some(Source::Example(_)), _) => "hub-bot-example",
        (Some(source), _) if today(state, source).await.is_some() => "hub-on",
        _ => silent(state).await.unwrap_or(BROKEN),
    }
}

const BROKEN: &str = "hub-bot-broken";

/// Pourquoi le bot réglé ne se montre pas (P1-T29) : l'équipe l'a arrêté, n'a encore rien mis en ligne, ou il est en panne. L'outil
/// arrête lui-même une version qu'il refuse au chargement : c'est une panne, pas un choix.
async fn silent(state: &AppState) -> Result<&'static str, BotStoreError> {
    let mut conn = state.pool.acquire().await?;
    Ok(match store::bot::live(&mut conn).await? {
        Live::Stopped { version: Some(_) } if store::bot_live::stopped_broken(&mut conn).await? => BROKEN,
        Live::Stopped { version: Some(_) } => "hub-bot-stopped",
        Live::Stopped { version: None } => "hub-bot-never",
        Live::Running { .. } => BROKEN,
    })
}

/// Réglé pour le public, mais rien ne s'y montre.
fn is_silent(bot: &str) -> bool {
    matches!(bot, "hub-bot-stopped" | "hub-bot-never" | BROKEN)
}

/// Une durée en toutes lettres ; 0 : jamais, ou aucun délai où « jamais » n'est pas un choix.
pub(crate) fn spoken(tr: &i18n::Tr<'_>, field: &Field, value: u32) -> String {
    let unit = match field.name {
        _ if value == 0 => return tr.msg(if field.never { "settings-never" } else { "hub-no-delay" }),
        name if name.ends_with("_secs") => "settings-seconds",
        name if name.ends_with("_hours") => "settings-hours",
        name if name.ends_with("_months") => "settings-months",
        name if name.ends_with("_images") => "settings-images-count",
        _ => "settings-days",
    };
    tr.with(unit, value)
}

/// Images gardées, et la place qu'elles ont.
pub(crate) fn taken(tr: &i18n::Tr<'_>, held: u32, room: ImageRoom) -> String {
    format!("{} · {}", tr.with("settings-images-held", held), tr.with("settings-images-room", room.total()))
}

/// Durées qu'on ne change presque jamais. Une durée qui protège un compte ou
/// efface une donnée personnelle n'y est pas : elle reste à l'écran.
pub(crate) const SELDOM: [&str; 10] = [
    "sla_soon_hours",
    "reply_cancel_secs",
    "notice_keep_hours",
    "article_review_days",
    "answer_review_days",
    "translation_late_days",
    "bot_list_settled_months",
    "bot_report_days",
    "article_feedback_days",
    "mailbox_archive_months",
];

/// Les réglages que `principal` atteint, par sujet.
fn topics(state: &AppState, principal: &Principal, tr: &i18n::Tr<'_>, read: &Read, setup: Option<usize>) -> Vec<Topic> {
    let (known, live) = (&read.overview, &read.settings);
    let everyday = can_change_settings(principal).is_ok();
    let link = |allowed: bool, href: &str, key: &str, state: String| {
        allowed.then(|| Item { href: Some(href.to_owned()), label: tr.msg(key), state, rare: false, watch: false })
    };
    let duration = |name: &str| {
        let days = Everyday::FIELDS.iter().zip(live.everyday().values());
        let lasting = Lasting::FIELDS.iter().zip(live.lasting().values());
        let reminders = Reminders::FIELDS.iter().zip(live.reminders.values());
        let (field, value) = days.chain(lasting).chain(reminders).find(|(f, _)| f.name == name)?;
        // L'unité est dans l'état : « (heures) » ne sert que devant un champ vide.
        let label = tr.msg(&label(name)).split(" (").next().unwrap_or_default().to_owned();
        let state = plainly(tr, field, value);
        let href = Some(format!("/admin/settings#{name}"));
        everyday.then(|| Item { href, label, state, rare: SELDOM.contains(&name), watch: false })
    };
    let server = |key: &str, state: &str| {
        let state = format!("{} {}", tr.msg(state), tr.msg("hub-on-server"));
        everyday.then(|| Item { href: None, label: tr.msg(key), state, rare: false, watch: false })
    };
    // Le propriétaire les change, un administrateur les lit.
    let protection = |key: &str, state: String| {
        let label = tr.msg(key).split(" (").next().unwrap_or_default().to_owned();
        let href = Some("/admin/settings#bot".to_owned());
        everyday.then_some(Item { href, label, state, rare: false, watch: false })
    };
    let first = Everyday::FIELDS.iter().zip(live.everyday().values()).find(|(f, _)| f.name == "sla_normal_first_hours");
    let target = first.map(|(field, value)| tr.with("hub-target", plainly(tr, field, value))).unwrap_or_default();
    let pauses: Vec<_> = live.pauses.choices().into_iter().map(|pause| spoken_pause(tr, pause)).collect();
    let pauses = pauses.join(" · ");
    let policy = if known.policy { "hub-online" } else { "hub-offline" };
    let routing = if known.routing == Routing::On { "hub-routing-on" } else { "hub-routing-off" };
    // Un fait daté, pas une tâche : cette page n'a pas de geste « vu ».
    let mail =
        read.unprocessed.as_ref().map_or_else(|| tr.msg("hub-no-mail"), |at| tr.with("hub-last-mail", tr.day(at)));
    let help = match state.help_center() {
        HelpCenter::Off => "hub-off",
        HelpCenter::Preview => "hub-help-preview",
        HelpCenter::Public => "hub-public",
    };
    let form = if state.desk().is_some() { "hub-on" } else { "hub-off" };
    let decided = state.service.decided().0;
    let elsewhere = state.service.ground().is_some_and(|ground| ground.is_elsewhere(decided.as_ref()));
    let sending = match state.service.outgoing().sending {
        Sending::Off if elsewhere => "hub-to-confirm",
        Sending::Off => "hub-off",
        Sending::Replies => "sending-replies",
        Sending::RepliesAndAcks if read.no_acks => "hub-no-acks",
        Sending::RepliesAndAcks => "sending-replies-acks",
    };
    let sessions: Vec<_> =
        SessionRule::FIELDS.iter().zip(read.sessions.values()).map(|(field, value)| spoken(tr, field, value)).collect();
    let active = |count| tr.with("hub-active", count);
    let (held, room) = read.images;
    let images = link(everyday, "/admin/settings#images", "settings-images", taken(tr, held, room));
    let images = if room.nearly_full(held) { watched(images, true) } else { rare(images) };
    let kept = Lasting::FIELDS.iter().map(|field| duration(field.name));
    let copy = link(can_export_everything(principal).is_ok(), "/admin/export", "whole-title", String::new());
    let offered: Vec<_> = tr.languages().iter().map(|language| language.name).collect();
    let guide = setup.map_or_else(|| tr.msg("start-ended"), |left| tr.with("start-left", left));
    let (mode, waiting) = read.updates;
    let updates = waiting
        .map_or_else(|| tr.msg(&mode_key(mode)), |waiting| tr.with("updates-waiting", waiting.release.to_string()));
    let hours = read.hours.spoken(tr.lang()).unwrap_or_else(|| tr.msg("org-hours-none"));
    let colour = tr.accent().map_or_else(|| tr.msg("org-accent-original"), |sheet| sheet.colour);
    let logo = if tr.logo().is_some() { "org-logo-on" } else { "org-logo-none" };
    let groups = [
        (
            "hub-organisation",
            vec![
                link(can_change_sensitive_settings(principal).is_ok(), first_setup::PATH, "start-title", guide),
                link(everyday, "/admin/organisation#nom-outil", "tool-name", neutralize_bidi(&tr.app_name())),
                rare(link(everyday, "/admin/organisation#logo", "org-logo", tr.msg(logo))),
                rare(link(everyday, "/admin/organisation#couleur", "org-accent", colour)),
                link(everyday, "/admin/organisation#langues", "org-languages", offered.join(" · ")),
                rare(link(everyday, "/admin/organisation#fuseau", "org-zone", read.zone.spoken())),
                link(everyday, "/admin/organisation#horaires", "org-hours", hours),
                watched(
                    link(everyday, "/admin/organisation#confidentialite", "org-policy", tr.msg(policy)),
                    state.desk().is_some() && !known.policy,
                ),
                watched(link(everyday, "/admin/updates", "updates-title", updates), waiting.is_some()),
                rare(link(everyday, "/admin/settings-file", "file-title", String::new())),
            ],
        ),
        (
            "hub-team",
            vec![
                link(everyday, "/admin/profiles", "profiles-title", tr.msg(admin_profiles::name(read.profile))),
                link(
                    can_manage_team(principal).is_ok(),
                    "/admin/team",
                    "rail-team",
                    tr.with("hub-people", known.people),
                ),
                link(
                    can_change_sensitive_settings(principal).is_ok(),
                    "/admin/role-rights",
                    "roles-title",
                    String::new(),
                ),
                link(everyday, "/admin/sessions", "sessions-title", sessions.join(" · ")),
                link(everyday, "/admin/settings#repartition", "settings-routing", tr.msg(routing)),
                link(everyday, "/admin/routing", "hub-rules", active(known.rules)),
                link(can_read_audit(principal).is_ok(), "/admin/audit", "audit-title", String::new()),
            ],
        ),
        (
            "hub-requests",
            vec![
                link(everyday, "/admin/settings#objectifs", "hub-targets", target),
                duration("sla_soon_hours"),
                duration("auto_resolve_hours"),
                rare(link(everyday, "/admin/settings#pauses", "settings-pauses", pauses)),
                link(can_manage_tags(principal).is_ok(), "/admin/tags", "admin-tags-title", active(known.tags)),
                link(everyday, "/admin/catalogue", "catalogue-title", active(known.catalogue)),
                watched(link(everyday, "/admin/ai", "ai-title", tr.msg(read.ai)), read.ai == "hub-ai-no-model"),
            ],
        ),
        (
            "hub-emails",
            vec![
                watched(
                    link(
                        everyday,
                        admin_mailboxes::PATH,
                        "mailboxes-title",
                        active(i64::try_from(read.mailboxes).unwrap_or(i64::MAX)),
                    ),
                    read.mailboxes == 0,
                ),
                watched(
                    link(everyday, "/admin/sending", "sending-title", tr.msg(sending)),
                    matches!(sending, "hub-to-confirm" | "hub-off" | "hub-no-acks"),
                ),
                link(
                    everyday,
                    "/admin/settings#signature",
                    "settings-signature",
                    tr.with("hub-languages", known.signatures),
                ),
                duration("reply_cancel_secs"),
                duration("notice_keep_hours"),
                link(can_reception(principal).is_ok(), "/admin/emails", "admin-emails-title", mail),
                link(can_reception(principal).is_ok(), "/admin/gaps", "gaps-title", String::new()),
            ],
        ),
        (
            "hub-visitors",
            vec![
                link(everyday, "/admin/public#formulaire", "hub-form", tr.msg(form)),
                link(everyday, "/admin/public#centre-aide", "rail-kb", tr.msg(help)),
                duration("article_review_days"),
                link(everyday, "/admin/links", "links-title", active(i64::try_from(read.links).unwrap_or(i64::MAX))),
                match *state.bot {
                    Door::Server(_) => watched(server("rail-bot", read.bot), is_silent(read.bot)),
                    Door::Screen { .. } => {
                        watched(link(everyday, "/admin/public#bot", "rail-bot", tr.msg(read.bot)), is_silent(read.bot))
                    }
                },
                protection("setting-bot_lockout_hours", delay(tr, read.rules)),
                protection("setting-bot_second_person", tr.msg(second_key(read.rules.second))),
                rare(link(
                    everyday,
                    "/admin/settings#bot_review_days",
                    "bot-review-title",
                    spoken(tr, &BOT_REVIEW, read.review),
                )),
                duration("answer_review_days"),
                duration("translation_late_days"),
            ],
        ),
        ("hub-data", kept.chain([images, copy]).collect()),
    ];
    let topics = groups.map(|(title, items)| Topic {
        key: title,
        title: tr.msg(title),
        items: items.into_iter().flatten().collect(),
        more: None,
    });
    topics.into_iter().filter(|topic| !topic.items.is_empty()).collect()
}

/// Ne garde que les réglages dont le sujet, le nom et l'état portent ensemble tous les mots.
fn matching(mut topics: Vec<Topic>, words: &Words) -> Vec<Topic> {
    for topic in &mut topics {
        let title = topic.title.clone();
        topic.items.retain(|item| {
            let text = normalize(&format!("{title} {} {}", item.label, item.state));
            words.as_slice().iter().all(|word| text.contains(word))
        });
    }
    topics.retain(|topic| !topic.items.is_empty());
    topics
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if !has_settings(&principal) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let query = query.unwrap_or_default();
    let typed = url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "q");
    let typed = typed.map(|(_, value)| value.into_owned()).unwrap_or_default();
    let (words, too_long) = match SearchText::parse(&typed) {
        Ok(text) => (text.as_ref().and_then(Words::parse), false),
        Err(_) => (None, true),
    };
    let read = match read(&state, &principal).await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    with_nav(&state, &headers, &principal, "/admin", |tr, csrf_token, nav| {
        let mut topics = topics(&state, &principal, &tr, &read, nav.setup);
        let watch = topics.iter().flat_map(|topic| &topic.items).filter(|item| item.watch);
        let watch = watch.map(|item| (item.href.clone(), item.label.clone(), item.state.clone()));
        let watch = watch.collect();
        // Une recherche montre tout ce qu'elle trouve : rien n'y est rangé.
        if let Some(words) = &words {
            topics = matching(topics, words);
        } else {
            topics.iter_mut().for_each(|topic| topic.fold(tr.msg(&format!("{}-more", topic.key))));
        }
        let found = words.is_some().then(|| topics.iter().map(|topic| topic.items.len()).sum());
        let (version, owner_warning) = (state.version.clone(), read.owner_warning);
        render(&HomePage { tr, nav, csrf_token, typed, found, too_long, topics, watch, version, owner_warning })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un repli pour une seule ligne ne fait rien gagner, et un sujet n'est jamais tout entier sous son repli.
    #[test]
    fn ac_p1_t27_one_seldom_setting_stays_in_sight() {
        let folded = |common: usize, seldom: usize| {
            let item = |rare| Item { href: None, label: String::new(), state: String::new(), rare, watch: false };
            let items = (0..common).map(|_| item(false)).chain((0..seldom).map(|_| item(true))).collect();
            let mut topic = Topic { key: "hub-organisation", title: String::new(), items, more: None };
            topic.fold("Plus".to_owned());
            (topic.items.len(), topic.more.map(|(_, rare)| rare.len()))
        };
        assert_eq!(folded(3, 2), (3, Some(2)));
        assert_eq!(folded(3, 1), (4, None));
        assert_eq!(folded(0, 2), (2, None));
    }
}
