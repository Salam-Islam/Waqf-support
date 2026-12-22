//! Majorant des éléments que l'analyse HTML5 tient ouverts les uns dans les autres (audit du 22 déc. 2026, E2), sans
//! construire d'arbre. Il suit la norme là où une fermeture est certaine : un `</div>` ferme tout jusqu'au dernier
//! `<div>`, un `<p>` ferme le `<p>` précédent, sans jamais sortir du tableau ou de la cellule où l'on est. Dès qu'un
//! effet est incertain, tout ce qui était ouvert reste compté jusqu'à la fin et ne sert plus de repère. Les parties de
//! tableau que l'analyse ajoute d'elle-même sont comptées d'avance. Vérifié contre l'analyseur réel par
//! `prop_p1_t6_depth_never_underestimated`, seule preuve : ce module suit la norme, il ne la démontre pas.

/// `<tbody>`, `<tr>` et une cellule peuvent être ouverts dans un tableau sans être dans [`Nest::open`].
const TABLE_PARTS: usize = 3;
/// De balises identiques, la norme n'en rouvre que les trois dernières.
pub const IDENTICAL_KEPT: usize = 3;

/// Ce qu'une balise ferme, à son ouverture ou à sa fermeture.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Ne ferme rien à son ouverture ; sa fermeture s'arrête au premier bloc : elle ne compte que juste au-dessus.
    Inline,
    /// `rt`, `rp` et `rb` se ferment l'un l'autre dans un `<ruby>` ; sinon comme `Inline`.
    Ruby,
    Paragraph,
    /// `address` et `div` : `<li>` cherche le `<li>` précédent à travers eux.
    Division,
    Block,
    List,
    Item,
    Definition,
    Heading,
    Button,
    Form,
    Table,
    /// `tr`, `tbody`… et `colgroup`.
    Row,
    /// `td`, `th` et `caption`.
    Cell,
    /// Effet incertain.
    Unsure,
}

fn kind(name: &str) -> Kind {
    match name.to_ascii_lowercase().as_str() {
        "p" => Kind::Paragraph,
        "address" | "div" => Kind::Division,
        "article" | "aside" | "blockquote" | "center" | "details" | "dir" | "dl" | "fieldset" | "figcaption"
        | "figure" | "footer" | "header" | "hgroup" | "listing" | "main" | "menu" | "nav" | "pre" | "section"
        | "summary" => Kind::Block,
        "ul" | "ol" => Kind::List,
        "li" => Kind::Item,
        "dd" | "dt" => Kind::Definition,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Kind::Heading,
        "button" => Kind::Button,
        "form" => Kind::Form,
        "table" => Kind::Table,
        "tr" | "tbody" | "thead" | "tfoot" | "colgroup" => Kind::Row,
        "td" | "th" | "caption" => Kind::Cell,
        "rt" | "rp" | "rb" => Kind::Ruby,
        "rtc" | "dialog" | "search" | "isindex" => Kind::Unsure,
        _ => Kind::Inline,
    }
}

fn in_cell(kind: Kind) -> bool {
    matches!(kind, Kind::Table | Kind::Cell)
}

/// Jamais retiré du milieu des éléments ouverts, sauf un formulaire.
fn is_block(kind: Kind) -> bool {
    !matches!(kind, Kind::Inline | Kind::Ruby)
}

enum Found {
    At(usize),
    Nothing,
    Unknown,
}

struct Open<'a> {
    kind: Kind,
    name: &'a str,
    /// Éléments ouverts en lui sans être dans `Nest::open` : parties de tableau, copies de mise en forme oubliées.
    extra: usize,
}

/// L'analyse n'ouvre pas de formulaire tant que `</form>` n'a pas fermé le précédent.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Form {
    #[default]
    Closed,
    /// Son rang, tant que rien d'autre ne l'a fermé.
    Open(Option<usize>),
    Unknown,
}

#[derive(Default)]
pub struct Nest<'a> {
    open: Vec<Open<'a>>,
    /// À partir de ce rang, chaque bloc de `open` est vraiment ouvert, dans cet ordre. Avant lui, il l'est peut-être.
    sure: usize,
    /// De même pour les éléments qui ne sont pas des blocs : une fermeture croisée a pu les retirer.
    sure_inline: usize,
    /// Somme des `extra`, et de ce que rien ne fermera.
    extra: usize,
    /// Mise en forme que l'analyse peut rouvrir : la balise, et le plus petit nombre d'éléments ouverts à un moment où
    /// elle a pu l'être. Une copie est donc toujours dans les éléments de rang inférieur. Rangs croissants.
    live: Vec<(&'a str, usize)>,
    /// Rang de chaque cellule ouverte, et longueur de `live` à son ouverture : la fermer oublie la suite de `live`.
    cells: Vec<(usize, usize)>,
    form: Form,
}

impl<'a> Nest<'a> {
    /// Un de plus : un `</p>` seul ouvre un `<p>` et le referme.
    pub fn depth(&self) -> usize {
        self.open.len().saturating_add(1).saturating_add(self.extra).saturating_add(self.live.len())
    }

    /// Ce qui est ouvert n'est plus un repère.
    pub fn doubt(&mut self) {
        self.sure = self.open.len();
        self.sure_inline = self.sure;
    }

    /// Du texte, ou une balise qui se lit comme lui : l'analyse rouvre ici la mise en forme fermée d'office.
    pub fn text(&mut self) {
        self.reopened_at(self.open.len());
    }

    fn reopened_at(&mut self, rank: usize) {
        let first = self.live.partition_point(|(_, lowest)| *lowest <= rank);
        for (_, lowest) in self.live.iter_mut().skip(first) {
            *lowest = rank;
        }
    }

    /// Une balise de mise en forme, avant son ouverture. `capped` : la limite des balises identiques s'applique ici.
    pub fn formatting(&mut self, tag: &'a str, capped: bool) {
        self.text();
        let cell = self.cells.last().map_or(0, |(_, live)| *live);
        let mut same = self.live.iter().enumerate().skip(cell).filter(|(_, (other, _))| *other == tag);
        let oldest = same.next().map(|(at, _)| at).filter(|_| capped && same.count() + 1 >= IDENTICAL_KEPT);
        if let Some(at) = oldest {
            // Oubliée par la norme, elle peut rester ouverte jusqu'à la fermeture du bloc où elle est.
            let (_, lowest) = self.live.remove(at);
            self.keep(lowest, 1);
        }
        self.live.push((tag, self.open.len()));
    }

    /// La dernière balise de mise en forme est fermée avec certitude.
    pub fn formatting_closed(&mut self, tag: &str) {
        self.live.pop_if(|(last, _)| *last == tag);
    }

    /// Compte `extra` éléments ouverts quelque part au-dessus des `rank` premiers, jusqu'à la fermeture d'un bloc.
    fn keep(&mut self, rank: usize, extra: usize) {
        self.extra = self.extra.saturating_add(extra);
        let within = self.open.iter_mut().take(rank).rfind(|o| is_block(o.kind));
        if let Some(open) = within {
            open.extra = open.extra.saturating_add(extra);
        }
    }

    fn truncate(&mut self, at: usize) {
        for closed in self.open.drain(at.min(self.open.len())..) {
            self.extra = self.extra.saturating_sub(closed.extra);
        }
        self.sure_inline = self.sure_inline.min(at);
        if matches!(self.form, Form::Open(Some(form)) if form >= at) {
            self.form = Form::Open(None);
        }
        while let Some((_, live)) = self.cells.pop_if(|(cell, _)| *cell >= at) {
            self.live.truncate(live);
        }
    }

    /// Le dernier élément voulu, sans dépasser le premier qui arrête la recherche.
    fn find(&self, wanted: impl Fn(Kind, &str) -> bool, stops: impl Fn(Kind) -> bool) -> Found {
        for (at, open) in self.open.iter().enumerate().skip(self.sure).rev() {
            if wanted(open.kind, open.name) {
                return Found::At(at);
            }
            if stops(open.kind) {
                return Found::Nothing;
            }
        }
        if self.sure == 0 { Found::Nothing } else { Found::Unknown }
    }

    /// Ferme l'élément voulu et tout ce qu'il contient.
    fn close(&mut self, wanted: impl Fn(Kind, &str) -> bool, stops: impl Fn(Kind) -> bool) {
        match self.find(wanted, stops) {
            Found::At(at) => self.truncate(at),
            Found::Nothing => {}
            Found::Unknown => self.doubt(),
        }
    }

    pub fn close_paragraph(&mut self) {
        self.close(|k, _| k == Kind::Paragraph, |k| in_cell(k) || k == Kind::Button);
    }

    /// Le dernier élément ouvert, si l'analyse n'a pas pu en ouvrir d'autres en lui.
    fn current(&self) -> Option<Kind> {
        let last = self.open.last().filter(|last| self.live.is_empty() && last.extra == 0);
        last.filter(|_| self.sure < self.open.len()).map(|last| last.kind)
    }

    pub fn start(&mut self, name: &'a str) {
        let kind = kind(name);
        match kind {
            Kind::Inline => {
                if ["a", "nobr"].iter().any(|closes| closes.eq_ignore_ascii_case(name)) {
                    self.sure_inline = self.open.len();
                }
            }
            Kind::Ruby => match self.find(|_, open| open.eq_ignore_ascii_case("ruby"), in_cell) {
                Found::Nothing => {}
                Found::At(ruby) if ruby >= self.sure_inline => {
                    while self.current() == Some(Kind::Ruby) {
                        self.truncate(self.open.len() - 1);
                    }
                    if self.current() != Some(Kind::Inline) {
                        self.doubt();
                    }
                }
                Found::At(_) | Found::Unknown => self.doubt(),
            },
            Kind::Item | Kind::Definition => {
                self.close(
                    |k, _| k == kind,
                    |k| !matches!(k, Kind::Inline | Kind::Ruby | Kind::Paragraph | Kind::Division),
                );
                self.close_paragraph();
            }
            Kind::Paragraph | Kind::Division | Kind::Block | Kind::List => self.close_paragraph(),
            Kind::Heading => {
                self.close_paragraph();
                if self.current() == Some(Kind::Heading) {
                    self.truncate(self.open.len() - 1);
                } else if self.open.iter().rfind(|o| is_block(o.kind)).is_some_and(|o| o.kind == Kind::Heading) {
                    // Fermé s'il ne contient plus rien d'ouvert, ce qu'on ne sait pas.
                    self.doubt();
                }
            }
            Kind::Button => self.close(|k, _| k == Kind::Button, in_cell),
            Kind::Form if matches!(self.form, Form::Open(_)) => return,
            // Dans un tableau, hors d'une cellule, un formulaire est vide.
            Kind::Form => match self.find(|k, _| matches!(k, Kind::Table | Kind::Row), |k| k == Kind::Cell) {
                Found::Nothing if self.form == Form::Closed => {
                    self.close_paragraph();
                    self.form = Form::Open(Some(self.open.len()));
                }
                _ => {
                    self.form = Form::Unknown;
                    self.doubt();
                }
            },
            // Hors d'une cellule, un tableau dans un tableau ferme le premier.
            Kind::Table => match self.find(|k, _| matches!(k, Kind::Table | Kind::Row), |k| k == Kind::Cell) {
                Found::Nothing => self.close_paragraph(),
                Found::At(_) | Found::Unknown => self.doubt(),
            },
            // Ferme tout ce qui est ouvert dans le tableau ; hors d'un tableau, ignorée.
            Kind::Row | Kind::Cell => match self.find(|k, _| k == Kind::Table, |_| false) {
                Found::At(table) => self.truncate(table + 1),
                Found::Nothing => return,
                Found::Unknown => return self.doubt(),
            },
            Kind::Unsure => self.doubt(),
        }
        if matches!(kind, Kind::Inline | Kind::Button | Kind::Unsure) {
            self.text();
        }
        if kind == Kind::Cell {
            self.cells.push((self.open.len(), self.live.len()));
        }
        self.push(kind, name);
        if kind == Kind::Unsure || (kind == Kind::Form && self.form == Form::Unknown) {
            self.doubt();
        }
    }

    fn push(&mut self, kind: Kind, name: &'a str) {
        let extra = if kind == Kind::Table { TABLE_PARTS } else { 0 };
        self.extra = self.extra.saturating_add(extra);
        self.open.push(Open { kind, name, extra });
    }

    /// Une balise dont on ne suit plus les règles (`svg`, `object`…) : comptée jusqu'à la fin.
    pub fn start_opaque(&mut self, name: &'a str) {
        self.text();
        self.push(Kind::Unsure, name);
        self.doubt();
    }

    pub fn end(&mut self, name: &str) {
        let same = |other: &str| other.eq_ignore_ascii_case(name);
        match kind(name) {
            Kind::Inline | Kind::Ruby => {
                if self.open.pop_if(|last| same(last.name)).is_none() {
                    self.sure_inline = self.open.len();
                } else {
                    // Peut-être déjà fermé : une copie que l'on croyait en lui est alors restée.
                    self.text();
                }
            }
            Kind::Unsure => self.doubt(),
            Kind::Paragraph => self.close_paragraph(),
            Kind::Item => self.close(|k, _| k == Kind::Item, |k| in_cell(k) || k == Kind::List),
            Kind::Heading => self.close(|k, _| k == Kind::Heading, in_cell),
            Kind::Table => self.close(|k, _| k == Kind::Table, |_| false),
            Kind::Cell => self.close(|_, open| same(open), |k| k == Kind::Table),
            Kind::Row => self.end_row(same("tr")),
            Kind::Form => self.end_form(),
            Kind::Division | Kind::Block | Kind::List | Kind::Definition | Kind::Button => {
                self.close(|_, open| same(open), in_cell);
            }
        }
    }

    /// Une ligne ou un groupe de lignes. Seule la dernière partie ouverte du tableau est connue, juste après lui.
    fn end_row(&mut self, row: bool) {
        match self.find(|k, _| k == Kind::Table, |_| false) {
            Found::At(table) => {
                let part = self.open.get(table + 1).map_or("", |part| part.name);
                let in_row = ["tr", "td", "th"].iter().any(|name| name.eq_ignore_ascii_case(part));
                if (row && in_row) || self.open.len() <= table + 1 {
                    self.truncate(table + 1);
                } else {
                    self.doubt();
                }
            }
            Found::Nothing => {}
            Found::Unknown => self.doubt(),
        }
    }

    /// `</form>` retire le formulaire seul : ce qu'il contient encore reste ouvert.
    fn end_form(&mut self) {
        let at = match std::mem::take(&mut self.form) {
            Form::Open(Some(at)) => at,
            Form::Closed | Form::Open(None) => return,
            Form::Unknown => {
                self.form = Form::Unknown;
                return self.doubt();
            }
        };
        // Hors du tableau ou de la cellule où l'on est, il reste ouvert.
        if self.open.iter().skip(at).any(|open| in_cell(open.kind)) {
            return;
        }
        while self.current() == Some(Kind::Paragraph) {
            self.truncate(self.open.len() - 1);
        }
        if at < self.sure || self.open.len() > at + 1 {
            return self.doubt();
        }
        // S'il reste de la mise en forme en lui, il la contient toujours dans l'arbre.
        let extra = self.open.last().map_or(0, |form| form.extra);
        let extra = if extra > 0 || !self.live.is_empty() { extra + 1 } else { 0 };
        self.reopened_at(at);
        self.truncate(at);
        self.keep(at, extra);
    }
}
