//! Horaires de l'équipe (P2-T32c, SPEC F-ADMIN-1) : quand elle répond, jour par jour, dit au public (accusé de réception,
//! formulaire du site, page de suivi). Aucun jour au départ : rien ne se montre. Une information seulement : les objectifs
//! de réponse courent toujours en continu (F-SLA-1). Ce module écrit la phrase entière, pour que l'email et les pages
//! disent la même chose.

use std::fmt;

use crate::quiet_hours::ClockTime;
use crate::time_zone::TimeZone;

/// Un jour qui finit avant d'avoir commencé, ou une heure illisible. La plage tient dans le jour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("plage horaire refusée")]
pub struct OpeningError;

/// L'équipe répond de `from` à `until`, plus tard le même jour. S'écrit `HH:MM-HH:MM`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opening {
    from: ClockTime,
    until: ClockTime,
}

impl Opening {
    pub fn new(from: &str, until: &str) -> Result<Self, OpeningError> {
        let time = |text| ClockTime::parse(text).map_err(|_| OpeningError);
        let (from, until) = (time(from)?, time(until)?);
        if from < until { Ok(Self { from, until }) } else { Err(OpeningError) }
    }

    #[must_use]
    pub fn from(self) -> ClockTime {
        self.from
    }

    #[must_use]
    pub fn until(self) -> ClockTime {
        self.until
    }
}

impl fmt::Display for Opening {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.from, self.until)
    }
}

/// Les mots de la phrase dans une langue. `{a}` et `{b}` : deux jours, ou deux heures.
struct Words {
    days: [&'static str; 7],
    every: &'static str,
    one: &'static str,
    two: &'static str,
    range: &'static str,
    times: &'static str,
    between: &'static str,
    /// `{d}` : les jours et leurs heures ; `{z}` : le fuseau.
    sentence: &'static str,
}

const FRENCH: Words = Words {
    days: ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"],
    every: "tous les jours",
    one: "le {a}",
    two: "le {a} et le {b}",
    range: "du {a} au {b}",
    times: ", de {a} à {b}",
    between: " ; ",
    sentence: "Notre équipe répond {d} (fuseau horaire : {z}).",
};

const ARABIC: Words = Words {
    days: ["الاثنين", "الثلاثاء", "الأربعاء", "الخميس", "الجمعة", "السبت", "الأحد"],
    every: "كل يوم",
    one: "يوم {a}",
    two: "يومي {a} و{b}",
    range: "من {a} إلى {b}",
    times: "، من الساعة {a} إلى الساعة {b}",
    between: "؛ ",
    sentence: "يجيب فريقنا {d} (المنطقة الزمنية: {z}).",
};

const ENGLISH: Words = Words {
    days: ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
    every: "every day",
    one: "on {a}s",
    two: "on {a}s and {b}s",
    range: "{a} to {b}",
    times: ", {a} to {b}",
    between: "; ",
    sentence: "Our team replies {d} (time zone: {z}).",
};

/// Une langue sans traduction reçoit l'anglais, comme l'accusé de réception.
fn words(lang: &str) -> &'static Words {
    match lang {
        "fr" => &FRENCH,
        "ar" => &ARABIC,
        _ => &ENGLISH,
    }
}

fn pair(text: &str, a: impl fmt::Display, b: impl fmt::Display) -> String {
    text.replace("{a}", &a.to_string()).replace("{b}", &b.to_string())
}

/// Du lundi au dimanche ; `None` : pas de réponse ce jour-là.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TeamHours([Option<Opening>; 7]);

impl TeamHours {
    #[must_use]
    pub fn new(days: [Option<Opening>; 7]) -> Self {
        Self(days)
    }

    #[must_use]
    pub fn days(&self) -> [Option<Opening>; 7] {
        self.0
    }

    /// Du lundi au dimanche, `HH:MM-HH:MM`, ou vide.
    #[must_use]
    pub fn texts(&self) -> [String; 7] {
        self.0.map(|day| day.map_or_default(|opening| opening.to_string()))
    }

    /// L'inverse de `texts` ; en cas de refus, le rang du jour en cause (lundi : 0).
    pub fn from_texts(texts: &[String; 7]) -> Result<Self, usize> {
        let mut days = [None; 7];
        for (rank, (day, text)) in days.iter_mut().zip(texts).enumerate() {
            if !text.is_empty() {
                let (from, until) = text.split_once('-').ok_or(rank)?;
                *day = Some(Opening::new(from, until).map_err(|_| rank)?);
            }
        }
        Ok(Self(days))
    }

    /// Les jours qui se suivent avec les mêmes heures : le premier, le dernier, leur nombre, ces heures. La semaine tourne :
    /// du dimanche au jeudi est une seule suite.
    fn runs(&self) -> Vec<(usize, usize, usize, Opening)> {
        let at = |rank: usize| self.0.get(rank % 7).copied().flatten();
        let starts = (0..7).filter(|rank| at(*rank) != at(rank + 6));
        // Les mêmes heures chaque jour : aucun jour ne commence une suite.
        let same = at(0).filter(|_| (0..7).all(|rank| at(rank) == at(0)));
        let whole = same.map(|opening| (0, 6, 7, opening));
        starts
            .filter_map(|first| {
                let opening = at(first)?;
                let length = (1..7).take_while(|step| at(first + step) == Some(opening)).count() + 1;
                Some((first, (first + length - 1) % 7, length, opening))
            })
            .chain(whole)
            .collect()
    }

    /// « du lundi au vendredi, de 09:00 à 18:00 ; le samedi, de 10:00 à 12:00 » ; `None` : aucun jour.
    #[must_use]
    pub fn spoken(&self, lang: &str) -> Option<String> {
        let words = words(lang);
        let day = |rank: usize| words.days.get(rank).copied().unwrap_or_default();
        let runs: Vec<_> = self
            .runs()
            .into_iter()
            .map(|(first, last, length, opening)| {
                let days = match length {
                    1 => pair(words.one, day(first), ""),
                    2 => pair(words.two, day(first), day(last)),
                    7 => words.every.to_owned(),
                    _ => pair(words.range, day(first), day(last)),
                };
                days + &pair(words.times, opening.from, opening.until)
            })
            .collect();
        (!runs.is_empty()).then(|| runs.join(words.between))
    }

    /// La phrase montrée au public ; `None` : rien à dire.
    #[must_use]
    pub fn sentence(&self, zone: &TimeZone, lang: &str) -> Option<String> {
        let days = self.spoken(lang)?;
        Some(words(lang).sentence.replace("{d}", &days).replace("{z}", &zone.spoken()))
    }
}
