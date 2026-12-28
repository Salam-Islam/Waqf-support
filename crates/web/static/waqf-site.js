// Site inventé qui montre le bot (P5-T5e) : le bouton « Aide », sa fenêtre et la taille de l'écran, comme `waqf-bouton.js` sur un vrai site.
// Le bot est dans le cadre isolé de l'aperçu : il ne peut que dire quelle langue vient d'être choisie, ou Échap (`waqf-apercu.js`).
"use strict";
{
  const byId = (id) => document.getElementById(id);
  const [site, page, open, veil, panel, frame] = ["site", "site-page", "aide-ouvre", "aide-voile", "aide", "aide-bot"].map(byId);
  const ask = (lang) => {
    const address = new URL(frame.dataset.src, location.href);
    if (lang) {
      address.searchParams.set("lang", lang);
      address.searchParams.delete("ask");
    }
    frame.src = address;
  };
  const close = () => panel.close();
  open.hidden = byId("tailles").hidden = false;
  open.addEventListener("click", () => {
    // Chargé au premier clic, puis gardé : la conversation reste où elle en était.
    if (!frame.src) ask();
    page.inert = true;
    open.hidden = true;
    veil.hidden = false;
    panel.show();
    frame.focus();
  });
  // La page du cadre arrive après lui : le clavier y revient, sauf s'il est déjà sur « Fermer ».
  frame.addEventListener("load", () => {
    if (panel.open && document.activeElement !== byId("aide-ferme")) frame.focus();
  });
  panel.addEventListener("close", () => {
    page.inert = false;
    veil.hidden = true;
    open.hidden = false;
    open.focus();
  });
  byId("aide-ferme").addEventListener("click", close);
  veil.addEventListener("click", close);
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && panel.open) close();
  });
  // Seulement une langue offerte par le site, dite par ce cadre.
  addEventListener("message", ({ source, data }) => {
    if (source !== frame.contentWindow) return;
    if (data === "waqf-fermer" && panel.open) close();
    if ([...site.querySelectorAll(".site-tete a")].some((link) => link.lang === data)) ask(data);
  });
  byId("tailles").addEventListener("click", ({ target }) => {
    const size = target.dataset.taille;
    if (!size) return;
    site.dataset.taille = size;
    for (const button of byId("tailles").children) button.setAttribute("aria-pressed", button === target);
  });
}
