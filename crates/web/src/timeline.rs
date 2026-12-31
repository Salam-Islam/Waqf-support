//! P2-T30 (F-CONV-2) : les lignes d'événements du fil d'une demande, et les repères de jour qu'elles partagent avec les
//! messages. P1-T22g : au-dessus, le trajet de la demande, du bot à l'équipe.

use domain::catalogue::CatalogueField;
use domain::inbox::{neutralize_bidi, utc_day};
use domain::{TagId, limits};
use store::bot_trail::{GivenAnswer, Journey};
use store::inbox::ConversationHead;
use store::tags::CatalogueTag;
use store::timeline::{Actor, Change, TimelineEvent};

use crate::conversation_page::{Given, bot_end, bot_way, given, known_language, name_in, priority_key, tag_label};
use crate::i18n::Tr;

/// Le trajet d'une demande passée par le bot (P1-T22g, AC-INBOX-18) : ce que le visiteur y a fait, puis l'arrivée chez l'équipe.
pub(crate) struct RequestPath {
    /// Les boutons choisis, puis le bouton fixe par lequel il est venu écrire (P5-T4c2) ; chemin inconnu : ce dernier seul.
    pub way: Vec<(String, String)>,
    /// Passé par le bot sans que le chemin soit connu (P1-T22w) : l'écran le dit, il n'en devine pas.
    pub unknown: bool,
    /// Le bloc du bot d'où il est venu écrire, et sa version : à signaler, pour qui suit le bot (P5-T5d).
    pub block: Option<(u32, i64)>,
    /// Réponses données au bot (P5-T15d).
    pub given: Vec<Given>,
    /// Bot arrêté ou version remplacée pendant la visite.
    pub unverified: bool,
    /// Une réponse au bot au moins n'a pas pu être lue.
    pub lost: bool,
    /// Arrivée, UTC : « AAAA-MM-JJ HH:MI », et la même pour `<time datetime>`. Le passage par le bot n'a pas d'heure connue.
    pub received: String,
    pub datetime: Option<String>,
}

impl RequestPath {
    /// `None` : rien à montrer du bot (demande arrivée sans lui, ou version caviardée ou illisible, sans réponse gardée) ; le
    /// premier message porte déjà la date. `follows` : suit le bot (D8).
    pub(crate) fn of(
        tr: &Tr<'_>,
        head: &ConversationHead,
        bot: Option<&Journey>,
        told: &[GivenAnswer],
        follows: bool,
    ) -> Option<Self> {
        if bot.is_none() && told.is_empty() && !head.bot_answers_lost {
            return None;
        }
        let version = head.bot.as_ref().map(|(version, ..)| *version).filter(|_| follows);
        let read = bot.and_then(|journey| journey.last_read);
        Some(Self {
            way: bot.map_or_default(|journey| match &journey.labels {
                Some(labels) => bot_way(tr, labels, journey.origin),
                None => bot_end(tr, journey.origin).into_iter().collect(),
            }),
            unknown: bot.is_some_and(|journey| journey.labels.is_none()),
            block: read.zip(version).map(|(block, version)| (block.get(), version)),
            given: told.iter().map(|answer| given(tr, answer)).collect(),
            unverified: told.iter().any(|answer| !answer.verified),
            lost: head.bot_answers_lost,
            datetime: crate::inbox::iso_minute(&head.received_at),
            received: head.received_at.clone(),
        })
    }
}

/// Repères de jour (UTC) du fil : un à chaque changement de jour.
#[derive(Clone, Copy)]
pub(crate) struct Days {
    pub previous: Option<i64>,
    pub today: i64,
}

impl Days {
    /// Repère à afficher avant l'instant `at_us` (`at` : « AAAA-MM-JJ HH:MI ») : aucun, vide (aujourd'hui) ou la date.
    pub(crate) fn mark(&mut self, at_us: i64, at: &str) -> Option<String> {
        let day = utc_day(at_us);
        let changed = self.previous.replace(day) != Some(day);
        changed.then(|| if day == self.today { String::new() } else { at.get(..10).unwrap_or_default().to_owned() })
    }
}

/// Ce que la phrase d'un événement nomme.
enum Value {
    None,
    Name(String),
    Key(&'static str),
    /// Fin d'un report, « AAAA-MM-JJ HH:MI ».
    Until(String),
    Tag(Box<CatalogueTag>),
    /// Nom en français, arabe et anglais.
    Item((String, String, String)),
}

pub(crate) struct Line {
    pub id: String,
    pub day: Option<String>,
    pub at_us: i64,
    pub at: String,
    pub datetime: Option<String>,
    /// Heure seule (UTC).
    pub time: String,
    /// `None` : clé `actor_key`.
    actor: Option<String>,
    actor_key: &'static str,
    pub key: &'static str,
    value: Value,
    /// Règle qui a donné la demande, ou fixé sa priorité.
    pub rule: Option<String>,
}

impl Line {
    /// `None` : étiquette absente du catalogue, la ligne est ignorée.
    pub(crate) fn of(event: TimelineEvent, catalogue: &[CatalogueTag]) -> Option<Self> {
        let tag = |id: TagId| catalogue.iter().find(|t| t.id == id).map(|t| Value::Tag(Box::new(t.clone())));
        let mut rule = None;
        let (key, value) = match event.change {
            // Le système n'assigne que par la répartition des nouvelles demandes : au hasard, ou par une règle.
            Change::Assigned(name, by) => {
                rule = by.map(|name| neutralize_bidi(&name));
                let key = match (&event.actor, &rule) {
                    (Actor::Automatic, None) => "change-routed-chance",
                    (Actor::Automatic, Some(_)) => "change-routed-rule",
                    _ => "change-assigned",
                };
                (key, Value::Name(neutralize_bidi(&name)))
            }
            Change::GivenBack(name) => ("change-routed-follow-up", Value::Name(neutralize_bidi(&name))),
            Change::Unassigned(name) => ("change-unassigned", Value::Name(neutralize_bidi(&name))),
            Change::Tagged(id) => ("change-tagged", tag(id)?),
            Change::Untagged(id) => ("change-untagged", tag(id)?),
            Change::Priority(priority, by) => {
                rule = by.map(|name| neutralize_bidi(&name));
                let key = if rule.is_some() { "change-priority-rule" } else { "change-priority" };
                (key, Value::Key(priority_key(priority.as_str())?))
            }
            Change::Language(code) => {
                let name = known_language(&code).map_or(code.as_str(), |(_, name)| name);
                ("change-language", Value::Name(name.to_owned()))
            }
            Change::Classified(field, item) => {
                let key = match (field, &item) {
                    (CatalogueField::Product, Some(_)) => "change-product",
                    (CatalogueField::Product, None) => "change-product-none",
                    (CatalogueField::Theme, Some(_)) => "change-theme",
                    (CatalogueField::Theme, None) => "change-theme-none",
                };
                (key, item.map_or(Value::None, Value::Item))
            }
            Change::Bulletin(true) => ("change-bulletin", Value::None),
            Change::Bulletin(false) => ("change-bulletin-none", Value::None),
            Change::Resolved => ("change-resolved", Value::None),
            Change::Snoozed(until) => ("change-snoozed", Value::Until(until)),
            Change::Spam => ("change-spam", Value::None),
            Change::Closed => ("change-closed", Value::None),
            Change::Reopened => ("change-reopened", Value::None),
            Change::Woken => ("change-woken", Value::None),
        };
        let (actor, actor_key) = match event.actor {
            Actor::Agent(name) => (Some(neutralize_bidi(&name)), ""),
            Actor::Contact => (None, "change-contact"),
            Actor::Automatic => (None, "change-automatic"),
        };
        Some(Self {
            id: event.id,
            day: None,
            at_us: event.at_us,
            datetime: crate::inbox::iso_minute(&event.at),
            time: event.at.get(11..).unwrap_or_default().to_owned(),
            at: event.at,
            actor,
            actor_key,
            key,
            value,
            rule,
        })
    }

    pub(crate) fn actor(&self, tr: &Tr<'_>) -> String {
        self.actor.clone().unwrap_or_else(|| tr.msg(self.actor_key))
    }

    /// Fin d'un report, pour `<time datetime>` : `waqf-time.js` l'écrit dans le fuseau du navigateur.
    pub(crate) fn until(&self) -> Option<String> {
        if let Value::Until(at) = &self.value { crate::inbox::iso_minute(at) } else { None }
    }

    pub(crate) fn value(&self, tr: &Tr<'_>) -> Option<String> {
        match &self.value {
            Value::None => None,
            Value::Name(name) => Some(name.clone()),
            Value::Key(key) => Some(tr.msg(key)),
            Value::Until(at) => Some(format!("{} UTC", tr.day(at))),
            Value::Item((fr, ar, en)) => Some(name_in((fr, ar, en), tr.lang())),
            Value::Tag(tag) => Some(neutralize_bidi(&tag_label(tag, tr.lang()))),
        }
    }
}

/// Les événements de suite entre deux messages ; repliés à partir de `CONVERSATION_CHANGES_FOLD`.
#[derive(Default)]
pub(crate) struct Run {
    pub lines: Vec<Line>,
    pub folded: bool,
    /// Repère de jour placé avant le groupe replié.
    pub day: Option<String>,
}

impl Run {
    pub(crate) fn new(mut lines: Vec<Line>, days: &mut Days) -> Self {
        let folded = lines.len() >= limits::CONVERSATION_CHANGES_FOLD;
        // Replié, le groupe ne montre que son premier jour : ce qui suit redonne le sien s'il diffère.
        let day = if folded { lines.first().and_then(|l| days.mark(l.at_us, &l.at)) } else { None };
        let mut inner = *days;
        for line in &mut lines {
            line.day = inner.mark(line.at_us, &line.at);
        }
        if !folded {
            *days = inner;
        }
        Self { lines, folded, day }
    }
}
