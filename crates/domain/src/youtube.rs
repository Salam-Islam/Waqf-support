//! Adresse d'une vidéo `YouTube` (P4-T1d, P5-T15e, F-BOT-15) : une seule lecture et une seule écriture, pour les articles comme
//! pour le bot. Une vidéo n'est jamais qu'un lien (ADR 0027 §8) : ni lecteur, ni image chargée ailleurs.

use crate::limits;

/// Une vidéo : son identifiant, et la seconde où elle commence. Rien d'autre de l'adresse n'est gardé, ni liste ni suivi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YouTube {
    id: String,
    start: Option<u32>,
}

impl YouTube {
    /// `None` : autre site, ou page qui n'est pas une vidéo. Un début illisible ou hors bornes s'oublie.
    pub fn parse(url: &str) -> Option<Self> {
        let (host, rest) = url.strip_prefix("https://")?.split_once('/')?;
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let parameter = |name: &str| query.split('&').find_map(|pair| pair.split_once('=').filter(|(n, _)| *n == name));
        let id = match (host, path) {
            ("youtu.be", id) => id,
            ("www.youtube.com" | "youtube.com" | "m.youtube.com", "watch") => parameter("v")?.1,
            _ => return None,
        };
        if id.len() != 11 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
            return None;
        }
        let start = parameter("t")
            .or_else(|| parameter("start"))
            .and_then(|(_, time)| seconds(time))
            .filter(|s| (1..=limits::ARTICLE_VIDEO_START_MAX_SECONDS).contains(s));
        Some(Self { id: id.to_owned(), start })
    }

    /// L'unique écriture : ce qui s'affiche et s'enregistre.
    pub fn url(&self) -> String {
        let at = self.start.map_or_else(String::new, |s| format!("&t={s}s"));
        format!("https://www.youtube.com/watch?v={}{at}", self.id)
    }

    /// Où la vidéo commence : `1:30`, ou `1:02:03` à partir d'une heure. `None` : au début.
    pub fn clock(&self) -> Option<String> {
        let start = self.start?;
        let (hours, minutes, seconds) = (start / 3_600, start / 60 % 60, start % 60);
        Some(if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") })
    }
}

/// `90`, `90s`, `1m30s` ou `1h2m3s`.
fn seconds(time: &str) -> Option<u32> {
    let mut total = 0_u32;
    let mut rest = time;
    for (mark, unit) in [('h', 3_600), ('m', 60)] {
        if let Some((number, after)) = rest.split_once(mark) {
            total = total.checked_add(number.parse::<u32>().ok()?.checked_mul(unit)?)?;
            rest = after;
        }
    }
    let last = rest.strip_suffix('s').unwrap_or(rest);
    if last.is_empty() { Some(total) } else { total.checked_add(last.parse().ok()?) }
}
