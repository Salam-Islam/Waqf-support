// Palette de commandes (Ctrl K ou Cmd K), DESIGN §6. Le serveur décide de la liste (`#palette`) : une option désigne par
// `data-target` un élément DÉJÀ présent dans la page, et `data-run` dit quoi en faire (« click » ou « focus »). La palette
// ne crée aucune action : si l'élément manque, rien ne se passe. « go » ouvre la vue de `data-href`. Seule exception, sur une demande où l'on peut répondre
// (`#palette-responses`, P1-T12d3) : les réponses de la bibliothèque, lues à la première ouverture ; en choisir une
// insère son texte rendu par le serveur dans le champ de réponse, à la place du curseur. Rien n'est envoyé. Elle ne dépend pas du réglage « raccourcis désactivés »
// (un raccourci à modificateur n'est pas concerné par WCAG 2.1.4) et s'ouvre aussi depuis un champ de saisie.
"use strict";
(() => {
  const MAX_WORDS = 8;
  // Sans casse ni accents : « reso » trouve « Résoudre ».
  // Le tatwil et l'alif wasla suivent le repli du serveur (`domain::parole::fold`).
  const fold = (text) => text.normalize("NFD").replace(/[\p{M}\u0640]/gu, "").replace(/\u0671/g, "\u0627").toLowerCase();

  document.addEventListener("DOMContentLoaded", () => {
    const dialog = document.getElementById("palette");
    const input = document.getElementById("palette-input");
    const status = document.getElementById("palette-status");
    if (!(dialog instanceof HTMLDialogElement) || !(input instanceof HTMLInputElement) || !status) return;
    let options = Array.from(dialog.querySelectorAll('[role="option"]'));
    let groups = Array.from(dialog.querySelectorAll('[role="group"]'));
    const source = document.getElementById("palette-responses");
    const field = document.getElementById("reply-body");
    const note = document.getElementById("reply-insert-note");
    const responses = source instanceof HTMLTemplateElement && field instanceof HTMLTextAreaElement && note ? source : null;
    // Demande en spam ou fermée : le champ est mis de côté, aucune réponse type n'y va.
    const aside = () => field?.form?.hidden === true;
    let loading = false;
    let failed = false;
    // Lecture de la liste des réponses : une seule à la fois, gardée une fois réussie (la barre de parole l'attend aussi).
    let pending = null;
    // Ouverte depuis le champ de réponse : la première réponse est proposée, et le texte ira à la place du curseur.
    let fromField = false;
    // Ouverte par « Réponse type » (P1-T22b) : seulement les réponses de la bibliothèque.
    let onlyResponses = false;
    // Un choix fait aux flèches depuis l'ouverture : la liste des réponses qui arrive ensuite ne le remplace pas.
    let moved = false;
    // Sélection du champ à l'ouverture : le focus passe à la palette, puis la lecture de la réponse est asynchrone.
    let caret = [0, 0];
    // Texte du champ à l'ouverture : s'il a changé quand la réponse arrive, elle va au curseur du moment.
    let before = "";
    // Une seule insertion à la fois : une seconde demande pendant la lecture est ignorée.
    let inserting = false;
    const shown = () => options.filter((option) => !option.hidden);

    function activate(option) {
      for (const other of options) other.setAttribute("aria-selected", String(other === option));
      if (option) input.setAttribute("aria-activedescendant", option.id);
      else input.removeAttribute("aria-activedescendant");
      option?.scrollIntoView({ block: "nearest" });
    }

    // `keep` : après le chargement de la liste, l'option déjà choisie aux flèches reste choisie si elle est visible.
    function filter(keep = false) {
      const words = fold(input.value).split(/\s+/).filter(Boolean).slice(0, MAX_WORDS);
      for (const option of options) {
        // Une réponse se trouve aussi par ses titres dans les autres langues (P1-T21f5).
        const label = fold(`${option.querySelector(".palette-label")?.textContent ?? ""} ${option.dataset.search ?? ""}`);
        const insertion = option.dataset.run === "insert";
        option.hidden = (insertion ? aside() : onlyResponses) || !words.every((word) => label.includes(word));
      }
      for (const group of groups) group.hidden = !group.querySelector('[role="option"]:not([hidden])');
      const left = shown();
      const empty = left.length === 0 && !loading ? (status.dataset.empty ?? "") : "";
      const loadingText = loading ? (responses?.dataset.loading ?? "") : "";
      status.textContent = failed ? (responses?.dataset.failed ?? "") : loadingText || empty;
      const current = keep ? left.find((option) => option.getAttribute("aria-selected") === "true") : null;
      const first = fromField && !input.value ? left.find((option) => option.dataset.run === "insert") : null;
      activate(current ?? first ?? left[0] ?? null);
    }

    // Flèches : l'option suivante ou précédente parmi les visibles, en bouclant.
    function move(step) {
      const left = shown();
      if (left.length === 0) return;
      moved = true;
      const at = left.findIndex((option) => option.getAttribute("aria-selected") === "true");
      const next = at < 0 ? (step > 0 ? 0 : left.length - 1) : (at + step + left.length) % left.length;
      activate(left[next]);
    }

    // « Demander » (plus bas) : ouvert par la palette comme par son bouton.
    let showBar = () => {};

    // Un élément caché se montre d'abord : le champ sous le bandeau d'après un geste (« Continuer ici »), l'autre onglet du
    // champ, un panneau replié, l'ordre écrit.
    function reveal(element) {
      if (element.closest(".composer[hidden]")) document.getElementById("fait-rester")?.click();
      const panel = element.closest('[role="tabpanel"][hidden]');
      if (panel) document.getElementById(panel.getAttribute("aria-labelledby"))?.click();
      for (let folded = element.closest("details"); folded; folded = folded.parentElement?.closest("details")) folded.open = true;
      const hidden = element.closest("form[hidden]");
      if (hidden?.id === "parole") showBar();
      else if (hidden) hidden.hidden = false;
    }

    // Page relue sans rechargement (P1-T20c) : la palette est hors de `#main` ; ses actions sont relues avec elle, sinon
    // elle offrirait encore « Résoudre » une fois la demande résolue.
    document.addEventListener("htmx:before:request", (event) => {
      const ctx = event.detail?.ctx;
      if (ctx?.target?.id === "main") ctx.selectOOB = "#palette-actions";
    });
    document.addEventListener("htmx:after:swap", (event) => {
      if (event.detail?.ctx?.target?.id !== "main") return;
      options = Array.from(dialog.querySelectorAll('[role="option"]'));
      groups = Array.from(dialog.querySelectorAll('[role="group"]'));
      if (dialog.open) filter(true);
    });

    // La palette se ferme d'abord (le focus revient où il était), puis l'élément désigné agit.
    function run(option) {
      const target = option.dataset.target ? document.querySelector(option.dataset.target) : null;
      dialog.close();
      // Une vue n'a pas toujours son lien dans la page (onglets d'une autre liste) : la commande porte son adresse.
      if (option.dataset.run === "go") return window.location.assign(option.dataset.href);
      if (option.dataset.run === "insert" && responses && option.dataset.response) {
        insert(option.dataset.response, option.dataset.lang === option.dataset.pick ? undefined : option.dataset.lang);
      }
      if (!(target instanceof HTMLElement)) return;
      if (option.dataset.run === "click") {
        if (target.closest(".composer")) reveal(target); // Sa suite s'affiche là.
        target.click();
      }
      else if (option.dataset.run === "focus") {
        reveal(target);
        target.focus();
      }
    }

    // `redirect: "error"` : une session expirée renvoie vers la connexion, ce n'est pas une liste.
    const read = (url) =>
      fetch(url, { headers: { Accept: "application/json" }, redirect: "error" }).then((res) =>
        res.ok ? res.json() : Promise.reject(res.status),
      );

    function load() {
      if (!responses) return Promise.resolve();
      if (pending) return pending;
      loading = true;
      failed = false;
      pending = read(responses.dataset.list)
        .then((data) => {
          const group = responses.content.firstElementChild?.cloneNode(true);
          if (!(group instanceof HTMLElement) || !Array.isArray(data.rows) || data.rows.length === 0) return;
          const title = group.querySelector(".palette-group-title");
          if (data.truncated && title) title.textContent = responses.dataset.truncated ?? "";
          for (const row of data.rows) {
            const option = document.createElement("div");
            const label = document.createElement("span");
            option.setAttribute("role", "option");
            option.id = `palette-response-${row.id}`;
            option.setAttribute("aria-selected", "false");
            option.dataset.run = "insert";
            option.dataset.response = String(row.id);
            label.className = "palette-label";
            label.dir = "auto";
            label.textContent = String(row.title);
            option.append(label);
            // Titre d'une autre langue que l'interface (celui de l'original) : sa langue, et son code (ADR 0022 point 7).
            const titleLang = typeof row.title_lang === "string" ? row.title_lang : "";
            if (titleLang) label.lang = titleLang;
            if (titleLang && titleLang !== document.documentElement.lang) {
              const code = document.createElement("span");
              code.className = "palette-title-lang";
              code.textContent = titleLang.toUpperCase();
              option.append(code);
            }
            if (Array.isArray(row.titles)) option.dataset.search = row.titles.map(String).join(" ");
            // Langues de la réponse (P1-T21f1, écran 08) : pleine = choisie, pointillé = traduction à revoir.
            const langs = Array.isArray(row.langs) ? row.langs.filter((l) => typeof l?.code === "string") : [];
            if (langs.length > 0) {
              const marks = document.createElement("span");
              marks.className = "lg";
              for (const { code, late } of langs) {
                const mark = document.createElement("span");
                mark.dataset.lang = code;
                mark.textContent = code.toUpperCase();
                if (late) {
                  mark.classList.add("prop");
                  const hint = document.createElement("span");
                  hint.className = "visually-hidden";
                  hint.textContent = ` ${responses.dataset.lateMark ?? ""}`;
                  mark.append(hint);
                }
                marks.append(mark);
              }
              option.append(marks);
              if (choose(option, typeof row.pick === "string" ? row.pick : langs[0].code)) option.dataset.pick = option.dataset.lang;
            }
            group.append(option);
          }
          // Pied : rappel de ← → dès qu'une réponse a plusieurs langues.
          const foot = dialog.querySelector(".palette-bas");
          if (foot && group.querySelector(".lg [data-lang] + [data-lang]")) {
            const hint = document.createElement("span");
            const keys = document.createElement("kbd");
            keys.className = "touche";
            keys.dir = "ltr";
            keys.textContent = "← →";
            hint.append(keys, ` ${responses.dataset.footLang ?? ""}`);
            foot.append(" ", hint);
          }
          // Après les actions de la demande, avant les vues.
          const views = document.getElementById("palette-go-title")?.closest('[role="group"]');
          views?.before(group);
          options = Array.from(dialog.querySelectorAll('[role="option"]'));
          groups = Array.from(dialog.querySelectorAll('[role="group"]'));
        })
        .catch(() => {
          failed = true;
          pending = null;
        })
        .finally(() => {
          loading = false;
          // Les lettres déjà tapées filtrent aussi les réponses ; un choix fait aux flèches est gardé.
          if (dialog.open) filter(input.value !== "" || !fromField || moved);
        });
      return pending;
    }

    // Langue d'une réponse choisie dans la liste : marquée « ici », gardée dans `data-lang` pour l'insertion.
    function choose(option, code) {
      const marks = Array.from(option.querySelectorAll(".lg [data-lang]"));
      if (!marks.some((mark) => mark.dataset.lang === code)) return null;
      for (const mark of marks) {
        const here = mark.dataset.lang === code;
        mark.classList.toggle("ici", here);
        // La langue choisie est dite aussi au lecteur d'écran, dans le nom de l'option.
        mark.querySelector(".lg-choisie")?.remove();
        if (here) {
          const said = document.createElement("span");
          said.className = "visually-hidden lg-choisie";
          said.textContent = ` ${responses?.dataset.chosenMark ?? ""}`;
          mark.append(said);
        }
      }
      option.dataset.lang = code;
      return marks.find((mark) => mark.dataset.lang === code) ?? null;
    }
    // ← → : la langue suivante ou précédente de la réponse choisie (dans le sens de lecture de la page).
    function shift(option, key) {
      const marks = Array.from(option.querySelectorAll(".lg [data-lang]"));
      if (marks.length < 2) return false;
      const rtl = getComputedStyle(dialog).direction === "rtl";
      const step = (key === "ArrowRight") !== rtl ? 1 : -1;
      const at = marks.findIndex((mark) => mark.dataset.lang === option.dataset.lang);
      say(option, choose(option, marks[(at + step + marks.length) % marks.length].dataset.lang ?? ""));
      return true;
    }
    // Annonce la langue prise (flèches ou clic sur sa case) dans la zone d'état de la palette.
    function say(option, mark) {
      if (!mark) return;
      const late = mark.classList.contains("prop") ? ` · ${responses?.dataset.lateMark ?? ""}` : "";
      status.textContent = `${responses?.dataset.chosen ?? ""} ${language(option.dataset.lang ?? "")}${late}`;
    }

    const language = (code) => {
      try {
        return new Intl.DisplayNames([document.documentElement.lang || "fr"], { type: "language" }).of(code) ?? code;
      } catch {
        return code;
      }
    };

    // Actions de la macro insérée (P1-T12e4) : une puce par action sous le champ, avec son champ caché du formulaire et
    // un bouton pour la retirer. Une seconde macro ajoute ses étiquettes (sans dépasser le plafond) et remplace
    // l'assignation et le statut quand elle en a. Rend le nombre d'actions en file, annoncé sous le champ. Elles partent avec la réponse ; le serveur les vérifie de nouveau.
    const actions = document.getElementById("reply-actions");
    const queued = actions?.querySelector("ul");
    function queue(list) {
      if (!actions || !queued || !Array.isArray(list)) return 0;
      const max = Number(actions.dataset.tagsMax) || 0;
      for (const item of list) {
        const { name, value, label } = item ?? {};
        if (!["macro_tag", "macro_assign", "macro_status"].includes(name)) continue;
        if (typeof value !== "string" || typeof label !== "string") continue;
        const same = Array.from(queued.querySelectorAll("input")).filter((input) => input.name === name);
        if (name !== "macro_tag") for (const input of same) input.closest("li")?.remove();
        else if (same.some((input) => input.value === value) || same.length >= max) continue;
        const chip = document.createElement("li");
        chip.className = "chip reply-action";
        const kind = { macro_tag: actions.dataset.labelKind, macro_assign: actions.dataset.assignKind }[name];
        if (kind) {
          const span = document.createElement("span");
          span.className = "chip-kind";
          span.textContent = kind;
          chip.append(span, " ");
        }
        const text = document.createElement("bdi");
        text.textContent = label;
        const input = document.createElement("input");
        input.type = "hidden";
        input.name = name;
        input.value = value;
        const remove = document.createElement("button");
        remove.type = "button";
        remove.className = "reply-action-remove";
        remove.textContent = "×";
        remove.setAttribute("aria-label", `${actions.dataset.remove ?? ""} ${kind ?? ""} ${label}`.replace(/\s+/g, " ").trim());
        remove.addEventListener("click", () => {
          chip.remove();
          actions.hidden = queued.children.length === 0;
          field.focus();
        });
        chip.append(text, input, remove);
        queued.append(chip);
      }
      actions.hidden = queued.children.length === 0;
      return queued.children.length;
    }
    // Page rechargée ou envoi annulé (`waqf-compose.js`) : les actions reviennent avec le texte.
    actions?.addEventListener("restore", (event) => queue(event.detail));

    // Proposition (P1-T21d, CIBLE §7) : la réponse insérée reste en pointillé, avec « Modifier » et « Écarter » dessous,
    // tant que l'agent n'y a pas touché. Écarter (ou Ctrl Z jusqu'au texte d'avant) remet le texte et les actions d'avant
    // la première insertion ; taper dans le champ ou Modifier adopte le texte. Rien n'est envoyé : « Envoyer » reste
    // un geste de la personne. `applying` : vrai seulement pendant que ce script écrit dans le champ ; une frappe pendant
    // la lecture d'une réponse adopte donc la proposition en cours, et Écarter n'efface jamais ce que la personne a tapé.
    const form = field?.closest("form");
    const gestures = document.getElementById("prop-gestes");
    let proposal = null;
    let applying = false;
    // Écrit `text` à la place de `start`..`end` en gardant l'annulation du navigateur quand c'est possible.
    function write(text, start, end) {
      applying = true;
      field.setSelectionRange(start, end);
      if (document.activeElement !== field || !document.execCommand("insertText", false, text)) {
        field.setRangeText(text, start, end, "end");
        field.dispatchEvent(new Event("input", { bubbles: true }));
      }
      applying = false;
    }
    function restoreChips(chips) {
      if (!queued || !actions) return;
      queued.replaceChildren(...chips);
      actions.hidden = chips.length === 0;
    }
    // Texte de l'IA pas encore relu (P1-T22za) : ce que l'IA a dit en l'écrivant, gardé dans l'onglet avec le texte d'avant. Page rechargée, le
    // texte revient avec sa mention et ses gestes, au lieu de passer pour un brouillon de la personne. La clé suit celles de
    // `waqf-compose.js` : effacée à la déconnexion et par la page d'un autre compte.
    const aiKey = () => `waqf.ai:${form?.dataset.owner ?? ""}:${location.pathname}`;
    let aiSays = "";
    function keepAi() {
      try {
        if (!aiSays || !proposal) return window.sessionStorage.removeItem(aiKey());
        if ("closed" in document.documentElement.dataset) return;
        // Les actions d'avant, sous la forme que `queue` sait remettre : une macro insérée ensuite a pu les remplacer.
        const chips = proposal.chips.map((chip) => {
          const input = chip.querySelector("input");
          return { name: input?.name, value: input?.value, label: chip.querySelector("bdi")?.textContent };
        });
        const kept = { before: proposal.text, chips, now: field.value, says: aiSays };
        window.sessionStorage.setItem(aiKey(), JSON.stringify(kept));
      } catch {
        // Stockage refusé : rien n'est gardé, comme pour le brouillon.
      }
    }
    document.addEventListener("waqf:restored", () => {
      if (!field || !note || proposal) return;
      let kept = null;
      try {
        kept = JSON.parse(window.sessionStorage.getItem(aiKey()) ?? "null");
      } catch {
        // Illisible : rien à remettre.
      }
      if (!kept) return;
      // Un autre texte a pris la place (écrit ailleurs depuis) : la mention ne le concerne pas.
      if (kept.now !== field.value) return keepAi();
      aiSays = String(kept.says);
      const shown = queued ? Array.from(queued.children) : [];
      restoreChips([]);
      queue(kept.chips);
      const chips = queued ? Array.from(queued.children) : [];
      restoreChips(shown);
      propose({ text: String(kept.before), chips });
      note.textContent = aiSays;
    });
    function adopt() {
      proposal = null;
      aiSays = "";
      keepAi();
      form?.classList.remove("prop");
      if (gestures) gestures.hidden = true;
    }
    // Captures des réponses types insérées (P1-T21f6) : `waqf-compose.js` les joint une à une. `carried` : celles que le texte
    // du champ demande. Chaque texte d'avant et d'après une insertion garde les siennes : « Écarter », Ctrl Z ou Ctrl Y qui
    // y ramène les retire ou les rejoint, même si l'agent a écrit entre-temps. Les fichiers de l'agent n'y sont jamais.
    const CARRIED_TEXTS_MAX = 40;
    let carried = [];
    let texts = [];
    const remember = (text, files) => {
      texts = [...texts, { text, files }].slice(-CARRIED_TEXTS_MAX);
    };
    const carry = (files) => {
      const gone = carried.filter((file) => !files.includes(file)).map((file) => ({ name: file.name, leaves: file.order }));
      const back = files.filter((file) => !carried.includes(file));
      for (const file of back) file.order = { name: file.name, joins: file.address };
      carried = files;
      for (const orders of [gone, back.map((file) => file.order)]) {
        if (orders.length > 0) document.dispatchEvent(new CustomEvent("waqf:captures", { detail: orders }));
      }
    };
    function propose(snapshot) {
      if (!form || !gestures) return;
      proposal = proposal ?? { ...snapshot, files: snapshot.files ?? carried };
      form.classList.add("prop");
      gestures.hidden = false;
      keepAi();
    }
    document.getElementById("prop-edit")?.addEventListener("click", () => {
      adopt();
      field.focus();
      field.setSelectionRange(field.value.length, field.value.length);
    });
    document.getElementById("prop-discard")?.addEventListener("click", () => {
      if (!proposal) return;
      const { text, chips, files } = proposal;
      adopt();
      if (files) carry(files);
      field.focus();
      write(text, 0, field.value.length); // Ctrl Z rattrape un Écarter fait par erreur ; le brouillon suit
      restoreChips(chips);
      note.textContent = "";
    });
    // Le bloc est refait par le temps réel : le clic est lu sur la page. Ajoutée à la fin du texte déjà là, comme une réponse
    // type : pointillé, « Modifier », « Écarter ». L'agent l'envoie lui-même.
    function append(text, says) {
      const end = field.value.length;
      const snapshot = { text: field.value, chips: queued ? Array.from(queued.children) : [] };
      write(`${end > 0 && !/\s$/.test(field.value) ? "\n" : ""}${text}`, end, end);
      aiSays = says;
      propose(snapshot);
      note.textContent = says;
    }
    // La traduction de sa réponse (P6-T3b), elle, prend la place du texte : « Écarter » le rend.
    const showInsert = () => {
      const [draft, translated, stale] = ["ia-inserer", "tr-remplacer", "tr-perimee"].map((id) => document.getElementById(id));
      if (draft) draft.hidden = !field || !note;
      if (!translated || !stale) return;
      // Le serveur retire les signes invisibles et change les fins de ligne : ils ne comptent pas.
      const words = (text) => (text ?? "").replace(/[\s\p{Cc}\u202A-\u202E\u2066-\u2069]+/gu, " ").trim();
      const now = words(field?.value);
      const same = now === words(translated.dataset.source);
      translated.hidden = !field || !note || !same;
      stale.hidden = same || now === words(translated.dataset.text);
    };
    showInsert();
    field?.addEventListener("input", showInsert);
    document.addEventListener("htmx:after:swap", showInsert);
    document.addEventListener("click", (event) => {
      const button = event.target instanceof Element ? event.target.closest("#ia-inserer, #tr-remplacer") : null;
      if (!(button instanceof HTMLElement) || !field || !note || inserting) return;
      field.focus();
      if ("source" in button.dataset) {
        proposal = null; // « Écarter » rend le texte traduit, pas celui d'une insertion d'avant
        const snapshot = { text: field.value, chips: queued ? Array.from(queued.children) : [] };
        write(button.dataset.text ?? "", 0, field.value.length);
        aiSays = button.dataset.note ?? "";
        propose(snapshot);
        note.textContent = aiSays;
      } else {
        append(button.dataset.text ?? "", button.dataset.note ?? "");
      }
      button.closest("details")?.removeAttribute("open");
    });
    // Après un envoi accepté, le champ est vidé par waqf-compose.js : plus rien n'est proposé.
    form?.addEventListener("htmx:after:request", (event) => {
      const ctx = event.detail?.ctx;
      if (ctx?.sourceElement !== form || !ctx.response || ctx.response.status >= 400) return;
      if (ctx.response.headers?.get("HX-Location")) adopt();
    });

    // Le texte remplace la sélection du champ si la palette a été ouverte depuis lui, sinon il va à la fin.
    // `insertText` garde l'annulation (Ctrl Z). L'avertissement dit un repli de langue ou une valeur restée vide.
    // `lang` : la langue prise aux flèches ; absente, le serveur choisit lui-même (langue du contact ou repli, annoncé).
    function insert(id, lang) {
      if (inserting) return;
      inserting = true;
      if (field.closest(".composer[hidden]")) reveal(field);
      const origin = fromField ? before : null;
      const at = fromField ? caret : [field.value.length, field.value.length];
      note.textContent = "";
      const chosen = lang ? `?lang=${encodeURIComponent(lang)}` : "";
      const address = `${responses.dataset.list}/${encodeURIComponent(id)}`;
      read(`${address}${chosen}`)
        .then((data) => {
          // L'agent a continué d'écrire pendant la lecture : la sélection retenue ne désigne plus le même texte.
          const [start, end] =
            origin === null || field.value === origin ? at : [field.selectionStart, field.selectionEnd];
          // Le focus revient au champ, sauf si un autre dialogue s'est ouvert entre-temps.
          if (!document.querySelector("dialog[open]")) {
            reveal(field);
            field.focus();
          }
          const snapshot = { text: field.value, chips: queued ? Array.from(queued.children) : [], files: carried };
          // Ajoutée à la fin d'un texte déjà là (palette ouverte ailleurs, barre de parole) : sur une ligne à elle.
          const glued = origin === null && start > 0 && !/\s$/.test(field.value.slice(0, start));
          write(`${glued ? "\n" : ""}${String(data.text)}`, start, end);
          const names = { "contact.prenom": "contact", "agent.prenom": "agent", "conversation.numero": "number" };
          const empty = (Array.isArray(data.empty) ? data.empty : []).map((name) => responses.dataset[names[name]] ?? name);
          const lines = [];
          const list = (items) => {
            try {
              return new Intl.ListFormat(document.documentElement.lang || "fr").format(items);
            } catch {
              return items.join(", ");
            }
          };
          if (data.fallback) lines.push(`${data.unknown ? responses.dataset.unknown : responses.dataset.fallback} ${language(String(data.lang))}`);
          if (data.late) lines.push(`${responses.dataset.late} ${language(String(data.lang))}`);
          if (empty.length > 0) lines.push(`${responses.dataset.missing} ${list(empty)}`);
          // Pour les chiffres de l'équipe : quelle réponse, dans quelle langue, jamais le texte. Un échec ne gêne rien.
          fetch(`${address}/inserted`, {
            method: "POST",
            headers: { "HX-CSRF": document.querySelector('meta[name="csrf-token"]')?.content ?? "" },
            body: new URLSearchParams({ lang: String(data.lang) }),
            credentials: "same-origin",
            redirect: "error",
          }).catch(() => {});
          const count = queue(data.actions);
          propose(snapshot);
          const images = (Array.isArray(data.images) ? data.images : []).map((image) => ({
            name: String(image.name),
            address: `${address}/images/${encodeURIComponent(image.id)}`,
          }));
          if (images.length > 0) {
            remember(snapshot.text, carried);
            remember(field.value, [...carried, ...images]);
            carry([...carried, ...images]);
          }
          if (gestures?.dataset.note) lines.unshift(gestures.dataset.note);
          if (count > 0) lines.push(`${actions?.dataset.queued ?? ""} ${count}`);
          note.textContent = lines.join(" · ");
        })
        .catch((code) => {
          note.textContent = (code === 409 ? responses.dataset.archived : responses.dataset.failed) ?? "";
        })
        .finally(() => {
          inserting = false;
        });
    }

    function open(responsesOnly = false) {
      if (dialog.open || document.querySelector("dialog[open]")) return;
      onlyResponses = responsesOnly;
      fromField = responsesOnly || document.activeElement === field;
      moved = false;
      if (fromField) {
        caret = [field.selectionStart, field.selectionEnd];
        before = field.value;
      }
      load();
      // Une langue prise aux flèches ne vaut que pour cette ouverture : chaque réponse revient à sa langue d'office.
      for (const option of options) if (option.dataset.pick) choose(option, option.dataset.pick);
      input.value = "";
      const label = (onlyResponses ? input.dataset.labelResponses : input.dataset.label) ?? "";
      input.placeholder = `${label}…`;
      input.setAttribute("aria-label", label);
      filter();
      dialog.showModal();
      input.focus();
    }

    document.addEventListener("keydown", (event) => {
      // La position physique (`code`) ne vaut que si la lettre produite n'est pas une lettre latine (clavier arabe) : sur
      // Dvorak ou Colemak, la touche K physique porte une autre lettre et ne doit pas ouvrir la palette.
      const key = event.key.toLowerCase();
      const isK = key === "k" || (!/^[a-z]$/.test(key) && event.code === "KeyK");
      if (!isK || !(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || event.isComposing) return;
      event.preventDefault(); // pas la barre de recherche du navigateur
      open();
    });
    document.getElementById("palette-open")?.addEventListener("click", () => open());
    document.getElementById("reply-responses")?.addEventListener("click", () => open(true));

    // « Demander » (P1-T21d2, sur tous les écrans depuis P1-T25a) : le serveur dit ce qu'il a compris de la phrase (`domain::parole`), jamais
    // du texte d'une demande. Comme la palette, la barre ne fait qu'un geste déjà offert par la page : la commande du
    // même nom (`target`). Aller ou montrer se fait tout de suite ; un geste qui change la demande attend « Valider » ;
    // un collègue nommé est cherché parmi ceux de « Passer à » ; une réponse type nommée est insérée en proposition, ou la palette s'ouvre sur ses mots s'il y a un doute. Envoyer
    // est refusé par le serveur : ce geste reste au clavier ou à la souris.
    const bar = document.getElementById("parole");
    const said = document.getElementById("parole-texte");
    const heard = document.getElementById("parole-etat");
    const confirm = document.getElementById("parole-gestes");
    const opener = document.getElementById("parole-ouvrir");
    const validate = document.getElementById("parole-valider");
    if (bar instanceof HTMLFormElement && said instanceof HTMLInputElement && heard && confirm && validate && opener) {
      // Fermé, le focus revient où l'agent était (sa réponse en cours, par exemple), sinon au bouton.
      let before = null;
      const show = (on, from = document.activeElement) => {
        if (on && !bar.contains(from)) before = from === document.body ? null : from;
        bar.hidden = !on;
        opener.setAttribute("aria-expanded", String(on));
        if (on) return said.focus();
        // La page a pu être relue pendant ce temps : l'élément du même nom.
        const back = before?.isConnected ? before : before?.id ? document.getElementById(before.id) : null;
        if (back instanceof HTMLElement && back.checkVisibility()) back.focus();
        if (bar.contains(document.activeElement) || document.activeElement === document.body) opener.focus();
      };
      // La palette vient de se fermer : l'élément actif est celui d'avant elle.
      showBar = () => show(true);
      // Écran étroit : le panneau couvre la demande. L'ordre fait, il se retire.
      const narrow = window.matchMedia("(max-width: 61.9375rem)");
      const hide = () => {
        quiet();
        bar.hidden = true;
        opener.setAttribute("aria-expanded", "false");
      };
      // La version de la demande affichée : elle change dès que quelqu'un d'autre y touche.
      const version = () => document.querySelector('input[name="version"]')?.value;
      const label = (option) => option.querySelector(".palette-label")?.textContent ?? "";
      // Le geste proposé : ce qu'il est (`says`), et comment le faire (`act`, faux s'il n'est plus offert par la page).
      let awaiting = null;
      // Une phrase à la fois : une seconde Entrée pendant la lecture est ignorée ; une réponse arrivée après une
      // nouvelle phrase (ou après Annuler) ne fait rien.
      let asked = 0;
      let busy = false;
      let reading = null;
      // La version de la demande quand l'agent a dit son ordre : il parlait de ce qu'il voyait.
      let spoken;
      // Ce que le champ de réponse portait à ce moment.
      let written;
      // La phrase a été dite à voix haute (`waqf-voix.js`) : un mot peut être mal entendu, donc même aller quelque part attend « Valider ».
      let aloud = false;
      // La demande affichée quand l'agent a commencé à parler, et la phrase entendue, gardée dans le champ pour être corrigée.
      let seen;
      let dictated = "";
      // Abandonner la phrase en cours, sans attendre le modèle.
      const forget = () => {
        asked++;
        reading?.abort();
        busy = false;
      };
      const quiet = () => bar.dispatchEvent(new Event("voix-abandon"));
      const drop = () => {
        forget();
        quiet();
      };
      // Le même texte deux fois de suite est annoncé de nouveau : la zone est vidée, puis remplie à l'image suivante.
      const settle = (text) => {
        heard.textContent = "";
        if (text) requestAnimationFrame(() => (heard.textContent = text));
        confirm.hidden = true;
        validate.hidden = false;
        awaiting = null;
      };
      // Vide, le champ suit la page (le texte d'aide en arabe se lit de droite à gauche) ; écrit, il suit la phrase.
      said.addEventListener("input", () => {
        if (said.value) said.dir = "auto";
        else said.removeAttribute("dir");
      });
      function prepare(words, aloud) {
        if (!responses || aside()) return settle(bar.dataset.absent ?? "");
        load().then(() => {
          if (inserting) return; // une réponse arrive déjà dans le champ
          const wanted = fold(words).split(/\s+/).filter(Boolean);
          const hits = options.filter(
            (option) =>
              option.dataset.run === "insert" &&
              wanted.every((word) => fold(`${label(option)} ${option.dataset.search ?? ""}`).includes(word)),
          );
          if (hits.length === 1 && !inserting) {
            const { response } = hits[0].dataset;
            const put = () => {
              if (inserting) return false;
              fromField = false;
              insert(response);
              return true;
            };
            if (aloud) return propose(label(hits[0]), put, "aloud");
            settle(`${bar.dataset.prepared} ${label(hits[0])}`);
            put();
            return;
          }
          // Plusieurs réponses, ou aucune : la palette montre les candidates sous ces mots ; rien n'est inséré.
          settle("");
          open();
          input.value = words;
          filter();
        });
      }
      // `guess` : le modèle l'a choisi, la page le dit (`true`) ; ou la phrase a été dite (`"aloud"`).
      // `over` : le geste ne change rien de lui-même, il place le curseur ; la suite est à la personne.
      // `besides` : ce que la phrase disait de plus, laissé de côté.
      function propose(says, act, guess, over, besides = "") {
        settle("");
        const what = `${guess === true ? bar.dataset.guess : bar.dataset.understood} ${says}`;
        requestAnimationFrame(() => (heard.textContent = besides ? `${what}. ${besides}` : what));
        confirm.hidden = false;
        awaiting = { says, act, over };
        // Le focus ne saute à Valider que si l'agent est resté dans la barre : ailleurs, sa frappe suivante ne
        // doit pas valider un geste à son insu. Jamais pour le modèle, qui répond quand il veut : une Entrée d'impatience validerait.
        if (document.activeElement === said && !guess) validate.focus();
      }
      // « Passer à » un nom : un des collègues que la page propose déjà ; sans nom, rendre la demande à l'équipe.
      const parts = (text) => fold(text).split(/[^\p{L}\p{N}]+/u).filter(Boolean);
      function pass(words, done, guess) {
        const wanted = parts(words);
        const forms = Array.from(document.querySelectorAll('form[id^="pass-"]')).filter(
          (form) => (form.id === "pass-none") === (wanted.length === 0),
        );
        if (!document.getElementById("triage-assignee") || (wanted.length === 0 && forms.length === 0)) {
          return settle(bar.dataset.absent ?? "");
        }
        const fits = (name, same) => wanted.every((word) => parts(name).some((part) => same(part, word)));
        const named = (same) => forms.filter((form) => fits(form.querySelector("button bdi")?.textContent ?? "", same));
        const equal = (part, word) => part === word;
        const starts = (part, word) => part.startsWith(word);
        // Qui a déjà la demande n'est pas dans le menu : le dire, plutôt que « personne de ce nom » ou un nom voisin.
        const holder = document.getElementById("triage-assignee")?.dataset.holder ?? "";
        const held = (same) => wanted.length > 0 && holder !== "" && fits(holder, same);
        const whole = named(equal);
        const hits = whole.length > 0 ? whole : held(equal) ? [] : named(starts);
        if (hits.length === 0 && held(starts)) return settle(`${bar.dataset.held} ${holder}`);
        if (hits.length !== 1) return settle((hits.length > 1 ? bar.dataset.several : bar.dataset.nobody) ?? "");
        done();
        const [{ id }] = hits;
        const name = hits[0].querySelector("button")?.textContent?.trim() ?? "";
        propose(wanted.length > 0 ? `${bar.dataset.pass} ${name}` : name, () => {
          const button = document.getElementById(id)?.querySelector("button");
          button?.click();
          return !!button;
        }, guess);
      }
      // `text` : la phrase envoyée. Comprise, elle quitte le champ (sauf si l'agent l'a déjà changée) ; pas comprise,
      // elle y reste pour être reformulée.
      function understood(data, text, aloud) {
        const guess = data?.guess === true || (aloud && "aloud");
        const done = () => {
          if (!aloud && said.value.trim() === text) {
            said.value = "";
            said.removeAttribute("dir");
          }
        };
        // Une réponse écrite avec les mots dictés (P1-T25c) : proposée dans le champ, la personne relit et envoie.
        if (data?.kind === "told") {
          if (spoken !== version()) return settle(bar.dataset.changed ?? "");
          if (!field || !note) return settle(bar.dataset.absent ?? "");
          const words = String(data.text ?? "");
          const place = () => {
            if (inserting) return false;
            reveal(field);
            field.focus();
            append(words, bar.dataset.told ?? "");
            return true;
          };
          done();
          // La personne a repris sa réponse pendant ce temps : rien ne se glisse sous sa frappe, ni sous « Envoyer ». Le texte attend Valider,
          // comme tout ce qui a été dit à voix haute.
          if (aloud || inserting || field.value !== written || !bar.contains(document.activeElement)) return propose(words, place, true);
          place();
          settle(bar.dataset.told ?? "");
          if (narrow.matches) hide();
          return;
        }
        if (data?.kind === "untold") {
          settle(bar.dataset.untold ?? "");
          return void (field && !aside() && reveal(field));
        }
        const waits = guess || data?.kind === "act" || data?.kind === "pass";
        if (waits && spoken !== version()) return settle(bar.dataset.changed ?? "");
        if (data?.kind === "refused") return settle(bar.dataset.refused ?? "");
        if (data?.kind === "prepare") {
          done();
          return prepare(String(data.words ?? ""), aloud);
        }
        if (data?.kind === "pass") return pass(String(data.words ?? ""), done, guess);
        // L'adresse vient de notre serveur ; elle reste sur ce site quoi qu'il arrive.
        if (data?.kind === "go" && /^\/(?!\/)/.test(String(data.href))) {
          const leave = () => {
            window.location.assign(data.href);
            return true;
          };
          if (guess) return done(), propose(String(data.name || text), leave, guess);
          settle(""); // la phrase reste : l'agent peut refuser de quitter une page non enregistrée
          leave();
          return;
        }
        if (data?.kind === "unread") {
          return settle((data.why === "budget" ? bar.dataset.spent : data.why === "busy" ? bar.dataset.busy : data.why === "refused" ? bar.dataset.unwritten : bar.dataset.unread) ?? "");
        }
        const option = typeof data?.target === "string" ? document.getElementById(data.target) : null;
        if (!option) return settle((data?.kind === "unknown" ? bar.dataset.unknown : bar.dataset.absent) ?? "");
        done();
        if (data.kind === "act" || guess) {
          return propose(label(option), () => {
            // La page a pu être relue : la commande du même nom.
            const now = document.getElementById(option.id);
            // Une vue n'a pas de cible : elle porte son adresse.
            const there = now && (now.dataset.run === "go" || document.querySelector(now.dataset.target));
            if (there) run(now);
            return !!there;
          }, guess, option.dataset.run === "focus", data.timed === true ? bar.dataset.timed : "");
        }
        // Rien n'a changé : le curseur attend la personne au bon endroit. Une vue s'ouvre, elle se voit.
        settle(option.dataset.run === "go" ? "" : `${bar.dataset.over} ${label(option)}`);
        run(option);
        // Le curseur est parti dans la page (répondre) : sur un écran étroit, le panneau le cacherait.
        if (narrow.matches && !bar.contains(document.activeElement)) hide();
      }
      bar.addEventListener("submit", (event) => {
        event.preventDefault();
        const text = said.value.trim();
        if (!text || busy) return;
        quiet(); // un ordre tapé l'emporte sur une voix en cours
        settle(""); // la proposition d'avant ne vaut pas pour la page d'aujourd'hui
        busy = true;
        const mine = ++asked;
        spoken = aloud ? seen : version();
        written = field?.value;
        const stop = (reading = new AbortController());
        const spokenAloud = aloud || text === dictated; // renvoyée telle quelle, elle peut porter la même erreur
        const token = document.querySelector('meta[name="csrf-token"]')?.content ?? "";
        let late;
        const ask = (url, number) =>
          fetch(url, {
            method: "POST",
            headers: {
              "HX-CSRF": token,
              Accept: "application/json",
              "Content-Type": "application/x-www-form-urlencoded;charset=UTF-8",
            },
            body: new URLSearchParams(number ? { texte: text, demande: number } : { texte: text }),
            credentials: "same-origin",
            redirect: "error",
            signal: stop.signal,
          }).then((res) => (res.ok ? res.json() : Promise.reject(res.status)));
        ask(bar.dataset.url)
          .then((data) => {
            // Les tables n'ont rien reconnu : le modèle lit la phrase (P1-T25b), ce qui peut prendre une minute.
            const tells = data?.kind === "tell";
            if ((data?.kind !== "ask" && !tells) || mine !== asked) return data;
            const number = /^\/c\/([^/]+)$/.exec(window.location.pathname)?.[1];
            if (tells && (!field || !number)) return { kind: "absent" };
            settle((tells ? bar.dataset.writing : bar.dataset.reading) ?? "");
            confirm.hidden = false; // Annuler seul
            validate.hidden = true;
            late = setTimeout(() => stop.abort(), 70_000); // le serveur rend la main en une minute
            return tells ? ask(`${bar.dataset.url}/ecrire`, number) : ask(`${bar.dataset.url}/ia`);
          })
          .then((data) => {
            if (mine === asked) understood(data, text, spokenAloud);
          })
          .catch(() => {
            if (mine === asked) settle(bar.dataset.failed ?? "");
          })
          .finally(() => {
            clearTimeout(late);
            // Une phrase abandonnée ne libère pas la suivante.
            if (reading === stop) busy = false;
          });
      });
      // `waqf-voix.js` : ce qu'il fait (`state`), puis la phrase entendue (`said`), lue comme une phrase tapée.
      bar.addEventListener("voix", (event) => {
        const { state, said: words, begins } = event.detail;
        forget();
        if (begins) seen = version();
        if (words === undefined) return settle(state);
        said.value = dictated = words.trim();
        said.dir = "auto";
        aloud = true;
        bar.requestSubmit();
        aloud = false;
      });
      validate.addEventListener("click", () => {
        const order = awaiting;
        if (!order) return;
        quiet();
        if (said.value.trim() === dictated) {
          said.value = "";
          said.removeAttribute("dir");
        }
        said.focus(); // Valider disparaît : le focus revient au champ avant que le geste agisse
        // Le geste a pu disparaître entre-temps ; et c'est la page qui dit s'il est fait (il peut demander une confirmation).
        // Quelqu'un d'autre a touché la demande depuis : l'agent la relit et redit son ordre.
        if (spoken !== version()) return settle(bar.dataset.changed ?? "");
        const did = order.act();
        settle(did ? `${order.over ? bar.dataset.over : bar.dataset.asked} ${order.says}` : (bar.dataset.absent ?? ""));
        // Parti dans la page, le curseur y reste ; sinon il revient où il était.
        if (did && narrow.matches) bar.contains(document.activeElement) ? show(false) : hide();
      });
      const cancel = () => {
        drop();
        settle("");
        said.focus();
      };
      document.getElementById("parole-annuler")?.addEventListener("click", cancel);
      for (const example of bar.querySelectorAll("[data-exemple]")) {
        example.addEventListener("click", () => {
          said.value = example.textContent ?? "";
          said.dir = "auto";
          said.focus();
        });
      }
      const close = () => {
        drop();
        settle("");
        show(false);
      };
      opener.addEventListener("click", () => (bar.hidden ? show(true, opener) : close()));
      document.getElementById("parole-fermer")?.addEventListener("click", close);
      document.addEventListener("keydown", (event) => {
        const key = event.key.toLowerCase();
        const isJ = key === "j" || (!/^[a-z]$/.test(key) && event.code === "KeyJ");
        if (!isJ || !(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || event.isComposing) return;
        event.preventDefault(); // pas les téléchargements du navigateur
        if (document.querySelector("dialog[open]")) return;
        if (bar.hidden || !bar.contains(document.activeElement)) show(true);
        else close();
      });
      // Échap dans le panneau (champ ou gestes) : rien n'est fait, même pour une phrase encore en lecture.
      // Sans rien à annuler, il se ferme.
      bar.addEventListener("keydown", (event) => {
        if (event.key !== "Escape") return;
        event.preventDefault(); // cet Échap ne ferme pas aussi le panneau
        if (awaiting || busy) return cancel();
        close();
      });
    }
    // L'avertissement d'une insertion s'efface quand l'agent vide le champ ; après l'envoi, la page relue le retire.
    field?.addEventListener("input", (event) => {
      if (note && field instanceof HTMLTextAreaElement && !field.value) note.textContent = "";
      if (!applying && ["historyUndo", "historyRedo"].includes(event.inputType)) {
        const seen = texts.findLast(({ text }) => text === field.value);
        if (seen) carry(seen.files);
      }
      if (!proposal || applying) return;
      // Ctrl Z jusqu'au texte d'avant l'insertion : comme Écarter, les actions en file de la macro repartent aussi.
      if (event.inputType === "historyUndo" && field.value === proposal.text) {
        restoreChips(proposal.chips);
      }
      adopt();
    });
    input.addEventListener("input", filter);
    input.addEventListener("keydown", (event) => {
      if (event.isComposing) return;
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        move(event.key === "ArrowDown" ? 1 : -1);
        event.preventDefault();
      } else if (
        (event.key === "ArrowLeft" || event.key === "ArrowRight") &&
        !(event.shiftKey || event.ctrlKey || event.altKey || event.metaKey)
      ) {
        // Sur une réponse à plusieurs langues, ← → changent la langue ; ailleurs, le curseur du champ bouge.
        const current = options.find((option) => option.getAttribute("aria-selected") === "true");
        if (current?.dataset.run === "insert" && shift(current, event.key)) event.preventDefault();
      } else if (event.key === "Enter") {
        const current = options.find((option) => option.getAttribute("aria-selected") === "true");
        if (current) run(current);
        event.preventDefault();
      }
    });
    dialog.addEventListener("click", (event) => {
      const option = event.target instanceof Element ? event.target.closest('[role="option"]') : null;
      const mark = event.target instanceof Element ? event.target.closest(".lg [data-lang]") : null;
      // Un clic sur une case de langue prend cette langue, sans insérer : Entrée ou un clic sur le titre insère.
      if (option && !option.hidden && mark instanceof HTMLElement) {
        activate(option);
        say(option, choose(option, mark.dataset.lang ?? ""));
        input.focus();
      } else if (option && !option.hidden) run(option);
      else if (event.target === dialog) dialog.close(); // clic sur le fond
    });
  });
})();
