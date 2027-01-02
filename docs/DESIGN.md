# DESIGN — règles de l'interface des agents

Ce document dit **à quoi l'interface doit ressembler et pourquoi**. Il sert de référence à toute tâche qui touche
`crates/web/templates/` ou `crates/web/static/`. Il ne remplace pas `docs/SPEC.md` (ce que le produit fait) ni
`docs/SECURITY.md` (ce qui est interdit). En cas de conflit, la sécurité gagne.

## 0. Deux états : ce qui existe, ce qui est prévu

- **Existe** (dans le code) : la navigation et la liste (P1-T22c, section 2), la demande en un seul flux (P1-T22b, section 2), les réponses types (P1-T22d, section 2) ; pour le reste, l'habillage « Manuscrit »,
  décrit des sections 1 à 9 ci-dessous.
- **En cours** (validé par le propriétaire le 22 déc. 2026, sur maquette) : la direction `docs/design/DIRECTION.md`, un seul flux au lieu
  des deux moitiés. La tâche P1-T22 du PLAN la met en place lot par lot ; chaque lot met à jour les sections qu'il remplace. **Fait** : les
  couleurs, arrondis et boutons communs (T22a), l'écran d'une demande (T22b), la navigation et la liste (T22c), les autres pages (T22e), les réponses types (T22d). Un écran pas encore refait garde sa disposition, décrite en section 2.
- `docs/design/CIBLE.md` (19 déc. 2026) est remplacée ; les renvois « CIBLE » ci-dessous datent les règles des écrans pas encore refaits.
- Ce qui ne change pas : la section 7 (règles de construction liées à la sécurité), la section 8, WCAG 2.2 AA, l'arabe de droite à gauche,
  et l'interdit de tout ornement autre que géométrique.

## 1. But

Un agent bénévole traite une demande en peu de gestes, sans chercher où regarder, sur un ordinateur portable.
L'écran reprend l'organisation des outils de support connus (Intercom, Help Scout, Front) : un agent qui en a
utilisé un s'y retrouve tout de suite (loi de Jakob). On reprend **l'organisation et les gestes**, jamais le
graphisme, les icônes ni les textes d'un autre produit.

Ordre des priorités : lisible, puis rapide, puis joli. La version mobile vient après ; l'écran doit seulement
rester utilisable et ne jamais déborder sur un téléphone.

## 2. L'écran : la navigation, la liste, la demande, le panneau (P1-T22b et T22c)

| Zone | Contenu | Largeur |
|---|---|---|
| Navigation (`.rail`) | « À moi », « Libres », « Mentions », « Toutes », « Réponses types » ; les autres pages (bot, centre d'aide, équipe, chiffres) sous « Plus » (P1-T26) ; au pied, réglages, commandes, aide et profil | 88 px (`--rail`) |
| Liste (`.liste`) | Titre de la vue, recherche (`/`), « Trier et filtrer », onglets, demandes en retard s'il y en a, les demandes | 316 px (`--liste`), repliable |
| Demande (`.flux`) | En-tête, conversation (`#fil`), champ (`.saisie`), l'un sous l'autre | le reste, texte de 740 px au plus (`--texte`) |
| Panneau (`#fiche`) | Contact et ses demandes, puis classement (numéro, priorité, langue, étiquettes) | 304 px (`--panneau`), repliable |

- La navigation est sur fond de nuit (`--nuit`), la liste sur ivoire (`--lettre`), la demande sur `--papier` ; un trait fin sépare le panneau.
- En-tête (P1-T22b) : l'objet en titre, sur toute la largeur. Dessous, le contact, « adresse non confirmée » sur fond safran (prudence, pas erreur) s'il y a
  lieu, l'état, sans ce qui va de soi (« Ouverte », et « à moi » dans la vue « À moi », restent pour les lecteurs d'écran seulement), puis tous les gestes, nommés : « Me l'assigner » (demande libre seulement),
  « Passer à », « Mettre en pause », « … » (Autres actions), « Résoudre » à trait. Aucun geste n'est caché dans le panneau.
- Menus (`details[data-menu]`) : « Passer à », « Mettre en pause » et « … » s'ouvrent sous leur bouton ; un choix par ligne, qui
  agit tout de suite. Échap ou un clic à côté ferme ; Échap et un choix refusé rendent le focus au bouton. Un seul menu
  ouvert à la fois. « Passer à » finit par « Remettre dans Libres » quand la demande est à quelqu'un. Sous 48 rem, un menu prend la largeur de l'écran.
- Conversation (P1-T22b, P1-T23) : un seul fil de discussion. Le contact au début de la ligne, avec ses initiales en tête d'une suite
  (décor, le nom est écrit à côté) ; l'équipe et les notes à la fin. Chaque bulle a la largeur de son texte (35 rem au plus) ; jours et
  événements au milieu. Contact sur ivoire, équipe sur lapis clair, note interne sur safran avec un cadenas et le mot « Note
  interne » ; une réponse annulée est en pointillé, sans fond. C'est la seule partie qui défile ; elle s'ouvre sur le dernier message.
- Échanges précédents (P1-T23b) : au-dessus de la demande ouverte, chacun sous son titre centré entre deux traits, qui reste en vue pendant la lecture ; « Demande actuelle » marque la reprise. Le fil remonte d'une demi-hauteur pour montrer la fin de l'échange arrivé.
- Trajet (P1-T22g) : en tête du fil d'une demande passée par le bot, une étape par ligne, reliées par un trait : « Parcours du bot » (chemin, réponses, « Signaler ce texte… » pour qui suit le bot), puis « Reçue par l'équipe » et sa date. L'icône est à la place du rond des messages, le texte sur le leur.
- Un seul champ (P1-T22b), onglets « Répondre » et « Note interne » (flèches pour passer de l'un à l'autre, `r` et `n`
  directement) : chacun garde son texte. Un message pour la réponse pendant qu'on écrit une note marque l'onglet « Répondre » d'un
  point rouge et il est annoncé. Le destinataire reste écrit au-dessus de la réponse, en entier (une adresse longue a sa ligne).
  Trop haut pour la fenêtre, le bloc défile et la ligne d'envoi reste en bas. Outils à gauche (joindre, « Réponse
  type », mise en forme, aperçu), « Envoyer » à l'autre bout, seul bouton plein. L'annulation de 10 s est juste au-dessus du champ.
- Montrer le nécessaire, replier le rare (P1-T26) : dans la liste, la demande ouverte a un fond, pas de cadre (le cadre est au focus).
  « Fusionner », « Exporter » et « Effacer » sont sous « Gérer cette personne », et les pages rares sous « Plus » ; tout ce qui est
  replié reste dans Ctrl K. Un choix du panneau (`select.calme`) se lit comme un texte et prend son cadre au survol et
  au focus. La note interne a les mêmes boutons de mise en forme (P1-T31). Champ vide et sans curseur : mise en forme, aperçu et délai d'annulation s'effacent sans perdre leur place.
- Ctrl Entrée (Cmd Entrée sur Mac) envoie la réponse ou range la note, par le même chemin que le bouton : même délai d'annulation,
  mêmes confirmations. Entrée seule va à la ligne.
- Panneau (P1-T22b) : ouvert d'office à partir de 85 rem (1360 px), il garde le dernier choix sur l'appareil (`localStorage`,
  clé `waqf.fiche`) ; plus étroit, il part fermé et passe par-dessus la page, Échap le ferme. `p`, `t` et la palette l'ouvrent.
- Présence (P1-T11c) : juste au-dessus du champ, en 13 px, les collègues sur la même demande ; « Nour écrit une
  réponse… » en lapis et gras, d'abord, puis « Karim consulte » en encre atténuée. Rien quand personne d'autre n'est là.
  Envoyer pendant qu'un collègue écrit fait confirmer dans la zone d'état du champ : le collègue est nommé, et
  « Envoyer quand même » est un bouton à trait (le seul bouton plein reste « Envoyer »).
- Proposition (P1-T21d1, CIBLE §7) : une réponse type insérée et pas encore retouchée est une proposition. Le cadre du
  champ passe en pointillé lapis et « Modifier », « Écarter » (boutons à trait) apparaissent juste dessous. Écarter
  remet le texte et les actions d'avant la première insertion, focus au champ ; taper dans le champ ou Modifier adopte
  le texte (trait plein en 200 ms, curseur à la fin). Ctrl Z jusqu'au texte d'avant vaut Écarter (actions en file
  comprises) ; une frappe pendant la lecture d'une seconde réponse adopte la première, et Écarter, écrit comme une
  saisie, se rattrape par Ctrl Z. L'insertion est annoncée (« Réponse proposée : Modifier ou Écarter »).
  Avec le focus dans le champ, un anneau lapis s'ajoute. « Envoyer » reste le seul bouton
  plein, et reste un geste de la personne.
- Brouillon de l'IA (P6-T5b2c) : « Demander à l'IA » (bouton sans trait) suit « Réponse type » dans la barre du champ, et n'existe que si l'IA est
  allumée. L'attente, la panne ou la raison de ne rien proposer tiennent sur une ligne au-dessus du champ (`role="status"`), mise à jour sans recharger.
  La proposition est un bloc replié ou ouvert, au trait pointillé lapis : texte mis en forme (30 % de la hauteur, puis il défile), fiches citées, et en
  couleur de prudence ce que l'IA n'a pas lu. « Insérer dans la réponse » (bouton à trait) l'ajoute au champ comme une réponse type.
- Un autre service d'IA (`/admin/ai`, P6-T11e2) : sous les réglages, le service enregistré, « Tester » et « Oublier », puis le choix. L'adresse n'est à taper que pour « Autre service… ». La clé d'API se tape sur la page de confirmation, après la clé d'accès, à côté du nom du serveur qui la recevra ; elle ne se réaffiche jamais.
- Sujets réservés à une personne (`/admin/ai/topics`, P6-T10) : d'abord la liste de ceux de l'application, sans bouton, puis une seule zone de texte, un sujet par ligne ; une erreur nomme sa ligne et garde la saisie.
- Essayer l'IA (`/admin/ai/sandbox`, P6-T7) : la question et la langue, puis le dernier essai, dans l'ordre où l'on juge : la réponse encadrée d'un trait pointillé (texte de l'IA, comme dans une demande), la vérification, les fiches, ce que l'IA a lu, le coût en une ligne. Pendant l'attente le formulaire disparaît et la page se relit seule.
- Réglages de l'IA (`/admin/ai`, P6-T5b2d) : une case, puis une liste par fonction (P6-T12 : ce qu'elle lit est écrit dessous ; ce qui n'appelle aucun modèle est dit en une phrase, jamais montré avec un choix sans effet ; un service pas encore permis reste visible et grisé, avec dessous la liste de ce qui manque), deux nombres avec leurs bornes, puis « Ce que l'IA connaît » en phrases comptées, chacune avec
  le geste qui la corrige. Aucun bouton plein : rien n'est enregistré avant la page de confirmation (avant, après, ce qui change pour les personnes).
- « Demander » (P1-T25a, à la place du champ d'ordre de P1-T21d2) : première entrée de la navigation, sur tous les écrans. Le panneau
  s'ouvre à côté de son bouton, par-dessus la liste, à côté de la demande ouverte ; liste repliée ou page sans liste, il couvre le début du contenu ; au téléphone, il
  est sous la navigation, sur toute la largeur. Sous 62 rem, il se retire dès que l'ordre est fait. Fermé, il rend le focus là où il était. Ce n'est pas une fenêtre : la page reste lisible et utilisable. Un titre, un champ à trait, puis des exemples, que la réponse
  remplace. Entrée envoie la phrase au serveur, qui dit ce qu'il a compris ; la ligne d'état (`role="status"`) l'annonce. Un geste qui
  change la demande montre « Compris : <geste> » puis Valider et Annuler (boutons à trait, focus sur Valider, Échap annule, puis
  ferme) ; aller se fait tout de suite, sans message ; un geste à finir à la main (priorité, langue, étiquette, répondre, assigner) place le curseur et dit
  « À vous de continuer : … », même choisi par le modèle puis validé (sous 62 rem, le panneau se retire : le curseur seul le montre) ; un geste validé dit « Demandé : … » (la page dit s'il est fait) ; une réponse type nommée arrive en
  proposition, sur sa propre ligne ; envoyer est refusé en mots.
  Phrase lue par le modèle (P1-T25b) : « L'IA lit votre phrase… », puis « L'IA propose : <geste> » avec les mêmes boutons ; aucun autre signe.
  « Parler » (P1-T25d) : bouton de 44 px au bout du champ, micro turquoise ; plein, avec un halo qui bat, pendant l'écoute (sans battement si l'appareil demande moins de mouvement), et son nom devient
  « Terminer ». La ligne d'état dit l'écoute, où va la voix, puis le résultat. Absent si la voix est éteinte, ou si le navigateur n'a pas de micro à offrir.
- Page « Demandes » (P1-T21e1, CIBLE écran 09) : pleine largeur, sans volet. En tête le titre, le compte trouvé, la
  période, et « Échap retour à ma file » ; le champ à trait avec la loupe ; « Regrouper par » en segments (le choisi
  souligné de lapis, `aria-current`) et, au bout, l'élargissement à toute la période. À gauche les groupes (titre, nombre,
  « N en cours » à l'autre bout, trois lignes puis « N autres » replié dans un `<details>`), chaque ligne un lien
  entier : contact, objet, à qui (ou l'état si la demande est close), âge. À droite l'aperçu collant : le dernier message
  du contact sur le fond « lettre », « Ouvrir Entrée » à trait et le nombre de messages. Sans
  script, l'aperçu montre la première ligne ; avec `waqf-search.js`, il suit la ligne qui a le focus ou la souris (copie
  d'un `<template>` déjà échappé, jamais `innerHTML`). Sous 48 rem, l'aperçu passe sous la liste. Le volet offre
  « Chercher des demandes » (touche `/`) juste au-dessus du bouton de la palette, renommé « Commandes ».
  Gestes en lot (P1-T21e2) : pour qui traite les demandes, une case lapis (`accent-color`) avant chaque ligne, hors du
  lien ; sous l'aperçu, « Demandes cochées : N », puis deux rangées liste + bouton à trait (« Étiqueter », « Passer à »),
  cachées par `:has()` tant que rien n'est coché ; aucune fenêtre. Le compte rendu (« Demandes étiquetées : 1 · restées
  telles quelles : 2 ») est une ligne `role="status"` sous les segments ; un refus s'écrit sous les gestes.
- Navigation (P1-T22c) : une icône et un mot par entrée, jamais une icône seule. Un nombre seulement pour ce qui attend
  quelqu'un : À moi (à traiter), Libres, Mentions non lues ; « Toutes » n'en a pas. En bas, « Réglages » (une page, selon
  les droits) et le profil. Les commandes (Ctrl K) et l'aide des touches sont sous le profil, avec leur nom et leur touche (P1-T29) :
  deux icônes sans mot ne se devinaient pas. Sur un écran tactile étroit, elles n'y sont pas.
- Une demande au téléphone (P1-T29) : trois gestes sur une ligne, les autres derrière « … » ; `.aller-repondre`, seul bouton plein
  tant que le champ est hors de l'écran. Un mot court qui inquiète s'explique quand on l'ouvre (`.mot-dit`), souligné de points.
- Une ligne de liste (P1-T30) : ce qui distingue une demande d'une autre. Pas de salutation ; marques et aperçu sur une ligne
  (`.conv-bas`) ; rien sur ce qui va bien. Un repli de page (`.repli`, `.plus`) est un trait et un chevron, jamais un cadre, et deux
  traits ne se suivent jamais. Une page a une seule ligne de retour (`.back`), au-dessus de son titre. Une liste qui se filtre tient sur
  une ligne (`.filtres`), son bouton discret. Un code se propose d'après le libellé (`data-code-de`).
- Autres pages (P1-T22e, `page.html`) : la même navigation, au même endroit, puis une colonne qui défile. En tête, le titre
  (20 px), une phrase, et l'action principale de l'autre côté ; un seul bouton plein. Une page de second rang (une personne, une
  invitation, une passkey) porte au-dessus de son titre un lien vers la page qui la contient. L'entrée marquée est celle de la page
  ou de celle qui la contient ; « Réglages » (P2-T36a) mène à une page qui range chaque réglage par sujet : son nom à gauche, son état à droite. Une date s'écrit en toutes lettres (« 23 décembre 2026 »). Au
  téléphone, la navigation est en haut et un tableau trop large défile seul. Le journal d'audit, lui, ne défile
  pas : au téléphone, chaque ligne se lit de haut en bas, chaque case précédée de son nom (P1-T22p).
- Pages de réglages (P1-T27). Chaque règle a sa source :
  - « À regarder » ouvre `/admin` : ce qui est anormal, avec son lien ; la ligne porte aussi un badge de prudence. Le normal reste
    en gris, sans pastille (GOV.UK, « Task list » : attirer l'œil sur ce qui demande un geste).
  - Un réglage rare va sous `details.plus`, dont le nom dit le contenu, jamais « Avancé » ni « Plus » (Nielsen, « Progressive
    disclosure » : « Say what's inside », deux niveaux au plus). Un repli ne cache ni une protection, ni un effacement de données
    personnelles, ni un état anormal (même source : les risques restent au premier niveau), ni ce que la plupart utilisent (GOV.UK,
    « Details »). Un sujet n'a un repli que pour deux réglages rares au moins.
  - Une ligne montre l'état, pas une description (Android, « Settings ») ; toute la ligne s'ouvre. Des jours pleins se disent en
    jours : « 7 jours », pas « 168 heures ». Un champ en heures le dit dessous, pendant la saisie (`fields::days`, P1-T27e).
  - Un fichier se choisit par `.fichier` : notre bouton, dans la langue de l'outil, sous le vrai champ invisible ; puis son nom.
  - Au téléphone, les champs et boutons de `.reglages-form` font 44 px de haut au moins, et le texte d'un champ 16 px (sous 16, l'iPhone agrandit la page).
  - Sur une page de réglage (`.reglage-bloc`) : le nom et l'explication d'un côté, ce qu'on règle de l'autre (Shopify, modèle
    « Settings ») ; un nombre se lit en face de son nom ; un bouton d'enregistrement par bloc (Primer, « Saving »), discret, plein quand
    son formulaire a changé (P1-T29).
  - Page « IA » et boîtes mail (P1-T27d) : une page qui s'enregistre en une fois est un seul formulaire coupé en blocs, avec un seul
    bouton (`.champs`). Le repli des limites dit leur valeur ; celui du service extérieur s'ouvre quand il reste une condition à
    cocher ; celui d'une boîte dit ses serveurs, et un mot de passe absent reste devant avec sa commande.
- Une vue a une seule place (P1-T22c) : trois onglets « À traiter », « En attente », « En pause » pour « À moi » et pour
  « Toutes » ; « En retard » en tête de liste, sur fond rouge clair, seulement s'il y en a ; le reste (bientôt en retard,
  résolues, spam) en tête du menu « Trier et filtrer », avec les filtres. L'onglet ou la vue ouverte porte
  `aria-current="page"`, l'entrée de navigation qui la contient `aria-current="true"`.
- Incidents en cours (P4-T4d) : au-dessus de la liste, une ligne repliée avec leur nombre, seulement s'il y en a ; le clic les
  montre, du plus grave au moins grave. Rien ne clignote et rien ne s'ouvre seul. Elle suit la liste : repliée, ou au
  téléphone sur la page d'une demande, elle n'est pas montrée.
- Sans demande ouverte, la liste est toujours visible. À côté d'une demande, elle est ouverte à partir de 62 rem (992 px),
  repliée de 48 à 62 rem ; repliée, elle laisse la navigation et ses
  nombres. Bouton en tête de la navigation ou touche `[` (qui suit le réglage des touches seules). Le dernier choix est gardé
  sur l'appareil (`localStorage`, clé `waqf.volet`). Sous 48 rem, la navigation passe en haut et la liste occupe l'écran ;
  sur une demande, elle s'ouvre par le bouton et le choix n'est pas gardé.
- Navigation au téléphone (P2-T12b, sous 48 rem) : une seule ligne de 56 px, dès 320 px de large : le bouton de la liste (sur une
  demande), les quatre vues et « Menu ». « Menu » ouvre dessous, sur fond de papier, les pages, les réglages, les commandes,
  l'aide et le profil, chacun avec son mot, en lignes de 44 px. Il porte la marque de l'endroit quand la page ouverte y est rangée,
  et « En absence » à la place de son icône. Échap ou un clic à côté le ferme (`popover` du navigateur : il s'ouvre sans script).
- Une ligne : initiales (décor), nom, âge, objet, début du dernier message, puis en mots ce qui sort de l'ordinaire :
  « Priorité urgente » ou « haute », en retard, expéditeur non vérifié, « Mon brouillon ». Le statut n'y est pas répété : la
  vue le dit déjà (sauf dans Mentions, qui mélange les statuts).
- Réponses types (P1-T22d) : la même navigation et la même liste repliable, puis la réponse ouverte à côté.
  - La liste se replie à côté d'une réponse ouverte ou d'une création ; seule, elle reste.
  - Liste : « Toutes » et « À revoir », avec leur nombre ; « Nouvelle » pour en créer une. Une ligne dit l'état en mots (« Arabe à revoir »,
    « 3 langues à jour »), puis officielle, archivée, publique ; « réservée aux agents », le cas courant, ne s'écrit que sur la page.
  - En-tête : le titre, une phrase (responsable, vérifiée le ; la langue d'origine est le premier onglet) et « … » pour marquer vérifiée, archiver ou restaurer.
  - Une langue à la fois : un onglet par langue avec son état en mots, « Ajouter une langue » au bout. Une langue à revoir s'ouvre d'abord.
    L'original à gauche, la traduction à droite, un passage par ligne ; seul ce qui demande un geste est sur fond safran.
  - Plié par défaut : « Modifier tout le texte », « Faire de cette langue l'original », « Responsable, visibilité et actions à l'envoi ».
    « Enregistrer » est le seul bouton plein. Un refus rouvre la bonne langue et la bonne partie, avec le texte tapé ; s'il
    n'a plus de champ (réponse archivée entre-temps), il reste à l'écran à recopier.
  - Un texte commencé revient quand on change de langue ou de réponse, ou qu'on enregistre le passage d'à côté : il est
    gardé dans l'onglet jusqu'à son enregistrement ou la déconnexion.
  - Créer : `/responses/new`, dans la même page ; le réglage de la langue d'origine de l'équipe n'est que là, plié.
  - Sous 48 rem : la liste ou la réponse, jamais les deux, avec un lien de retour ; l'original passe au-dessus de sa traduction.
- Centre d'aide (P4-T1f1), dans la colonne des autres pages : un article par ligne sous le titre de sa collection, chaque langue
  avec son état en mots. En écriture, le champ d'un côté, l'aperçu de l'autre (dessous sous 48 rem) ; sur `/kb/new`, « Enregistrer
  » est le seul bouton plein ; sur un article, c'est le geste suivant (« Proposer à la relecture », « Publier » ou « Restaurer »),
  les autres gestes sont dans un menu, et ceux qui sont impossibles ou sans droit n'apparaissent pas (P4-T1f2). Une confirmation
  prend la place du message, dit ce que verra le public et reçoit le focus ; le geste fait, la page revient avec sa phrase, qui le
  reçoit. La réponse ne remplace jamais le champ : le message, l'état et la révision changent autour de lui, le curseur et
  l'aperçu restent. Message et aperçu s'annoncent (`role="status"`) sans prendre le focus ; le champ refusé est marqué
  (`aria-invalid`). Un conflit montre le texte en vigueur au-dessus de l'aperçu. Un texte commencé revient, comme pour les
  réponses types, avec sa collection, sa langue et son adresse. Citation : trait au début de ligne. En arabe, l'italique devient
  un soulignement pointillé, le gras reste gras. Sous le texte, un panneau replié tient les informations de l'article, puis son
  adresse tant qu'il n'a jamais été publié ; ses boutons sont à trait, et l'enregistrer ne touche pas au texte commencé (P4-T1f2b).
  Près de son bouton, il dit s'il remet l'article en brouillon. Changé par un collègue, il revient à jour, ouvert, avec le conflit
  du texte. Un geste avec des informations pas enregistrées est refusé, comme pour le texte. Chaque zone a son refus
  (`kb-problem`, `kb-info-problem`) ; une confirmation refusée donne le focus à son message.
  Page des collections (P4-T1f2c) : « Monter » et « Descendre » sur chaque ligne, le bouton garde le focus après le déplacement
  (l'autre au bout de la liste) ; un titre par langue dans un panneau replié ; « Créer la collection » est le seul bouton plein.
  Un renommage refusé garde la saisie ; si les titres ont changé, ceux en vigueur sont au-dessus.
  Traduction (P4-T1f3a) : sous l'en-tête, les autres langues avec leur état et « Traduire en ». L'original se lit de l'autre côté de
  la saisie, au-dessus de l'aperçu, dans un panneau ouvert qui se replie (dessous sous 48 rem) ; chaque côté a sa langue et son sens
  d'écriture. S'il a changé, le panneau le dit et mène à la comparaison ; « Traduction à jour », bouton à trait, est sous « Enregistrer ».
  Langue déjà traduite entre-temps : le refus mène à la traduction existante.
  Image (P4-T1f3b) : panneau replié sous « Enregistrer », fichier puis texte de remplacement ; Entrée envoie, l'image s'écrit au curseur
  (à la fin si le champ n'a pas encore servi) et le focus revient au texte. Une ligne par image dit où elle en est, hors du panneau.
  « Enregistrer » ou un geste pendant l'envoi attend, puis se fait seul ; si l'envoi échoue, il ne se fait pas, et la ligne le dit.
- Aucune demande choisie : une étoile à huit branches et une phrase. L'autre place du motif est le pied de la navigation,
  jamais sous un texte de la liste.
- L'écran occupe toute la hauteur de la fenêtre (`100dvh`). **La page ne défile jamais** : chaque zone défile seule.
- Sous 48 rem de large, les zones s'empilent et la page défile d'un bloc. Rien ne déborde à 390 px.
- La liste reste visible à côté de la conversation ouverte : on passe d'une demande à l'autre sans revenir en arrière.
- Chaque chose a une seule place. Une action ne figure pas à deux endroits de l'écran.

- Éditeur du bot (P5-T11, refait en P5-T7j, `.atelier`) : deux rangées, puis le dessin sur toute la place qui reste.
  - **Première rangée** : le nom de la page et ce qu'elle montre, « En préparation » ou « En ligne », ce qui est à corriger, « Gérer le bot » (menu : parcours,
    à faire, historique, listes, importer) et le seul bouton plein, « Mettre en ligne… ». **Seconde rangée** : les parcours, la couche montrée, puis les
    outils du dessin (annuler, rétablir, chercher, « Dessin » ou « Liste », « Aperçu »). Un choix parmi quelques-uns est une `.bascule` : tous visibles, celui d'aujourd'hui en lapis pâle.
  - **Bloc** : blanc, à trait, en 13 px : icône et sorte, deux lignes de texte, une ligne par sortie ; ses hauteurs sont fixes et partagées avec `web::bot_canvas`. Son
    en-tête prend la couleur de sa famille (`web::bot_canvas::tone`) : il parle (neutre), il demande (lapis), il répond (vert), il passe à l'équipe (`--equipe`, prune),
    le Début (nuit). L'icône et le nom disent la même chose : jamais la couleur seule. Il se place en face du bouton qui y mène ; ses liens ressortent en lapis quand
    il est choisi ou survolé. Ouverture à 90 %, le Début sous les yeux ; la barre du zoom et la mini-carte flottent sur le dessin, sans recouvrir le bloc atteint au clavier.
  - **Colonne de côté** (23 rem, du côté où finit la lecture) : « Bloc » ou « Aperçu ». Le bloc choisi montre une langue à la fois, avec un point sur celle où un texte
    manque, ou « Toutes » ; chaque bouton du bloc est un groupe à trait. L'aperçu est la page du visiteur dans une fenêtre posée sur `--lettre` ; il suit le bloc
    choisi, garde son écran après un enregistrement et se masque. Langue et colonne masquée sont gardées par le navigateur. Sous 60 rem, une zone à la fois ; un menu ouvert prend toute la largeur.
  - Un bloc hors de la recherche, ou où un lien tiré ne peut pas arriver, pâlit sans disparaître. Vue « Liste » : 12 px par niveau, une sortie en gras, ce qui manque entre parenthèses.
- Écrans du bot chez le visiteur (`waqf-bot.css`) : ce que dit le bot est sur un fond pâle, ce qu'il demande est le titre ; un choix est une ligne de 48 px au moins, à
  chevron dans le sens de la lecture ; les choix fixes (« Je ne sais pas », « Écrire à l'équipe ») restent des liens, sur une même ligne.

## 3. Densité et typographie

| Usage | Taille |
|---|---|
| Texte des messages et champ de réponse | 15 px (0,9375 rem) |
| Vues, liste, panneau de détails | 14 px (0,875 rem) |
| Heures, marques, libellés, légendes | 13 px (0,8125 rem), jamais moins de 12 px |
| Titres de zone et nom du contact (en-tête de la conversation) | 16 px, gras |
| Nom du contact dans les détails | 15 px, 600 |

- **Remplacé par P1-T21a (19 déc. 2026)** : polices **Readex Pro** (l'outil et nous, variable de 160 à 700, latin et arabe),
  et **IBM Plex Mono** (les touches), une seule voix pour toute la demande (Markazi Text retirée par P1-T22b),
  licence SIL OFL 1.1, servies par l'application elle-même (`/static/*.woff2`, 4 fichiers, environ 94 Kio en tout ; chaque jeu,
  latin, latin étendu ou arabe, n'est téléchargé que s'il sert). Aucune police ne vient d'un autre site : rien ne change dans la CSP.
  Repli sur les polices du système. Texte courant en 14 px, graisse 400 ; graisses permises : 400, 500, 600
  (`docs/design/CIBLE.md` §4). Les tailles et les graisses des zones existantes (tableau ci-dessus, « gras », 600 et 700
  dans `waqf.css`) restent jusqu'au lot qui refait chaque zone.
- Pas d'italique décoratif, pas de capitales sauf le petit titre de groupe.
- Une ligne de liste tient en **trois lignes au plus** : qui et quand ; le sujet ; un aperçu atténué. Une quatrième
  ligne n'apparaît que pour une exception (voir §5).
- Le texte d'une demande fait 740 px au plus : des lignes courtes se lisent mieux (Dyson et Haselgrove, 2001).
- Espacements pris dans une seule échelle : 2, 4, 6, 8, 10, 12, 14, 16, 20, 24 px. Pas de valeur hors échelle, sauf le
  trait de 1 px (filets, intervalle entre deux lignes de liste) et 32 px (avatar, espace avant le pied de la zone des vues).
- Séparations par un **trait de 1 px** ou par un fond légèrement différent, jamais les deux, jamais d'ombre portée
  décorative, jamais de cadre dans un cadre.
- Cibles cliquables : 34 px de haut au moins pour les boutons et les listes de choix (P1-T22a), 36 px pour les vues et les options de la palette ;
  24 px au strict minimum pour un lien (WCAG 2.2, critère 2.5.8). « Me l'assigner » est un lien de 32 px.

## 4. Couleurs

**Remplacé par P1-T22a (22 déc. 2026)** : couleurs, arrondis et ombre sont les jetons de `docs/design/jetons.json`, copiés à l'identique
dans `waqf.css` (test `ac_p1_t21_tokens_match_design_reference`, en clair et en sombre) ; leurs rôles sont dans `docs/design/DIRECTION.md` §3.
**Lapis** pour l'action, **rouge** pour l'urgent et le danger, **safran** pour la note interne et la prudence, **vert** pour ce qui est fait,
**turquoise** réservé à l'IA et à la voix. Le thème sombre suit le système de l'agent (`prefers-color-scheme`). Boutons de 34 px à angles de 6 px,
44 px au téléphone pour l'envoi ; plus de pan coupé ni de pilule ; barres de défilement fines.

Le temps de la refonte, les anciens noms de `waqf.css` (`--bg`, `--accent`, `--warn-bg`…) restent, mais chacun lit un jeton et
n'a pas de valeur à lui. Chaque lot de P1-T21
remplace ces noms dans les écrans qu'il refait. Le tableau ci-dessous reste la règle des écrans pas encore refaits.

| Rôle | Règle |
|---|---|
| Fond, surfaces, traits | Blanc et gris chauds. La zone des vues a un fond légèrement gris. |
| Accent (bleu lapis) | **Un seul bouton bleu d'accent par écran** : l'action principale (« Envoyer »). Aussi pour les liens. |
| Actions de statut | Depuis P1-T21c, « Résoudre » et « Rouvrir » sont des boutons **à trait** (`.btn-2`) dans l'en-tête ; « Me l'assigner », « Passer à », « Mettre en pause » sont des boutons légers (`.btn-3`), à côté ; « Reprendre » est à trait, avant « Résoudre », toujours en dernier. Les autres actions (« Enregistrer », « Autres actions ») sont des boutons **neutres à bordure**. |
| Message du contact | Sur le fond ivoire `--lettre`, celui de l'équipe sur lapis clair, la note interne sur safran (P1-T22b). |
| Note interne (P1-T10) | Fond **safran clair** (`.message.note`), avec un cadenas et le mot « Note interne » écrit avant le nom de l'auteur : jamais confondue avec une réponse. Son champ est l'onglet « Note interne » du champ unique, aux mêmes couleurs, avec son propre bouton à trait (« Ajouter la note ») ; touche `N` et commande de la palette « Écrire une note interne ». Mention (T10b) : `@` ouvre sous le champ une liste des collègues (flèches, Entrée ou Tab, Échap, souris) ; la note mentionne ensuite « Pour : » et les noms, sous son texte, en petit. |
| Avertissement | Or, avec une icône et un texte. Réservé à ce qui demande de la prudence. |
| Erreur, danger | Rouge, avec une icône et un texte. |

- La couleur n'est **jamais le seul signal** : il y a toujours un texte, et une icône pour les avertissements.
- Contrastes : texte 4,5:1 au moins, bordures de champs et focus 3:1 au moins (WCAG 2.2 AA), vérifiés par axe
  dans les tests de bout en bout, en clair et en sombre, en français et en arabe.
- Pas de dégradé, pas de texte gris sur fond coloré, pas de couleur vive sur une grande surface.

## 5. Ne montrer que l'exception

L'œil repère tout de suite ce qui diffère du reste (Treisman et Gelade, 1980), à condition que le reste soit calme.

- Dans la liste, une demande normale n'a **aucune marque**. Seuls apparaissent, en mots : priorité haute ou urgente,
  mon brouillon (§2), en retard, expéditeur non vérifié, courrier indésirable. Une étiquette (par ex. « sensible »)
  se lit dans le panneau de détails et sert de filtre.
- Le nom est en gras quand une réponse est attendue de notre part (avec un texte caché pour les lecteurs d'écran).
- Les heures sont relatives (« 3 min », « 4 h ») ; l'heure exacte en UTC est dans l'infobulle.
- Les avertissements d'un message sont regroupés dans **un seul encadré**, au-dessus du message concerné.
- Pas plus de quatre groupes d'information par zone (Cowan, 2001). Ce qui sert rarement va dans la palette (§6).

## 6. Clavier

- Les gestes courants ont une touche, comme dans Intercom : `j` / `k` (demande suivante, précédente), `r`
  (répondre), `a` (assigner), `e` (résoudre), `z` (mettre en pause ou reprendre), `p` (priorité), `t` (étiquette), `?` (aide). Pas de touche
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
- « Mettre en pause » et « Résoudre » sont dans l'en-tête de la conversation : ce ne sont pas des actions rares. La palette
  ne fait que les rappeler, avec leur touche directe.
- Une liste de choix (« Priorité », « Langue ») n'envoie **rien** au changement de sa valeur : au clavier, chaque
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

- Une seule feuille de style écrite à la main pour l'outil, `waqf.css`, servie par l'application avec une empreinte SRI. Les pages publiques (centre
  d'aide, P4-T2a ; suivi d'une demande, P3-T3b) ont la leur, `waqf-aide.css` : mêmes jetons et polices, une colonne de 740 px au plus, texte de 16 px au moins (interligne
  1,9 et aucun italique en arabe), sombre selon le système, imprimée en clair ; aucune carte, aucun ornement ; des
  boutons pour « Chercher » (P4-T2b), l'avis sur un article (P4-T2c) la page de suivi et la page du formulaire du site (P3-T2a ; un seul plein, refus sur fond de prudence au-dessus du champ en cause).
  Les pages où l'on écrit (accueil du cadre, formulaire, bot, suivi) ajoutent `waqf-demande.css` (P3-T6), et les écrans du bot `waqf-bot.css` (P5-T7j), sans jeton à elles.
  Une seule information par ligne : l'état d'abord, une date ou une précision en encre atténuée, à la même taille (16 px au moins partout). Une liste de titres a un trait fin entre deux lignes de 44 px
  environ ; le lien d'un titre de rayon est de l'encre. Chaque page du centre d'aide finit par « Écrire à l'équipe » (P4-T6). Le bouton posé sur un autre site (P3-T2b) porte ses couleurs dans son script, recopiées des jetons, et la police du système : rien ne se charge avant le clic.
  **Aucun framework, aucune ressource externe, aucun style ni script dans la page** (CSP `style-src 'self'`,
  `script-src 'self'`, Trusted Types). Pas d'attribut `style` ni `on…`. Jamais `innerHTML`.
- Propriétés logiques seulement (`inline-start`, `block-end`…) : la page en arabe se retourne sans règle à part.
  Un texte de contact est toujours dans un `<bdi>` ; une date ou une adresse est en `dir="ltr"`.
- Pas d'animation décorative. Respect de `prefers-reduced-motion` si un mouvement devient utile un jour.
- Ornements : géométrie seulement (étoile à huit branches, treillis), jamais de calligraphie ni de texte
  sacré. Ils sont décoratifs : `aria-hidden`, sans prise sur la souris, dessinés en SVG dans la page (pas d'image
  externe), discrets en clair comme en sombre. Avatars ronds. Depuis P1-T21c, plus de
  double filet ni d'étoile aux séparateurs de jour (le motif n'a que quatre places, CIBLE §5).
- Conversation : un séparateur par jour (« Aujourd'hui » pour le jour courant) ; au-dessus de chaque message, le
  nom de l'auteur, l'heure seule, le canal (message reçu) ou l'état d'envoi (réponse), sans point médian.
  Deux messages qui se suivent du même auteur, le même jour, sont groupés : le second ne garde que son heure, à côté de sa bulle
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
- Champ compact et brouillon (P1-T20) : vide, le champ a deux lignes et laisse plus de la moitié de la hauteur à la conversation,
  même sur un portable à 529 px utiles ; il grandit avec le texte jusqu'à 40 % de la hauteur, puis défile. L'aide « Ctrl K » sous le champ est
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
- Mettre en pause (P1-T20) : le bouton ouvre un menu « Mettre en pause pendant » 1 heure,
  4 heures, 1 jour, 3 jours, 1 semaine, ou les durées réglées par l'organisation (P2-T40a) ; `z` prend l'habituelle (un jour). L'heure de reprise s'écrit dans l'état, en tête.
  Les demandes en pause ont leur vue « En pause » (lune).
- Chaque fait une fois (P1-T20, revu par P1-T22b) : le statut est dans l'en-tête, le numéro et les étiquettes dans le panneau ; le destinataire
  est une ligne fine « À adresse » au-dessus du champ ; « adresse non confirmée » est un badge à côté du nom du contact,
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
- Écran bas (P1-T20i, repris par P1-T22c) : seule la file défile ; la navigation se resserre et son pied (réglages,
  commandes, aide, profil) reste visible.
- Après un geste (P1-T22f) : « Résoudre » (e), « Mettre en pause » (z), « Spam », « Passer à » et « Remettre dans Libres »
  laissent la demande à l'écran. Un bandeau vert clair prend la place du champ : ce qui est fait avec une coche, un geste pour revenir dessus
  en bouton léger, « Continuer ici » à trait, « Demande suivante » plein (le seul de l'écran, il a le focus : Entrée y mène).
  La suivante est celle qui suit dans la liste de gauche (celle d'avant si c'était la dernière), même vue, mêmes filtres ;
  seule dans la vue, le bandeau ne la propose pas. « Continuer ici » et `r` rendent le champ avec son texte. La liste à côté
  d'une demande est sa première page (50 lignes) : pour une demande plus loin, la suivante est la tête de la liste. Pendant les 10 s où un envoi
  s'annule, « Demande suivante » est aussi à côté de « Annuler l'envoi ».
- Résoudre sans avoir répondu (P1-T22f) : une phrase sous les gestes et « Résoudre sans répondre », qui a le focus ; pas de
  fenêtre.
- Menu du profil (P1-T20d) : les initiales de l'agent, au pied de la navigation, ouvrent un menu avec son nom, sa présence (P1-T13a : « en
  absence » ou « de retour » ; l'absence est rappelée sous les initiales), « Langue de l'interface » (Français, العربية, English, chacun écrit dans sa langue, le choix courant en gras) et « Se déconnecter ».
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
  script). Un seul bouton « ••• », à côté de la bulle (P1-T23), ouvre l'email d'origine : la version HTML isolée,
  puis, plié dessous, le texte brut retiré (signature et message cité, jamais mis en forme) ; ce texte seul s'il n'y a pas de HTML. Il a
  un fond quand du texte est caché. Une image montrée sous le message n'a plus sa marque « [image: nom] » dans le texte.
- Email mis en page (P1-T23c) : lu dans la bulle comme un message ordinaire, titres en gras ; après le libellé d'un lien, le site où il mène,
  plus petit et seul cliquable. L'original, sous « ••• », s'ouvre dans un cadre plus haut (35 rem au plus, moins sur un écran bas).
- Original ouvert (P1-T23e) : il prend la place de la bulle, « ••• » reste à côté pour revenir. Le fil défile juste assez pour le montrer (son début, s'il est
  plus haut que la zone de lecture) ; le texte brut et le message cité, dépliés sous l'original, ou sous la bulle quand il n'y a pas de HTML, aussi.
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
- Dyson et Haselgrove (2001) : les lignes de longueur moyenne se lisent le mieux. D'où la largeur du texte d'une demande.
- Tuch et al. (2012) : une interface visuellement simple et familière est jugée plus fiable dès le premier regard.
- Nielsen, heuristiques d'utilisabilité : reconnaître plutôt que se souvenir, cohérence, sobriété.
- Documentation publique d'Intercom (« The help desk explained », « How to use Command K ») et de Help Scout,
  lue pour l'organisation de l'écran et les gestes.
- WCAG 2.2, niveau AA.
- Linear, « Behind the latest design refresh » (mars 2026) : gris plus chauds, navigation en retrait, moins de traits.
- Dobres et al. (2016) : un texte sombre sur fond clair se lit plus vite, surtout en petit corps. D'où le thème clair de référence.
