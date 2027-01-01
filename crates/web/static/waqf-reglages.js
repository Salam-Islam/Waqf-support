// Petites aides des pages de réglages (P1-T27e). Rien ici n'enregistre ni ne décide : sans ce script, les pages marchent pareil.
document.addEventListener("DOMContentLoaded", () => {
  const day = new Intl.NumberFormat(document.documentElement.lang, { style: "unit", unit: "day", unitDisplay: "long" });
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
  window.addEventListener("hashchange", reveal);
  document.addEventListener("input", ({ target }) => {
    const place = target.id && document.querySelector(`[data-pour="${target.id}"]`);
    if (place) say(place);
  });
  // Nom du mot de passe d'une boîte qu'on ajoute : l'adresse entière, car deux boîtes « contact » ne partagent pas leur mot de passe.
  // Un nom tapé à la main n'est jamais remplacé.
  let proposed = "";
  document.addEventListener("change", ({ target }) => {
    if (target.type === "file") {
      const name = target.closest(".fichier")?.querySelector("bdi");
      if (name) name.textContent = target.files[0]?.name ?? "";
    }
    const secret = target.name === "address" && target.form?.elements.secret;
    if (!secret || ![proposed, ""].includes(secret.value)) return;
    const name = `mailbox-${target.value.trim().toLowerCase().replace(/[^a-z0-9_.-]+/g, "-").replace(/^[.-]+/, "")}`;
    proposed = target.validity.valid && target.value.includes("@") && name.length <= 64 ? name : "";
    secret.value = proposed;
  });
});
