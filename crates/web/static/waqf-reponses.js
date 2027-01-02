// Filtre de la liste des réponses types (P1-T30) : les titres qui contiennent tous les mots tapés, sans casse ni accents. La liste est
// déjà entière dans la page ; sans ce script, le champ reste caché.
"use strict";
document.addEventListener("DOMContentLoaded", () => {
  const field = document.getElementById("reponses-filtre");
  if (!field) return;
  // Le compte est dans la clé : la déconnexion, ou un autre compte, efface ce texte comme les autres (`waqf-compose.js`).
  const KEPT = `waqf.reponses-filtre:${document.querySelector(".rail")?.dataset.agent ?? ""}:`;
  const said = document.getElementById("reponses-trouvees");
  const fold = (text) => text.normalize("NFD").replace(/[\p{M}\u0640]/gu, "").replace(/\u0671/g, "\u0627").toLowerCase();
  const rows = [...document.querySelectorAll(".file .conversation")].map((row) => [row, fold(row.querySelector(".conv-name").textContent)]);
  const filter = () => {
    const words = fold(field.value).split(/\s+/).filter(Boolean);
    let found = 0;
    for (const [row, title] of rows) {
      row.hidden = !words.every((word) => title.includes(word));
      if (!row.hidden) found += 1;
    }
    said.textContent = !words.length ? "" : found ? `${said.dataset.some} : ${found}` : said.dataset.none;
    sessionStorage.setItem(KEPT, field.value);
  };
  // Ouvrir une réponse recharge la page : le filtre reste. Venir d'ailleurs repart de la liste entière.
  const from = document.referrer && new URL(document.referrer);
  const back = performance.getEntriesByType("navigation")[0]?.type === "back_forward";
  if (back || (from && from.origin === location.origin && from.pathname.startsWith("/responses"))) field.value = sessionStorage.getItem(KEPT) ?? "";
  field.closest("p").hidden = false;
  filter();
  document.querySelector(".file .conversation[aria-current]:not([hidden])")?.scrollIntoView({ block: "nearest" });
  field.addEventListener("input", filter);
  // Entrée ouvre la première réponse trouvée ; Échap vide le champ (`type="search"`).
  field.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.isComposing && field.value.trim()) rows.find(([row]) => !row.hidden)?.[0].querySelector(".conv-name").click();
  });
});
