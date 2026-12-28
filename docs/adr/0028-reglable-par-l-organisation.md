# ADR 0028 — Réglable par l'organisation, dans l'application

- Statut : accepté (27 décembre 2026, demande du propriétaire : « le plus modulaire, configurable possible pour s'adapter à différentes
  organisations » ; forme proposée par Claude).
- Complète : ADR 0014 (une organisation par instance, rien de propre à elle dans le code).
- Ne change pas encore : ADR 0016 (réglages du bot gardés au serveur) et ADR 0020 (droits de chaque rôle fixes) ; voir « Attend l'accord du
  propriétaire ».

## Contexte

L'outil servira à une personne seule comme à une équipe, et chaque organisation a ses règles : séparer les droits ou non, ses délais, son
fournisseur d'email, son modèle d'IA. L'audit du 27 décembre 2026 montre trois niveaux mélangés : des réglages à l'écran (délais, conservation,
signature, équipe, étiquettes, répartition), des interrupteurs du fichier `config.toml`, qui demandent un accès au serveur et un redémarrage
(formulaire, centre d'aide, bot, accusés, envoi, liens permis), et des choix d'organisation écrits dans le code (nom de l'outil, durée des pièces
reçues, délais de relecture, droits de chaque rôle).

## Décision

1. **La question à se poser.** Si deux organisations raisonnables peuvent vouloir deux valeurs différentes, c'est un réglage, à l'écran.
2. **Quatre places, une seule par valeur.**
   | Place | Ce qui y va |
   |---|---|
   | Écran des réglages (base) | Règles de l'organisation : nom, délais, conservation, droits, accords, interrupteurs, boîtes, modèle d'IA |
   | `config.toml` (serveur) | Ce qu'il faut pour démarrer : adresse, base, dossiers, préfixe des numéros |
   | Fichier secret | Mots de passe et clés ; un écran dit au plus « présent » ou « absent », jamais la valeur |
   | Constante de `domain::limits` | Protections et bornes techniques : tailles, essais de connexion, délais réseau, bornes d'un réglage |
3. **Un réglage est complet ou n'existe pas** : valeur par défaut sûre, bornes (type du domaine et base), droit nommé, effet sans redémarrer,
   ligne au journal, une phrase qui dit ce qu'il change et la valeur conseillée. Ce qui supprime, ferme ou écrit à de vraies personnes montre
   d'abord son effet. Jamais enregistré, il vaut le défaut.
4. **Seul ou en équipe.** Tout geste « à deux » a un réglage qui permet de le faire seul, et aucun parcours n'exige une deuxième personne sans ce
   réglage. Des profils tout prêts (seul, petite équipe, équipe avec contrôle) remplissent les réglages ; chacun reste modifiable.
5. **Un socle ne se règle pas** : clé d'accès, journal d'audit, chiffrement des connexions, nettoyage du HTML, masquage avant une IA, aucune IA qui
   agit seule. Un réglage peut le renforcer, jamais l'éteindre. **Assouplir** une protection demande le propriétaire et sa clé, et prévient
   les autres administrateurs ; **resserrer** vaut tout de suite.
6. **Service extérieur derrière un port** (email, IA, stockage) : changer de fournisseur est un réglage, pas du code.
7. **Peu de réglages visibles à la fois** : groupés par sujet, l'état actuel lisible sans ouvrir, l'avancé replié. Un réglage que personne ne
   comprend est un défaut, comme une valeur en dur.

## Attend l'accord du propriétaire

Ces règles protègent d'un compte volé. Elles restent en vigueur (SECURITY §4bis) jusqu'à son accord, donné lot par lot sur une proposition précise :

- les réglages du bot gardés au serveur, ADR 0016 : source publique et langues (P2-T37a, P2-T41), liens permis (P2-T37c), accord d'une deuxième
  personne (P5-T17, tâche à part) ;
- l'ajout ou le changement d'une boîte mail depuis l'écran, migration 0020 (P2-T38c) ;
- les droits de chaque rôle, ADR 0020, qui reportait les rôles sur mesure (P2-T39).

## Ce que cet ADR n'autorise pas

Plusieurs organisations dans une instance, des extensions tierces (plugins), un langage de règles libre, ou un réglage « au cas où » que
personne n'a demandé et dont deux valeurs différentes ne se justifient pas.

## Conséquences

- Relecture : une valeur d'organisation en dur, ou un réglage neuf ajouté seulement à `config.toml`, est un défaut à corriger.
- Lots P2-T35 à P2-T42 du PLAN. Un réglage qui passe du fichier à l'écran garde la valeur du fichier tant que personne n'a enregistré.
- Plus de combinaisons à tester : chaque réglage a un test aux deux bornes et au défaut.
