// Page « Demandes » (P1-T21e1, SPEC F-SEARCH-2) : l'aperçu suit la ligne choisie, au clavier ou à la souris ; « / » va
// au champ, ↑ ↓ (ou j k) passent d'une ligne à l'autre, Entrée ouvre (lien natif), Échap revient à ma file. Sans ce
// script, la page marche : l'aperçu montre la première demande et chaque ligne est un lien. Le texte de l'aperçu est
// copié d'un `<template>` déjà échappé par le serveur, jamais par innerHTML. Gestes en lot (P1-T21e2) : une demande de
// plusieurs groupes est cochée partout à la fois, le titre des gestes dit combien sont cochées, `x` coche la ligne choisie.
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
    // Toutes les cases, copies comprises (une seule par demande porte `name="pick"` et part avec le geste).
    const picks = () => Array.from(page.querySelectorAll("input.pick"));
    const counted = document.getElementById("lot-compte");
    const recount = () => {
      if (counted) counted.textContent = String(new Set(picks().filter((p) => p.checked).map((p) => p.value)).size);
    };
    page.addEventListener("change", (event) => {
      const box = event.target;
      if (!(box instanceof HTMLInputElement) || !box.classList.contains("pick")) return;
      for (const twin of picks()) if (twin.value === box.value) twin.checked = box.checked;
      recount();
    });
    recount();
    // Restauration du navigateur (retour arrière) : les cases reviennent après DOMContentLoaded.
    window.addEventListener("pageshow", recount);
    const toggle = () => {
      const row = document.activeElement instanceof Element ? document.activeElement.closest(".ligne") : null;
      const box = (row || page.querySelector(".res.ici")?.closest(".ligne"))?.querySelector("input.pick");
      if (!(box instanceof HTMLInputElement)) return false;
      box.checked = !box.checked;
      box.dispatchEvent(new Event("change", { bubbles: true }));
      return true;
    };
    const rows = () => Array.from(page.querySelectorAll("a.res")).filter((a) => a.getClientRects().length > 0);
    page.addEventListener("focusin", (event) => {
      if (event.target instanceof HTMLAnchorElement && event.target.classList.contains("res")) show(event.target);
      // La case d'une ligne montre aussi sa demande.
      const row = event.target instanceof HTMLInputElement ? event.target.closest(".ligne")?.querySelector("a.res") : null;
      if (row instanceof HTMLAnchorElement) show(row);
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
    // Clavier qui n'écrit pas en lettres latines (arabe) : la touche de la même place sur un clavier latin, comme waqf-keys.js.
    const keyOf = (event) => {
      if (/^[\x00-\x7f]/.test(event.key) || event.shiftKey) return event.key;
      return event.code === "Slash" ? "/" : (/^Key([A-Z])$/.exec(event.code)?.[1].toLowerCase() ?? event.key);
    };
    const move = (step) => {
      const list = rows();
      if (list.length === 0) return false;
      const active = document.activeElement;
      const from = active instanceof Element ? active.closest(".ligne")?.querySelector("a.res") || active : active;
      const at = list.indexOf(from);
      const next = at < 0 ? (step > 0 ? 0 : list.length - 1) : Math.min(Math.max(at + step, 0), list.length - 1);
      list[next].focus();
      list[next].scrollIntoView({ block: "nearest" });
      return true;
    };
    document.addEventListener("keydown", (event) => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || event.isComposing) return;
      if (document.querySelector("dialog[open]")) return;
      // Une case cochée n'est pas un champ de saisie : les flèches, j, k et x y restent actives.
      const typing = event.target instanceof Element && event.target.closest('input:not([type="checkbox"]), textarea, select');
      const key = keyOf(event);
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
      } else if (!typing && single() && (key === "j" || key === "k")) {
        acted = move(key === "j" ? 1 : -1);
      } else if (!typing && single() && key === "x") {
        acted = toggle();
      } else if (!typing && single() && key === "/") {
        field.focus();
        field.select();
        acted = true;
      }
      if (acted) event.preventDefault();
    });
  });
})();
