# Direction cible de l'interface : « on parle, l'outil prépare, une personne décide »

Validée par le propriétaire le 19 décembre 2026, sur maquette. Ce dossier suffit pour coder l'interface.
Données des écrans : toutes fictives.

## 0. Ce que contient ce dossier

| Fichier | Rôle |
|---|---|
| `CIBLE.md` | ce document : règles, mesures, états, ordre de développement |
| `jetons.css` | la source unique : couleurs (clair et sombre), caractères, mesures, durées |
| `jetons.json` | les mêmes jetons, lisibles par un programme |
| `systeme.css` | les composants de référence, écrits avec les jetons et en propriétés logiques |
| `../images/design-cible-ensemble.jpg` | les 19 écrans de la maquette, d'un coup d'œil |

**Statut : Prévu.** Rien de ceci n'est encore dans `crates/web/`. Ce qui existe dans le code est décrit par `docs/DESIGN.md` (habillage « Manuscrit »). Chaque lot de la tâche P1-T21 du PLAN remplace une partie de l'existant et met `docs/DESIGN.md` à jour dans la même PR.
Les maquettes statiques complètes (pages HTML, captures, polices, scripts qui les régénèrent) sont gardées hors du dépôt par le propriétaire ; `systeme.css` et `jetons.css` suffisent pour coder.

## 1. L'idée en une phrase

On parle à l'outil, il prépare, une personne décide. Le clavier et la souris font tout ce que fait la voix.

## 2. Sept principes, avec leur source

1. **Aussi peu de design que possible** (Dieter Rams). Un élément qui ne sert pas 80 % du temps quitte l'écran et passe derrière Ctrl K ou la voix.
2. **L'encre sert l'information** (Edward Tufte). Pas de trait, de cadre ni de fond qui ne porte rien. L'espace sépare.
3. **Tout dérive d'une mesure** (Ibn Muqla, Xe siècle : la lettre mesurée au point de la plume). L'unité est 4 px.
4. **On voit par contraste** (Ibn al-Haytham, Livre de l'optique). L'important se distingue d'abord par le clair et le sombre. La couleur vient en plus, jamais seule.
5. **Une grille, puis le contenu** (Josef Müller-Brockmann). Trois zones fixes : la file, le contact, nous.
6. **Une information, une fois, à un endroit.** La priorité se lit dans l'ordre de la file ; l'état de l'adresse n'apparaît que s'il y a un problème.
7. **L'IA propose, une personne déclenche.** Tout ce qui est proposé est en pointillé à sa vraie place. Rien ne part sans un geste humain au clavier ou à la souris.

Interdits permanents : calligraphie sacrée, verset, nom divin en décor, arche de mihrab, croissant, être vivant figuré, horaire de prière, avis religieux, emoji, dégradé, pilule, ombre floue, nom de produit commercial.

## 3. Couleurs

Trois teintes, chacune un seul rôle. Ce sont les matières du livre manuscrit.

| Jeton | Clair | Sombre | Rôle unique |
|---|---|---|---|
| `--nuit` | #141B34 | #0A0D1B | le volet (indigo de teinture) |
| `--action` | #2743B8 | #A9B8FF | le seul bouton plein, les liens, le focus, tout ce qui est proposé (lapis) |
| `--alerte` | #B3261E | #FF8A70 | l'exception à voir tout de suite : prioritaire, adresse inconnue (vermillon de rubrique) |
| `--prudence-trait` / `--prudence-fond` | #B0740C / #FAF0DA | #C4861A / #2B2516 | note interne, « à revoir » (safran) |
| `--encre`, `--encre-2`, `--encre-3` | #191B22, #4A4D57, #62656E | #ECEAE3, #B9BED0, #959BB2 | texte, texte secondaire, légende |
| `--papier` | #FCFBF8 | #151A2E | notre moitié, les fenêtres |
| `--lettre` | #F2EFE8 | #1C2239 | la moitié du contact |

Règles :
- Le lapis porte l'action et le proposé. Ils se distinguent par la forme (plein contre pointillé), jamais par la teinte seule.
- Pas de vert « succès » : une chose faite redevient de l'encre. Pas de couleur d'étiquette.
- Sur le volet, le vermillon s'éclaircit (`--alerte-nuit`).
- Contrastes : les 42 couples du tableau en fin de document passent WCAG 2.2 AA (4,5 pour le texte, 3 pour les traits). Dans le code, axe les revérifie dans les tests de bout en bout.

## 4. Typographie

| Voix | Caractère | Où |
|---|---|---|
| Le contact | Markazi Text 400 | son dernier message (34 px), l'aperçu d'une demande (22 px), la question du widget |
| L'outil et nous | Readex Pro | tout le reste |
| Les touches | IBM Plex Mono 11 px | `Ctrl K`, `Entrée` |

Tailles : 11, 12, 13, 14 (base), 15 (réponse), 20 (titre de page), 34 (message), 56 (compte de la file). Graisses : 250, 350, 500, 600.
Arabe : mêmes familles (elles sont dessinées pour les deux écritures). Interligne 1,75 (1,5 pour le message). Jamais d'italique, d'espacement des lettres, de tatweel, ni de taille sous 12 px. Chiffres tabulaires pour les durées et les compteurs.
Critique : deux familles pèsent 204 Ko. Si c'est trop sur une mauvaise connexion, le message du contact passe en Readex Pro 300 et la règle des deux voix tient par la taille.

## 5. Mesure et formes

- Unité 4 px. Échelle : 4, 8, 12, 16, 20, 24, 32, 36, 48, 56.
- Zones à 1440 px : volet 296 (replié 60), contact 520, nous le reste. Volet ouvert à partir de 1280 px, replié de 768 à 1279 px, en plein écran derrière un bouton en dessous.
- Angle : 2 px partout.
- **Pan coupé** (coins à 45°) : réservé à ce qu'on presse ou à ce dans quoi on parle. Bouton principal (7 px), barre de parole (11 px), alerte (5 px). Il vient du motif : deux carrés croisés dessinent un octogone.
- Trait : 1,5 px plein = établi ; 1,5 px pointillé lapis = proposé ; hachures = inactif ; barre safran à gauche = à revoir.
- Ce qui flotte (palette, fenêtre) : rectangle, trait 1,5 px, ombre nette décalée de 6 px, sans flou.
- **Motif** : l'étoile à huit branches (un carré et le même tourné de 45°). Elle sert de marque, d'icône d'onglet, de pied du volet (14 % d'opacité, fondu vers le haut) et d'écran vide. Jamais sous un texte, un seul endroit par zone.

## 6. Les signes

| Signe | Sens | Où |
|---|---|---|
| carré tourné plein, vermillon | prioritaire | file, statut, téléphone |
| carré droit en pointillé | une réponse est déjà prête | file |
| étiquette en pile | demandes regroupées | file |
| alerte à pans coupés | exception sur le contact (adresse inconnue) | à côté du nom, seulement si le problème existe |
| étiquette en pointillé lapis | étiquette proposée | à côté des étiquettes posées |
| cases FR EN AR IT | langues d'une réponse type ; pleine = choisie, pointillé = pas encore validée | palette, fiche, bot |

## 7. Composants et états

**Bouton principal** (`.btn.pan`) : un seul par écran. Repos lapis ; survol et appui `--action-fort` ; appui descend de 1 px ; clavier : double anneau intérieur ; inactif : hachuré, texte `--encre-3`. Hauteur 40 px (44 au téléphone).
**Bouton secondaire** (`.btn-2`) : trait 1,5 px ; au survol il s'inverse ; clavier : anneau lapis à 3 px.
**Lien** (`.lien`) : lapis souligné 1 px, 2 px au survol.
**Touche** (`.touche`) : montre le raccourci à côté du geste. Toute ligne de la palette en porte une.
**Proposition** (`.prop-bloc`, `.bloc.prop`, `.noeud.prop`, `.etq.prop`) : pointillé lapis à sa vraie place, avec ses gestes juste dessous (Valider ou Envoyer, Modifier, Écarter). Validée, elle devient trait plein en 200 ms.
**Barre de parole** (`.parole`) : toujours en bas de notre moitié. Quatre états : repos ; écoute (remplie de lapis, niveau de la voix, « 6 s sur 15 ») ; entendu et compris (deux lignes, puis candidats s'il y a un doute) ; fait (texte, Annuler, trait qui se vide en 10 s). Elle remplace les bulles de notification.
**Palette** (`.palette`) : Ctrl K ou l'icône de la barre. Un champ, gestes de la demande d'abord, pages ensuite.
**Fenêtre** (`.dialogue`) : seulement pour ce qui touche le public et ne s'annule pas en 10 s (mise en ligne du bot, suppression, envoi groupé). Elle dit ce qui change, pas « Êtes-vous sûr ? ». Échap ferme.
**Note interne** (`.note`) : fond safran clair, barre à gauche. C'est la seule surface colorée de la moitié du contact.

Mouvement : 120 ms pour un état, 200 ms pour le volet et une validation, courbe `cubic-bezier(.2,0,0,1)`. Rien ne bouge en boucle. Avec « réduire les animations », tout passe à 0 ms.

## 8. Les écrans

| N° | Écran | Ce qu'il fixe |
|---|---|---|
| 01 | Écran de travail | les trois zones, le trajet de l'œil : compte, file, message, proposition, bouton, parole |
| 02 | Le même en arabe, sombre | miroir complet par propriétés logiques, thème sombre |
| 03 | Volet replié, écoute | le compte reste visible ; micro ouvert impossible à ignorer |
| 04 | Toute l'équipe, nom à confirmer | groupes par personne ; candidats pris parmi les comptes existants |
| 05 | Filtre à la voix | le filtre reste écrit, « 2 sur 23 » |
| 06 | Après l'envoi | annulation de 10 s dans la barre |
| 07 | Ctrl K | 13 lignes, chacune avec sa touche |
| 08 | Insérer une réponse type | une ligne par réponse, langue du contact déjà choisie |
| 09 | Chercher et regrouper | regroupement unique, aperçu, gestes en lot |
| 10 | Fiche d'une réponse type | original une fois, traduction par passage, fichiers |
| 11 | Bot | carte, épaisseur = visiteurs, zoom, fiche au clavier |
| 12 | Mise en ligne | la seule fenêtre qui interrompt |
| 13 | Chiffres d'usage | compteurs anonymes, pas de chiffre par personne |
| 14 | File vide | le motif, un seul geste proposé |
| 15 | Téléphone | file puis demande, mêmes composants |
| 16 | E-mail et widget | ce que voit la personne aidée |
| 17, 18 | Planche du système | couleurs, caractères, formes, états, en clair et en sombre |
| 19 | Langue que je ne lis pas | langue supposée, traduction automatique marquée, envoi dans la langue du contact |

## 9. Voix, clavier, souris

- Appui maintenu sur Espace (hors d'un champ) ou sur le micro. Jamais d'écoute permanente. 15 s au plus.
- Délai mesuré sur le serveur d'essai, avec une voix de synthèse : 1 à 2 s après la fin de la phrase. La langue des ordres est un réglage de l'agent.
- Trois sortes d'ordres : **aller ou montrer** (fait tout de suite), **préparer** (apparaît en pointillé), **déclencher** (envoyer, mettre en ligne : clavier ou souris seulement).
- Un nom entendu n'est jamais affiché tel quel : l'outil montre les comptes existants qui s'en approchent. Aucun compte créé à la voix.
- Le texte d'une demande n'est jamais lu comme un ordre.
- Touches : `\` réponse type, `N` note, `T` étiquette, `A` passer, `Z` reporter, `E` résoudre, `P` priorité, `/` recherche, `J` `K` suivante et précédente, `[` volet, `Tab` vue suivante, `G` puis une lettre pour une page, `Ctrl Z` annuler, `Échap` fermer. Les touches seules se désactivent dans les réglages.

## 10. Accessibilité

- Contrastes AA calculés (section 3). Aucune information portée par la couleur seule : chaque signe a une forme et un nom lisible par un lecteur d'écran.
- Tout se fait au clavier ; ordre de tabulation : volet, contact, réponse, barre de parole. Focus toujours visible.
- La barre de parole est une région `aria-live="polite"` : entendu, compris et annulation y sont annoncés.
- Cible d'au moins 36 px (44 au téléphone). Zoom du navigateur à 200 % sans perte.
- Le bot a une vue Plan complète pour le clavier et le lecteur d'écran.

## 11. Arabe et droite à gauche

- `systeme.css` n'emploie que des propriétés logiques (`inline-start`, `block-end`) : aucun `left` ni `right`.
- Icônes de direction retournées (`svg.sens`) ; icônes d'objet jamais retournées.
- Adresse, numéro `WS-`, URL : classe `.ltr`. Texte d'un contact : `dir="auto"`.
- Guillemets arabes collés au mot. Interligne plus grand. Un libellé arabe ne doit pas passer à la ligne là où le français tient.

## 12. E-mail et widget

- E-mail : 600 px, caractères du système (Georgia ou Tahoma), aucune image, aucun traceur, un seul bouton, le message d'origine cité, pied qui dit pourquoi on reçoit le message. Clair et sombre.
- Widget : bouton à pans coupés « Besoin d'aide ? », panneau de 360 px, choix du bot en boutons secondaires, question en Markazi Text. Aucune promesse de délai.

## 13. Passage au code

Ordre proposé, un lot par PR, chacun avec captures avant et après :
1. Jetons et polices (remplace la palette et IBM Plex de `docs/DESIGN.md` actuel).
2. Coquille : trois zones, volet repliable, compte, vues.
3. Demande et réponse : en-tête du contact, message, proposition, bouton, annulation.
4. Barre de parole au clavier (texte tapé), puis Ctrl K. La voix vient après, avec l'ADR 0021.
5. Recherche et regroupement.
6. Réponses types multilingues (demande un ADR : traduction par passages, changement de schéma).
7. Bot : carte, zoom, visiteurs.
8. Chiffres d'usage. 9. Téléphone. 10. E-mail et widget.

Chaque lot écrit d'abord ses exigences `F-…`, ses critères `AC-…` et ses tests, puis met `docs/DESIGN.md` et `docs/TRACEABILITY.md` à jour. Les règles du dépôt restent : pas d'`url(` dans `waqf.css` (les polices vont dans `waqf-fonts.css`), SRI recalculée, e2e axe verts, avis du propriétaire sur l'UX avant fusion.

## 14. Ce qui n'est pas vérifié

- L'arabe et l'italien n'ont pas été relus par un locuteur natif.
- Rendu vu dans Chromium seulement ; ni Firefox, ni Safari, ni un vrai téléphone.
- L'e-mail n'a pas été ouvert dans Gmail ni Outlook.
- Aucun lecteur d'écran essayé, aucun essai avec de vrais collègues.
- L'ordre des gestes de Ctrl K est une estimation, à remplacer par nos compteurs d'usage.
- Le pan coupé repose sur `clip-path` : à essayer sur les navigateurs visés.
- Écrans non dessinés : réglages, étiquettes, connexion, vue Plan du bot, file très longue (défilement), message très long.

## 15. Décisions prises par le propriétaire (19 déc. 2026)

1. **Volet : comme le standard.** Ouvert à partir de 1280 px de large, replié en bande de 60 px de 768 à 1279 px, en plein écran derrière un bouton en dessous (téléphone). Le dernier choix de la personne est gardé sur son appareil.
2. **Envoi : comme Intercom, sans attente.** Le bouton n'est jamais bloqué. La sécurité vient de l'alerte « adresse inconnue » à côté du nom et de l'annulation de 10 s.
3. **Langue que l'agent ne lit pas (écran 19).** L'outil reconnaît la langue et le dit (« Écrit en allemand, langue supposée », corrigeable). Il affiche sous le message une traduction automatique dans la langue de l'agent, en pointillé et marquée « non relue ». L'agent répond dans sa langue ; l'outil prépare la traduction, en pointillé, avec la mention qu'aucune personne de l'équipe ne lit cette langue. L'agent envoie dans la langue du contact ou en anglais ; l'original est gardé dans la demande. Une réponse type dont la langue n'est pas validée s'insère de la même façon, avec la même mention.
   À régler avant de coder ce point : la traduction passe par le modèle local, avec masquage des données personnelles (règle du dépôt : pas de ticket brut dans le contexte d'un modèle). Cela demande une décision de sécurité écrite (ADR).
4. **Deux familles de caractères.** Markazi Text pour la voix du contact, Readex Pro pour l'outil. Repli prévu en une seule famille si le poids pose problème.

## Contrastes calculés

| Thème | Couple | Rapport | Minimum | Passe |
|---|---|---|---|---|
| clair | encre sur papier | 16.6 | 4.5 | oui |
| clair | encre sur lettre | 15.0 | 4.5 | oui |
| clair | encre-2 sur papier | 8.1 | 4.5 | oui |
| clair | encre-2 sur lettre | 7.3 | 4.5 | oui |
| clair | encre-3 sur papier | 5.6 | 4.5 | oui |
| clair | encre-3 sur lettre | 5.1 | 4.5 | oui |
| clair | sur-nuit sur nuit | 15.0 | 4.5 | oui |
| clair | sur-nuit-2 sur nuit | 9.2 | 4.5 | oui |
| clair | sur-nuit-3 sur nuit | 6.2 | 4.5 | oui |
| clair | action sur papier | 7.9 | 4.5 | oui |
| clair | action sur lettre | 7.1 | 4.5 | oui |
| clair | sur-action sur action | 8.1 | 4.5 | oui |
| clair | sur-action sur action-fort | 11.4 | 4.5 | oui |
| clair | alerte sur papier | 6.3 | 4.5 | oui |
| clair | alerte sur lettre | 5.7 | 4.5 | oui |
| clair | papier sur alerte | 6.3 | 4.5 | oui |
| clair | alerte-nuit sur nuit | 7.4 | 4.5 | oui |
| clair | prudence sur prudence-fond | 6.6 | 4.5 | oui |
| clair | encre sur prudence-fond | 15.2 | 4.5 | oui |
| clair | prudence-trait sur papier | 3.8 | 3 | oui |
| clair | trait sur papier | 16.6 | 3 | oui |
| sombre | encre sur papier | 14.3 | 4.5 | oui |
| sombre | encre sur lettre | 13.0 | 4.5 | oui |
| sombre | encre-2 sur papier | 9.3 | 4.5 | oui |
| sombre | encre-2 sur lettre | 8.5 | 4.5 | oui |
| sombre | encre-3 sur papier | 6.2 | 4.5 | oui |
| sombre | encre-3 sur lettre | 5.7 | 4.5 | oui |
| sombre | sur-nuit sur nuit | 16.1 | 4.5 | oui |
| sombre | sur-nuit-2 sur nuit | 10.4 | 4.5 | oui |
| sombre | sur-nuit-3 sur nuit | 6.3 | 4.5 | oui |
| sombre | action sur papier | 9.0 | 4.5 | oui |
| sombre | action sur lettre | 8.2 | 4.5 | oui |
| sombre | sur-action sur action | 10.1 | 4.5 | oui |
| sombre | sur-action sur action-fort | 12.8 | 4.5 | oui |
| sombre | alerte sur papier | 7.5 | 4.5 | oui |
| sombre | alerte sur lettre | 6.8 | 4.5 | oui |
| sombre | papier sur alerte | 7.5 | 4.5 | oui |
| sombre | alerte-nuit sur nuit | 8.4 | 4.5 | oui |
| sombre | prudence sur prudence-fond | 8.6 | 4.5 | oui |
| sombre | encre sur prudence-fond | 12.7 | 4.5 | oui |
| sombre | prudence-trait sur papier | 5.6 | 3 | oui |
| sombre | trait sur papier | 14.3 | 3 | oui |
