// Éditeur du bot (P5-T5a), en lecture : le bloc choisi et son panneau. Le serveur a déjà tout écrit dans la page (`#fiche-N`) ;
// ce script montre et cache. Le dessin est à `waqf-canevas.js`.
"use strict";
{
  const byId = (id) => document.getElementById(id);
  const panel = byId("reglage");
  const blocks = [...document.querySelectorAll(".bloc")];
  const sheets = [...panel.querySelectorAll("section")];
  const idOf = (block) => block.id.slice("bloc-".length);
  let chosen = null;

  const choose = (id, read) => {
    chosen = id;
    for (const block of blocks) block.setAttribute("aria-selected", idOf(block) === id);
    for (const sheet of sheets) sheet.hidden = sheet.id !== `fiche-${id}`;
    panel.hidden = false;
    panel.scrollTop = 0;
    // Le panneau vient de prendre de la place au dessin ; sur un petit écran, il le remplace, et le clavier y va aussi.
    byId(`bloc-${id}`).scrollIntoView({ block: "nearest", inline: "nearest" });
    if (read || !byId(`bloc-${id}`).getClientRects().length) byId(`fiche-${id}`).focus();
  };
  const close = () => {
    panel.hidden = true;
    byId(`bloc-${chosen}`).focus();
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
  document.querySelector(".etabli").addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !panel.hidden) close();
  });
  panel.addEventListener("click", ({ target }) => {
    const to = target.closest("[data-vers]");
    if (to) choose(to.dataset.vers, true);
  });
}
