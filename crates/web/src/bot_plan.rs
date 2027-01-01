//! Vue Plan d'un parcours du bot (P5-T5a, BOT §16) : le même graphe, en liste indentée. Les blocs qui se suivent restent au
//! même niveau ; seule une sortie nommée (un bouton, « Répondu »…) ouvre un niveau, puis ses blocs un autre. Un bloc à
//! plusieurs entrées est montré une fois, puis en renvoi. Pur ; borné par le nombre de liens, le graphe n'ayant pas de boucle.

use std::collections::BTreeSet;

use domain::bot::graph::{Block, BlockId};

use crate::bot_canvas::Reader;
use crate::bot_panel::Go;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Row {
    /// Sortie nommée du bloc `of` ; `linked` : elle mène quelque part.
    Exit {
        of: u32,
        name: String,
        linked: bool,
    },
    Block {
        id: u32,
        title: String,
        icon: &'static str,
        note: Option<Note>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Note {
    /// Déjà montré plus haut, avec sa suite.
    Again,
    /// Aucune sortie n'y mène, et ce n'est pas le Début.
    Orphan,
    /// Sa suite n'est pas reliée.
    Unlinked,
}

impl Note {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Again => "plan-again",
            Self::Orphan => "canvas-orphan",
            Self::Unlinked => "canvas-unlinked",
        }
    }
}

/// Une ligne et son niveau, à partir de 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) level: usize,
    pub(crate) row: Row,
}

struct Walk<'a> {
    reader: &'a Reader<'a>,
    seen: BTreeSet<BlockId>,
    lines: Vec<Line>,
}

impl Walk<'_> {
    /// Les blocs qui se suivent depuis `from`, puis chaque sortie nommée du dernier.
    fn follow(&mut self, from: BlockId, level: usize, orphan: bool) {
        let mut next = Some(from);
        let mut orphan = orphan;
        while let Some(block) = next.and_then(|id| self.reader.flow.blocks.iter().find(|block| block.id == id)) {
            let again = !self.seen.insert(block.id);
            let (names, targets) = (self.reader.exits(&block.kind), block.kind.exits());
            let loose = names.is_empty() && targets.contains(&None);
            let note = match (again, orphan, loose) {
                (true, ..) => Some(Note::Again),
                (_, true, _) => Some(Note::Orphan),
                (_, _, true) => Some(Note::Unlinked),
                _ => None,
            };
            orphan = false;
            self.block(block, level, note);
            if again {
                return;
            }
            next = if names.is_empty() { targets.first().copied().flatten() } else { None };
            for (name, target) in names.into_iter().zip(targets) {
                let row = Row::Exit { of: block.id.get(), name, linked: target.is_some() };
                self.lines.push(Line { level: level + 1, row });
                if let Some(target) = target {
                    self.follow(target, level + 2, false);
                }
            }
        }
    }

    fn block(&mut self, block: &Block, level: usize, note: Option<Note>) {
        let Go { id, title, .. } = self.reader.go(block);
        let icon = self.reader.face(&block.kind).0;
        self.lines.push(Line { level, row: Row::Block { id, title, icon, note } });
    }
}

impl Reader<'_> {
    /// Le Début et sa suite, puis chaque bloc que rien n'atteint avec la sienne.
    pub(crate) fn plan(&self) -> Vec<Line> {
        let reached: BTreeSet<BlockId> = self.flow.blocks.iter().flat_map(|b| b.kind.exits()).flatten().collect();
        let mut walk = Walk { reader: self, seen: BTreeSet::new(), lines: Vec::new() };
        for (rank, block) in self.flow.blocks.iter().filter(|block| !reached.contains(&block.id)).enumerate() {
            walk.follow(block.id, 1, rank > 0);
        }
        walk.lines
    }
}

#[cfg(test)]
mod tests {
    use domain::bot::graph::{Block, BlockId, BlockKind, Button, FlowId, GraphOp};
    use domain::ports::Rng;
    use testkit::SeededRng;

    use super::{Note, Row};
    use crate::bot_canvas::{Names, Reader};

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// Boutons vers 3, 3, rien et 4 ; 3 et 4 mènent à 5, qui mène à l'équipe ; 7 est isolé et n'a pas de suite.
    #[test]
    fn ac_p5_t5_plan_shows_each_block_once() -> R {
        let fr = [domain::Locale::parse("fr")?];
        let to = |n: u32| -> R<_> { Ok(Some(BlockId::new(n)?)) };
        let said =
            |text: &str, next| -> R<_> { Ok(BlockKind::Message { text: testkit::bot::message(&fr, text)?, next }) };
        let button = |label: &str, next| -> R<_> { Ok(Button { label: testkit::bot::label(&fr, label)?, next }) };
        let buttons = vec![button("A", to(3)?)?, button("B", to(3)?)?, button("C", None)?, button("D", to(4)?)?];
        let draft = testkit::bot::single_flow(vec![
            BlockKind::Start { next: to(2)? },
            BlockKind::Buttons { text: testkit::bot::message(&fr, "Quoi ?")?, buttons },
            said("Trois", to(5)?)?,
            said("Quatre", to(5)?)?,
            said("Cinq", to(6)?)?,
            BlockKind::Team,
            said("Sept", None)?,
        ])?;
        let (i18n, names) = (crate::i18n::I18n::load()?, Names::default());
        let tr = i18n.of_address("fr");
        let reader = Reader::new(draft.graph(), FlowId::new(1)?, &names, &tr).ok_or("parcours")?;
        let shown: Vec<_> = reader
            .plan()
            .into_iter()
            .map(|line| match line.row {
                Row::Exit { of, name, linked } => format!("{} {of}>{name} {linked}", line.level),
                Row::Block { id, note, .. } => format!("{} {id} {note:?}", line.level),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "1 1 None",
                "1 2 None",
                "2 2>A true",
                "3 3 None",
                "3 5 None",
                "3 6 None",
                "2 2>B true",
                "3 3 Some(Again)",
                "2 2>C false",
                "2 2>D true",
                "3 4 None",
                "3 5 Some(Again)",
                "1 7 Some(Orphan)",
            ]
        );
        assert_eq!(
            [Note::Again, Note::Orphan, Note::Unlinked].map(|n| tr.msg(n.key())),
            ["déjà montré plus haut", "aucun bloc n’y mène", "à relier"]
        );
        Ok(())
    }

    /// Une suite qui manque se dit sur le bloc même.
    #[test]
    fn ac_p5_t5_plan_says_what_is_not_linked() -> R {
        let draft = testkit::bot::single_flow(vec![BlockKind::Start { next: None }])?;
        let (i18n, names) = (crate::i18n::I18n::load()?, Names::default());
        let tr = i18n.of_address("fr");
        let reader = Reader::new(draft.graph(), FlowId::new(1)?, &names, &tr).ok_or("parcours")?;
        let row = reader.plan().pop().ok_or("ligne")?.row;
        assert_eq!(row, Row::Block { id: 1, title: "Début".into(), icon: "block-start", note: Some(Note::Unlinked) });
        Ok(())
    }

    /// Tout parcours bien formé obtenu par des gestes (tirage reproductible) : chaque bloc une fois, hors renvois, et chaque lien une
    /// fois, suivi de son arrivée (AC-BOT-12).
    #[test]
    fn ac_p5_t12_plan_view_covers_graph() -> R {
        let fr = [domain::Locale::parse("fr")?];
        let (i18n, names) = (crate::i18n::I18n::load()?, Names::default());
        let tr = i18n.of_address("fr");
        let flow = FlowId::new(1)?;
        let (mut shared, mut orphans, mut free) = (0, 0, 0);
        for seed in 0..200 {
            let mut rng = SeededRng::new(seed);
            let mut pick = |n: u64| rng.next_u64() % n;
            let mut draft = testkit::bot::small("0190a8f0-0000-7000-8000-00000000000a")?;
            for _ in 0..30 {
                let mut any = || -> R<BlockId> { Ok(BlockId::new(u32::try_from(pick(14))? + 1)?) };
                let (id, one, two) = (any()?, any()?, any()?);
                let text = testkit::bot::message(&fr, "Texte")?;
                let button = |next| -> R<_> { Ok(Button { label: testkit::bot::label(&fr, "Choix")?, next }) };
                let buttons = vec![button(Some(one))?, button(None)?, button(Some(two))?];
                let op = match pick(6) {
                    0 => GraphOp::NewBlock { flow, kind: BlockKind::Message { text, next: Some(one) } },
                    1 => GraphOp::NewBlock { flow, kind: BlockKind::Buttons { text, buttons } },
                    2 => GraphOp::SetBlock { id, kind: BlockKind::Buttons { text, buttons } },
                    3 => GraphOp::RemoveBlock { id },
                    _ => GraphOp::Link { from: id, exit: usize::try_from(pick(3))?, to: Some(one) },
                };
                // Un geste refusé (boucle, bloc absent) ne change rien.
                if let Ok((next, _)) = draft.decide(op) {
                    draft = next;
                }
            }
            let reader = Reader::new(draft.graph(), flow, &names, &tr).ok_or("parcours")?;
            let lines = reader.plan();
            let at = |rank: usize| match lines.get(rank).map(|line| (&line.row, line.level)) {
                Some((Row::Block { id, .. }, level)) => Some((*id, level)),
                _ => None,
            };
            let (mut blocks, mut links) = (Vec::new(), Vec::new());
            for (rank, line) in lines.iter().enumerate() {
                let next = at(rank + 1);
                match &line.row {
                    Row::Block { note: Some(Note::Again), .. } => shared += 1,
                    Row::Block { id, note, .. } => {
                        blocks.push(*id);
                        orphans += usize::from(*note == Some(Note::Orphan));
                        let block = reader.flow.blocks.iter().find(|block| block.id.get() == *id).ok_or("bloc")?;
                        if reader.exits(&block.kind).is_empty() && block.kind.exits().iter().any(Option::is_some) {
                            links.push((*id, next.filter(|(_, level)| *level == line.level).map(|(to, _)| to)));
                        }
                    }
                    Row::Exit { of, linked: true, .. } => {
                        links.push((*of, next.filter(|(_, level)| *level == line.level + 1).map(|(to, _)| to)));
                    }
                    Row::Exit { linked: false, .. } => free += 1,
                }
            }
            let mut wanted: Vec<_> = reader.flow.blocks.iter().map(|block| block.id.get()).collect();
            let out = |block: &Block| {
                let from = block.id.get();
                block.kind.exits().into_iter().flatten().map(move |to| (from, Some(to.get()))).collect::<Vec<_>>()
            };
            let mut led: Vec<_> = reader.flow.blocks.iter().flat_map(out).collect();
            for list in [&mut blocks, &mut wanted] {
                list.sort_unstable();
            }
            for list in [&mut links, &mut led] {
                list.sort_unstable();
            }
            assert_eq!((blocks, links), (wanted, led), "graine {seed}");
        }
        assert!(shared > 100 && orphans > 100 && free > 100, "tirage trop pauvre : {shared} {orphans} {free}");
        Ok(())
    }
}
