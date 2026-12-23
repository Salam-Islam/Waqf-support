//! Export CSV des chiffres de l'équipe, `/reports/csv` (P2-T6b1, SPEC F-REPORT-2, F-REPORT-4, F-REPORT-5) : un tableau
//! (`table`), sur 4 ou 13 semaines (`weeks`). Un tableau ne se construit qu'à partir de valeurs déjà masquées
//! (`domain::report_mask`) ; l'écran (P2-T6b2) affichera ces mêmes tableaux. Aucune donnée d'un contact : des nombres, des
//! codes (canal, langue, produit, thème) et, pour qui y a droit, le nom des agents. Lecture au rôle `app_ro`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use axum::extract::State;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditValue};
use domain::authz::{can_see_agent_figures, can_see_reports};
use domain::inbox::neutralize_bidi;
use domain::report::{Channel, Period};
use domain::report_mask::{Share, ShownWeek};
use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use store::audit::{self, AuditStoreError};
use store::report::{self, AgentFigures, ReportError};

use crate::admin_team::day;
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, i18n, no_store};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Table {
    Weeks,
    Channels,
    Languages,
    Products,
    Topics,
    Agents,
}

impl Table {
    const ALL: [(Table, &'static str); 6] = [
        (Table::Weeks, "weeks"),
        (Table::Channels, "channels"),
        (Table::Languages, "languages"),
        (Table::Products, "products"),
        (Table::Topics, "topics"),
        (Table::Agents, "agents"),
    ];
}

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

/// Une case, déjà masquée.
enum Cell {
    Text(String),
    Number(i64),
}

struct Sheet {
    head: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

/// Les cases d'un tableau, dans la langue de l'agent.
struct Cells<'a>(&'a i18n::Tr<'a>);

impl Cells<'_> {
    fn text(&self, key: &str) -> Cell {
        Cell::Text(self.0.msg(key))
    }

    /// `hidden` : ce qui s'écrit à la place d'une valeur masquée.
    fn number(&self, n: Option<u64>, hidden: &str) -> Cell {
        n.and_then(|n| i64::try_from(n).ok()).map_or_else(|| self.text(hidden), Cell::Number)
    }

    fn count(&self, n: Option<u64>) -> Cell {
        self.number(n, "reports-few")
    }

    /// Part d'un total montré à côté : masquée, elle peut aussi l'être à cause d'une voisine.
    fn part(&self, n: Option<u64>) -> Cell {
        self.number(n, "reports-few-or-masked")
    }

    /// En minutes entières : aucun séparateur décimal, qui change d'un pays à l'autre.
    fn minutes(&self, d: Option<Duration>) -> Cell {
        self.number(d.map(|d| d.as_secs() / 60), "reports-no-delay")
    }

    fn share(&self, share: Option<Share>) -> Cell {
        Cell::Text(match share {
            None => self.0.msg("reports-no-share"),
            Some(Share::Exact(n)) => self.0.with("reports-share", n),
            Some(Share::AtLeast(n)) => self.0.with("reports-at-least", n),
            Some(Share::AtMost(n)) => self.0.with("reports-at-most", n),
        })
    }

    fn head(&self, keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| self.0.msg(key)).collect()
    }
}

/// Jour UTC (AAAA-MM-JJ) d'un instant en microsecondes.
fn date(micros: i64) -> String {
    Timestamp::from_unix_micros(micros).map(day).unwrap_or_default()
}

fn weekly(tr: &i18n::Tr<'_>, weeks: &[ShownWeek], period: &Period) -> Sheet {
    let c = Cells(tr);
    let head = c.head(&[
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
        "reports-note",
    ]);
    // La fenêtre de retour de la dernière semaine est encore ouverte (relecture de la PR 305).
    let window = i64::try_from(limits::REPORT_RETURN_WINDOW.as_micros()).unwrap_or_default();
    // Dernier jour compris : la fenêtre se ferme le lendemain à 0 h UTC.
    let moving = tr.with("reports-moving", tr.day(&date(period.end_micros() + window - 1)));
    let row = |w: &ShownWeek| {
        vec![
            Cell::Text(date(w.week.start_micros())),
            c.count(w.received),
            w.trend.map_or_else(|| c.text("reports-no-trend"), Cell::Number),
            c.count(w.open_under_3_days),
            c.count(w.open_3_to_7_days),
            c.count(w.open_over_7_days),
            c.count(w.pending),
            c.count(w.snoozed),
            c.count(w.first_response.count),
            c.minutes(w.first_response.median),
            c.minutes(w.first_response.p90),
            c.share(w.first_response.within_target),
            c.count(w.resolution.count),
            c.minutes(w.resolution.median),
            c.minutes(w.resolution.p90),
            c.share(w.resolution.within_target),
            c.count(w.resolved_by_system),
            c.share(w.reopened),
            Cell::Text(if w.week == period.last() { moving.clone() } else { String::new() }),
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
    let mut head = vec![tr.msg(title)];
    head.extend(weeks.iter().map(|w| date(w.week.start_micros())));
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
    let head = c.head(&[
        "reports-agent",
        "reports-week",
        "reports-agent-resolved",
        "reports-agent-replies",
        "reports-first-median",
        "reports-resolution-median",
    ]);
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
                Cell::Text(date(week.start_micros())),
                c.part(w.resolved),
                c.count(w.replies),
                c.minutes(w.first_response),
                c.minutes(w.resolution),
            ]
        })
    });
    Sheet { head, rows: rows.collect() }
}

/// Un texte entre guillemets. Un tableur lit comme une formule une case qui commence par `=`, `+`, `-`, `@` (ou leur
/// forme pleine chasse, ou après un blanc ou un caractère invisible) : une apostrophe devant en refait du texte.
fn quoted(text: &str) -> String {
    let starts = |c: &char| "=+-@＝＋－＠".contains(*c);
    let formula = text.chars().find(|c| c.is_alphanumeric() || starts(c)).is_some_and(|c| starts(&c));
    let guard = if formula { "'" } else { "" };
    format!("\"{guard}{}\"", text.replace('"', "\"\""))
}

/// UTF-8 avec sa marque (le tableur lit l'arabe et les accents) ; séparateur attendu par un tableur en français, ou virgule.
fn csv(sheet: &Sheet, lang: &str) -> String {
    let separator = if lang == "fr" { ";" } else { "," };
    let field = |cell: &Cell| match cell {
        Cell::Text(text) => quoted(text),
        Cell::Number(n) => n.to_string(),
    };
    let head = sheet.head.iter().map(|text| quoted(text)).collect::<Vec<_>>();
    let rows = sheet.rows.iter().map(|row| row.iter().map(field).collect::<Vec<_>>());
    let lines = std::iter::once(head).chain(rows).map(|line| line.join(separator) + "\r\n");
    std::iter::once("\u{feff}".to_owned()).chain(lines).collect()
}

fn channel_key(channel: Channel) -> &'static str {
    match channel {
        Channel::Email => "reports-channel-email",
        Channel::Widget => "reports-channel-widget",
        Channel::Bot => "reports-channel-bot",
    }
}

/// Ligne d'audit d'un export : qui, quel tableau, combien de semaines, finies à quel instant. Aucun chiffre.
fn exported(asked: &Asked, by: AgentId, period: &Period) -> Result<AuditEntry, AuditError> {
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("table")?, AuditValue::Code(AuditCode::from_static(asked.name)?))?;
    details.insert(AuditCode::from_static("weeks")?, AuditValue::Int(asked.weeks.into()))?;
    details.insert(AuditCode::from_static("end")?, AuditValue::Int(period.end_micros() / 1_000_000))?;
    if let Some(agent) = asked.agent {
        details.insert(AuditCode::from_static("agent")?, AuditValue::Id(agent.as_uuid()))?;
    }
    let action = AuditCode::from_static("reports.exported")?;
    Ok(AuditEntry { actor: AuditActor::Agent(by), action, target: None, ip_hash: None, details })
}

async fn record(pool: &PgPool, entry: &AuditEntry) -> Result<(), AuditStoreError> {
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
    let (Ok(cap), Ok(period)) = (can_see_reports(&principal), Period::ending_before(state.clock.now(), asked.weeks))
    else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let own = (asked.table == Table::Agents).then(|| can_see_agent_figures(&principal, asked.agent)).transpose();
    let Ok(agents) = own else { return StatusCode::FORBIDDEN.into_response() };
    let Some(ro) = &state.reports else { return refused("reports-unavailable") };
    let code = |value: &Option<String>| value.as_deref().map_or_else(|| tr.msg("reports-none"), neutralize_bidi);
    let sheet = async {
        if let Some(cap) = agents {
            return Ok(by_agent(&tr, &report::agents(ro, &cap, &period).await?, &period));
        }
        let weeks = report::shown(ro, &cap, &period, &state.settings.sla).await?;
        let channel = |channel: &Channel| tr.msg(channel_key(*channel));
        let language = |value: &Option<String>| value.as_deref().map_or_else(|| code(value), |v| language_name(&tr, v));
        Ok::<_, ReportError>(match asked.table {
            Table::Channels => breakdown(&tr, "reports-channel", &weeks, |w| &w.by_channel, channel),
            Table::Languages => breakdown(&tr, "reports-language", &weeks, |w| &w.by_language, language),
            Table::Products => breakdown(&tr, "reports-product", &weeks, |w| &w.by_product, code),
            Table::Topics => breakdown(&tr, "reports-topic", &weeks, |w| &w.by_topic, code),
            // `Agents` est déjà rendu plus haut.
            Table::Weeks | Table::Agents => weekly(&tr, &weeks, &period),
        })
    };
    let sheet = match sheet.await {
        Ok(sheet) => sheet,
        Err(ReportError::TooMany) => return refused("reports-too-many"),
        Err(error) => {
            tracing::error!(%error, "chiffres de l'équipe : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // Pas d'export sans sa ligne d'audit.
    let recorded = match exported(&asked, principal.agent(), &period) {
        Ok(entry) => record(&state.pool, &entry).await,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    if let Err(error) = recorded {
        tracing::error!(%error, "chiffres de l'équipe : audit de l'export impossible");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let file = format!("waqf-{}-{}-{}.csv", asked.name, asked.weeks, date(period.start_micros()));
    let headers = [
        (CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
        (CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\"")),
    ];
    no_store((headers, csv(&sheet, tr.lang())).into_response())
}

#[cfg(test)]
mod tests {
    use super::{Cell, Sheet, csv, quoted};

    /// Aucune case ne démarre une formule dans un tableur, même cachée derrière un blanc ou en pleine chasse.
    #[test]
    fn ac_p2_t6b_csv_neutralises_formulas() {
        for text in ["=1+1", "+33", "-1", "@SUM(A1)", "\t=1", "\r\n=1", " =1", "\u{feff}=1", "＝1", "\u{202e}=1"] {
            assert!(quoted(text).starts_with("\"'"), "{text:?}");
        }
        assert_eq!(quoted("dit \"non\";=2"), "\"dit \"\"non\"\";=2\"");
        assert_eq!(quoted("2026-12-07"), "\"2026-12-07\"");
    }

    #[test]
    fn ac_p2_t6b_csv_numbers_bare_and_separator_by_language() {
        let sheet = Sheet { head: vec!["a".into()], rows: vec![vec![Cell::Number(-3), Cell::Text("x".into())]] };
        assert_eq!(csv(&sheet, "fr"), "\u{feff}\"a\"\r\n-3;\"x\"\r\n");
        assert_eq!(csv(&sheet, "ar"), "\u{feff}\"a\"\r\n-3,\"x\"\r\n");
    }
}
