// Éditeur du bot (P5-T5a), le bloc choisi et son panneau, la vue Plan au clavier, la recherche. Le serveur a déjà
// tout écrit dans la page (`#fiche-N`, `#plan`) ; ce script montre et cache ; ce qui s'écrit est à `waqf-gestes.js`. Le dessin est à `waqf-canevas.js`.
"use strict";
{
  const byId = (id) => document.getElementById(id);
  // Choix gardés dans le navigateur ; stockage refusé, ils valent pour cette page.
  const [KEY, SIDE, LANG] = ["waqf.bot-vue", "waqf.bot-apercu", "waqf.bot-langue"];
  const recall = (key) => {
    try {
      return window.localStorage.getItem(key);
    } catch {
      return null;
    }
  };
  const store = (key, value) => {
    try {
      window.localStorage.setItem(key, value);
    } catch {
      // stockage refusé
    }
  };
  // Langue des textes montrée dans le panneau, ou « * » : toutes. L'aperçu est-il ouvert à côté du dessin ?
  let tongue = recall(LANG) ?? document.documentElement.lang;
  let beside = recall(SIDE) !== "ferme";
  // Le bloc choisi est montré aussi dans l'aperçu, s'il a un écran : le cadre isolé ne reçoit que son numéro.
  const follow = (id) => document.querySelector("iframe[name=apercu]")?.contentWindow.postMessage(id, "*");
  // Gardés quand un geste remplace la page (`waqf-gestes.js`) : bloc choisi, vue ouverte, mots cherchés, défilements.
  let kept = null;
  // Toutes les touches, derrière « ? » (P5-T18b) : la barre du dessin les écrivait par-dessus les blocs.
  const keys = byId("touches");
  document.body.append(keys);
  document.addEventListener("click", ({ target }) => {
    if (target.closest("#touches-ouvre")) keys.showModal();
  });
  byId("main").addEventListener("keydown", (event) => {
    if (!["?", "؟"].includes(event.key) || event.ctrlKey || event.metaKey || event.altKey || !event.target.matches(".bloc, [role=treeitem]")) return;
    event.preventDefault();
    keys.showModal();
  });
  document.addEventListener("waqf:dessin", () => byId("main").querySelector("#touches")?.remove());
  let [remember, open, voice, judge] = [() => {}, () => {}, () => {}, () => {}];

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
    const drawing = byId("dessin");
    const wires = [...drawing.querySelectorAll(".liens [data-de]")];
    // Les liens d'un bloc ressortent : choisi, ou sous la souris.
    const trace = (id, over) => {
      for (const wire of wires) {
        const mine = [chosen, over].some((one) => one && (wire.dataset.de === one || wire.dataset.vers === one));
        wire.toggleAttribute("data-lie", mine);
        if (mine) wire.setAttribute("marker-end", "url(#fleche-liee)");
        else wire.removeAttribute("marker-end");
      }
    };
    drawing.addEventListener("pointerover", ({ target }) => trace(chosen, target.closest(".bloc")?.id.slice("bloc-".length)));
    drawing.addEventListener("pointerleave", () => trace(chosen));

    // Une langue à la fois dans le panneau : trois textes par bouton le rendaient interminable. Un texte vide se voit sur sa langue.
    const tongues = byId("langue-textes");
    const speak = () => {
      const sheet = byId(`fiche-${chosen}`);
      const texts = [...sheet?.querySelectorAll("[data-langue]") ?? []];
      const names = new Map(texts.map(({ dataset }) => [dataset.langue, dataset.nomLangue]));
      const shown = tongue === "*" || names.has(tongue) ? tongue : [...names.keys()][0];
      panel.toggleAttribute("data-une", shown !== "*" && names.size > 1);
      // Un texte sans la langue choisie, qui se lit seulement, reste montré dans les siennes, avec leur nom.
      for (const text of texts) {
        const said = shown === "*" || [...text.parentElement.children].some(({ dataset }) => dataset.langue === shown);
        text.toggleAttribute("data-autre", !said);
        text.toggleAttribute("data-tue", said && shown !== "*" && text.dataset.langue !== shown);
      }
      tongues.hidden = names.size < 2;
      tongues.replaceChildren(...[...names, ["*", tongues.dataset.toutes]].map(([code, name]) => {
        const button = document.createElement("button");
        [button.type, button.textContent] = ["button", name];
        button.dataset.parle = code;
        button.setAttribute("aria-pressed", code === shown);
        return button;
      }));
      flag();
    };
    // Sur chaque langue : un texte refusé, ou encore à écrire.
    const flag = () => {
      for (const button of tongues.children) {
        const fields = [...byId(`fiche-${chosen}`)?.querySelectorAll(`[data-langue="${button.dataset.parle}"] [data-champ]`) ?? []];
        const wrong = fields.some((field) => field.hasAttribute("aria-invalid"));
        const lack = wrong ? tongues.dataset.fautif : fields.some((field) => field.value === "" && !field.dataset.champ.startsWith("fallback")) && tongues.dataset.manque;
        button.toggleAttribute("data-manque", Boolean(lack));
        button.toggleAttribute("data-fautif", wrong);
        button.title = lack || "";
        button.setAttribute("aria-label", lack ? `${button.textContent} (${lack})` : button.textContent);
      }
    };
    judge = flag;
    tongues.addEventListener("click", ({ target }) => {
      const code = target.closest("[data-parle]")?.dataset.parle;
      if (!code) return;
      tongue = code;
      store(LANG, code);
      speak();
      tongues.querySelector(`[data-parle="${code}"]`).focus();
    });
    // Un champ d'une autre langue à montrer (un refus) : sa langue d'abord.
    voice = (lang) => {
      if (tongue === "*" || !lang) return;
      tongue = lang;
      speak();
    };

    const mark = (id) => {
      chosen = id;
      trace(id);
      panel.dataset.genre = byId(`bloc-${id}`).dataset.genre;
      if (byId("cote-bloc")) byId("cote-bloc").hidden = false;
      for (const block of blocks) block.setAttribute("aria-selected", idOf(block) === id);
      for (const row of rows) row.setAttribute("aria-selected", row === rowOf(id));
      for (const sheet of sheets) sheet.hidden = sheet.id !== `fiche-${id}`;
      speak();
      panel.hidden = false;
    };
    const choose = (id, read) => {
      mark(id);
      document.dispatchEvent(new CustomEvent("waqf:choisi"));
      follow(id);
      panel.scrollTop = 0;
      // Sur un petit écran, le panneau vient de remplacer le dessin et la liste : le clavier y va aussi.
      const shown = reveal(id, "nearest");
      if (read || !shown) byId(`fiche-${id}`).focus({ preventScroll: true });
    };
    open = (id) => choose(id, true);
    const stopAt = (row) => {
      for (const other of rows) other.tabIndex = other === row ? 0 : -1;
    };
    const close = () => {
      panel.hidden = true;
      const back = plan.hidden ? byId(`bloc-${chosen}`) : rowOf(chosen);
      // La recherche cache peut-être sa ligne ; la vue du visiteur, tout le dessin.
      const shown = back?.getClientRects().length > 0 ? back : field;
      (shown.getClientRects().length > 0 ? shown : views.find((view) => view.getAttribute("aria-pressed") === "true"))?.focus();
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
    // « Aperçu » n'est allumé que si l'aperçu se voit : pas derrière le panneau d'un bloc (P1-T29).
    const told = () => byId("apercu-montre")?.setAttribute("aria-pressed", beside && panel.hidden);
    new MutationObserver(told).observe(panel, { attributeFilter: ["hidden"] });
    // L'aperçu à côté du dessin : à la place du panneau, puis caché, pour laisser toute la largeur au dessin.
    const flank = (shown) => {
      beside = shown;
      store(SIDE, shown ? "ouvert" : "ferme");
      bench.toggleAttribute("data-seul", !shown);
      told();
    };
    if (byId("apercu-montre")) {
      flank(beside);
      byId("apercu-montre").addEventListener("click", () => {
        // Derrière le panneau, il est ouvert mais on ne le voit pas : le montrer.
        flank(!beside || !panel.hidden);
        panel.hidden = true;
      });
      byId("apercu-ferme").addEventListener("click", () => {
        flank(false);
        byId("apercu-montre").focus();
      });
      byId("cote-apercu").addEventListener("click", () => {
        flank(true);
        panel.hidden = true;
        byId("cote-bloc").focus();
      });
      byId("cote-bloc").addEventListener("click", () => {
        panel.hidden = false;
        byId("cote-apercu").focus();
      });
    }
    // D'un bloc à l'autre, depuis le panneau ou depuis ce qui est à corriger, en tête de page.
    for (const list of [panel, byId("a-corriger")]) {
      list?.addEventListener("click", ({ target }) => {
        const to = target.closest("[data-vers]");
        if (!to) return;
        if (list !== panel) list.open = false;
        choose(to.dataset.vers, true);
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
    const stored = recall(KEY);
    for (const button of views) {
      button.addEventListener("click", () => {
        uncover();
        show(button.dataset.vue);
        if (button.dataset.vue !== "visiteur") store(KEY, button.dataset.vue);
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
  // Un bloc ouvert avant que le cadre soit prêt : le lui redire.
  document.addEventListener("load", ({ target }) => {
    const sheet = document.querySelector("#reglage:not([hidden]) > section:not([hidden])");
    if (target.name === "apercu" && sheet) follow(sheet.id.slice("fiche-".length));
  }, true);
  document.addEventListener("waqf:ouvre", ({ detail }) => open(detail));
  document.addEventListener("waqf:parle", ({ detail }) => voice(detail));
  document.addEventListener("waqf:refus", () => judge());
  document.addEventListener("waqf:avant", () => remember());
  document.addEventListener("waqf:dessin", mount);
  mount();
  // Ce que dit l'aperçu (`waqf-apercu.js`) : la langue choisie, comme un clic sur son lien au-dessus du cadre ; ou les blocs de l'écran
  // montré, marqués dans le dessin, et repris après un enregistrement (`waqf-gestes.js`). Le cadre n'est cru que là-dessus.
  const speaks = (lang) => {
    for (const link of document.querySelectorAll("a[target=apercu]")) link.setAttribute("aria-current", link.lang === lang);
  };
  const seen = (blocks) => {
    document.querySelector("iframe[name=apercu]").dataset.bloc = blocks.at(-1) ?? "";
    for (const block of document.querySelectorAll(".bloc")) block.toggleAttribute("data-vu", blocks.includes(block.id.slice("bloc-".length)));
  };
  // Une autre langue recommence au premier écran, ou dit ce qui lui manque : cette page-là n'envoie rien.
  document.addEventListener("click", ({ target }) => {
    const link = target.closest("a[target=apercu]");
    if (!link) return;
    speaks(link.lang);
    seen([]);
  });
  window.addEventListener("message", ({ source, data }) => {
    const frame = document.querySelector("iframe[name=apercu]");
    if (source !== frame?.contentWindow) return;
    if (/^(\d+ )*$/.test(data?.blocs)) {
      seen(data.blocs.split(" ").filter(Boolean));
      speaks(data.langue);
      return;
    }
    [...document.querySelectorAll("a[target=apercu]")].find((link) => link.lang === data)?.click();
  });
}
