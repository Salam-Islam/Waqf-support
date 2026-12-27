// Aperçu du bot (P5-T9), dans son cadre isolé : il ne peut pas demander une autre langue lui-même (ni session, ni appel). Il dit à
// l'éditeur laquelle a été choisie, et rien d'autre ; `waqf-editeur.js` recharge le cadre.
document.addEventListener("click", (event) => {
  const link = event.target.closest("#langue a[href^='?']");
  if (!link) return;
  event.preventDefault();
  parent.postMessage(link.lang, "*");
});
