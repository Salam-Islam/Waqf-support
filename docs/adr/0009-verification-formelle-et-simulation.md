# ADR 0009 — Preuves Kani et simulation déterministe sur le cœur métier

- Statut : accepté
- Décision : le module `domain` est écrit pour être vérifiable (pur, borné). Les propriétés K1 à K10 sont prouvées par Kani en CI. Le système complet est testé par simulation déterministe rejouable par graine. Une spécification Quint du protocole de concurrence est facultative.
- Limites assumées :
  - une preuve ne vaut que pour la propriété écrite, et dans les bornes choisies ;
  - les I/O sont couvertes par des tests, pas par des preuves.
- Coût : des jobs CI plus longs, mais exécutés hors des sessions Claude Code.
