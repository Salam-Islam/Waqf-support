// Page « Demandes » (P1-T21e1, SPEC F-SEARCH-2) : l'aperçu suit la ligne choisie, au clavier ou à la souris ; « / » va
// au champ, ↑ ↓ (ou j k) passent d'une ligne à l'autre, Entrée ouvre (lien natif), Échap revient à ma file. Sans ce
// script, la page marche : l'aperçu montre la première demande et chaque ligne est un lien. Le texte de l'aperçu est
// copié d'un `<template>` déjà échappé par le serveur, jamais par innerHTML.
"use strict";
(() => {
  document.addEventListener("DOMContentLoaded", () => {
    const page = document.querySelector("main.recherche");
    const field = document.getElementById("search-q");
    const body = document.getElementById("apercu-body");
    const name = document.getElementById("apercu-name");
    const count = document.getElementById("apercu-count");
    const open = document.getElementById("apercu-open");
    if (!page || !(field instanceof HTMLInputElement)) return;
    const show = (row) => {
      const source = document.getElementById(row.dataset.apercu || "");
      if (!(source instanceof HTMLTemplateElement) || !body || !name || !count || !open) return;
      body.replaceChildren(source.content.cloneNode(true));
      name.textContent = source.dataset.name || "";
      count.textContent = source.dataset.count || "";
      open.setAttribute("href", row.getAttribute("href") || "");
      for (const other of page.querySelectorAll(".res.ici")) other.classList.remove("ici");
      row.classList.add("ici");
    };
    const rows = () => Array.from(page.querySelectorAll("a.res")).filter((a) => a.getClientRects().length > 0);
    page.addEventListener("focusin", (event) => {
      if (event.target instanceof HTMLAnchorElement && event.target.classList.contains("res")) show(event.target);
    });
    // La souris ne compte que si elle bouge vraiment : un défilement au clavier passe des lignes sous un pointeur immobile.
    let last = "";
    page.addEventListener("pointermove", (event) => {
      const at = `${event.screenX},${event.screenY}`;
      if (at === last) return;
      last = at;
      const row = event.target instanceof Element ? event.target.closest("a.res") : null;
      if (row instanceof HTMLAnchorElement) show(row);
    });
    // Touches seules (j, k, /) coupées dans l'aide des raccourcis (WCAG 2.1.4) : même réglage que waqf-keys.js.
    const single = () => {
      try {
        return window.localStorage.getItem("waqf.shortcuts") !== "off";
      } catch {
        return true;
      }
    };
    const move = (step) => {
      const list = rows();
      if (list.length === 0) return false;
      const at = list.indexOf(document.activeElement);
      const next = at < 0 ? (step > 0 ? 0 : list.length - 1) : Math.min(Math.max(at + step, 0), list.length - 1);
      list[next].focus();
      list[next].scrollIntoView({ block: "nearest" });
      return true;
    };
    document.addEventListener("keydown", (event) => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || event.isComposing) return;
      if (document.querySelector("dialog[open]")) return;
      const typing = event.target instanceof Element && event.target.closest("input, textarea, select");
      let acted = false;
      if (event.key === "Escape") {
        // Dans le champ rempli, Échap le vide ; ailleurs, retour à ma file.
        if (typing && field.value !== "") field.value = "";
        else window.location.assign(page.dataset.back || "/inbox");
        acted = true;
      } else if (event.key === "ArrowDown" && (!typing || event.target === field)) {
        acted = move(1);
      } else if (event.key === "ArrowUp" && !typing) {
        acted = move(-1);
      } else if (!typing && single() && (event.key === "j" || event.key === "k")) {
        acted = move(event.key === "j" ? 1 : -1);
      } else if (!typing && single() && event.key === "/") {
        field.focus();
        field.select();
        acted = true;
      }
      if (acted) event.preventDefault();
    });
  });
})();
