---
description: Démarrer une tâche du PLAN (ex. /tache P1-T5)
---
Tâche demandée : $ARGUMENTS

1. Lis `CLAUDE.md`, puis la tâche $ARGUMENTS dans `docs/PLAN.md`, puis les sections de `docs/` qu'elle cite.
2. Donne-moi en moins de 10 lignes :
   - ce que tu vas faire ;
   - les fichiers touchés ;
   - la liste des tests d'acceptation et des propriétés que tu écriras en premier ;
   - les risques ;
   - si la tâche dépasse 400 lignes, comment tu la découpes.
3. **Attends mon « OK »** seulement si la tâche est irréversible ou publique, coûte de l'argent, affaiblit une règle de sécurité, ajoute une dépendance directe ou change la CI (règle de `CLAUDE.md`, « Méthode obligatoire »). Sinon, continue et décris tes choix dans la PR.
4. Ensuite : écris les tests, montre qu'ils échouent, implémente, lance `just check`, mets à jour `docs/PLAN.md` (statut) et `docs/` si besoin.
5. Termine par un résumé pour non-développeur (5 lignes maximum) : ce qui marche maintenant, comment je peux le vérifier moi-même, ce qui reste risqué.
