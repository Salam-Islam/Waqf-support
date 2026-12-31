# Direction de l'interface : un seul flux, le diagnostic prêt, une personne décide

Validée par le propriétaire le 22 décembre 2026, sur maquette (troisième version). Remplace `docs/design/CIBLE.md`, gardé pour l'histoire :
ses règles ne valent plus que pour les écrans pas encore refaits par la tâche P1-T22 du PLAN. Ce qui est déjà dans le code est décrit par `docs/DESIGN.md`.

Priorité : l'expérience passe avant la beauté. Chaque élément répond à un besoin, une information a une seule place, tout se retrouve vite.

## 1. Le parcours d'une demande

Trois étapes : le parcours guidé (bot), puis une IA qui répond seule, puis l'équipe. L'écran d'une demande montre où l'on en est.
La même page va du trajet à la conversation puis au champ de réponse : jamais deux moitiés séparées.

## 2. L'écran, à 1440 px

| Zone | Largeur | Contenu |
|---|---|---|
| Navigation | 88 px, indigo | icône et mot : À moi, Libres, Mentions, Toutes ; Réponses types, Équipe ; en bas Réglages et le profil |
| Liste | 316 px, ivoire | onglets À traiter, En attente, En pause, avec leur compte ; les urgentes d'abord, puis les plus anciennes ; En retard en tête s'il y en a, puis Incidents en cours, repliés ; Résolues et Spam dans « Trier et filtrer » |
| Demande | le reste, texte de 740 px au plus, blanc | en-tête, trajet, conversation, un seul champ |
| Panneau | 304 px, repliable | diagnostic (s'il y a une IA), contact, classement |

- Sous 1360 px, le panneau passe par-dessus la page ; sous 992 px, la liste se plie ; sous 768 px, une zone à la fois.
- **En-tête** : l'objet sur toute la largeur ; dessous, le contact, l'état, « Passer à », « Pause », « … », « Résoudre ».
- **Trajet** : les étapes avec leur heure si elle est connue (pas celle du bot : rien n'est gardé d'une visite), au-dessus de la conversation. Une étape absente n'est pas montrée.
- **Conversation** (revu par P1-T23 le 28 déc. 2026, demande du propriétaire) : un fil de discussion, contact au début de la ligne avec ses initiales, équipe à la fin, chaque bulle à la largeur de son texte ; contact sur ivoire, équipe sur lapis clair, note interne sur safran avec un cadenas et le mot « Note interne ».
- **Un seul champ**, onglets « Répondre » et « Note interne ». Un brouillon par demande. « Réponse type » porte son nom, pas seulement une icône.
- **Après un geste** (envoyer, passer, mettre en pause, résoudre) : un bandeau à la place du champ dit ce qui est fait, permet d'annuler, puis « Continuer ici » ou « Demande suivante ». Résoudre sans avoir répondu demande une confirmation.

## 3. Couleurs

Source unique : `jetons.json`. Chaque teinte a un rôle, et n'est jamais le seul signe : un mot l'accompagne.

| Jeton | Clair | Sombre | Rôle |
|---|---|---|---|
| `--action` | #2743B8 | #A9B8FF | le bouton plein (un seul par écran), les liens, le focus |
| `--ia` | #0A5F6B | #86D3DB | l'IA et la voix, rien d'autre |
| `--vue-fini`, `--vue-equipe`, `--vue-parti` | #0E9C82, #2743B8, #D9601F | #12A58B, #7088FF, #DD6A2C | les issues d'une visite dans les chiffres du bot (traits et barres, jamais du texte), toujours nommées |
| `--vue-suite`, `--vue-ruban` | #C9CDDA, #E4E8F6 | #4A5270, #2C3553 | dans ces mêmes dessins : la visite continue ; le chemin entre deux écrans |
| `--alerte` | #A3231B | #FFA896 | urgent, refus, danger |
| `--prudence` | #744700 | #F0C877 | note interne, à revoir |
| `--fait` | #2B6536 | #9BD3A3 | fait, envoyé, validé |
| `--nuit` | #141D3C | #0A0F22 | la navigation |
| `--lettre` | #F5F2EA | #161A27 | la liste, les messages du contact |
| `--papier` | #FFFFFF | #1C2130 | la page |

L'organisation peut choisir sa couleur (P2-T35b) : `domain::accent` en tire `--action`, `--action-fort`, `--action-fond` et `--sur-action`, en clair et en
sombre, toujours à 4,5:1 au moins. Les autres jetons ne bougent pas : une couleur neuve dans l'interface reprend ces quatre noms, jamais leur valeur.

## 4. Caractères

Une seule famille, Readex Pro (latin et arabe) ; IBM Plex Mono pour les touches du clavier. Tailles : 20 titre, 15 message, 14 interface, 13 détail, 12 étiquette.
Graisses : 400, 500, 600. Arabe : interligne plus grand, jamais d'italique ni d'espacement des lettres.

## 5. Formes et boutons

- Arrondis : 4 px (étiquette), 6 px (bouton, champ), 8 px (ligne, menu), 12 px (bloc). Pas de pan coupé, pas de pilule. Seul le bouton « Parler » est rond.
- Boutons de 34 px (44 px au téléphone) : plein lapis, à trait, ou sans trait pour un geste secondaire.
- Ombre : seulement sous ce qui flotte (menu, fenêtre). Barres de défilement fines.
- Motif : l'étoile à huit branches, géométrie seule, au pied de la navigation. Jamais de calligraphie, de verset, d'arche ni de croissant.

## 6. IA et voix (prévu, pas dans le code)

- Rien n'imite l'IA tant qu'elle n'est pas branchée : sans elle, le diagnostic, les propositions et les traductions proposées disparaissent, et l'écran reste complet.
- Une proposition est une vraie proposition : « Utiliser » ou « Écarter » ; « Envoyer » n'apparaît qu'ensuite. L'IA n'envoie jamais à la place de l'équipe.
- Une traduction que personne n'a validée porte « non validée » et n'est jamais montrée au public. Un texte modifié après traduction bloque l'envoi jusqu'à la nouvelle traduction.
- La voix demande l'ADR 0021 ; la traduction par l'IA demande un ADR (exclue par l'ADR 0022). Aucun horaire de prière ni avis religieux.

## 7. Règles gardées

Sécurité (`docs/DESIGN.md` §7), WCAG 2.2 AA, propriétés logiques seulement, texte d'un contact en `dir="auto"`, tout faisable au clavier.
Les tests d'écran vérifient le sens (rôle, nom, identifiant), pas les classes de style : changer l'habillage ne doit plus casser les tests.

## 8. Pas encore vérifié

Arabe non relu par une personne dont c'est la langue ; Chromium seulement ; aucun lecteur d'écran essayé ; aucun essai avec l'équipe.
