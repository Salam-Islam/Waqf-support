# DESIGN — règles de l'interface des agents

Ce document dit **à quoi l'interface doit ressembler et pourquoi**. Il sert de référence à toute tâche qui touche
`crates/web/templates/` ou `crates/web/static/`. Il ne remplace pas `docs/SPEC.md` (ce que le produit fait) ni
`docs/SECURITY.md` (ce qui est interdit). En cas de conflit, la sécurité gagne.

## 0. Deux états : ce qui existe, ce qui est prévu

- **Existe** (dans le code) : la coquille cible en trois zones (P1-T21b, section 2), la demande en deux moitiés, contact et nous (P1-T21c, section 2) ; pour le reste, l'habillage « Manuscrit »,
  décrit des sections 1 à 9 ci-dessous.
- **Prévu** (validé par le propriétaire le 19 déc. 2026, sur maquette) : la direction « on parle, l'outil prépare, une personne décide ».
  Trois zones (la file dans un volet repliable, le contact, nous), une barre de parole, toute proposition en pointillé à sa vraie place,
  et chaque geste faisable à la voix, au clavier et à la souris. Règles, mesures, états et ordre de développement : `docs/design/CIBLE.md`,
  avec `docs/design/jetons.css` (couleurs, caractères, mesures) et `docs/design/systeme.css` (composants de référence).
  Vue d'ensemble des 19 écrans : `docs/images/design-cible-ensemble.jpg`.
- Règle de passage : la tâche P1-T21 du PLAN remplace l'existant lot par lot. Chaque lot met à jour les sections ci-dessous qu'il
  remplace, dans la même PR. Une nouvelle interface suit la cible ; une retouche d'un écran existant suit encore les sections 1 à 9.
- Ce qui ne change pas : la section 7 (règles de construction liées à la sécurité), la section 8, WCAG 2.2 AA, l'arabe de droite à gauche,
  et l'interdit de tout ornement autre que géométrique.

## 1. But

Un agent bénévole traite une demande en peu de gestes, sans chercher où regarder, sur un ordinateur portable.
L'écran reprend l'organisation des outils de support connus (Intercom, Help Scout, Front) : un agent qui en a
utilisé un s'y retrouve tout de suite (loi de Jakob). On reprend **l'organisation et les gestes**, jamais le
graphisme, les icônes ni les textes d'un autre produit.

Ordre des priorités : lisible, puis rapide, puis joli. La version mobile vient après ; l'écran doit seulement
rester utilisable et ne jamais déborder sur un téléphone.

## 2. L'écran : trois zones, toujours les mêmes (cible, P1-T21b et T21c)

| Zone | Contenu | Largeur |
|---|---|---|
| Volet de la file | Compte de ma file en grand (« 5 dans ma file »), prioritaires et réponses prêtes s'il y en a ; onglets « À moi », « Libres », « Toutes » avec leur compte, les autres vues derrière « + » ; la file ; au pied, les pages, la recherche (Ctrl K), l'agent et l'aide | 296 px (`--volet`), replié 60 px (`--volet-plie`) |
| Contact (`.lettre`) | Nom, numéro, « adresse inconnue » s'il y a lieu, objet et étiquettes posées, autres demandes en cours, puis le fil | 520 px (`--lettre-l`), la moitié au plus |
| Nous (`.nous`) | Ligne d'état et gestes (Reporter, Résoudre), « + Détails » replié, la réponse et « Envoyer à <nom> », la barre du bas | le reste |

- Le volet est sur fond de nuit (`--nuit`) ; le contact sur `--lettre`, nous sur `--papier` : les fonds séparent, aucun trait.
- Contact (P1-T21c) : pas de bulle ni d'initiale ; au-dessus de chaque message, son auteur et l'heure. Le contact parle en
  Markazi Text (20 px), notre réponse passée garde la voix de l'outil, en retrait derrière un trait. Son dernier message,
  court et dernier du fil, s'affiche en 34 px (20 px sous 48 rem). « adresse inconnue » est la seule alerte à pans coupés.
- Nous (P1-T21c) : « Ouverte · urgente · à moi » sur une ligne (la reprise d'une demande en pause aussi) ; les détails
  (assignation, priorité, langue, étiquettes, autres actions, contact, demandes récentes) restent derrière « + Détails »,
  que les touches `a`, `p`, `t` et la palette ouvrent d'elles-mêmes. Le destinataire reste écrit au-dessus du champ.
  Un seul bouton plein, « Envoyer à <nom> », à pans coupés (double anneau intérieur au clavier) ; Résoudre et Reporter
  sont à trait. L'annulation de 10 s est dans la barre du bas de notre moitié, qui recevra la barre
  de parole (T21d2).
- Présence (P1-T11c) : juste au-dessus du champ, en 13 px, les collègues sur la même demande ; « Nour écrit une
  réponse… » en lapis et gras, d'abord, puis « Karim consulte » en encre atténuée. Rien quand personne d'autre n'est là.
  Envoyer pendant qu'un collègue écrit fait confirmer dans la zone d'état du champ : le collègue est nommé, et
  « Envoyer quand même » est un bouton à trait (le seul bouton plein reste « Envoyer à <nom> »).
- Proposition (P1-T21d1, CIBLE §7) : une réponse type insérée et pas encore retouchée est une proposition. Le cadre du
  champ passe en pointillé lapis et « Modifier », « Écarter » (boutons à trait) apparaissent juste dessous. Écarter
  remet le texte et les actions d'avant la première insertion, focus au champ ; taper dans le champ ou Modifier adopte
  le texte (trait plein en 200 ms, curseur à la fin). Ctrl Z jusqu'au texte d'avant vaut Écarter (actions en file
  comprises) ; une frappe pendant la lecture d'une seconde réponse adopte la première, et Écarter, écrit comme une
  saisie, se rattrape par Ctrl Z. L'insertion est annoncée (« Réponse proposée : Modifier ou Écarter, juste dessous »).
  Avec le focus dans le champ, le contour de focus est lui aussi en pointillé. « Envoyer à » reste le seul bouton
  plein, et reste un geste de la personne.
- Barre de parole (P1-T21d2, CIBLE §7 et §9) : en bas de notre moitié, au-dessus de l'annulation de 10 s, un champ à
  pans coupés de 11 px (trait dessiné par le fond, lapis et plus épais au focus), caché sans script. Entrée envoie la
  phrase au serveur, qui dit ce qu'il a compris ; la ligne d'état dessous (`role="status"`) l'annonce. Un geste qui change
  la demande montre « Compris : <geste> » puis Valider et Annuler (boutons à trait, focus sur Valider, Échap annule) ;
  aller se fait tout de suite (« Fait : … ») ; une réponse type nommée arrive en proposition, sur sa propre ligne ; envoyer
  est refusé en mots. La palette offre « Dire un ordre ».
- Page « Demandes » (P1-T21e1, CIBLE écran 09) : pleine largeur, sans volet. En tête le titre, le compte trouvé, la
  période, et « Échap retour à ma file » ; le champ à trait avec la loupe ; « Regrouper par » en segments (le choisi
  souligné de lapis, `aria-current`) et, au bout, l'élargissement à toute la période. À gauche les groupes (titre, nombre,
  « N en cours » à l'autre bout, trois lignes puis « N autres » replié dans un `<details>`), chaque ligne un lien
  entier : contact, objet, à qui (ou l'état si la demande est close), âge. À droite l'aperçu collant : le dernier message
  du contact en Markazi Text 22 px sur le fond « lettre », « Ouvrir Entrée » à trait et le nombre de messages. Sans
  script, l'aperçu montre la première ligne ; avec `waqf-search.js`, il suit la ligne qui a le focus ou la souris (copie
  d'un `<template>` déjà échappé, jamais `innerHTML`). Sous 48 rem, l'aperçu passe sous la liste. Le volet offre
  « Chercher des demandes » (touche `/`) juste au-dessus du bouton de la palette, renommé « Commandes ».
  Gestes en lot (P1-T21e2) : pour qui traite les demandes, une case lapis (`accent-color`) avant chaque ligne, hors du
  lien ; sous l'aperçu, « Demandes cochées : N », puis deux rangées liste + bouton à trait (« Étiqueter », « Passer à »),
  cachées par `:has()` tant que rien n'est coché ; aucune fenêtre. Le compte rendu (« Demandes étiquetées : 1 · restées
  telles quelles : 2 ») est une ligne `role="status"` sous les segments ; un refus s'écrit sous les gestes.
- Sous 48 rem, le contact puis nous, l'un sous l'autre.
- Volet (CIBLE §15, décision 1) : ouvert à partir de 80 rem (1280 px), replié en bande de 60 px de 48 à 80 rem ; replié,
  il garde le compte de ma file. Bouton en tête du volet ou touche `[` (qui suit le réglage des touches seules). Le dernier
  choix est gardé sur l'appareil (`localStorage`, clé `waqf.volet`). Sous 48 rem, une barre en haut (compte et bouton)
  sur une demande, la file en plein écran sur l'inbox ou après le bouton ; le choix n'y est pas gardé.
- Deux signes seulement dans la file (CIBLE §6) : carré tourné plein = priorité haute ou urgente ; carré en pointillé =
  réponse prête (aujourd'hui, mon brouillon non vide sur la demande ; demain, aussi la proposition de l'outil). Chacun
  porte son texte pour les lecteurs d'écran. Les autres exceptions restent écrites en mots (§5). Plus d'initiale du
  contact dans la file.
- Le motif (étoile à huit branches) n'apparaît qu'au pied du volet, sous la fin de la file : les lignes ont le fond du
  volet, le motif n'est jamais sous un texte.
- L'écran occupe toute la hauteur de la fenêtre (`100dvh`). **La page ne défile jamais** : chaque zone défile seule.
- Sous 48 rem de large, les zones s'empilent et la page défile d'un bloc. Rien ne déborde à 390 px.
- La liste reste visible à côté de la conversation ouverte : on passe d'une demande à l'autre sans revenir en arrière.
- Chaque chose a une seule place. Une action ne figure pas à deux endroits de l'écran.

## 3. Densité et typographie

| Usage | Taille |
|---|---|
| Texte des messages et champ de réponse | 15 px (0,9375 rem) |
| Vues, liste, panneau de détails | 14 px (0,875 rem) |
| Heures, marques, libellés, légendes | 13 px (0,8125 rem), jamais moins de 12 px |
| Titres de zone et nom du contact (en-tête de la conversation) | 16 px, gras |
| Nom du contact dans les détails | 15 px, 600 |

- **Remplacé par P1-T21a (19 déc. 2026)** : polices **Readex Pro** (l'outil et nous, variable de 160 à 700, latin et arabe),
  **Markazi Text** (la voix du contact, servie dès ce lot, appliquée au message par T21c) et **IBM Plex Mono** (les touches),
  licence SIL OFL 1.1, servies par l'application elle-même (`/static/*.woff2`, 7 fichiers, environ 188 Kio en tout ; chaque jeu,
  latin, latin étendu ou arabe, n'est téléchargé que s'il sert). Aucune police ne vient d'un autre site : rien ne change dans la CSP.
  Repli sur les polices du système. Texte courant en 14 px, graisse 350 ; graisses permises : 250, 350, 500, 600
  (`docs/design/CIBLE.md` §4). Les tailles et les graisses des zones existantes (tableau ci-dessus, « gras », 600 et 700
  dans `waqf.css`) restent jusqu'au lot qui refait chaque zone.
- Pas d'italique décoratif, pas de capitales sauf le petit titre de groupe.
- Une ligne de liste tient en **trois lignes au plus** : qui et quand ; le sujet ; un aperçu atténué. Une quatrième
  ligne n'apparaît que pour une exception (voir §5).
- La moitié du contact fait 520 px au plus : des lignes courtes se lisent mieux (Dyson et Haselgrove, 2001).
- Espacements pris dans une seule échelle : 2, 4, 6, 8, 10, 12, 14, 16, 20, 24 px. Pas de valeur hors échelle, sauf le
  trait de 1 px (filets, intervalle entre deux lignes de liste) et 32 px (avatar, espace avant le pied de la zone des vues).
- Séparations par un **trait de 1 px** ou par un fond légèrement différent, jamais les deux, jamais d'ombre portée
  décorative, jamais de cadre dans un cadre.
- Cibles cliquables : 36 px de haut au moins pour les boutons, les listes de choix, les vues et les options de la palette ;
  24 px au strict minimum pour un lien (WCAG 2.2, critère 2.5.8). « Me l'assigner » est un lien de 32 px.

## 4. Couleurs

**Remplacé par P1-T21a (19 déc. 2026)** : les couleurs sont les jetons de la direction cible (`docs/design/CIBLE.md` §3),
copiés à l'identique de `docs/design/jetons.json` dans `waqf.css` (le test `ac_p1_t21_tokens_match_design_reference` compare
les deux, en clair et en sombre). Encre et papier pour le texte et les surfaces, **lapis** pour l'action, les liens, le focus et le
proposé, **vermillon** pour l'exception à voir tout de suite, **safran** pour la prudence et la note interne. Plus de vert :
une chose faite redevient de l'encre. Le thème sombre suit le système de l'agent (`prefers-color-scheme`).

Le temps de la refonte, les anciens noms de `waqf.css` (`--bg`, `--accent`, `--gold`…) restent, mais chacun lit un jeton et
n'a pas de valeur à lui ; les deux teintes de sélection sont le lapis dilué dans le papier (`color-mix`). Chaque lot de P1-T21
remplace ces noms dans les écrans qu'il refait. Le tableau ci-dessous reste la règle des écrans pas encore refaits.

| Rôle | Règle |
|---|---|
| Fond, surfaces, traits | Blanc et gris chauds. La zone des vues a un fond légèrement gris. |
| Accent (bleu lapis) | **Un seul bouton bleu d'accent par écran** : l'action principale (« Envoyer »). Aussi pour les liens. |
| Actions de statut | Depuis P1-T21c, « Résoudre » et « Rouvrir » sont des boutons **à trait** (`.btn-2`) sur la ligne d'état ; « Reporter » (ou « Réveiller ») est un bouton-icône nommé, à côté. Les autres actions (« Enregistrer », « Autres actions ») sont des boutons **neutres à bordure**. |
| Message du contact | Sans bulle, sur le fond `--lettre` de sa moitié, en Markazi Text (P1-T21c). |
| Réponse publique | Sans bulle, en retrait derrière un trait, dans la voix de l'outil (P1-T21c). |
| Note interne (P1-T10) | Fond **safran clair** et barre à gauche (`.message.note`, CIBLE §7), avec le mot « Note interne » écrit avant le nom de l'auteur : jamais confondue avec une réponse. Son champ est sous celui de la réponse, aux mêmes couleurs, avec son propre bouton à trait (« Ajouter la note ») ; touche `N` et commande de la palette « Écrire une note interne ». Mention (T10b) : `@` ouvre sous le champ une liste des collègues (flèches, Entrée ou Tab, Échap, souris) ; la note mentionne ensuite « Pour : » et les noms, sous son texte, en petit. |
| Avertissement | Or, avec une icône et un texte. Réservé à ce qui demande de la prudence. |
| Erreur, danger | Rouge, avec une icône et un texte. |

- La couleur n'est **jamais le seul signal** : il y a toujours un texte, et une icône pour les avertissements.
- Contrastes : texte 4,5:1 au moins, bordures de champs et focus 3:1 au moins (WCAG 2.2 AA), vérifiés par axe
  dans les tests de bout en bout, en clair et en sombre, en français et en arabe.
- Pas de dégradé, pas de texte gris sur fond coloré, pas de couleur vive sur une grande surface.

## 5. Ne montrer que l'exception

L'œil repère tout de suite ce qui diffère du reste (Treisman et Gelade, 1980), à condition que le reste soit calme.

- Dans la liste, une demande normale n'a **aucune marque**. Seuls apparaissent : le signe de priorité haute ou urgente
  et celui de réponse prête (§2), expéditeur non vérifié, courrier indésirable, statut autre que « ouverte ». Une étiquette (par ex. « sensible »)
  se lit dans le panneau de détails et sert de filtre.
- Le nom est en gras quand une réponse est attendue de notre part (avec un texte caché pour les lecteurs d'écran).
- Les heures sont relatives (« 3 min », « 4 h ») ; l'heure exacte en UTC est dans l'infobulle.
- Les avertissements d'un message sont regroupés dans **un seul encadré**, au-dessus du message concerné.
- Pas plus de quatre groupes d'information par zone (Cowan, 2001). Ce qui sert rarement va dans la palette (§6).

## 6. Clavier

- Les gestes courants ont une touche, comme dans Intercom : `j` / `k` (demande suivante, précédente), `r`
  (répondre), `a` (assigner), `e` (résoudre), `z` (reporter ou réveiller), `p` (priorité), `t` (étiquette), `?` (aide). Pas de touche
  directe pour le spam (trop facile à déclencher par erreur). Les raccourcis se désactivent (WCAG 2.1.4) et ne se
  déclenchent jamais dans un champ de saisie.
- **Ctrl K** (ou Cmd K) ouvre la palette de commandes, même depuis le champ de réponse et même si les raccourcis sont
  désactivés (un raccourci avec modificateur n'est pas concerné par WCAG 2.1.4) : on tape quelques lettres (sans
  tenir compte de la casse ni des accents) pour trouver une action peu fréquente (priorité, spam, autres actions) ou une vue. Chaque
  ligne rappelle sa touche directe, en `.touche` gauche à droite même en arabe ; le pied rappelle « ↑ ↓ choisir,
  Entrée valider, Échap fermer » (P1-T21d1 : papier, trait, ombre nette, ligne choisie à l'encre pleine). **La palette ne crée aucune action** : chaque commande clique ou focalise un
  élément déjà présent dans la page, et n'existe que si cet élément est affiché pour ce rôle et ce statut. Seule exception,
  le groupe « Réponses » (P1-T12d3), sur une demande où l'on peut répondre : choisir une réponse insère son texte dans le
  champ de réponse, à la place du curseur ; rien n'est envoyé, et un repli de langue ou une valeur vide est signalé sous
  le champ. Ouverte depuis ce champ, la palette propose d'abord la première réponse, dès que la liste est lue.
  Chaque réponse montre ses langues en cases `.lg` (P1-T21f1, CIBLE écran 08) : la langue choisie est pleine (`.ici`),
  une traduction à revoir est en pointillé lapis (`.prop`, avec « à revoir » pour les lecteurs d'écran). ← → prennent la
  langue voisine dans le sens de lecture (← avance en arabe) et le disent dans la zone d'état ; le pied ajoute « ← → langue ».
  Les actions d'une macro (P1-T12e4) s'affichent sous le champ, sous « Après l'envoi » : une puce par action
  (« Étiquette Horaires », « Assigner à moi », « Résoudre »), retirable par son bouton « × » (nom accessible
  « Retirer … », focus rendu au champ). Elles partent avec la réponse ; rien n'est fait avant l'envoi.
  Sur la liste, elle offre une commande par champ du panneau de filtres (« Filtrer par priorité », « Trier la liste »…) :
  la commande ouvre le panneau replié et pose le focus sur le champ ; « Retirer les filtres » n'y figure que si un filtre est posé.
  Comme sur une demande, ces commandes viennent avant les vues : à l'ouverture, Entrée lance la première (« Filtrer par priorité »).
- « Reporter » et « Résoudre » sont dans l'en-tête de la conversation : ce ne sont pas des actions rares. La palette
  ne fait que les rappeler, avec leur touche directe.
- Une liste de choix (« Assignée à », « Priorité ») n'envoie **rien** au changement de sa valeur : au clavier, chaque
  flèche la change (WCAG 3.2.2). Le bouton neutre « Enregistrer » envoie ; avec JavaScript il n'apparaît que si la valeur
  diffère de celle d'origine, juste après la liste dans l'ordre du focus.
- Tout se fait aussi à la souris. Le clavier est un accélérateur, pas une obligation (Nielsen : reconnaître
  plutôt que se souvenir).
- Refus ou panne d'un geste (P2-T21) : une seule zone, en haut de la page (`.panne`), annoncée tout de suite, avec « Fermer » ; elle dit quoi faire et ne remplace
  rien. Un refus propre à un champ reste dans son formulaire (`.form-error`).
- L'ordre du focus suit l'ordre de lecture ; le focus est toujours visible (contour de 3 px).

### Canevas du bot (ADR 0019, BOT §16)

- Un bloc = bande du type (icône et nom écrit), titre court, contenu selon le zoom, sorties libellées ; un port de 24 × 24 px au moins
  (44 × 44 px sous 60 rem). Erreur, changement et type se lisent par un mot et une forme, jamais par la couleur seule.
- Sélection et focus : deux styles distincts, contour de 2 px à contraste 3:1 au moins ; le focus n'est jamais caché par le panneau, la palette
  ou la mini-carte.
- Le canevas n'a aucune touche-lettre seule (clavier arabe, lecteurs d'écran) : seulement Ctrl, Alt, Entrée, F2, Suppr, Échap et les flèches.
- En arabe, le canevas se lit de droite à gauche (Début à droite, palette à droite, panneau à gauche) ; icônes directionnelles retournées.
- Animations de 300 ms au plus, coupées par `prefers-reduced-motion`.

## 7. Règles de construction (liées à la sécurité)

- Une seule feuille de style écrite à la main, `waqf.css`, servie par l'application avec une empreinte SRI.
  **Aucun framework, aucune ressource externe, aucun style ni script dans la page** (CSP `style-src 'self'`,
  `script-src 'self'`, Trusted Types). Pas d'attribut `style` ni `on…`. Jamais `innerHTML`.
- Propriétés logiques seulement (`inline-start`, `block-end`…) : la page en arabe se retourne sans règle à part.
  Un texte de contact est toujours dans un `<bdi>` ; une date ou une adresse est en `dir="ltr"`.
- Pas d'animation décorative. Respect de `prefers-reduced-motion` si un mouvement devient utile un jour.
- Ornements : géométrie seulement (étoile à huit branches, treillis, arche), jamais de calligraphie ni de texte
  sacré. Ils sont décoratifs : `aria-hidden`, sans prise sur la souris, dessinés en SVG dans la page (pas d'image
  externe), discrets en clair comme en sombre. Avatar de l'agent en carreau à huit côtés. Depuis P1-T21c, plus de
  double filet ni d'étoile aux séparateurs de jour (le motif n'a que quatre places, CIBLE §5).
- Conversation : un séparateur par jour (« Aujourd'hui » pour le jour courant) ; au-dessus de chaque message, le
  nom de l'auteur, l'heure seule, le canal (message reçu) ou l'état d'envoi (réponse), sans point médian.
  Deux messages qui se suivent du même auteur, le même jour, sont groupés : le second ne garde que son heure
  (nom masqué par le style ; le script le remontre si le jour local change entre les deux).
- Heures : le serveur écrit l'heure UTC (affichée telle quelle sans script) ; `waqf-time.js` la remplace par l'heure
  du navigateur, sur 24 heures, et recalcule les séparateurs de jour dans ce fuseau.
- Champ de réponse (P1-T19c) : trois boutons sous le texte (gras, liste, lien), nommés, de 28 px, montrés par
  `waqf-compose.js` (sans script ils restent cachés et la syntaxe se tape à la main). Ils écrivent dans le texte
  `**gras**`, `- ` en début de ligne et `[libellé](https://)` ; Ctrl B met en gras ; Ctrl Z annule. Une réponse
  d'agent affiche le gras et le lien avec son libellé ; un texte reçu qui écrit la même chose reste tel quel.
- Aperçu de l'email (P1-T19c2) : un lien discret « Aperçu de l'email » après les trois boutons ouvre un dialogue
  natif qui montre, dans une iframe isolée, l'email tel que le contact le recevra (dans la langue de l'email, pas
  celle de l'interface). Le bouton « Fermer » est placé avant l'iframe et reçoit le focus à l'ouverture : Échap ne
  ferme pas un dialogue dont le focus est dans une iframe isolée. À la fermeture, l'aperçu est retiré et le focus
  revient au lien ; le brouillon ne change pas. Sur téléphone, la barre sous le champ passe à la ligne. Un lien
  cliqué dans l'aperçu s'ouvre dans un autre onglet (seul ajout à l'email : `<base target="_blank">`). Un double
  clic ne demande qu'un aperçu ; un échec (page périmée, session finie) s'écrit dans le message d'état du champ.
  L'aperçu montre l'email même si l'envoi serait refusé ensuite (demande fermée, contact sans adresse).
- Champ compact et brouillon (P1-T20) : vide, le champ a deux lignes et laisse au moins 60 % de la colonne au fil,
  même sur un portable à 529 px utiles ; il grandit avec le texte jusqu'à 40 % de la hauteur, puis défile. Depuis
  P1-T21c, outils et aperçu sur une ligne, « Envoyer à <nom> » sur la suivante ; l'aide « Ctrl K » sous le champ est
  retirée (la palette garde sa touche). Le texte tapé est gardé dans l'onglet, par demande, jusqu'à l'envoi
  accepté : changer la priorité ou recharger la page ne le perd plus, et « Annuler l'envoi » le remet dans le champ.
  Il est aussi enregistré sur le serveur toutes les 5 s quand il a changé, et quand l'onglet est quitté (P1-T12f2) : un
  autre onglet ou un autre poste le retrouve dans le champ vide, avec le message « Brouillon enregistré remis dans le
  champ. » ; un texte gardé dans l'onglet passe avant s'il en est la suite. Un vieil onglet n'écrase jamais un brouillon
  plus récent (audit du 22 déc. 2026) : son enregistrement est refusé, son texte reste dans le champ et le message le
  dit ; rechargé, il montre le plus récent. « Afficher l'autre texte » passe de l'un à l'autre (une phrase le
  dit), et celui que l'agent laisse dans le champ s'enregistre. Les refus suivants ne répètent pas l'annonce, et le texte
  propre à l'onglet y reste gardé jusqu'à l'envoi, même après une frappe et un rechargement
  (5 textes au plus). « Se déconnecter » efface tous ces textes de l'onglet (poste partagé) ; une session qui expire les garde pour la
  reconnexion du même agent. Si la demande a changé depuis le brouillon repris, un avertissement le dit tant que
  le texte n'est pas retouché. Un champ vidé moins de 5 s avant un rechargement peut laisser revenir l'ancien brouillon. Après un refus de session ou de jeton, l'enregistrement s'arrête jusqu'au rechargement.
- Reporter (P1-T20) : le bouton-icône ouvre un petit menu (`<details>` ; Échap ou un clic à côté le ferme) « Reporter de » 1 heure,
  4 heures, 1 jour, 3 jours, 1 semaine ; `z` reporte d'un jour. L'heure de reprise s'écrit sur la ligne d'état de
  notre moitié (P1-T21c). Les demandes reportées ont leur vue « En pause » (lune).
- Chaque fait une fois (P1-T20, revu par P1-T21c) : le statut est la ligne d'état de notre moitié ; le destinataire
  est une ligne fine « À adresse » au-dessus du champ ; « adresse inconnue » est un badge à côté du nom du contact,
  relié au champ de réponse (`aria-describedby`) pour les lecteurs d'écran ; le texte d'attente du champ dit seulement « Votre réponse… » ; le canal d'un message
  reçu est une icône (nom au survol et pour les lecteurs d'écran).
- Écran compact (P1-T20g, revu par P1-T21c) : l'en-tête du contact tient sur deux lignes, le nom, le numéro et
  l'alerte d'adresse en haut, l'objet et les étiquettes en dessous. Les autres demandes en cours de la personne tiennent en une ligne repliée
  (« Autres demandes en cours : 9 », « Doublon possible » s'il y en a un), la liste s'ouvre au clic.
- État d'envoi (P1-T20h) : après « Envoyer », la pastille passe seule de « en file d'envoi » à « envoyée » ou « échec
  de l'envoi », sans recharger la page ; au-delà de 2 minutes en file, un rechargement montre l'état.
- Enregistrement sans rechargement (P1-T20c) : un changement du panneau Détails (priorité, assignation, langue,
  étiquettes), un statut qui garde la demande à l'écran et une note interne s'enregistrent sans recharger la page :
  le panneau reste ouvert, le brouillon et le défilement restent, « Enregistré » est annoncé et le focus reste dans le
  panneau. La liste de gauche se met à jour à la prochaine page (temps réel : P1-T8c).
- Fichiers joints (P1-T7d, audit du 22 déc. 2026) : au-dessus des outils, sur leur propre ligne, le fichier en route
  (« nom · Envoi du fichier… ») puis chaque refus avec le nom de son fichier. « Envoyer » n'est jamais bloqué : pendant
  un envoi de fichier, la réponse attend, l'écran le dit, et elle part seule une fois les fichiers joints. « Annuler le
  fichier », sur sa ligne, arrête un envoi figé ; le navigateur l'arrête de lui-même après 15 min. Un fichier refusé ou
  annulé, ou un texte changé entre-temps (frappe, « Annuler l'envoi » d'une autre réponse), rend la décision à l'agent. Quitter la page alors demande confirmation.
- Double clic (audit du 22 déc. 2026) : tout formulaire qui écrit porte `hx-sync="this:drop"` et le second clic d'un
  double clic sur le même bouton est ignoré : une seule note, une seule fiche ; retirer vite plusieurs fichiers marche.
- Changement accepté mais page impossible à relire (réseau coupé, panne) : la page reste en place et le message d'état du
  formulaire demande de la recharger.
- Un message destiné à l'agent se vérifie visible, avec une taille réelle, jamais par son seul texte.
- File en direct (P1-T8c) : une demande qui arrive ou change paraît dans la file en moins de 2 s, sans recharger la page
  et sans toucher à la demande ouverte (brouillon, défilement) ; onglet caché, la file est relue quand il revient.
- Demande ouverte en direct (P1-T8c2) : un message reçu, une note, une assignation ou un statut changés ailleurs paraissent
  en moins de 2 s, sans recharger ; « Nouveau message dans cette demande » est annoncé (lecteur d'écran) et le fil suit
  s'il était en bas. Le brouillon, le focus et les volets ouverts restent ; un brouillon commencé avant le changement
  garde sa version : l'envoi est refusé comme périmé, le texte intact (AC-COLLAB-1) ; de même pour un choix du panneau
  pas encore enregistré. Un refus affiché ne disparaît pas à la relecture suivante.
- Envoi sans rechargement (P1-T20j) : « Envoyer » vide le champ, la réponse paraît en bas du fil avec « Annuler
  l'envoi » et son décompte, « Réponse mise en file d'envoi » est annoncé et le focus reste dans le champ. « Annuler
  l'envoi » remet le texte annulé dans le champ, avant ce que l'agent avait commencé à écrire ensuite, focus au bout.
- Volet sur un écran bas (P1-T20i, repris par P1-T21b) : seule la file défile ; le pied (liens d'administration,
  recherche, agent, aide des raccourcis) reste en bas du volet.
- Demande suivante (P1-T20) : « Résoudre » (e), « Reporter » (z) et « Classer en spam » ouvrent la demande qui suit
  dans la liste de gauche (celle d'avant si c'était la dernière), avec la même vue et les mêmes filtres. Seule dans la
  vue, la demande reste affichée avec sa pastille. La liste à côté d'une demande est sa première page (50 lignes) : en
  bas d'une page qui a une suite, ou pour une demande hors de cette page, la demande reste affichée.
- Menu du profil (P1-T20d) : le nom de l'agent, au pied du volet, ouvre vers le haut « Langue de
  l'interface » (Français, العربية, English, chacun écrit dans sa langue, le choix courant en gras) et « Se déconnecter ».
  Échap ou un clic à côté le ferme.
- Collision à l'envoi (P1-T11d) : si la demande a changé pendant la saisie, le message d'état dit « La demande a
  changé pendant que vous écriviez… » et offre un lien-bouton « Recharger en gardant ma réponse » ; après le
  rechargement, la réponse revient dans le champ (qui reçoit le focus) avec « Relisez les nouveaux messages avant
  d'envoyer ». Tout message d'état non vide prend sa propre ligne au-dessus des outils du champ.
- Confirmation avant envoi (P1-T15c) : si la même personne a une autre demande en cours assignée à un autre agent
  ou avec une réponse en file, le message d'état la nomme (lien ouvert dans un autre onglet, pour ne pas perdre la
  réponse saisie) et montre « Envoyer quand même » ; « Envoyer » seul ne fait rien de plus.
- Texte d'un message (P1-T19b) : paragraphes, listes et liens calculés par `domain::richtext` à partir du texte seul,
  sens d'écriture par bloc (`dir="auto"`). Un lien a pour texte son adresse, s'ouvre dans un autre onglet sans
  référent, et n'existe pas dans un message qui porte un avertissement. Au-delà de `MESSAGE_FOLD_LINES` lignes ou de
  `MESSAGE_FOLD_CHARS` caractères, le message est coupé à 15 rem avec « Afficher la suite » (une case à cocher, sans
  script). Un seul bouton « ••• » ouvre la signature et le message cité (texte brut, jamais mis en forme) et la
  version HTML isolée.
- Icônes : au trait, dans un seul fichier `waqf-icons.svg` servi par l'application et appelé par `<use href>`. Ce
  fichier ne contient ni script, ni style, ni adresse externe. Une icône accompagne un texte ; un bouton réduit à une
  icône (28 px) porte toujours un nom accessible (`aria-label`) et une infobulle. Jamais d'emoji comme repère.
- HTML sémantique d'abord (`nav`, `main`, `section`, `h1` à `h3`, `dialog`), ARIA seulement en complément.

## 8. À ne pas faire

Cartes dans des cartes · badges sur chaque ligne · deux boutons pleins côte à côte · icônes sans texte ni nom accessible ·
pastilles de couleur sans libellé · texte centré dans une liste · fenêtre modale pour une action courante ·
message de succès qui reste à l'écran · police ou image venue d'un autre site · effet qui bouge pour faire joli.

## 9. Sources

- Hick (1952) : plus il y a de choix visibles, plus la décision est lente. D'où les vues groupées et la palette.
- Fitts (1954) : une cible grande et proche est plus rapide à atteindre. D'où « Envoyer » sous le texte.
- Treisman et Gelade (1980) : un élément qui diffère par un seul trait saute aux yeux. D'où « ne montrer que l'exception ».
- Cowan (2001) : la mémoire de travail tient environ quatre éléments. D'où quatre zones et peu de groupes.
- Dyson et Haselgrove (2001) : les lignes de longueur moyenne se lisent le mieux. D'où la largeur de la moitié du contact.
- Tuch et al. (2012) : une interface visuellement simple et familière est jugée plus fiable dès le premier regard.
- Nielsen, heuristiques d'utilisabilité : reconnaître plutôt que se souvenir, cohérence, sobriété.
- Documentation publique d'Intercom (« The help desk explained », « How to use Command K ») et de Help Scout,
  lue pour l'organisation de l'écran et les gestes.
- WCAG 2.2, niveau AA.
- Linear, « Behind the latest design refresh » (mars 2026) : gris plus chauds, navigation en retrait, moins de traits.
- Dobres et al. (2016) : un texte sombre sur fond clair se lit plus vite, surtout en petit corps. D'où le thème clair de référence.
