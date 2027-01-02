// Petites aides des pages de réglages (P1-T27e). Rien ici n'enregistre ni ne décide : sans ce script, les pages marchent pareil ; seul un nombre refusé sous un repli
// fermé demande alors d'ouvrir le repli soi-même.
document.addEventListener("DOMContentLoaded", () => {
  const day = new Intl.NumberFormat(`${document.documentElement.lang}-u-nu-latn`, { style: "unit", unit: "day", unitDisplay: "long" });
  // « Soit 7 jours. » : seulement des jours pleins ; 36 heures restent des heures.
  const say = (place) => {
    const hours = Number(document.getElementById(place.dataset.pour)?.value);
    const text = hours > 0 && hours % 24 === 0 ? place.dataset.dit.replace("#", day.format(hours / 24)) : "";
    if (place.textContent !== text) place.textContent = text;
  };
  const sayAll = () => document.querySelectorAll("[data-pour]").forEach(say);
  // Un lien direct vers un champ rangé ouvre son repli : tous les navigateurs ne le font pas seuls.
  const reveal = () => {
    const target = document.getElementById(location.hash.slice(1));
    const fold = target?.closest("details:not([open])");
    if (!fold) return;
    fold.open = true;
    target.scrollIntoView();
  };
  sayAll();
  reveal();
  // L'enregistrement remplace la page : on écoute le document.
  document.addEventListener("htmx:after:swap", sayAll);
  // Au retour arrière, le navigateur remet la saisie après le chargement.
  window.addEventListener("pageshow", sayAll);
  window.addEventListener("hashchange", reveal);
  document.addEventListener("input", ({ target }) => {
    const place = target.id && document.querySelector(`[data-pour="${target.id}"]`);
    if (place) say(place);
  });
  // Un nombre refusé par le navigateur sous un repli fermé : le repli s'ouvre, sinon l'envoi serait bloqué sans rien dire (P1-T29).
  document.addEventListener("invalid", ({ target }) => { if (target.closest("details")) target.closest("details").open = true; }, true);
  // Plusieurs formulaires sur une page : le bouton plein est celui de ce qui vient de changer, pas encore enregistré (P1-T29).
  for (const name of ["input", "change"]) {
    document.addEventListener(name, ({ target }) => target.closest?.(".reglages-form")?.setAttribute("data-modifie", ""));
  }
  // Le code d'une étiquette, d'un produit ou d'une page se propose d'après son libellé (P1-T30), tant que le champ est vide ou porte
  // encore la dernière proposition : ce que la personne a écrit, même repris d'un brouillon, n'est jamais remplacé. Un libellé sans
  // lettre latine ne propose rien. `data-code-de` : les champs à lire, le premier rempli compte.
  const codeOf = (text, most) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase().replaceAll("œ", "oe").replaceAll("æ", "ae").replaceAll("ß", "ss").replace(/[^a-z0-9]+/g, "-").slice(0, most).replace(/^-|-$/g, "");
  document.addEventListener("input", ({ target }) => {
    const code = target.form?.querySelector("[data-code-de]");
    const from = code?.dataset.codeDe.split(" ");
    if (!from?.includes(target.name) || (code.value && code.value !== code.dataset.propose)) return;
    code.value = code.dataset.propose = from.map((name) => codeOf(target.form.elements[name].value, code.maxLength)).find(Boolean) ?? "";
    // Un brouillon gardé (article) suit la saisie, même faite par ce script.
    code.dispatchEvent(new Event("input", { bubbles: true }));
  });
  // Le nom du fichier choisi, que le bouton du navigateur ne montre plus.
  document.addEventListener("change", ({ target }) => {
    const name = target.type === "file" && target.closest(".fichier")?.querySelector("bdi");
    if (name) name.textContent = target.files[0]?.name ?? "";
  });
});
