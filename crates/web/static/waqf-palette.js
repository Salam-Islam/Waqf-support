// Palette de commandes (Ctrl K ou Cmd K), DESIGN §6. Le serveur décide de la liste (`#palette`) : une option désigne par
// `data-target` un élément DÉJÀ présent dans la page, et `data-run` dit quoi en faire (« click » ou « focus »). La palette
// ne crée aucune action : si l'élément manque, rien ne se passe. Elle ne dépend pas du réglage « raccourcis désactivés »
// (un raccourci à modificateur n'est pas concerné par WCAG 2.1.4) et s'ouvre aussi depuis un champ de saisie.
"use strict";
(() => {
  const MAX_WORDS = 8;
  // Sans casse ni accents : « reso » trouve « Résoudre ».
  const fold = (text) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();

  document.addEventListener("DOMContentLoaded", () => {
    const dialog = document.getElementById("palette");
    const input = document.getElementById("palette-input");
    const status = document.getElementById("palette-status");
    if (!(dialog instanceof HTMLDialogElement) || !(input instanceof HTMLInputElement) || !status) return;
    const options = Array.from(dialog.querySelectorAll('[role="option"]'));
    const groups = Array.from(dialog.querySelectorAll('[role="group"]'));
    const shown = () => options.filter((option) => !option.hidden);

    function activate(option) {
      for (const other of options) other.setAttribute("aria-selected", String(other === option));
      if (option) input.setAttribute("aria-activedescendant", option.id);
      else input.removeAttribute("aria-activedescendant");
      option?.scrollIntoView({ block: "nearest" });
    }

    function filter() {
      const words = fold(input.value).split(/\s+/).filter(Boolean).slice(0, MAX_WORDS);
      for (const option of options) {
        const label = fold(option.querySelector(".palette-label")?.textContent ?? "");
        option.hidden = !words.every((word) => label.includes(word));
      }
      for (const group of groups) group.hidden = !group.querySelector('[role="option"]:not([hidden])');
      const left = shown();
      status.textContent = left.length === 0 ? (status.dataset.empty ?? "") : "";
      activate(left[0] ?? null);
    }

    // Flèches : l'option suivante ou précédente parmi les visibles, en bouclant.
    function move(step) {
      const left = shown();
      if (left.length === 0) return;
      const at = left.findIndex((option) => option.getAttribute("aria-selected") === "true");
      const next = at < 0 ? (step > 0 ? 0 : left.length - 1) : (at + step + left.length) % left.length;
      activate(left[next]);
    }

    // La palette se ferme d'abord (le focus revient où il était), puis l'élément désigné agit.
    function run(option) {
      const target = option.dataset.target ? document.querySelector(option.dataset.target) : null;
      dialog.close();
      if (!(target instanceof HTMLElement)) return;
      if (option.dataset.run === "click") target.click();
      else if (option.dataset.run === "focus") {
        // Un champ rangé dans un panneau replié (les filtres de la liste) ne prend pas le focus : le panneau s'ouvre d'abord.
        const panel = target.closest("details");
        if (panel) panel.open = true;
        target.focus();
      }
    }

    function open() {
      if (dialog.open || document.querySelector("dialog[open]")) return;
      input.value = "";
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
    document.getElementById("palette-open")?.addEventListener("click", open);
    input.addEventListener("input", filter);
    input.addEventListener("keydown", (event) => {
      if (event.isComposing) return;
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        move(event.key === "ArrowDown" ? 1 : -1);
        event.preventDefault();
      } else if (event.key === "Enter") {
        const current = options.find((option) => option.getAttribute("aria-selected") === "true");
        if (current) run(current);
        event.preventDefault();
      }
    });
    dialog.addEventListener("click", (event) => {
      const option = event.target instanceof Element ? event.target.closest('[role="option"]') : null;
      if (option && !option.hidden) run(option);
      else if (event.target === dialog) dialog.close(); // clic sur le fond
    });
  });
})();
