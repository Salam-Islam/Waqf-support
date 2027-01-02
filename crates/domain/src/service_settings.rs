//! Réglages que l'équipe change depuis l'application (P2-T8a, SPEC F-ADMIN-1). Deux groupes : le quotidien (D17,
//! administrateur) et ce qui ferme ou supprime pour toujours (D20, propriétaire avec sa clé). Un groupe jamais enregistré
//! garde les valeurs de la configuration du serveur. Bornes : celles de `limits`, les mêmes que pour la configuration ;
//! la base les tient aussi (migration 0110).

use std::time::Duration;

use crate::ai_use::{AiUse, AiUses, UseModel};
use crate::conversation::Priority;
use crate::limits;
use crate::pause::Pauses;
use crate::reply::CancelWindow;
use crate::retention::{RetentionMode, RetentionPolicy};
use crate::sla::{AutoClose, AutoDelays, SlaPolicy, SlaTargets};
use crate::timestamp::Timestamp;

/// Un réglage : son nom (colonne, champ du formulaire, journal) et ses bornes. `never` : 0 veut dire « jamais ».
#[derive(Debug, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub min: u32,
    pub max: u32,
    pub never: bool,
    /// Valeur conseillée, montrée à côté du champ.
    pub proposed: u32,
}

impl Field {
    pub(crate) const fn new(name: &'static str, min: u32, max: u32, proposed: u32) -> Self {
        Self { name, min, max, never: false, proposed }
    }

    pub(crate) const fn or_never(name: &'static str, min: u32, max: u32, proposed: u32) -> Self {
        Self { name, min, max, never: true, proposed }
    }

    pub(crate) fn check(&self, value: u32) -> Result<(), SettingError> {
        if (self.never && value == 0) || (self.min..=self.max).contains(&value) {
            Ok(())
        } else {
            Err(SettingError::OutOfRange(self.name))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SettingError {
    #[error("réglage {0} hors des bornes")]
    OutOfRange(&'static str),
    #[error("réglage {0} : première réponse après la résolution")]
    FirstAfterResolution(&'static str),
    /// Une borne de ce module a quitté celle du type qu'elle règle.
    #[error("réglage refusé par le domaine")]
    Refused,
}

/// Jours entre deux revues du bot (P5-T8b3b, `bot::review`), enregistrés à part.
pub const BOT_REVIEW: Field = Field::or_never("bot_review_days", 7, 366, 30);

/// Mois sans rien de neuf après lesquels les demandes d'une personne deviennent anonymes (P2-T8b5) : une option, décochée au départ
/// (0). C'est irréversible. Cochée, l'écran propose `limits::ANONYMISE_USUAL_MONTHS`.
pub const ANONYMISE: Field =
    Field::or_never("anonymise_months", limits::ANONYMISE_MIN_MONTHS, limits::KEPT_MAX_MONTHS, 0);

/// Brouillons de l'IA (P6-T5b2) : appels au modèle par jour UTC (un brouillon en demande quatre à six), puis jours pendant
/// lesquels une fiche vérifiée sert encore de source.
pub const AI_DRAFTS: [Field; 2] =
    [Field::new("ai_calls_a_day", 2, 2_000, 100), Field::or_never("ai_fresh_days", 30, 3_650, 365)];

/// Les brouillons de l'IA, tels que le propriétaire les règle. Par défaut, éteints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiDrafts {
    on: bool,
    values: [u32; 2],
    uses: AiUses,
}

impl Default for AiDrafts {
    fn default() -> Self {
        Self { on: false, values: AI_DRAFTS.map(|field| field.proposed), uses: AiUses::default() }
    }
}

impl AiDrafts {
    /// `values` : dans l'ordre de [`AI_DRAFTS`].
    pub fn new(on: bool, values: [u32; 2]) -> Result<Self, SettingError> {
        for (field, value) in AI_DRAFTS.iter().zip(values) {
            field.check(value)?;
        }
        Ok(Self { on, values, uses: AiUses::default() })
    }

    /// Les mêmes réglages, avec ce modèle pour chaque fonction (P6-T12).
    #[must_use]
    pub fn with_uses(self, uses: AiUses) -> Self {
        Self { uses, ..self }
    }

    #[must_use]
    pub fn uses(self) -> AiUses {
        self.uses
    }

    /// L'IA est allumée. Une fonction précise : [`AiDrafts::runs`].
    #[must_use]
    pub fn on(self) -> bool {
        self.on
    }

    /// Le service extérieur écrit les réponses proposées.
    #[must_use]
    pub fn outside(self) -> bool {
        self.uses.get(AiUse::Drafts) == UseModel::Service
    }

    /// Appels par jour qui manqueraient pour proposer une seule réponse : combien il en faut au moins. `None` : il y en a assez, ou
    /// aucune réponse n'est demandée (IA éteinte, ou éteinte pour les réponses).
    #[must_use]
    pub fn calls_wanted(self) -> Option<u32> {
        self.draft_calls().filter(|least| self.calls() < *least)
    }

    /// Appels que demande une réponse proposée. `None` : aucune réponse n'est demandée.
    fn draft_calls(self) -> Option<u32> {
        match self.uses.get(AiUse::Drafts) {
            _ if !self.on => None,
            UseModel::Off => None,
            UseModel::Server => Some(limits::AI_DRAFT_CALLS_MIN),
            UseModel::Service => Some(limits::AI_SERVICE_CALLS_MIN),
        }
    }

    /// Une lecture à l'arrivée (P6-T4a) laisse-t-elle assez aux agents, quand il reste `left` appels aujourd'hui ? Leur part du jour, et de
    /// quoi proposer une réponse.
    #[must_use]
    pub fn spares_agents(self, left: u32) -> bool {
        left.saturating_mul(limits::AI_TAG_CALLS_SHARE) > self.calls()
            && self.draft_calls().is_none_or(|least| left > least)
    }

    /// Passer à `new` change-t-il ce que dit la politique de confidentialité ? L'IA allumée ou éteinte, le service extérieur, ou la lecture de
    /// chaque nouvelle demande.
    #[must_use]
    pub fn moves_policy(self, new: Self) -> bool {
        let read = |set: Self| (set.on && set.outside(), set.runs(AiUse::Tags));
        self.on != new.on || read(self) != read(new)
    }

    #[must_use]
    pub fn runs(self, of: AiUse) -> bool {
        self.on && self.uses.get(of) != UseModel::Off
    }

    #[must_use]
    pub fn values(self) -> [u32; 2] {
        self.values
    }

    #[must_use]
    pub fn calls(self) -> u32 {
        let [calls, _] = self.values;
        calls
    }

    /// Une fiche vérifiée avant cet instant n'est plus une source ; `None` : sans limite d'âge.
    #[must_use]
    pub fn verified_since(self, now: Timestamp) -> Option<Timestamp> {
        let [_, days] = self.values;
        days_before(now, days)
    }
}

/// Durée des connexions (P2-T40c, F-AUTH-4) : heures sans activité, puis jours en tout. Le maximum de chacune est la règle du
/// service (`limits::SESSION_IDLE_TIMEOUT`, `limits::SESSION_MAX_LIFETIME`) : une organisation ne peut que raccourcir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRule([u32; 2]);

impl Default for SessionRule {
    fn default() -> Self {
        Self(Self::FIELDS.map(|field| field.proposed))
    }
}

impl SessionRule {
    pub const FIELDS: [Field; 2] =
        [Field::new("signed_in_idle_hours", 1, 12, 12), Field::new("signed_in_max_days", 1, 7, 7)];

    pub fn from_values(values: [u32; 2]) -> Result<Self, SettingError> {
        Self::FIELDS.iter().zip(values).try_for_each(|(field, value)| field.check(value))?;
        Ok(Self(values))
    }

    #[must_use]
    pub fn values(self) -> [u32; 2] {
        self.0
    }
}

/// Place des images gardées (P2-T58, quotidien) : en tout, puis celles d'une même personne qui ne sont ni dans un article ni dans
/// le bot (captures des réponses types, envois sans suite). Aucune limite par personne : mettre autant qu'en tout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageRoom([u32; 2]);

impl Default for ImageRoom {
    fn default() -> Self {
        Self(Self::FIELDS.map(|field| field.proposed))
    }
}

impl ImageRoom {
    pub const FIELDS: [Field; 2] = [
        Field::new("library_images", 100, limits::ARTICLE_IMAGES_STORED_MAX, limits::ARTICLE_IMAGES_STORED_USUAL),
        Field::new("person_images", 10, limits::ARTICLE_IMAGES_STORED_MAX, 100),
    ];

    pub fn from_values(values: [u32; 2]) -> Result<Self, SettingError> {
        Self::FIELDS.iter().zip(values).try_for_each(|(field, value)| field.check(value))?;
        Ok(Self(values))
    }

    #[must_use]
    pub fn values(self) -> [u32; 2] {
        self.0
    }

    #[must_use]
    pub fn total(self) -> u32 {
        let [total, _] = self.0;
        total
    }

    #[must_use]
    pub fn per_person(self) -> u32 {
        let [_, person] = self.0;
        person
    }

    /// `held` images gardées : neuf dixièmes de la place sont pris, ou plus.
    #[must_use]
    pub fn nearly_full(self, held: u32) -> bool {
        u64::from(held) * 10 >= u64::from(self.total()) * 9
    }
}

/// L'instant `days` jours avant `now` ; `None` : 0 (« jamais »), ou avant 1970.
fn days_before(now: Timestamp, days: u32) -> Option<Timestamp> {
    let age = i64::from(days) * 86_400_000_000;
    (days > 0).then(|| Timestamp::from_unix_micros(now.as_unix_micros().saturating_sub(age)).ok()).flatten()
}

/// Quand l'outil signale qu'il est temps d'agir (P2-T40a, quotidien) : seuil « bientôt en retard », relecture des articles et
/// des réponses types que le bot cite, traduction en retard depuis longtemps ; et combien de temps un avis de demande qui n'a pas
/// pu partir est gardé (P2-T40a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reminders([u32; 5]);

impl Default for Reminders {
    fn default() -> Self {
        Self(Self::FIELDS.map(|field| field.proposed))
    }
}

impl Reminders {
    pub const FIELDS: [Field; 5] = [
        Field::new("sla_soon_hours", 1, 168, 4),
        Field::or_never("article_review_days", 30, 1_096, 182),
        Field::or_never("answer_review_days", 30, 1_096, 182),
        Field::new("translation_late_days", 1, 366, 14),
        Field::or_never("notice_keep_hours", 24, limits::AUTO_DELAY_MAX_HOURS, 0),
    ];

    pub fn from_values(values: [u32; 5]) -> Result<Self, SettingError> {
        Self::FIELDS.iter().zip(values).try_for_each(|(field, value)| field.check(value))?;
        Ok(Self(values))
    }

    #[must_use]
    pub fn values(self) -> [u32; 5] {
        self.0
    }

    /// Une demande est « bientôt en retard » quand sa prochaine échéance tombe dans cet intervalle.
    #[must_use]
    pub fn soon(self) -> Duration {
        let [hours, ..] = self.0;
        Duration::from_hours(u64::from(hours))
    }

    /// Jours sans relecture au bout desquels un article en ligne est à relire ; 0 : jamais.
    #[must_use]
    pub fn article_days(self) -> u32 {
        let [_, days, ..] = self.0;
        days
    }

    /// Un article relu à cet instant ou avant est à relire ; `None` : aucun rappel.
    #[must_use]
    pub fn articles_due(self, now: Timestamp) -> Option<Timestamp> {
        days_before(now, self.article_days())
    }

    /// Le même délai, pour une réponse type que le bot cite.
    #[must_use]
    pub fn answer_days(self) -> u32 {
        let [_, _, days, ..] = self.0;
        days
    }

    /// Une réponse vérifiée avant cet instant est à relire ; `None` : aucun rappel.
    #[must_use]
    pub fn answers_due(self, now: Timestamp) -> Option<Timestamp> {
        days_before(now, self.answer_days())
    }

    /// Jours de retard au-delà desquels une traduction est dite en retard depuis longtemps.
    #[must_use]
    pub fn translation_days(self) -> u32 {
        let [.., days, _] = self.0;
        days
    }

    #[must_use]
    pub fn translations_late(self, now: Timestamp) -> Option<Timestamp> {
        days_before(now, self.translation_days())
    }
}

const TARGET_MAX: u32 = limits::SLA_TARGET_MAX_HOURS;

/// Le quotidien : résolution automatique, délai d'annulation d'une réponse, objectifs de réponse par priorité.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Everyday([u32; 10]);

impl Everyday {
    /// Dans l'ordre des valeurs. La borne de l'annulation est `limits::REPLY_CANCEL_WINDOW_MAX_SECS`.
    pub const FIELDS: [Field; 10] = [
        Field::new("auto_resolve_hours", limits::AUTO_RESOLVE_MIN_HOURS, limits::AUTO_DELAY_MAX_HOURS, 168),
        Field::new("reply_cancel_secs", 0, 30, 10),
        Field::new("sla_low_first_hours", 1, TARGET_MAX, 24),
        Field::new("sla_low_resolution_hours", 1, TARGET_MAX, 72),
        Field::new("sla_normal_first_hours", 1, TARGET_MAX, 24),
        Field::new("sla_normal_resolution_hours", 1, TARGET_MAX, 72),
        Field::new("sla_high_first_hours", 1, TARGET_MAX, 24),
        Field::new("sla_high_resolution_hours", 1, TARGET_MAX, 72),
        Field::new("sla_urgent_first_hours", 1, TARGET_MAX, 24),
        Field::new("sla_urgent_resolution_hours", 1, TARGET_MAX, 72),
    ];

    pub fn from_values(values: [u32; 10]) -> Result<Self, SettingError> {
        Self::FIELDS.iter().zip(values).try_for_each(|(field, value)| field.check(value))?;
        let [_, _, targets @ ..] = values;
        let [_, _, fields @ ..] = &Self::FIELDS;
        let (pairs, names) = (targets.as_chunks::<2>().0, fields.as_chunks::<2>().0);
        for ([first, _], [reply, resolution]) in names.iter().zip(pairs) {
            if reply > resolution {
                return Err(SettingError::FirstAfterResolution(first.name));
            }
        }
        Ok(Self(values))
    }

    #[must_use]
    pub fn values(self) -> [u32; 10] {
        self.0
    }
}

/// Ce qui ne revient pas : clôture automatique (heures après la résolution), copie brute des emails (jours après la
/// réception), fichiers envoyés (jours après la clôture). 0 : jamais, la valeur conseillée pour la clôture (choix du
/// propriétaire). Puis les durées qui valent sans rien enregistrer (`Kept`, P2-T40b). Valeurs conseillées : SECURITY §7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lasting([u32; 10]);

impl Lasting {
    pub const FIELDS: [Field; 10] = [
        Field::or_never("auto_close_hours", limits::AUTO_CLOSE_MIN_HOURS, limits::AUTO_DELAY_MAX_HOURS, 0),
        Field::or_never("raw_days", limits::RAW_RETENTION_MIN_DAYS, limits::RETENTION_MAX_DAYS, 90),
        Field::or_never("sent_file_days", limits::SENT_FILE_RETENTION_MIN_DAYS, limits::RETENTION_MAX_DAYS, 365),
        Field::or_never("received_file_days", limits::KEPT_MIN_DAYS, limits::RETENTION_MAX_DAYS, 90),
        Field::new("bot_list_email_months", 1, limits::KEPT_MAX_MONTHS, 24),
        Field::new("bot_list_settled_months", 1, limits::KEPT_MAX_MONTHS, 36),
        Field::new("bot_report_days", limits::KEPT_MIN_DAYS, limits::RETENTION_MAX_DAYS, 366),
        Field::new("article_feedback_days", limits::KEPT_MIN_DAYS, limits::RETENTION_MAX_DAYS, 180),
        Field::or_never("mailbox_archive_months", limits::MAILBOX_ARCHIVE_MIN_MONTHS, limits::KEPT_MAX_MONTHS, 24),
        ANONYMISE,
    ];

    pub fn from_values(values: [u32; 10]) -> Result<Self, SettingError> {
        Self::FIELDS.iter().zip(values).try_for_each(|(field, value)| field.check(value))?;
        Ok(Self(values))
    }

    #[must_use]
    pub fn values(self) -> [u32; 10] {
        self.0
    }

    #[must_use]
    pub fn kept(self) -> Kept {
        let [_, _, _, kept @ ..] = self.0;
        Kept(kept)
    }
}

/// Durées de conservation toujours en vigueur, réglées ou non (P2-T40b) : contenu d'une pièce reçue, email laissé avec une
/// idée du bot et idée traitée, signalement traité du bot, avis sur un article ; et l'âge auquel un email de la boîte est rangé
/// dans son dossier d'archives, sans être supprimé (P2-T16). Puis l'anonymisation des vieilles demandes, éteinte sans réglage (P2-T8b5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept([u32; 7]);

impl Default for Kept {
    fn default() -> Self {
        let [_, _, _, kept @ ..] = Lasting::FIELDS.map(|field| field.proposed);
        Self(kept)
    }
}

impl Kept {
    /// Jours après la réception ; 0 : jamais supprimé.
    #[must_use]
    pub fn received_file_days(self) -> u32 {
        let [days, ..] = self.0;
        days
    }

    #[must_use]
    pub fn list_email(self) -> Duration {
        let [_, months, ..] = self.0;
        full_months(months)
    }

    #[must_use]
    pub fn list_settled(self) -> Duration {
        let [_, _, months, ..] = self.0;
        full_months(months)
    }

    #[must_use]
    pub fn report(self) -> Duration {
        let [.., days, _, _, _] = self.0;
        full_days(days)
    }

    #[must_use]
    pub fn feedback(self) -> Duration {
        let [.., days, _, _] = self.0;
        full_days(days)
    }

    /// Âge d'un email rangé aux archives de la boîte ; `None` : jamais rangé.
    #[must_use]
    pub fn mailbox_archive(self) -> Option<Duration> {
        let [.., months, _] = self.0;
        (months > 0).then(|| full_months(months))
    }

    /// Depuis combien de temps toutes les demandes d'une personne sont finies quand elles deviennent anonymes ; `None` :
    /// jamais, tant que le propriétaire ne l'a pas choisi.
    #[must_use]
    pub fn anonymise(self) -> Option<Duration> {
        let [.., months] = self.0;
        anonymise_after(months)
    }
}

/// Durée de `anonymise_months` ; 0 : jamais.
#[must_use]
pub fn anonymise_after(months: u32) -> Option<Duration> {
    (months > 0).then(|| full_months(months))
}

fn full_days(days: u32) -> Duration {
    Duration::from_hours(u64::from(days) * 24)
}

/// Des mois en jours pleins, arrondis vers le haut, années bissextiles comprises : 24 mois font 731 jours.
fn full_months(months: u32) -> Duration {
    Duration::from_hours((u64::from(months) * 1_461).div_ceil(48) * 24)
}

/// Les réglages en vigueur, tels que les tâches et les écrans les lisent. Par défaut, rien n'est fermé ni supprimé.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServiceSettings {
    pub delays: AutoDelays,
    pub close: AutoClose,
    pub sla: SlaPolicy,
    pub cancel: CancelWindow,
    pub retention: Option<RetentionPolicy>,
    pub kept: Kept,
    pub reminders: Reminders,
    pub pauses: Pauses,
}

impl ServiceSettings {
    #[must_use]
    pub fn everyday(&self) -> Everyday {
        let first = |priority| hours(self.sla.targets(priority).first_response());
        let resolution = |priority| hours(self.sla.targets(priority).resolution());
        Everyday([
            hours(self.delays.resolve_after()),
            u32::try_from(self.cancel.secs()).unwrap_or(u32::MAX),
            first(Priority::Low),
            resolution(Priority::Low),
            first(Priority::Normal),
            resolution(Priority::Normal),
            first(Priority::High),
            resolution(Priority::High),
            first(Priority::Urgent),
            resolution(Priority::Urgent),
        ])
    }

    /// Une durée à l'essai (`RetentionMode::Count`, configuration du serveur) ne supprime rien : elle vaut « jamais ».
    #[must_use]
    pub fn lasting(&self) -> Lasting {
        let deletes = self.retention.filter(|policy| policy.mode() == RetentionMode::Delete);
        let days = |keep: Option<Duration>| keep.map_or(0, |keep| hours(keep) / 24);
        let [received, list_email, list_settled, report, feedback, archive, anonymise] = self.kept.0;
        Lasting([
            match self.close {
                AutoClose::On => hours(self.delays.close_after()),
                AutoClose::Off => 0,
            },
            days(deletes.and_then(RetentionPolicy::raw)),
            days(deletes.and_then(RetentionPolicy::sent_files)),
            received,
            list_email,
            list_settled,
            report,
            feedback,
            archive,
            anonymise,
        ])
    }

    pub fn with_everyday(self, new: Everyday) -> Result<Self, SettingError> {
        let [resolve, cancel, low1, low2, normal1, normal2, high1, high2, urgent1, urgent2] = new.0;
        let targets = |first, resolution| SlaTargets::from_hours(first, resolution).map_err(|_| SettingError::Refused);
        Ok(Self {
            delays: delays(resolve, hours(self.delays.close_after()))?,
            cancel: CancelWindow::parse(u64::from(cancel)).map_err(|_| SettingError::Refused)?,
            sla: SlaPolicy::default()
                .with(Priority::Low, targets(low1, low2)?)
                .with(Priority::Normal, targets(normal1, normal2)?)
                .with(Priority::High, targets(high1, high2)?)
                .with(Priority::Urgent, targets(urgent1, urgent2)?),
            ..self
        })
    }

    /// Enregistrées depuis l'application, les durées de conservation suppriment pour de vrai : l'essai est le nombre
    /// montré avant de confirmer.
    pub fn with_lasting(self, new: Lasting) -> Result<Self, SettingError> {
        let [close, raw, sent, ..] = new.0;
        let [close, raw, sent] = [close, raw, sent].map(|value| (value > 0).then_some(value));
        let resolve = hours(self.delays.resolve_after());
        Ok(Self {
            delays: delays(resolve, close.unwrap_or(hours(self.delays.close_after())))?,
            close: if close.is_some() { AutoClose::On } else { AutoClose::Off },
            retention: (raw.is_some() || sent.is_some())
                .then(|| RetentionPolicy::from_days(RetentionMode::Delete, raw, sent))
                .transpose()
                .map_err(|_| SettingError::Refused)?,
            kept: new.kept(),
            ..self
        })
    }
}

fn delays(resolve: u32, close: u32) -> Result<AutoDelays, SettingError> {
    AutoDelays::from_hours(resolve, close).map_err(|_| SettingError::Refused)
}

fn hours(duration: Duration) -> u32 {
    u32::try_from(duration.as_secs() / 3_600).unwrap_or(u32::MAX)
}
