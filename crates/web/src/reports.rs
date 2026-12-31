//! Chiffres de l'équipe, sur 4 ou 13 semaines (`weeks`) : écran `/reports` (P2-T6b2) et export CSV d'un tableau (`table`),
//! `/reports/csv` (P2-T6b1, SPEC F-REPORT-2, F-REPORT-4, F-REPORT-5). Les deux montrent les mêmes tableaux, qui ne se
//! construisent qu'à partir de valeurs déjà masquées (`domain::report_mask`). Aucune donnée d'un contact : des nombres, des
//! valeurs de liste (canal, langue, produit, thème) et, pour qui y a droit, le nom des agents. Lecture au rôle `app_ro`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use askama::Template;
use axum::extract::State;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditValue};
use domain::authz::{can_manage_team, can_reply, can_see_agent_figures, can_see_reports};
use domain::catalogue::CatalogueKind;
use domain::inbox::neutralize_bidi;
use domain::report::{Channel, Period};
use domain::report_improve::{ImproveWeek, Slot};
use domain::report_mask::{Share, ShownWeek};
use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use store::audit::{self, AuditStoreError};
use store::catalogue::CatalogueItem;
use store::report::{self, AgentFigures, ReportError, ResponseUse};

use crate::admin_team::day;
use crate::conversation_page::label_in;
use crate::inbox::Nav;
use crate::rate_limit::Verdict;
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Table {
    Weeks,
    Channels,
    Languages,
    Products,
    Topics,
    Agents,
    Responses,
    Exchanges,
    Automation,
    Load,
}

impl Table {
    const ALL: [(Table, &'static str); 10] = [
        (Table::Weeks, "weeks"),
        (Table::Channels, "channels"),
        (Table::Languages, "languages"),
        (Table::Products, "products"),
        (Table::Topics, "topics"),
        (Table::Agents, "agents"),
        (Table::Responses, "responses"),
        (Table::Exchanges, "exchanges"),
        (Table::Automation, "automation"),
        (Table::Load, "load"),
    ];
}

/// Les lignes à lire chaque semaine, en vue ; les autres sont sous un repli nommé (P1-T27).
const WEEKLY_FIRST: [&str; 9] = [
    "reports-received",
    "reports-trend",
    "reports-open-new",
    "reports-open-days",
    "reports-open-old",
    "reports-first-median",
    "reports-first-target",
    "reports-resolved",
    "reports-reopened",
];

/// Les replis sous « Par semaine » : leur nom, sauf pour un tableau seul, qui a déjà le sien.
const FOLDS: [(Option<&str>, &[Table]); 5] = [
    (Some("reports-fold-breakdowns"), &[Table::Channels, Table::Languages, Table::Products, Table::Topics]),
    (None, &[Table::Agents]),
    (None, &[Table::Responses]),
    (Some("reports-fold-topics"), &[Table::Exchanges, Table::Automation]),
    (None, &[Table::Load]),
];

/// Tableau, nombre de semaines et agent demandés ; `None` si l'adresse est illisible.
struct Asked {
    table: Table,
    name: &'static str,
    weeks: u8,
    agent: Option<AgentId>,
}

impl Asked {
    fn read(uri: &Uri) -> Option<Asked> {
        let [first, _] = limits::REPORT_PERIODS;
        let mut asked = Asked { table: Table::Weeks, name: "weeks", weeks: first, agent: None };
        for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
            match key.as_ref() {
                "table" => (asked.table, asked.name) = Table::ALL.into_iter().find(|(_, name)| *name == value)?,
                "weeks" => asked.weeks = value.parse().ok().filter(|n| limits::REPORT_PERIODS.contains(n))?,
                "agent" => asked.agent = Some(AgentId::parse(&value).ok()?),
                _ => {}
            }
        }
        (asked.agent.is_none() || asked.table == Table::Agents).then_some(asked)
    }
}

/// Une case, déjà masquée. L'écran et l'export écrivent autrement un jour et un délai.
enum Cell {
    Text(String),
    /// Une valeur qui ne se montre pas : la clé de ce qui s'écrit à sa place.
    Hidden(&'static str),
    Number(i64),
    /// Lundi de la semaine, AAAA-MM-JJ.
    Day(String),
    /// En minutes entières : aucun séparateur décimal, qui change d'un pays à l'autre.
    Minutes(u64),
}

/// En-tête d'une colonne.
enum Head {
    Text(String),
    Day(String),
    /// Colonne de délais : l'export dit qu'ils sont en minutes.
    Delay(String),
}

struct Sheet {
    head: Vec<Head>,
    rows: Vec<Vec<Cell>>,
}

/// Les cases d'un tableau, dans la langue de l'agent.
struct Cells<'a>(&'a i18n::Tr<'a>);

/// Le fuseau d'une période, à écrire dans un titre.
fn zone(period: &Period) -> String {
    period.zone().spoken()
}

impl Cells<'_> {
    /// `hidden` : la clé de ce qui s'écrit à la place d'une valeur masquée.
    fn number(&self, n: Option<u64>, hidden: &'static str) -> Cell {
        n.and_then(|n| i64::try_from(n).ok()).map_or(Cell::Hidden(hidden), Cell::Number)
    }

    fn count(&self, n: Option<u64>) -> Cell {
        self.number(n, "reports-few")
    }

    /// Part d'un total montré à côté : masquée, elle peut aussi l'être à cause d'une voisine.
    fn part(&self, n: Option<u64>) -> Cell {
        self.number(n, "reports-few-or-masked")
    }

    fn delay(&self, d: Option<Duration>) -> Cell {
        d.map_or(Cell::Hidden("reports-no-delay"), |d| Cell::Minutes(d.as_secs() / 60))
    }

    fn share(&self, share: Option<Share>) -> Cell {
        let (key, n) = match share {
            None => return Cell::Hidden("reports-no-share"),
            Some(Share::Exact(n)) => ("reports-share", n),
            Some(Share::AtLeast(n)) => ("reports-at-least", n),
            Some(Share::AtMost(n)) => ("reports-at-most", n),
        };
        Cell::Text(self.0.with(key, n))
    }

    /// Les en-têtes ; le premier jour d'une semaine dit son fuseau.
    fn head(&self, keys: &[&str], period: &Period) -> Vec<Head> {
        let delay = |key: &str| key.ends_with("-median") || key.ends_with("-p90");
        let head = |key: &&str| {
            if delay(key) { Head::Delay(self.0.msg(key)) } else { Head::Text(self.0.with(key, zone(period))) }
        };
        keys.iter().map(head).collect()
    }
}

fn broken(error: &ReportError) -> Response {
    tracing::error!(%error, "chiffres de l'équipe : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Jour UTC (AAAA-MM-JJ) d'un instant en microsecondes.
pub(crate) fn date(micros: i64) -> String {
    Timestamp::from_unix_micros(micros).map(day).unwrap_or_default()
}

/// Jusqu'à quand les réouvertures de la dernière semaine bougent encore (relecture de la PR 305).
fn moving(tr: &i18n::Tr<'_>, period: &Period) -> String {
    let window = i64::try_from(limits::REPORT_RETURN_WINDOW.as_micros()).unwrap_or_default();
    // Dernier jour compris, dans le fuseau de la période : la fenêtre dure 168 heures, à une heure près au changement d'heure.
    tr.with("reports-moving", tr.day(&date(period.last().end_micros() + window - 1)))
}

fn weekly(tr: &i18n::Tr<'_>, weeks: &[ShownWeek], period: &Period) -> Sheet {
    let c = Cells(tr);
    let head = c.head(
        &[
            "reports-week",
            "reports-received",
            "reports-trend",
            "reports-open-new",
            "reports-open-days",
            "reports-open-old",
            "reports-pending",
            "reports-snoozed",
            "reports-replied",
            "reports-first-median",
            "reports-first-p90",
            "reports-first-target",
            "reports-resolved",
            "reports-resolution-median",
            "reports-resolution-p90",
            "reports-resolution-target",
            "reports-resolved-system",
            "reports-reopened",
        ],
        period,
    );
    let row = |w: &ShownWeek| {
        vec![
            Cell::Day(date(w.week.start_micros())),
            c.count(w.received),
            w.trend.map_or(Cell::Hidden("reports-no-trend"), Cell::Number),
            c.count(w.open_under_3_days),
            c.count(w.open_3_to_7_days),
            c.count(w.open_over_7_days),
            c.count(w.pending),
            c.count(w.snoozed),
            c.count(w.first_response.count),
            c.delay(w.first_response.median),
            c.delay(w.first_response.p90),
            c.share(w.first_response.within_target),
            c.count(w.resolution.count),
            c.delay(w.resolution.median),
            c.delay(w.resolution.p90),
            c.share(w.resolution.within_target),
            c.count(w.resolved_by_system),
            c.share(w.reopened),
        ]
    };
    Sheet { head, rows: weeks.iter().map(row).collect() }
}

/// Une ligne par valeur montrée au moins une semaine ; une colonne par semaine. « Autres valeurs » finit le tableau, sauf
/// si les valeurs montrées font le total de chaque semaine.
fn breakdown<K: Ord>(
    tr: &i18n::Tr<'_>,
    title: &str,
    weeks: &[ShownWeek],
    of: impl Fn(&ShownWeek) -> &BTreeMap<K, u64>,
    name: impl Fn(&K) -> String,
) -> Sheet {
    let c = Cells(tr);
    let mut head = vec![Head::Text(tr.msg(title))];
    head.extend(weeks.iter().map(|w| Head::Day(date(w.week.start_micros()))));
    let values: BTreeSet<&K> = weeks.iter().flat_map(|w| of(w).keys()).collect();
    let line = |label, value: Option<&K>| {
        let cell = |w| c.part(value.and_then(|value| of(w).get(value)).copied());
        std::iter::once(Cell::Text(label)).chain(weeks.iter().map(cell)).collect()
    };
    let mut rows: Vec<Vec<Cell>> = values.into_iter().map(|value| line(name(value), Some(value))).collect();
    if weeks.iter().any(|w| w.received != Some(of(w).values().sum())) {
        rows.push(line(tr.msg("reports-others"), None));
    }
    Sheet { head, rows }
}

/// Une ligne par agent et par semaine, agents par ordre alphabétique (jamais classés). Deux agents du même nom se
/// distinguent par la fin de leur identifiant, la même d'un export à l'autre.
fn by_agent(tr: &i18n::Tr<'_>, agents: &[AgentFigures], period: &Period) -> Sheet {
    let c = Cells(tr);
    let head = c.head(
        &[
            "reports-agent",
            "reports-week",
            "reports-agent-resolved",
            "reports-agent-replies",
            "reports-first-median",
            "reports-resolution-median",
        ],
        period,
    );
    let same = |agent: &AgentFigures| agents.iter().filter(|other| other.name == agent.name).count() > 1;
    let rows = agents.iter().flat_map(|agent| {
        let (c, mut name) = (&c, neutralize_bidi(&agent.name));
        if same(agent) {
            let id = agent.agent.to_string();
            name = format!("{name} ({})", id.get(id.len().saturating_sub(4)..).unwrap_or(&id));
        }
        period.each().zip(&agent.weeks).map(move |(week, w)| {
            vec![
                Cell::Text(name.clone()),
                Cell::Day(date(week.start_micros())),
                c.part(w.resolved),
                c.count(w.replies),
                c.delay(w.first_response),
                c.delay(w.resolution),
            ]
        })
    });
    Sheet { head, rows: rows.collect() }
}

/// Une ligne par réponse type : ses insertions par semaine, et si elle a servi en 13 semaines (F-REPORT-3.2).
/// `newest_first` : l'ordre des colonnes à l'écran ; l'export suit l'ordre du temps.
fn by_response(tr: &i18n::Tr<'_>, used: &[ResponseUse], period: &Period, newest_first: bool) -> Sheet {
    let c = Cells(tr);
    let mut weeks: Vec<_> = period.each().enumerate().collect();
    if newest_first {
        weeks.reverse();
    }
    let mut head = vec![Head::Text(tr.msg("reports-response"))];
    head.extend(weeks.iter().map(|(_, week)| Head::Day(date(week.start_micros()))));
    head.push(Head::Text(tr.msg("reports-response-recent")));
    let row = |response: &ResponseUse| {
        let mut row = vec![Cell::Text(neutralize_bidi(&response.title))];
        row.extend(weeks.iter().map(|(i, _)| c.count(response.weeks.get(*i).copied().flatten())));
        row.push(Cell::Text(tr.msg(if response.used_recently { "reports-yes" } else { "reports-no" })));
        row
    };
    Sheet { head, rows: used.iter().map(row).collect() }
}

/// Les entrées du catalogue, retirées comprises : elles nomment les produits et les thèmes des tableaux (P2-T28b).
struct Names(Vec<CatalogueItem>);

impl Names {
    /// Un catalogue illisible n'empêche pas de lire les chiffres : les codes restent à la place des noms.
    async fn read(ro: &PgPool) -> Self {
        let items = async { store::catalogue::list(&mut *ro.acquire().await?).await };
        Self(items.await.unwrap_or_else(|error| {
            tracing::error!(%error, "chiffres de l'équipe : catalogue illisible");
            Vec::new()
        }))
    }

    /// Le nom dans la langue de l'agent, suivi du code si une autre entrée porte le même ; le code seul s'il n'est pas au
    /// catalogue.
    fn of(&self, tr: &i18n::Tr<'_>, kind: CatalogueKind, code: Option<&str>) -> String {
        let Some(code) = code else { return tr.msg("reports-none") };
        let label = |item: &CatalogueItem| label_in(&item.labels, tr.lang()).to_owned();
        let of_kind = || self.0.iter().filter(|item| item.kind == kind);
        let Some(name) = of_kind().find(|item| item.code.as_str() == code).map(label) else {
            return neutralize_bidi(code);
        };
        let shared = of_kind().filter(|item| label(item) == name).count() > 1;
        let name = neutralize_bidi(&name);
        if shared { format!("{name} ({code})") } else { name }
    }
}

/// Les tableaux de priorité 2 (F-REPORT-3) : échanges par thème, sujets à automatiser, charge par jour et 4 heures.
/// `newest_first` : l'ordre des semaines à l'écran.
fn improved(
    tr: &i18n::Tr<'_>,
    table: Table,
    (weeks, candidates): &(Vec<ImproveWeek>, Vec<String>),
    names: &Names,
    period: &Period,
    newest_first: bool,
) -> Sheet {
    let c = Cells(tr);
    let theme = |code| names.of(tr, CatalogueKind::Theme, code);
    if table == Table::Automation {
        let rows = candidates.iter().map(|topic| vec![Cell::Text(theme(Some(topic.as_str())))]).collect();
        return Sheet { head: vec![Head::Text(tr.msg("reports-topic"))], rows };
    }
    let mut columns: Vec<_> = period.each().zip(weeks).collect();
    if newest_first {
        columns.reverse();
    }
    let title = if table == Table::Load { "reports-slot" } else { "reports-topic" };
    let mut head = vec![Head::Text(tr.with(title, zone(period)))];
    head.extend(columns.iter().map(|(week, _)| Head::Day(date(week.start_micros()))));
    let row = |label: String, cell: &dyn Fn(&ImproveWeek) -> Cell| {
        std::iter::once(Cell::Text(label)).chain(columns.iter().map(|(_, week)| cell(week))).collect()
    };
    let rows = if table == Table::Load {
        let slots = (0..7_u8).flat_map(|day| (0..6_u8).map(move |band| Slot { day, band }));
        let label = |slot: Slot| {
            let from = slot.band * 4;
            format!("{} {from:02}-{:02} h", tr.msg(&format!("reports-day-{}", slot.day)), from + 4)
        };
        slots.map(|slot| row(label(slot), &|week| c.part(week.load.get(&slot).copied()))).collect()
    } else {
        let topics: BTreeSet<_> = weeks.iter().flat_map(|week| week.medians.keys()).collect();
        let median = |topic, week: &ImproveWeek| c.count(week.medians.get(topic).copied().flatten());
        topics.into_iter().map(|topic| row(theme(topic.as_deref()), &|week| median(topic, week))).collect()
    };
    Sheet { head, rows }
}

/// Le tableau demandé, sauf ceux des agents et des réponses types : ils se lisent autrement.
fn by_week(tr: &i18n::Tr<'_>, table: Table, weeks: &[ShownWeek], names: &Names, period: &Period) -> Sheet {
    let product = |code: &Option<String>| names.of(tr, CatalogueKind::Product, code.as_deref());
    let theme = |code: &Option<String>| names.of(tr, CatalogueKind::Theme, code.as_deref());
    let channel = |channel: &Channel| tr.msg(channel_key(*channel));
    let language =
        |value: &Option<String>| value.as_deref().map_or_else(|| tr.msg("reports-none"), |v| language_name(tr, v));
    match table {
        Table::Channels => breakdown(tr, "reports-channel", weeks, |w| &w.by_channel, channel),
        Table::Languages => breakdown(tr, "reports-language", weeks, |w| &w.by_language, language),
        Table::Products => breakdown(tr, "reports-product", weeks, |w| &w.by_product, product),
        Table::Topics => breakdown(tr, "reports-topic", weeks, |w| &w.by_topic, theme),
        _ => weekly(tr, weeks, period),
    }
}

/// Un texte entre guillemets. Un tableur lit comme une formule une case qui commence par `=`, `+`, `-`, `@` (ou leur
/// forme pleine chasse, ou après un blanc ou un caractère invisible) : une apostrophe devant en refait du texte. De même après
/// un séparateur dans le texte : un tableur réglé sur l'autre couperait la case là.
pub(crate) fn quoted(text: &str) -> String {
    let starts = |c: &char| "=+-@＝＋－＠".contains(*c);
    let formula = |piece: &str| piece.chars().find(|c| c.is_alphanumeric() || starts(c)).is_some_and(|c| starts(&c));
    let guarded = |(at, piece): (usize, &str)| {
        let guard = if formula(if at == 0 { text } else { piece }) { "'" } else { "" };
        format!("{guard}{piece}")
    };
    let safe: String = text.split_inclusive([';', ',', '\t', '\r', '\n']).enumerate().map(guarded).collect();
    format!("\"{}\"", safe.replace('"', "\"\""))
}

fn csv(sheet: &Sheet, tr: &i18n::Tr<'_>) -> String {
    let field = |cell: &Cell| match cell {
        Cell::Text(text) | Cell::Day(text) => quoted(text),
        Cell::Hidden(key) => quoted(&tr.msg(key)),
        Cell::Number(n) => n.to_string(),
        Cell::Minutes(n) => n.to_string(),
    };
    let title = |head: &Head| match head {
        Head::Text(text) | Head::Day(text) => quoted(text),
        Head::Delay(text) => quoted(&format!("{text} ({})", tr.msg("reports-in-minutes"))),
    };
    let head = sheet.head.iter().map(title).collect::<Vec<_>>();
    let rows = sheet.rows.iter().map(|row| row.iter().map(field).collect::<Vec<_>>());
    csv_file(std::iter::once(head).chain(rows), tr)
}

/// UTF-8 avec sa marque (le tableur lit l'arabe et les accents) ; séparateur attendu par un tableur en français, ou virgule. Les
/// cases sont déjà écrites ([`quoted`]).
pub(crate) fn csv_file(lines: impl Iterator<Item = Vec<String>>, tr: &i18n::Tr<'_>) -> String {
    let separator = if tr.lang() == "fr" { ";" } else { "," };
    let lines = lines.map(|line| line.join(separator) + "\r\n");
    std::iter::once("\u{feff}".to_owned()).chain(lines).collect()
}

fn channel_key(channel: Channel) -> &'static str {
    match channel {
        Channel::Email => "reports-channel-email",
        Channel::Widget => "reports-channel-widget",
        Channel::Bot => "reports-channel-bot",
    }
}

/// Ligne d'audit d'un export (`action`) : qui, quel tableau, combien de semaines, finies à quel instant. Aucun chiffre.
pub(crate) fn exported(
    action: &'static str,
    (table, weeks): (&'static str, u8),
    agent: Option<AgentId>,
    by: AgentId,
    period: &Period,
) -> Result<AuditEntry, AuditError> {
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("table")?, AuditValue::Code(AuditCode::from_static(table)?))?;
    details.insert(AuditCode::from_static("weeks")?, AuditValue::Int(weeks.into()))?;
    details.insert(AuditCode::from_static("end")?, AuditValue::Int(period.end_micros() / 1_000_000))?;
    if let Some(agent) = agent {
        details.insert(AuditCode::from_static("agent")?, AuditValue::Id(agent.as_uuid()))?;
    }
    let action = AuditCode::from_static(action)?;
    Ok(AuditEntry { actor: AuditActor::Agent(by), action, target: None, ip_hash: None, details })
}

pub(crate) async fn record(pool: &PgPool, entry: &AuditEntry) -> Result<(), AuditStoreError> {
    let mut tx = pool.begin().await?;
    audit::append(&mut tx, entry).await?;
    Ok(tx.commit().await?)
}

pub(crate) async fn export(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Some(asked) = Asked::read(&uri) else { return StatusCode::BAD_REQUEST.into_response() };
    let tr = state.i18n.negotiate(&headers);
    let refused = |key: &str| no_store((StatusCode::SERVICE_UNAVAILABLE, tr.msg(key)).into_response());
    let Ok(cap) = can_see_reports(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let own = (asked.table == Table::Agents).then(|| can_see_agent_figures(&principal, asked.agent)).transpose();
    let Ok(agents) = own else { return StatusCode::FORBIDDEN.into_response() };
    // Les titres de la bibliothèque : pour qui peut la lire (répondre), jamais un observateur.
    if asked.table == Table::Responses && can_reply(&principal).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(ro) = &state.reports else { return refused("reports-unavailable") };
    // Avant toute lecture des chiffres : au-delà de la limite, ni travail ni ligne d'audit.
    if state.exports.hit(principal.agent(), state.clock.now()) == Verdict::Limited {
        return no_store((StatusCode::TOO_MANY_REQUESTS, tr.msg("reports-export-limited")).into_response());
    }
    let period = match report::period(&state.pool, state.clock.now(), asked.weeks).await {
        Ok(period) => period,
        Err(error) => return broken(&error),
    };
    let sheet = async {
        if let Some(cap) = agents {
            return Ok(by_agent(&tr, &report::agents(ro, &cap, &period).await?, &period));
        }
        if asked.table == Table::Responses {
            return Ok(by_response(&tr, &report::responses(ro, &cap, &period).await?, &period, false));
        }
        if matches!(asked.table, Table::Exchanges | Table::Automation | Table::Load) {
            let found = report::improve(ro, &cap, &period).await?;
            return Ok(improved(&tr, asked.table, &found, &Names::read(ro).await, &period, false));
        }
        let weeks = report::shown(ro, &cap, &period, &state.service.get().sla).await?;
        let mut sheet = by_week(&tr, asked.table, &weeks, &Names::read(ro).await, &period);
        if asked.table == Table::Weeks {
            sheet.head.push(Head::Text(tr.msg("reports-note")));
            let last = sheet.rows.len().saturating_sub(1);
            for (at, row) in sheet.rows.iter_mut().enumerate() {
                row.push(Cell::Text(if at == last { moving(&tr, &period) } else { String::new() }));
            }
        }
        Ok::<_, ReportError>(sheet)
    };
    let sheet = match sheet.await {
        Ok(sheet) => sheet,
        Err(ReportError::TooMany) => return refused("reports-too-many"),
        Err(error) => return broken(&error),
    };
    let entry = exported("reports.exported", (asked.name, asked.weeks), asked.agent, principal.agent(), &period);
    let file = format!("waqf-{}-{}-{}.csv", asked.name, asked.weeks, date(period.first().start_micros()));
    audited_file(&state.pool, entry, &file, csv(&sheet, &tr)).await
}

/// Le fichier, une fois sa ligne d'audit écrite : pas d'export sans elle.
pub(crate) async fn audited_file(
    pool: &PgPool,
    entry: Result<AuditEntry, AuditError>,
    file: &str,
    csv: String,
) -> Response {
    let recorded = match entry {
        Ok(entry) => record(pool, &entry).await,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    if let Err(error) = recorded {
        tracing::error!(%error, "export de chiffres : audit impossible");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let headers = [
        (CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
        (CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\"")),
    ];
    no_store((headers, csv).into_response())
}

/// Une ligne à l'écran : l'agent et son nombre de semaines (sur sa première ligne), l'intitulé, puis les cases.
struct Line {
    agent: Option<(String, usize)>,
    label: String,
    cells: Vec<Shown>,
}

/// Une case écrite pour l'écran ; `short` : la valeur ne se montre pas, et `text` se dit en entier au lecteur d'écran.
struct Shown {
    text: String,
    short: Option<String>,
}

struct View {
    name: &'static str,
    title: String,
    head: Vec<String>,
    lines: Vec<Line>,
}

/// Des tableaux en vue (`fold` vide) ou sous un repli qui porte ce nom.
struct Group {
    fold: Option<String>,
    views: Vec<View>,
}

/// La forme courte d'une valeur masquée. « masqué » ne dit pas « moins de 5 » : la case peut l'être à cause d'une voisine.
fn short(key: &str) -> &'static str {
    match key {
        "reports-few" => "reports-short-few",
        "reports-few-or-masked" => "reports-short-masked",
        _ => "reports-short-none",
    }
}

/// « 2 j 3 h », « 5 h 10 min » ou « 12 min ».
fn delay(tr: &i18n::Tr<'_>, minutes: u64) -> String {
    let (days, hours, rest) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    let units = match (days, hours) {
        (0, 0) => [("reports-min", rest), ("", 0)],
        (0, _) => [("reports-hours", hours), ("reports-min", rest)],
        _ => [("reports-days", days), ("reports-hours", hours)],
    };
    let [(first, n), (second, m)] = units;
    let first = tr.with(first, n);
    if m == 0 { first } else { format!("{first}{}{}", tr.msg("reports-and"), tr.with(second, m)) }
}

fn shown(tr: &i18n::Tr<'_>, cell: &Cell) -> Shown {
    let text = match cell {
        Cell::Text(text) => text.clone(),
        Cell::Hidden(key) => tr.msg(key),
        // Isolé : le signe reste devant le nombre dans une page en arabe.
        Cell::Number(n) => format!("\u{2066}{n}\u{2069}"),
        Cell::Day(day) => tr.day(day),
        Cell::Minutes(n) => delay(tr, *n),
    };
    let short = if let Cell::Hidden(key) = cell { Some(tr.msg(short(key))) } else { None };
    Shown { text, short }
}

fn title(tr: &i18n::Tr<'_>, head: &Head) -> String {
    match head {
        Head::Text(text) | Head::Delay(text) => text.clone(),
        Head::Day(day) => tr.day(day),
    }
}

/// Les semaines passent en colonnes, comme dans les répartitions : dix-huit colonnes ne tiennent pas à l'écran.
fn turned(tr: &i18n::Tr<'_>, sheet: &Sheet) -> (Vec<String>, Vec<Line>) {
    let mut columns: Vec<_> = sheet.rows.iter().map(|row| row.iter()).collect();
    let mut next = || columns.iter_mut().filter_map(Iterator::next).map(|cell| shown(tr, cell)).collect::<Vec<_>>();
    let mut head = vec![tr.msg("reports-indicator")];
    head.extend(next().into_iter().map(|week| week.text));
    let line = |label: &Head| Line { agent: None, label: title(tr, label), cells: next() };
    (head, sheet.head.iter().skip(1).map(line).collect())
}

/// « Par semaine » en deux : les lignes de [`WEEKLY_FIRST`] en vue, les autres sous un repli.
fn weekly_groups(tr: &i18n::Tr<'_>, all: View) -> [Group; 2] {
    let first = WEEKLY_FIRST.map(|key| tr.msg(key));
    let (seen, rest) = all.lines.into_iter().partition(|line| first.contains(&line.label));
    let title = tr.msg("reports-fold-weeks");
    let detail = View { name: "weeks-detail", title: title.clone(), head: all.head.clone(), lines: rest };
    [Group { fold: None, views: vec![View { lines: seen, ..all }] }, Group { fold: Some(title), views: vec![detail] }]
}

/// Une ligne par rangée. `weeks` : nombre de semaines par agent, quand la première case est son nom.
fn straight(tr: &i18n::Tr<'_>, sheet: &Sheet, weeks: Option<usize>) -> (Vec<String>, Vec<Line>) {
    let line = |(at, row): (usize, &Vec<Cell>)| {
        let mut cells = row.iter().map(|cell| shown(tr, cell));
        let agent = weeks.and_then(|n| Some((cells.next()?.text, n))).filter(|(_, n)| at % n == 0);
        Line { agent, label: cells.next().map(|cell| cell.text).unwrap_or_default(), cells: cells.collect() }
    };
    (sheet.head.iter().map(|head| title(tr, head)).collect(), sheet.rows.iter().enumerate().map(line).collect())
}

#[derive(Template)]
#[template(path = "reports.html")]
struct ReportsPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    weeks: u8,
    moving: String,
    /// Fuseau des semaines et de la charge.
    zone: String,
    groups: Vec<Group>,
    /// Pourquoi il n'y a pas de tableaux (clé de traduction).
    refused: Option<&'static str>,
}

/// Écran « Chiffres » : tous les tableaux auxquels l'agent a droit, sur la période demandée.
pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Some(asked) = Asked::read(&uri) else { return StatusCode::BAD_REQUEST.into_response() };
    let Ok(cap) = can_see_reports(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let period = match report::period(&state.pool, state.clock.now(), asked.weeks).await {
        Ok(period) => period,
        Err(error) => return broken(&error),
    };
    let own = can_see_agent_figures(&principal, None).ok();
    let read = async {
        let Some(ro) = &state.reports else { return Ok(None) };
        let agents = match &own {
            Some(cap) => Some(report::agents(ro, cap, &period).await?),
            None => None,
        };
        let used = match can_reply(&principal) {
            Ok(_) => Some(report::responses(ro, &cap, &period).await?),
            Err(_) => None,
        };
        let better = report::improve(ro, &cap, &period).await?;
        let weeks = report::shown(ro, &cap, &period, &state.service.get().sla).await?;
        Ok(Some((weeks, agents, used, Some((better, Names::read(ro).await)))))
    };
    let (found, refused) = match read.await {
        Ok(Some(found)) => (found, None),
        Ok(None) => ((Vec::new(), None, None, None), Some("reports-unavailable")),
        Err(ReportError::TooMany) => ((Vec::new(), None, None, None), Some("reports-too-many")),
        Err(error) => return broken(&error),
    };
    let (mut weeks, agents, used, better) = found;
    // La dernière semaine d'abord : c'est elle qu'on vient lire, et sur un téléphone les autres défilent.
    weeks.reverse();
    let agents_title = if can_manage_team(&principal).is_ok() { "reports-by-agent" } else { "reports-mine" };
    let view = |tr: &i18n::Tr<'_>, table: Table, name| {
        let (title, (head, lines)) = match table {
            Table::Weeks => {
                (tr.msg("reports-by-week"), turned(tr, &by_week(tr, table, &weeks, &better.as_ref()?.1, &period)))
            }
            Table::Agents => {
                let mut sheet = by_agent(tr, agents.as_ref()?, &period);
                let weeks = usize::from(asked.weeks);
                sheet.rows.chunks_mut(weeks).for_each(<[_]>::reverse);
                (tr.msg(agents_title), straight(tr, &sheet, Some(weeks)))
            }
            Table::Responses => {
                let sheet = by_response(tr, used.as_ref()?, &period, true);
                (tr.msg("reports-by-response"), straight(tr, &sheet, None))
            }
            Table::Exchanges | Table::Automation | Table::Load => {
                let (better, names) = better.as_ref()?;
                let sheet = improved(tr, table, better, names, &period, true);
                (tr.msg(&format!("reports-by-{name}")), straight(tr, &sheet, None))
            }
            _ => {
                let (head, lines) = straight(tr, &by_week(tr, table, &weeks, &better.as_ref()?.1, &period), None);
                (head.first().cloned().unwrap_or_default(), (head, lines))
            }
        };
        Some(View { name, title, head, lines })
    };
    let mut page = with_nav(&state, &headers, &principal, "/reports", |tr, csrf_token, nav| {
        let mut groups = Vec::new();
        if refused.is_none() {
            groups.extend(view(&tr, Table::Weeks, "weeks").map(|all| weekly_groups(&tr, all)).into_iter().flatten());
            for (label, tables) in FOLDS {
                let listed = Table::ALL.into_iter().filter(|(table, _)| tables.contains(table));
                let views: Vec<_> = listed.filter_map(|(table, name)| view(&tr, table, name)).collect();
                let Some(only) = views.first() else { continue };
                let fold = Some(label.map_or_else(|| only.title.clone(), |key| tr.msg(key)));
                groups.push(Group { fold, views });
            }
        }
        render(&ReportsPage {
            moving: moving(&tr, &period),
            zone: zone(&period),
            nav,
            csrf_token,
            weeks: asked.weeks,
            groups,
            refused,
            tr,
        })
    })
    .await;
    if refused.is_some() && page.status() == StatusCode::OK {
        *page.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    }
    page
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue, header::ACCEPT_LANGUAGE};

    use super::{Cell, Head, Sheet, csv, delay, quoted};
    use crate::i18n::I18n;

    fn wanted(lang: &'static str) -> HeaderMap {
        HeaderMap::from_iter([(ACCEPT_LANGUAGE, HeaderValue::from_static(lang))])
    }

    /// Aucune case ne démarre une formule dans un tableur, même cachée derrière un blanc ou en pleine chasse.
    #[test]
    fn ac_p2_t6b_csv_neutralises_formulas() {
        for text in ["=1+1", "+33", "-1", "@SUM(A1)", "\t=1", "\r\n=1", " =1", "\u{feff}=1", "＝1", "\u{202e}=1"] {
            assert!(quoted(text).starts_with("\"'"), "{text:?}");
        }
        assert_eq!(quoted("dit \"non\";=2"), "\"dit \"\"non\"\";'=2\"");
        assert_eq!(quoted("idée,\n =1;x, y"), "\"idée,\n' =1;x, y\"");
        assert_eq!(quoted("2026-12-07"), "\"2026-12-07\"");
    }

    #[test]
    fn ac_p2_t6b_csv_numbers_bare_and_separator_by_language() {
        let sheet =
            Sheet { head: vec![Head::Text("a".into())], rows: vec![vec![Cell::Number(-3), Cell::Text("x".into())]] };
        let i18n = I18n::load().unwrap();
        assert_eq!(csv(&sheet, &i18n.negotiate(&wanted("fr"))), "\u{feff}\"a\"\r\n-3;\"x\"\r\n");
        assert_eq!(csv(&sheet, &i18n.negotiate(&wanted("ar"))), "\u{feff}\"a\"\r\n-3,\"x\"\r\n");
    }

    /// Un délai se lit en jours et heures, sans unité vide.
    #[test]
    fn ac_p2_t6b_delay_in_days_and_hours() {
        let i18n = I18n::load().unwrap();
        for (minutes, fr, ar) in [
            (0, "0 min", "0 دقيقة"),
            (59, "59 min", "59 دقيقة"),
            (300, "5 h", "5 ساعات"),
            (310, "5 h 10 min", "5 ساعات و10 دقائق"),
            (2880, "2 j", "يومان"),
            (3065, "2 j 3 h", "يومان و3 ساعات"),
        ] {
            let read = |lang| delay(&i18n.negotiate(&wanted(lang)), minutes).replace('\u{a0}', " ");
            assert_eq!((read("fr").as_str(), read("ar").as_str()), (fr, ar));
        }
    }
}
