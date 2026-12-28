// Aperçu du bot (P5-T9, P5-T7), dans son cadre isolé : il ne peut pas demander une autre langue lui-même (ni session, ni appel). Il dit à
// l'éditeur laquelle a été choisie, et les blocs de l'écran montré ; l'éditeur lui dit quel bloc montrer (`waqf-editeur.js`). Et Échap ; rien d'autre.
"use strict";
{
  document.addEventListener("click", (event) => {
    const link = event.target.closest("#langue a[href^='?']");
    if (!link) return;
    event.preventDefault();
    parent.postMessage(link.lang, "*");
  });
  const tell = () => {
    const screen = document.getElementById(location.hash.slice(1)) ?? document.getElementById(document.getElementById("langue") ? "langue" : "e0");
    parent.postMessage({ blocs: screen?.dataset.blocs ?? "", langue: screen?.id === "langue" ? "" : document.documentElement.lang }, "*");
  };
  // Le premier écran où ce bloc se montre ; un bloc que le visiteur ne voit pas (Début, classement) ne change rien.
  const show = (block) => {
    const screen = /^\d+$/.test(block) && document.querySelector(`.ecran[data-blocs~="${block}"]`);
    if (!screen) return;
    // Le clavier reste dans l'éditeur : l'écran ne le prend que si le visiteur l'a choisi lui-même.
    screen.removeAttribute("tabindex");
    document.documentElement.dataset.suit = "";
    document.dispatchEvent(new CustomEvent("waqf-ecran", { detail: screen.id }));
  };
  // Il l'a choisi : l'écran suivant prend le clavier, comme sur la page publique.
  document.addEventListener("click", () => {
    delete document.documentElement.dataset.suit;
    for (const screen of document.querySelectorAll(".ecran")) screen.tabIndex = -1;
  }, true);
  // Sur le site inventé (`waqf-site.js`), Échap ferme la fenêtre, comme sur un vrai site ; l'éditeur l'ignore.
  addEventListener("keydown", (event) => event.key === "Escape" && !event.isComposing && parent.postMessage("waqf-fermer", "*"));
  addEventListener("hashchange", tell);
  addEventListener("message", ({ source, data }) => {
    if (source === parent && typeof data === "string") show(data);
  });
  show(new URLSearchParams(location.search).get("block") ?? "");
  tell();
}
