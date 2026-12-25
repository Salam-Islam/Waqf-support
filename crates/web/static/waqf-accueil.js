// Accueil du cadre (P3-T5) : dans un cadre, deux mots sans aucune donnée pour le bouton du site (`waqf-bouton.js`) : rien à garder
// (la page repart à neuf à la prochaine ouverture) et Échap. La page marche sans ce script.
(() => {
  if (parent === window) return;
  const tell = (word) => parent.postMessage(word, "*");
  // Dans un champ rempli, Échap l'efface d'abord, comme partout.
  addEventListener("keydown", (event) => event.key === "Escape" && !event.isComposing && !event.target.value && tell("waqf-fermer"));
  tell("waqf-accueil");
})();
