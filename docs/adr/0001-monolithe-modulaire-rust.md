# ADR 0001 — Monolithe modulaire en Rust

- Statut : accepté (2 décembre 2026)
- Contexte : l'outil est développé par une IA (Claude Code), piloté par un non-développeur, et maintenu par des bénévoles. Le propriétaire exige le moins d'erreurs possible et des garanties vérifiables.
- Décision : un seul binaire Rust (édition 2024, toolchain stable épinglée), organisé en crates (`domain` pur, adaptateurs autour). Bibliothèques : axum, tokio, sqlx, askama.
- Alternatives :
  - **Go** : compile vite et produit moins d'erreurs de compilation chez les LLM, mais sans types somme ni vérification formelle mature.
  - **TypeScript** : très bien connu des LLM, mais exposé aux attaques de chaîne d'approvisionnement npm, et ses exceptions et `any` laissent passer des erreurs à l'exécution.
  - **Microservices** : trop de pièces à exploiter pour des bénévoles.
- Conséquences :
  - (+) Des erreurs attrapées à la compilation, le SQL vérifié, des preuves Kani possibles, un déploiement simple.
  - (−) Plus d'itérations de compilation pour l'IA, donc plus de quota consommé, et des temps de build plus longs.
  - Atténuation : « Rust ennuyeux », petites crates, `mold`, `nextest`, tâches de moins de 400 lignes.
- Révision : si, après P1, plus de 30 % des sessions sont consommées par des erreurs de compilation, réévaluer.
