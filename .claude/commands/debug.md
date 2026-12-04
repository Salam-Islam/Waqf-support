---
description: Déboguer un test ou un comportement sans tricher
---
Problème : $ARGUMENTS

1. Reproduis le problème (commande exacte, sortie). Si c'est une simulation, donne la graine.
2. Formule 3 hypothèses au plus, classées par probabilité. Vérifie-les une par une, avec des preuves (logs, tests ciblés).
3. **Interdit** : modifier le test pour le faire passer, ajouter `#[ignore]` ou `#[allow]`, baisser un seuil, attraper et ignorer une erreur.
4. Écris d'abord un test de non-régression qui échoue, puis corrige la cause racine.
5. Explique la cause en 3 lignes simples.
