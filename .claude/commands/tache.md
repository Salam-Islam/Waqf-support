---
description: Démarrer une tâche du PLAN (ex. /tache P1-T5)
---
Tâche demandée : $ARGUMENTS

1. Lis `CLAUDE.md`, puis la tâche $ARGUMENTS dans `docs/PLAN.md`, puis les sections de `docs/` qu'elle cite.
2. Donne-moi en moins de 15 lignes :
   - ce que tu vas faire ;
   - les fichiers touchés ;
   - la liste des tests d'acceptation et des propriétés que tu écriras en premier ;
   - les risques ;
   - si la tâche dépasse 400 lignes, comment tu la découpes.
3. Si la tâche touche la sécurité, le schéma de base, les dépendances, la CI ou `docs/` : **attends mon « OK »**.
4. Ensuite : écris les tests, montre qu'ils échouent, implémente, lance `just check`, mets à jour `docs/PLAN.md` (statut) et `docs/` si besoin.
5. Termine par un résumé pour non-développeur (5 lignes maximum) : ce qui marche maintenant, comment je peux le vérifier moi-même, ce qui reste risqué.
