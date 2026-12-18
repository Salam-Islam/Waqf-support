# ADR 0016 — Bot : changements en attente en document, versions autonomes en ajout seul, textes figés à la mise en ligne, JSON pour l'échange

- Statut : accepté (15 décembre 2026, validé par le propriétaire avec la spécification de l'éditeur du bot, décisions V1 à V6). Décision 1
  (plan indenté) et option écartée « graphe libre avec éditeur à flèches » remplacées le 17 décembre 2026 par l'ADR 0019.
- Contexte : le bot à boutons est une surface de diffusion de masse vers le public, pour moitié en arabe. L'équipe (cinq à six bénévoles) doit
  pouvoir le lire, le corriger et revenir en arrière sans code, et les réponses du bot sont aussi des macros des agents (P1-T12). La
  spécification précédente (F-BOT-1) prévoyait un arbre en YAML, des versions numérotées et des macros copiées depuis l'arbre (ancienne
  P5-T4). Six relectures expertes, puis trois relectures indépendantes, ont montré quatre défauts de ce modèle :
  1. un texte lu en direct dans la bibliothèque au moment de servir contredit « une version qui ne change plus » : une correction partirait au
     public sans vérification ni trace, et le retour arrière ne ramènerait pas l'ancien texte ;
  2. copier les réponses en macros crée deux textes qui divergent ;
  3. YAML demande une dépendance non approuvée ;
  4. un arbre de nœuds avec références permet cycles et orphelins, qu'il faut ensuite détecter.

## Décision

1. **Plan en liste indentée.** Le bot est une liste ordonnée de lignes avec une profondeur (accueil, thèmes, sujets). Un cycle ou une ligne
   orpheline ne peuvent pas s'écrire. Les règles sont dans `domain::bot`, pur, et à trois niveaux : bien formé (toujours), prêt (à la mise en
   ligne), conseil (jamais bloquant). Seule la vérification crée un bot « prêt ».
2. **Changements en attente dans un seul document** (`bot_draft`, une ligne, numéro de révision), avec le journal des opérations depuis la
   version en ligne (`bot_draft_ops`). Les textes des réponses restent dans la bibliothèque (révisions immuables par langue).
3. **Versions autonomes, en ajout seul** (`bot_versions`) : chaque mise en ligne copie le plan **et tous les textes** des langues servies. Le
   pointeur `bot_live` désigne la version servie et porte l'indicateur d'arrêt ; « en ligne » n'est pas un état écrit dans la version. Un
   retour arrière est une nouvelle version, copie exacte d'une ancienne. Seul le caviardage par un administrateur efface des textes, en
   gardant l'empreinte.
4. **Une réponse citée par la version en ligne ne change qu'à la mise en ligne**, pour le public comme pour les macros des agents. Une réponse
   non citée se comporte comme une macro ordinaire.
5. **Deux empreintes** : celle du contenu, signée par la clé d'accès (le jeton de ré-authentification est étendu à l'empreinte et au geste),
   et celle de l'enregistrement, inscrite à l'audit chaîné et comparée au chargement.
6. **Un seul moteur** : le serveur compile une table d'écrans par langue, une fois par changement du pointeur ; le composant de parcours du
   widget la suit sans aucune règle ; l'aperçu de l'éditeur utilise le même composant dans un cadre isolé.
7. **JSON canonique** numéroté par format pour l'import et l'export (crate `kb`), avec les réponses citées. Tout ancien format reste lisible ;
   un format futur est refusé en bloc. `docs/BOT_TREE.yaml` est converti en JSON par P5-T2.
8. **Configuration du serveur, pas l'écran**, pour ce qui élargit la surface : listes de sites et de coordonnées, langues, langue source,
   réglage de la deuxième personne, source publique (« exemple » sur le site d'essai).

Le détail (règles, tables, vie d'une version, droits, menaces) est dans `docs/BOT.md`.

## Conséquences

- La tâche « macros générées depuis l'arbre » disparaît : la bibliothèque partagée la remplace. P1-T12 doit livrer une bibliothèque à
  révisions immuables (contrat dans PLAN P1-T12).
- La table prévue `bot_trees` est remplacée par les tables `bot_*` de P5-T3a.
- La preuve K10 est réécrite sur le modèle en liste (VERIFICATION §2).
- Les modifications du bot ne passent pas par l'énumération des commandes de conversation (couverte par K1 à K11) ; elles en gardent la forme.
- Coût : chaque version copie ses textes (quelques dizaines de Kio par version, quelques versions par mois) : négligeable.
- Le calcul du pas suivant côté serveur (`/w/v1/bot/step`) n'est pas construit avant la phase IA (P7).

## Options écartées

- **Versions qui référencent les révisions de la bibliothèque** au lieu de les copier : plus léger, mais un retour arrière dépendrait de
  révisions qu'un archivage ou un caviardage peut toucher, et la preuve d'intégrité couvrirait deux tables.
- **Event sourcing du plan** : contraire à l'ADR 0004 ; le journal d'opérations suffit pour annuler et nommer les auteurs.
- **YAML** : dépendance non approuvée, ambiguïtés connues (types implicites).
- **Graphe libre avec éditeur à flèches** : impose de détecter cycles et impasses, et n'est pas utilisable au clavier ni sur téléphone.
