// Éditeur du bot (P5-T5a), le bloc choisi et son panneau, la vue Plan au clavier, la recherche. Le serveur a déjà
// tout écrit dans la page (`#fiche-N`, `#plan`) ; ce script montre et cache ; ce qui s'écrit est à `waqf-gestes.js`. Le dessin est à `waqf-canevas.js`.
"use strict";
{
  const byId = (id) => document.getElementById(id);
  const KEY = "waqf.bot-vue";
  // Gardés quand un geste remplace la page (`waqf-gestes.js`) : bloc choisi, vue ouverte, mots cherchés, défilements.
  let kept = null;
  let [remember, open] = [() => {}, () => {}];

  const mount = () => {
    const [canvas, plan, panel, field, found] = [document.querySelector(".canevas"), byId("plan"), byId("reglage"), byId("bot-cherche"), byId("bot-trouve")];
    const blocks = [...document.querySelectorAll(".bloc")];
    const rows = [...plan.querySelectorAll("[role=treeitem]")];
    const sheets = [...panel.querySelectorAll("section")];
    const bench = document.querySelector(".etabli");
    const views = [...document.querySelectorAll("[data-vue]")];
    const idOf = (block) => block.id.slice("bloc-".length);
    // La ligne d'un bloc : celle où il est montré avec sa suite, la première.
    const first = new Map(rows.filter((row) => "montre" in row.dataset).reverse().map((row) => [row.dataset.bloc, row]));
    const rowOf = (id) => first.get(id);
    let chosen = null;
    let view = "dessin";

    // Le bloc choisi ou trouvé vient sous les yeux, dans la vue ouverte.
    const reveal = (id, where) => {
      const place = plan.hidden ? byId(`bloc-${id}`) : rowOf(id);
      place.scrollIntoView({ block: where, inline: plan.hidden ? where : "nearest" });
      return place.getClientRects().length > 0;
    };
    const mark = (id) => {
      chosen = id;
      for (const block of blocks) block.setAttribute("aria-selected", idOf(block) === id);
      for (const row of rows) row.setAttribute("aria-selected", row === rowOf(id));
      for (const sheet of sheets) sheet.hidden = sheet.id !== `fiche-${id}`;
      panel.hidden = false;
    };
    const choose = (id, read) => {
      mark(id);
      panel.scrollTop = 0;
      // Sur un petit écran, le panneau vient de remplacer le dessin et la liste : le clavier y va aussi.
      const shown = reveal(id, "nearest");
      if (read || !shown) byId(`fiche-${id}`).focus();
    };
    open = (id) => choose(id, true);
    const stopAt = (row) => {
      for (const other of rows) other.tabIndex = other === row ? 0 : -1;
    };
    const close = () => {
      panel.hidden = true;
      const back = plan.hidden ? byId(`bloc-${chosen}`) : rowOf(chosen);
      // La recherche cache peut-être sa ligne.
      (back.hidden ? field : back).focus();
    };

    // Entrée, Espace ou F2 mène dans le panneau ; à la souris, le clavier reste sur le bloc.
    const opens = (event) => ["Enter", " ", "F2"].includes(event.key) && !event.ctrlKey && !event.metaKey && !event.altKey;
    for (const block of blocks) {
      block.addEventListener("click", () => choose(idOf(block), false));
      block.addEventListener("keydown", (event) => {
        if (!opens(event)) return;
        event.preventDefault();
        choose(idOf(block), true);
      });
    }
    byId("reglage-ferme").addEventListener("click", close);
    bench.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && !event.isComposing && !panel.hidden) close();
    });
    // D'un bloc à l'autre, depuis le panneau ou depuis ce qui est à corriger, en tête de page.
    for (const list of [panel, byId("a-corriger")]) {
      list?.addEventListener("click", ({ target }) => {
        const to = target.closest("[data-vers]");
        if (to) choose(to.dataset.vers, true);
      });
    }

    // Vue Plan : modèle « Tree View » (WAI-ARIA), toujours déplié ; un seul arrêt de tabulation.
    const level = (row) => Number(row.dataset.niveau);
    for (const row of rows) row.style.setProperty("--niveau", level(row) - 1);
    stopAt(rows[0]);
    const [ahead, behind] = document.documentElement.dir === "rtl" ? ["ArrowLeft", "ArrowRight"] : ["ArrowRight", "ArrowLeft"];
    plan.addEventListener("keydown", (event) => {
      const row = event.target;
      if (opens(event)) {
        event.preventDefault();
        choose(row.dataset.bloc, true);
        return;
      }
      if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
      const open = rows.filter((other) => !other.hidden);
      const at = open.indexOf(row);
      const next = open[at + 1];
      const to = {
        ArrowDown: () => next,
        ArrowUp: () => open[at - 1],
        [ahead]: () => (next && level(next) > level(row) ? next : null),
        [behind]: () => open.slice(0, at).findLast((other) => level(other) < level(row)),
        Home: () => open[0],
        End: () => open.at(-1),
      }[event.key];
      if (!to) return;
      event.preventDefault();
      to()?.focus();
    });
    plan.addEventListener("focusin", ({ target }) => stopAt(target));
    plan.addEventListener("click", ({ target }) => {
      const row = target.closest("[role=treeitem]");
      if (row) choose(row.dataset.bloc, false);
    });

    // Dessin, liste, ou l'aperçu du visiteur quand il n'a pas sa place à côté ; la liste d'abord sur un petit écran (BOT §16). Le choix est gardé dans le navigateur.
    const show = (wanted) => {
      view = wanted;
      bench.dataset.ouverte = view;
      if (view !== "visiteur") {
        plan.hidden = view !== "plan";
        canvas.hidden = !plan.hidden;
      }
      for (const button of views) button.setAttribute("aria-pressed", button.dataset.vue === view);
      if (chosen) reveal(chosen, "nearest");
    };
    // Sur un petit écran, le panneau ou l'aperçu couvre la vue : chercher ou changer de vue la rend, sans quoi rien ne se verrait.
    const uncover = () => {
      if ([canvas, plan].some((view) => view.getClientRects().length)) return;
      panel.hidden = true;
      show(plan.hidden ? "dessin" : "plan");
    };
    let stored = null;
    try {
      stored = window.localStorage.getItem(KEY);
    } catch {
      // stockage refusé : la vue par défaut
    }
    for (const button of views) {
      button.addEventListener("click", () => {
        uncover();
        show(button.dataset.vue);
        if (button.dataset.vue === "visiteur") return;
        try {
          window.localStorage.setItem(KEY, button.dataset.vue);
        } catch {
          // stockage refusé : le choix vaut pour cette page
        }
      });
    }
    const usual = () => (["plan", "dessin"].includes(stored) ? stored : window.matchMedia("(max-width: 59.9375rem)").matches ? "plan" : "dessin");
    // L'aperçu cache la vue sans la changer : elle d'abord.
    if (kept) show(kept.list ? "plan" : "dessin");
    show(kept ? kept.view : usual());

    // Recherche dans les textes du parcours, toutes langues, sans casse ni accents ni voyelles brèves (le repli de `waqf-palette.js`).
    const fold = (text) => text.normalize("NFD").replace(/[\p{M}\u0640]/gu, "").replace(/\u0671/g, "\u0627").toLowerCase();
    const texts = new Map(sheets.map((sheet) => [sheet.id.slice("fiche-".length), fold([...sheet.querySelectorAll("[data-dit]")].map((text) => text.value ?? text.textContent).join("\n"))]));
    let hits = [];
    let at = -1;
    const search = () => {
      const words = fold(field.value).split(/\s+/).filter(Boolean);
      const matches = (id) => words.every((word) => texts.get(id).includes(word));
      hits = words.length ? blocks.map(idOf).filter(matches) : [];
      at = -1;
      for (const block of blocks) block.toggleAttribute("data-hors", words.length > 0 && !hits.includes(idOf(block)));
      // En liste, chaque bloc trouvé une fois, sans ses renvois ni les sorties.
      for (const row of rows) row.hidden = words.length > 0 && !(row === rowOf(row.dataset.bloc) && hits.includes(row.dataset.bloc));
      stopAt(rows.find((row) => !row.hidden));
      found.textContent = !words.length ? "" : hits.length ? `${found.dataset.some} : ${hits.length}` : found.dataset.none;
    };
    field.addEventListener("input", () => {
      uncover();
      search();
    });
    // Entrée va d'un bloc trouvé au suivant, en gardant le clavier dans le champ ; Échap vide le champ (`type="search"`).
    field.addEventListener("keydown", (event) => {
      if (event.key !== "Enter" || event.isComposing || !hits.length) return;
      event.preventDefault();
      at = (at + 1) % hits.length;
      choose(hits[at], false);
      reveal(hits[at], "center");
      const title = document.createElement("span");
      title.className = "visually-hidden";
      title.textContent = `, ${byId(`fiche-${hits[at]}-nom`).textContent}`;
      found.replaceChildren(`${found.dataset.some} : ${at + 1}/${hits.length}`, title);
      field.focus();
    });
    document.querySelector(".atelier-gestes").hidden = false;

    remember = () => {
      kept = { chosen, open: !panel.hidden, view, list: !plan.hidden, words: field.value, panel: panel.scrollTop, plan: plan.scrollTop };
    };
    if (!kept) {
      // Venu d'un signalement ou d'une liste : l'adresse nomme le bloc. Pas `#bloc-N` : le navigateur prendrait le clavier pour y aller.
      const asked = window.location.hash.match(/^#ouvrir-(\d+)$/)?.[1];
      if (texts.has(asked)) choose(asked, true);
      return;
    }
    field.value = kept.words;
    if (kept.words) search();
    if (kept.chosen && byId(`bloc-${kept.chosen}`)) {
      mark(kept.chosen);
      panel.hidden = !kept.open;
    }
    [panel.scrollTop, plan.scrollTop] = [kept.panel, kept.plan];
  };
  document.addEventListener("waqf:ouvre", ({ detail }) => open(detail));
  document.addEventListener("waqf:avant", () => remember());
  document.addEventListener("waqf:dessin", mount);
  mount();
  // La langue choisie dans l'aperçu (`waqf-apercu.js`) : comme un clic sur son lien au-dessus du cadre. Le cadre n'est cru que là-dessus.
  window.addEventListener("message", ({ source, data }) => {
    if (source !== document.querySelector("iframe[name=apercu]")?.contentWindow) return;
    [...document.querySelectorAll("a[target=apercu]")].find((link) => link.lang === data)?.click();
  });
}
