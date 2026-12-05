// Extension htmx de Waqf Support : compatibilité avec la CSP stricte (SECURITY §5, PLAN P0-T7).
// - Trusted Types : politique « htmx ». Le HTML vient du serveur (askama échappe tout) ; un script reçu n'est jamais exécuté.
// - Aucune évaluation de code (hx-on, valeurs « js: ») : équivalent de `allowEval=false`, réglage absent de htmx 4.
// - Le jeton CSRF de la page part avec chaque requête htmx (en-tête HX-CSRF).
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
  // Éléments à retirer à l'échéance (bouton « Annuler l'envoi » : fenêtre de 10 s, EMAIL §4). Le serveur refuse de toute
  // façon une annulation tardive ; ceci évite d'offrir un bouton qui ne marche plus. Délai borné à une minute.
  document.addEventListener("DOMContentLoaded", () => {
    for (const element of document.querySelectorAll("[data-hide-after-ms]")) {
      const delay = Math.min(Math.max(Number(element.dataset.hideAfterMs) || 0, 0), 60000);
      setTimeout(() => element.remove(), delay);
    }
  });
})();
