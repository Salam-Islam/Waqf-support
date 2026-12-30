//! Couleur que l'organisation donne à l'outil (P2-T35b, SPEC F-ADMIN-3) : elle en choisit une, l'outil en tire les autres teintes,
//! en clair et en sombre. Une couleur qui ne se lit pas (WCAG 2.2 AA, 4,5:1) est refusée, avec la plus proche qui se lit.

/// Contraste au moins demandé à un texte.
const READABLE: f64 = 4.5;
/// Pas entre une couleur et le noir ou le blanc, quand il faut la foncer ou l'éclaircir.
const STEPS: u8 = 64;
/// Fonds où un lien peut être posé (`docs/design/jetons.json`) : papier, lettre, côté, alerte, fait, et le survol (`--surface`).
const LIGHT_PAPERS: [Rgb; 6] = [
    Rgb(0xFF, 0xFF, 0xFF),
    Rgb(0xF5, 0xF2, 0xEA),
    Rgb(0xFA, 0xF8, 0xF3),
    Rgb(0xFB, 0xE3, 0xDE),
    Rgb(0xE0, 0xF0, 0xE1),
    Rgb(0xEA, 0xE7, 0xE0),
];
const DARK_PAPERS: [Rgb; 6] = [
    Rgb(0x1C, 0x21, 0x30),
    Rgb(0x16, 0x1A, 0x27),
    Rgb(0x19, 0x1E, 0x2B),
    Rgb(0x4A, 0x25, 0x23),
    Rgb(0x21, 0x3A, 0x28),
    Rgb(0x21, 0x24, 0x30),
];
const WHITE: Rgb = Rgb(0xFF, 0xFF, 0xFF);
const BLACK: Rgb = Rgb(0, 0, 0);
/// Texte posé sur la couleur, en sombre.
const NIGHT: Rgb = Rgb(0x14, 0x1B, 0x34);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(u8, u8, u8);

impl Rgb {
    /// `#rrggbb`, en minuscules.
    #[must_use]
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// Luminance relative (WCAG 2.2).
    fn luminance(self) -> f64 {
        let linear = |channel: u8| {
            let c = f64::from(channel) / 255.0;
            if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(self.0) + 0.7152 * linear(self.1) + 0.0722 * linear(self.2)
    }

    fn reads_on(self, ground: Self) -> bool {
        let (a, b) = (self.luminance(), ground.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05) >= READABLE
    }

    /// `part` soixante-quatrièmes de `other`, le reste de celle-ci.
    fn toward(self, other: Self, part: u8) -> Self {
        let whole = u16::from(STEPS);
        let part = u16::from(part).min(whole);
        let mix = |a: u8, b: u8| {
            let mixed = (u16::from(a) * (whole - part) + u16::from(b) * part) / whole;
            u8::try_from(mixed).unwrap_or(u8::MAX)
        };
        Self(mix(self.0, other.0), mix(self.1, other.1), mix(self.2, other.2))
    }
}

/// Les teintes d'un thème : la couleur, la même plus marquée (survol), son fond pâle, et le texte posé dessus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shades {
    pub action: Rgb,
    pub strong: Rgb,
    pub ground: Rgb,
    pub on: Rgb,
}

impl Shades {
    fn light(action: Rgb) -> Self {
        Self { action, strong: action.toward(BLACK, 20), ground: WHITE.toward(action, 6), on: WHITE }
    }

    fn dark(action: Rgb) -> Self {
        let [paper, ..] = DARK_PAPERS;
        Self { action, strong: action.toward(WHITE, 20), ground: paper.toward(action, 11), on: NIGHT }
    }

    /// La teinte marquée s'écarte toujours plus du fond : la couleur elle-même est le cas le moins lisible.
    fn readable(self, papers: &[Rgb]) -> bool {
        self.on.reads_on(self.action) && papers.iter().chain([&self.ground]).all(|paper| self.action.reads_on(*paper))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AccentError {
    #[error("une couleur s'écrit #rrggbb")]
    Form,
    /// Trop claire pour être lue sur les pages ; la plus proche qui se lit.
    #[error("couleur illisible")]
    Unreadable(Accent),
}

/// Une couleur choisie, qui se lit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accent(Rgb);

impl Accent {
    pub fn parse(text: &str) -> Result<Self, AccentError> {
        let digits = text.trim().strip_prefix('#').ok_or(AccentError::Form)?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(AccentError::Form);
        }
        let [_, red, green, blue] = u32::from_str_radix(digits, 16).map_err(|_| AccentError::Form)?.to_be_bytes();
        let typed = Rgb(red, green, blue);
        let readable = |colour: &Rgb| Shades::light(*colour).readable(&LIGHT_PAPERS);
        if readable(&typed) {
            return Ok(Self(typed));
        }
        // Le noir se lit toujours : la recherche aboutit.
        let closest = (1..=STEPS).map(|part| typed.toward(BLACK, part)).find(readable).unwrap_or(BLACK);
        Err(AccentError::Unreadable(Self(closest)))
    }

    /// `#rrggbb`, en minuscules.
    #[must_use]
    pub fn hex(self) -> String {
        self.0.hex()
    }

    #[must_use]
    pub fn light(self) -> Shades {
        Shades::light(self.0)
    }

    /// Éclaircie juste assez pour se lire sur les fonds sombres.
    #[must_use]
    pub fn dark(self) -> Shades {
        let lighter = (0..=STEPS).map(|part| Shades::dark(self.0.toward(WHITE, part)));
        lighter.into_iter().find(|shades| shades.readable(&DARK_PAPERS)).unwrap_or(Shades::dark(WHITE))
    }
}
