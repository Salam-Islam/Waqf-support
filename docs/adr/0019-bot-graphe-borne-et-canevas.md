# ADR 0019 — Bot : graphe borné sans boucle, plusieurs parcours et éditeur à canevas

- Statut : accepté (17 décembre 2026, validé par le propriétaire, décisions W1 à W8). Remplace la **décision 1** de l'ADR 0016 (plan indenté)
  et son option écartée « graphe libre avec éditeur à flèches ». Les décisions 2 à 8 de l'ADR 0016 restent en vigueur.
- Contexte : le 15 décembre, le bot a été spécifié comme un plan indenté (accueil, thèmes, sujets), sans dessin à flèches ni glisser-déposer,
  pour exclure boucles et impasses et rester utilisable au clavier et sur téléphone. Le 17 décembre, le propriétaire a demandé un éditeur
  « comme Intercom, mais plus pratique pour en avoir plusieurs » : canevas, glisser-déposer, zoom, blocs reliés. Une étude d'Intercom, Zendesk,
  Freshdesk, HubSpot, Crisp, Tidio, Botpress, Voiceflow et n8n montre que les deux raisons du refus tiennent pour un graphe **libre**, pas pour un
  graphe **borné** présenté sous deux vues.

## Décision

1. **Graphe borné sans boucle.** Un bot est un ensemble ordonné de **parcours** (un déclencheur chacun, un parcours par défaut en dernier) et
   de **sous-parcours** réutilisables (sans déclencheur, sorties nommées, un seul niveau d'appel). Un parcours est fait de **blocs** typés dont
   chaque **sortie** porte un lien au plus vers un bloc du même parcours. Les règles « bien formé » de `domain::bot` refusent toute boucle, tout
   lien entre parcours, une profondeur de plus de 12 blocs, plus de 150 blocs par parcours, 600 dans le bot et 20 parcours. Les règles « prêt »
   exigent que chaque sortie soit reliée, que chaque bloc soit atteint et que toute marche en avant finisse sur une réponse, l'équipe ou une
   fin de sous-parcours.
2. **Deux vues d'un même modèle.** Le **canevas** (blocs et liens dessinés, glisser-déposer, zoom, mini-carte) et la **vue Plan** (arbre
   WAI-ARIA Tree View, renvois pour un bloc à plusieurs entrées) offrent les mêmes gestes logiques. Chaque geste à la souris a un équivalent au
   clavier et dans un menu (WCAG 2.1.1, 2.5.7). Sous 60 rem, la vue Plan s'ouvre par défaut ; le canevas s'y lit sans s'y modifier (W6).
3. **Disposition à part.** Les positions des blocs sont stockées hors du contenu (`bot_layout`), en coordonnées logiques (miroir calculé en
   arabe), sans audit ; elles n'entrent ni dans l'empreinte signée ni dans la table d'écrans, et sont copiées à côté de la version pour
   l'historique.
4. **Une version pour l'ensemble.** Une mise en ligne fige tous les parcours ensemble (W2) ; un parcours peut être arrêté seul.
5. **Catalogue fermé de blocs** : Début, Message, Boutons, Réponse, Identifiant, Équipe, Marquer, Aller à, Fin de sous-parcours ; Condition au
   lot 2 (W4). Aucun bloc ne pose de question libre (W5), n'appelle un service extérieur ni un modèle d'IA.
6. **Déclencheurs en liste fermée** : canal, préfixe de chemin pris dans la liste des sites autorisés, langue (W3). Le serveur choisit le
   parcours par une fonction pure unique, utilisée aussi par l'outil « Qui voit quoi ? ». Un changement de déclencheur ou de priorité est un
   changement à risque (deuxième personne, V1).
7. *(Remplacée par l'ADR 0024 : SVG rendu par le serveur, script court en JavaScript simple.)* **Canevas sans dépendance** : module TypeScript strict dans `editor/`, construit par esbuild, rendu SVG par le DOM sans `innerHTML` ; toute
   opération est décidée par `domain` sur le serveur.

Le détail est dans `docs/BOT.md` §16.

## Conséquences

- `domain::bot` passe d'une liste de lignes à un graphe ; le plan indenté devient un cas particulier converti sans perte (format 1 lisible,
  table d'écrans identique). La preuve K10 est réécrite (sans boucle, équipe à un clic, fin en 12 blocs au plus, tout bloc à écran atteignable).
- Le fichier d'échange passe au format 2 ; le lecteur est livré une version avant l'écrivain.
- P5-T7 (palier 3) est réécrit autour du canevas ; nouvelles tâches P5-T10 à P5-T13. L'ordre voir, corriger, puis canevas modifiable est
  gardé (W8).
- La vérification du graphe coûte un parcours en profondeur borné à chaque enregistrement (moins de 50 ms pour 600 blocs).

## Options écartées

- **Garder le plan indenté seul** : ne permet ni plusieurs parcours, ni sous-parcours, ni la vue d'ensemble demandée.
- **Graphe libre sans borne** (Botpress, n8n) : boucles, impasses et parcours sans fin ; preuve impossible à borner.
- **Bibliothèque de canevas** (React Flow, JointJS, Rete) : framework ou dépendance d'exécution, contraires à la pile figée.
- **Une version par parcours** : plus souple, mais relecture et retour arrière plus difficiles pour une équipe de bénévoles.
