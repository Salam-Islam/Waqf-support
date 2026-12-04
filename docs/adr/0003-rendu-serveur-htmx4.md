# ADR 0003 — Interface agents en rendu serveur avec htmx 4

- Statut : accepté
- Contexte : il faut réduire la surface XSS, éviter l'état dupliqué entre client et serveur, et garder un code lisible par des bénévoles.
- Décision : templates askama (vérifiés à la compilation) et htmx 4.0 (sorti le 28 août 2026), avec l'extension SSE. Pas de SPA, pas de framework CSS.
- Alternatives :
  - SvelteKit ou Leptos : un deuxième modèle mental et un build JavaScript à sécuriser.
  - Datastar : prometteur mais plus jeune.
- Conséquences : CSP stricte possible, peu de JavaScript. Les interactions très riches (glisser-déposer) restent limitées, ce qui est acceptable.
