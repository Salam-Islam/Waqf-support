// Extension htmx de Waqf Support : compatibilité avec la CSP stricte (SECURITY §5, PLAN P0-T7).
// - Trusted Types : politique « htmx ». Le HTML vient du serveur (askama échappe tout) ; un script reçu n'est jamais exécuté.
// - Aucune évaluation de code (hx-on, valeurs « js: ») : équivalent de `allowEval=false`, réglage absent de htmx 4.
// - Le jeton CSRF de la page part avec chaque requête htmx (en-tête HX-CSRF).
// Puis deux comportements de page : l'ouverture d'une conversation et le retrait des éléments à échéance.
"use strict";
(() => {
  function refuse() {
    throw new Error("waqf-htmx : évaluation de code désactivée");
  }
  const rules = { createHTML: (html) => html, createScript: () => "" };
  const policy = window.trustedTypes ? window.trustedTypes.createPolicy("htmx", rules) : rules;
  htmx.registerExtension("waqf-htmx", {
    init: (api) => api.initSecurity(policy, refuse, refuse),
    htmx_config_request: (_elt, detail) => {
      const token = document.querySelector('meta[name="csrf-token"]')?.content;
      if (token) detail.ctx.request.headers["HX-CSRF"] = token;
    },
  });
  // Pastille d'envoi relue seule (P1-T20h) : on ne remplace la pastille que par elle-même, lue dans une réponse 2xx de la
  // page de la demande, sans redirection (session expirée : page de connexion). Sinon, la pastille garde son dernier
  // état et la relecture s'arrête (aucun nouvel élément ne se déclenche). L'état final est annoncé dans `#delivery-news`.
  const isBadge = (element) => element instanceof Element && element.id.startsWith("delivery-");
  document.addEventListener("htmx:before:swap", (event) => {
    const source = event.detail?.ctx?.sourceElement;
    if (!isBadge(source)) return;
    const ctx = event.detail.ctx;
    const status = ctx.response?.status ?? 0;
    const fine = status >= 200 && status < 300 && !ctx.response?.raw?.redirected;
    if (!fine || !String(ctx.text ?? "").includes(`id="${source.id}"`)) event.preventDefault();
  });
  document.addEventListener("htmx:after:swap", (event) => {
    const badge = event.target;
    if (!isBadge(badge) || badge.hasAttribute("hx-get")) return;
    const news = document.getElementById("delivery-news");
    if (news) news.textContent = badge.textContent;
  });
  // Ouverture d'une conversation : le fil défile jusqu'au dernier message (sans animation) et la ligne courante de la
  // liste est amenée dans la zone visible. Les polices et les images arrivent après DOMContentLoaded et allongent le
  // fil : il est ramené en bas une fois les polices prêtes et la page chargée, sauf si l'agent a déjà fait défiler.
  // Depuis P1-T21c, c'est la moitié du contact (`.lettre`) qui défile, avec son en-tête et le fil.
  document.addEventListener("DOMContentLoaded", () => {
    const thread = document.querySelector(".lettre");
    document.querySelector('.conversation[aria-current="true"]')?.scrollIntoView({ block: "nearest" });
    if (!thread) return;
    let moved = false;
    const bottom = () => {
      if (!moved) thread.scrollTop = thread.scrollHeight;
    };
    bottom();
    for (const name of ["wheel", "touchstart", "keydown", "pointerdown"]) thread.addEventListener(name, () => (moved = true), { once: true });
    document.fonts?.ready.then(bottom);
    window.addEventListener("load", bottom, { once: true });
  });
  // Listes « Assignée à » et « Priorité » : rien ne part au changement (WCAG 3.2.2, les flèches du clavier changent la
  // valeur). Le bouton « Enregistrer » n'apparaît que si la valeur diffère de celle d'origine, et se remasque si on y
  // revient. L'origine est l'option marquée par le serveur (`defaultSelected`), pas la valeur courante : un navigateur
  // peut remettre une valeur non enregistrée avant ce script (rechargement, retour arrière).
  document.addEventListener("DOMContentLoaded", () => {
    for (const form of document.querySelectorAll("form[data-save-when-changed]")) {
      const select = form.querySelector("select");
      const save = form.querySelector("button[data-save]");
      if (!select || !save) continue;
      const original = Array.from(select.options).find((option) => option.defaultSelected)?.value ?? "";
      const sync = () => {
        save.hidden = select.value === original;
      };
      select.addEventListener("change", sync);
      select.addEventListener("input", sync);
      sync();
    }
  });
  // Éléments à retirer à l'échéance (bouton « Annuler l'envoi » : fenêtre de 10 s, EMAIL §4). Le serveur refuse de toute
  // façon une annulation tardive ; ceci évite d'offrir un bouton qui ne marche plus. Délai borné à une minute.
  // Les secondes restantes s'écrivent dans `[data-countdown]` (masqué aux lecteurs d'écran, qui reçoivent une description
  // fixe) ; à l'échéance, `data-expired-text` est annoncé dans la zone `#cancel-expired` (role="status") déjà présente.
  // Un seul minuteur par élément, toujours borné par l'échéance.
  document.addEventListener("DOMContentLoaded", () => {
    for (const element of document.querySelectorAll("[data-hide-after-ms]")) {
      const delay = Math.min(Math.max(Number(element.dataset.hideAfterMs) || 0, 0), 60000);
      const deadline = Date.now() + delay;
      const counter = element.querySelector("[data-countdown]");
      const tick = () => {
        const left = deadline - Date.now();
        if (left <= 0) {
          const announce = document.getElementById("cancel-expired");
          if (announce && element.dataset.expiredText) announce.textContent = element.dataset.expiredText;
          element.remove();
          return;
        }
        if (counter) counter.textContent = String(Math.ceil(left / 1000));
        setTimeout(tick, Math.min(left, 1000));
      };
      tick();
    }
  });
})();
