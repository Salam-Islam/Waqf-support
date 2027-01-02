# Chaque décision a son fichier dans `docs/decisions/` ; l'ancien journal `docs/DECISIONS.md` est figé

- Sujet : Dépendances, méthode et livraison
- Raison : chaque PR ajoutait une ligne au même endroit d'un fichier de plus de 550 Ko, donc deux branches en parallèle se gênaient. Le pilote `union` de git (19 déc. 2026) n'évitait le conflit qu'en local, pas sur GitHub ; il est retiré. L'ancien journal n'est pas découpé : ses lignes restent trouvables par `grep` et les références vers lui restent justes
- Décidé par : architecte, délégation du propriétaire
- Référence : P2-T57
