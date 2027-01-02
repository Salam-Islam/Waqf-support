# BOT — le bot à boutons et son éditeur

Ce document décrit le bot de qualification (SPEC §11) et l'écran qui permet à l'équipe de le lire, de le corriger et de le mettre en ligne sans code.
Il a été validé par le propriétaire le 15 décembre 2026 (décisions V1 à V6 de la §12). L'architecture est fixée par l'ADR 0016, les tâches sont
P5-T1 à P5-T9 du PLAN, les critères sont `AC-BOT-…` de SPEC §11. Tous les libellés de ce document sont inventés : le dépôt ne contient aucun
contenu réel de bot (le seul bot du dépôt est l'exemple neutre `docs/bot-exemple.json`, au format 3, avec un fichier doré par format pour les tests).

**En une phrase** : seul un bot qui a passé la vérification peut devenir une version, seule une version figée peut être en ligne, et seule la
version en ligne atteint le public.

## 1. Cinq règles

1. Le bot est un **graphe borné sans boucle** de parcours et de blocs, montré en canevas et en plan indenté (§16, ADR 0019, qui remplace
   le « plan indenté » du 15 décembre).
2. Rien n'arrive au public sans le geste **« Mettre en ligne »**, signé par la clé d'accès (passkey) de la personne. Chaque mise en ligne crée
   une **version figée, textes compris**.
3. Une mise en ligne ne passe que si la **vérification automatique** ne trouve aucune erreur.
4. On revient à une ancienne version en un geste, et **tout agent peut arrêter le bot** en urgence : le formulaire de contact reste.
5. Les réponses viennent de la **bibliothèque partagée avec les macros** (P1-T12). L'arabe et l'anglais sont écrits par des humains, jamais par
   une machine. Aucun modèle d'IA n'est appelé dans l'éditeur ni dans le parcours (l'IA du bot, F-BOT-5, reste en P7).

## 2. Trois paliers

| Palier | Ce que l'équipe peut faire | Essai avant le palier suivant (5 personnes) |
|---|---|---|
| 1. Voir (P5-T5) | Lire le plan dans chaque langue, cliquer dans l'aperçu comme un visiteur, signaler une réponse, arrêter le bot | 4 sur 5 trouvent ce que le bot répond sur un sujet donné, en arabe, en moins d'une minute (médiane) |
| 2. Corriger (P5-T6) | Corriger un texte et le mettre en ligne, mettre à jour une traduction, revenir à une version, retirer un sujet tout de suite | Correction mise en ligne en 2 minutes de médiane (4 au plus) ; 5 sur 5 réussissent le retour arrière ; aucune mise en ligne dans la mauvaise langue |
| 3. Réorganiser (P5-T7) | Ajouter, renommer, déplacer, retirer des thèmes et des sujets | 4 sur 5 ajoutent et déplacent un sujet sans aide ; aucun sujet perdu |

Le palier 3 est spécifié mais **décidé après l'essai du palier 2** (V2) ; en attendant, l'administrateur change la structure par un fichier
importé et vérifié (§8). L'essai réunit deux rédacteurs pressentis, une personne arabophone qui traduit et deux personnes qui n'ont jamais vu
l'outil ; le questionnaire SUS sert de signal d'alerte (personne sous 68, médiane d'au moins 80). Un palier n'est clos qu'après son essai, noté
dans `docs/decisions/`.

## 3. Ce que voit le visiteur

| Écran | Boutons, dans l'ordre |
|---|---|
| Accueil | Les thèmes · « Je ne sais pas » · « Écrire à l'équipe » |
| Thème | Les sujets · « Je ne sais pas » · « Écrire à l'équipe » · « Retour au début » |
| Réponse | « C'est réglé » · « Écrire à l'équipe » · « Retour au début » |
| Fin (après « C'est réglé ») | « Écrire à l'équipe » · « Retour au début » |
| Équipe | Le formulaire de contact, thème et produit déjà remplis ; au besoin un identifiant numérique de 10 chiffres au plus |

- **Existe** (P5-T4a, `web::bot_page`, `/w/v1/bot`) éteint par défaut (écran « Site public », P2-T37d). Le serveur choisit le
  parcours, puis écrit tous ses écrans dans une page (`domain::bot::graph::screens`) : chaque bouton est un lien vers un écran de la même
  page, et la feuille de style n'en montre qu'un. Aucun script ne choisit la suite ; le bouton Retour du navigateur
  revient à l'écran précédent. Dans un site, une application ou l'aperçu, rien ne l'offre : chaque écran sauf le premier a donc « Écran
  précédent » (`waqf-parcours.js`), qui garde les réponses et ne rejoue pas la sortie prise ; il s'efface une fois la demande ou la liste envoyée, que corriger enverrait deux fois. Un bouton « équipe » sans message mène droit à l'écran du formulaire.
- **La langue d'abord.** **Existe** (P5-T9b, `web::bot_page`) : quand le bot est servi dans plusieurs langues, le premier écran invite à choisir,
  dans chacune d'elles, avec un gros bouton par langue. Celle de la page ouvre le parcours sans rien demander au serveur ; une autre le recharge dans
  cette langue. « Retour au début » mène au premier écran du parcours, sans reposer la question ; une autre demande, après
  un envoi, est une visite neuve et la repose. Ensuite, un petit menu de langues reste en haut. Une
  seule langue : rien à choisir. Le choix n'est gardé nulle part : ni cookie, ni mesure.
- On y vient par « Poser une question », sur l'accueil du cadre (P5-T4c1), montré seulement quand un bot est en marche. Le bouton du site dit
  alors le chemin de la page visitée, jamais ce qui suit « ? » ou « # », pour choisir le parcours ; sans bot, il ne dit rien.
- Le formulaire est le dernier écran de la même page (P5-T15c, §17) ; depuis la démonstration, une phrase le remplace. `/w/v1/form` reste le repli
  sans bot.
- Trois sortes de sujets : **thème** (ouvre une liste de sujets), **réponse**, **équipe** (qui peut demander un identifiant numérique). Pas de
  question libre : elle ouvrirait la collecte de données personnelles.
- Les boutons fixes sont ajoutés par le moteur : personne ne peut les oublier ni les retirer. « Je ne sais pas » mène au formulaire en gardant
  le thème, et il est compté à part. La demande d'identifiant est devenue une question (§17).
- Un sujet peut être marqué « pour tout le reste » ; la vérification conseille de le placer en dernier.
- Un visiteur dont la langue n'est pas servie choisit parmi les langues servies que la page parle (français, arabe, anglais). Une version sans
  aucune de ces langues mène au formulaire.

## 4. Règles du bot

Trois niveaux. **Bien formé** vaut toujours : on ne peut pas enregistrer autre chose, même par une requête forgée ou un import. **Prêt** n'est
exigé qu'à la mise en ligne. Un **conseil** ne bloque jamais.

| Règle | Bien formé (refus à l'enregistrement) | Prêt (erreur à la mise en ligne) | Conseil |
|---|---|---|---|
| Sujets par thème (boutons fixes non comptés) | 9 au plus | 2 au moins | Au-delà de 7 |
| Niveaux | Accueil, thèmes, sujets : pas de troisième niveau de liste | | |
| Texte d'un bouton | 60 caractères au plus, non vide | Présent dans chaque langue servie | Au-delà de 40 |
| Message d'un thème | 300 caractères au plus | Présent dans chaque langue servie | |
| Texte d'une réponse pour le bot | 1 200 caractères au plus | Présent dans chaque langue servie | Au-delà de 600 |
| Liens par réponse | 10 au plus (3 dans un texte d'email distinct, 3 dans un brouillon de l'IA) ; sans texte d'email distinct, l'agent insère le texte commun avec tous ses liens ; chacun vers la liste autorisée | | |
| Lignes du plan | 100 au plus (91 possibles avec 9 thèmes de 9 sujets) | | |
| Caractères | Écritures admises par langue ; aucun caractère de contrôle, de direction ou invisible ; 4 signes diacritiques au plus par lettre | | |
| Liens | Hôte et début de chemin pris dans la liste autorisée ; ni identifiant, ni port, ni paramètres hors motif listé | Revérifiés avec la liste du jour | |
| Coordonnées dans un texte | Aucune adresse web, adresse email, suite de 7 chiffres ou plus, ni numéro de compte hors liste officielle | Revérifiées | |
| Réponse liée | | Existante, publique, non archivée, sans variable d'email | |
| Sujet « demande délicate » | | Mène à l'équipe ou à une réponse marquée « procédure officielle » (F-SENSITIVE-3 ; plan indenté seulement : le graphe n'a pas de marque délicate, choix du 17 déc. 2026) | |
| Table d'écrans d'une langue | | 256 Kio au plus (tous les écrans d'un parcours, balises comprises, majorés par `Screens::weight` ; s'y ajoute le cadre fixe de la page, moins de 4 Kio) ; un retour arrière ne le revérifie pas, son contenu a déjà été servi | |
| Traduction en retard sur le français | | | Signalée avec son âge (V3 ; réponses seulement, les textes courts du plan n'ont pas de date par langue) ; un texte **manquant** est une erreur |

- Ces limites sont des constantes de `domain::limits` (préfixe `BOT_`), créées par P5-T1a. Elles ne sont pas réglables : une limite réglable ne
  serait plus couverte par la preuve K10.
- Les longueurs se comptent en **points de code Unicode après normalisation** : c'est la seule mesure identique côté serveur et côté
  navigateur. Chaque signe de vocalisation arabe compte pour un. Un fichier d'exemples commun au serveur et au navigateur fixe les cas.
- La détection des coordonnées travaille sur une **copie repliée** du texte (formes compatibles, chiffres de toutes les écritures ramenés aux
  chiffres latins, séparateurs retirés) : un numéro écrit en chiffres arabes orientaux ou espacé ne passe pas.
- Un lien est **stocké en parties** (hôte pris dans la liste, chemin limité aux lettres, chiffres et `/ _ . -`) et reconstruit par le serveur.
  Une vidéo passe par un lien typé dont l'hébergeur figure dans la configuration.
- Aucune règle de contenu ne dépend de l'heure. Quatre règles de sécurité en dépendent, en durée écoulée par l'horloge injectée : le blocage d'un compte
  qui vient de changer (§10) et l'attente d'un assouplissement des protections, seulement si le délai de sécurité est coché (`SECURITY.md` §4bis), le quota de mises en ligne (§6), la fenêtre de 24 heures des compteurs (§11).
- La normalisation Unicode vient de `unicode-normalization` (dépendance directe de `domain` acceptée par le propriétaire le 16 déc. 2026).
  Un texte du bot est enregistré en forme NFC ; les longueurs se comptent sur la forme NFC, les signes diacritiques sur la forme NFD
  (lettre et signes séparés) et les coordonnées se cherchent aussi sur la forme NFKC. Exemples communs : `fixtures/bot/lengths.txt`
  (le navigateur doit donner les mêmes nombres ; la bibliothèque suit Unicode 18). Les réponses de la bibliothèque gardent leurs
  comptes sur le texte saisi : les changer rendrait illisibles des réponses déjà enregistrées et dépasserait la limite de la base.
- Écritures admises (`domain::script`) : alphabet latin pour les langues latines ; alphabet arabe et latin pour les langues à écriture
  arabe ; chiffres, ponctuation, symboles et émojis partout. Un émoji tapé au clavier (❤️) garde son sélecteur U+FE0F, refusé ailleurs ;
  les émojis assemblés (U+200D) restent refusés. Les formules ﷺ, ﷻ et ﷽ sont admises dans toute langue. Une langue absente des deux listes n'est pas servie (on l'y ajoute au
  besoin). Exemples : `fixtures/bot/scripts.txt`. Les réponses de la bibliothèque ne sont pas encore contrôlées par langue (elles le
  seront quand le stockage passera la langue au contrôle).

## 5. Architecture

| Brique | Où | Rôle |
|---|---|---|
| Modèle et règles | `domain::bot` | Types sans I/O. Le plan est une liste de lignes avec une profondeur : un cycle ou une ligne orpheline ne peuvent pas s'écrire. Fonctions pures : décider d'une modification, vérifier, calculer l'écran suivant, compiler la table d'écrans, comparer deux plans |
| Fichier d'échange | `kb::bot_format` | JSON canonique numéroté par format. Tout ancien format reste lisible ; un format futur est refusé en bloc. Le lecteur d'un nouveau format est livré une version avant son écrivain |
| Stockage | `store::bot`, `store::bot_review` | Changements en attente, versions en ajout seul, pointeur, relecture et empreinte du contenu, compteurs, signalements |
| Écran | `web::kb_bot` | Gabarits askama, htmx, un script court sans dépendance |
| Composant de parcours (**existe**, P5-T4a) | `web::bot_page` | Page qui contient tous les écrans d'un parcours, rendus par le serveur, un seul visible, dans le cadre du formulaire (ADR 0024) ; des liens dans la page mènent à l'écran suivant, sans aucun script |
| Bibliothèque | `store::responses` (P1-T12) | Réponses partagées avec les macros |

- Seule la vérification (`domain::bot`) crée un bot « prêt » ; aucun décodage ne le peut (type à champs privés, comme `Decided`).
- Les modifications du bot ne passent pas par l'énumération des commandes de conversation (exhaustive et couverte par les preuves K1 à K11).
  Elles en gardent la forme : décider, appliquer, événements sans texte libre.
- Un seul moteur : l'aperçu de l'éditeur et le bouton public utilisent la même fonction de compilation et le même composant. Le calcul du pas
  suivant côté serveur n'est pas construit avant la phase IA (P7).

### Deux magasins, un seul chemin vers le public

Le plan et les textes courts (boutons, messages des thèmes, accueil, boutons fixes) vivent dans le document des changements en attente. Les
textes des réponses vivent dans la bibliothèque.

| | Plan et textes courts | Texte d'une réponse |
|---|---|---|
| « Enregistrer » écrit | Le document des changements en attente | Une nouvelle révision de la réponse dans la bibliothèque |
| Effet immédiat | Aucun pour le public | Aucun pour le public ; les macros gardent le texte de la version en ligne tant que la réponse y est citée |
| Conflit | Refus si le même texte, dans la même langue, a changé depuis la lecture | Idem, par révision et par langue |
| Annuler un changement | Remet le texte de la version en ligne | Ajoute une révision égale au texte de la version en ligne |
| À la mise en ligne | Copié dans la version | La dernière révision de chaque langue servie est copiée dans la version |

« En ligne » est la version désignée, même bot arrêté : il peut être relancé. Ce qui attend la mise en ligne : la révision (texte commun,
texte d'email et titre) de chaque langue dont cette version montre un autre texte commun, et l'archivage (la macro reste proposée). Ce qui
n'attend pas : le titre général, les actions, une langue que le bot ne sert pas, et un texte d'email changé quand le texte commun est déjà celui
en ligne, puisque le bot ne montre jamais un email. Une version que le contrôle refuse (lien retiré de la liste, contenu altéré) ne retient
rien : une correction sert tout de suite. La page de la réponse dit, langue par langue, qu'un changement attend. L'IA, elle,
lit la bibliothèque (`store::sources`) : ses propositions sont relues par un agent. Code : `store::responses::macro_of` et `macros` (P5-T3h).

Une réponse citée par aucune version en ligne (macro réservée aux agents, ou réponse pas encore utilisée par le bot) se comporte comme une macro
ordinaire : son dernier texte enregistré sert tout de suite. Le contrat que la bibliothèque doit tenir est dans PLAN P1-T12.

### Données (créées par P5-T3a ; détail des colonnes dans `DATA_MODEL.md` avec la migration)

| Table | Contenu | Garanties |
|---|---|---|
| `bot_draft` | Une seule ligne : graphe et textes courts en attente (format 3 ; un brouillon au format 2 se relit et son prochain geste l'écrit au format 3), numéro de révision, prochains identifiants, version de départ | Bien formé à tout instant ; 4 Mio au plus |
| `bot_draft_ops` | Opérations depuis la version en ligne : code, cible, auteur, date, valeur précédente | Annuler son dernier geste ; nommer tous les auteurs d'un changement. Vidée à la mise en ligne |
| `bot_versions` | Une ligne par mise en ligne : numéro, origine, langues servies, graphe avec **copie des textes**, empreinte du contenu, note, date, auteur, accord éventuel | Ajout seul pour le rôle SQL de l'application, sauf le caviardage d'une version qui n'est plus désignée (droits SQL et déclencheur, migration 0140) |
| `bot_live` | Une seule ligne : version désignée, indicateur d'arrêt, auteur, date et motif du dernier arrêt (motif ajouté en P5-T3b) | Au plus une version en ligne. État initial : aucune version, bot arrêté |
| `bot_approvals` | Dernier accord de chaque approbateur : empreinte approuvée, date (migration 0135) | Un accord vaut pour une empreinte, 7 jours au plus ; vidée à chaque nouvelle version |
| `bot_reports` | Signalements : bloc, version lue, motif (liste fermée), commentaire facultatif, auteur, suite donnée (migration 0148, `store::bot_reports`) | Le commentaire n'entre ni dans l'audit ni dans les journaux ; 200 ouverts au plus, dont 50 par personne ; supprimé après la durée réglée (366 jours après la suite donnée, sans réglage) |
| `bot_reviews` | Revues faites : qui et quand (migration 0160, `store::bot_reviews`) | Ajout seul ; une par heure au plus |
| `conversations` | Dernier bloc et version suivie (`bot_from`, `bot_version`, migration 0141), sorties prises (`bot_path`, codes de `Tap::code`, P1-T22w ; vide : aucune, ou chemin inconnu) ; `bot_answers_lost` : une réponse n'a pas pu être lue (0142) | Écrits à la création, jamais modifiés (`bot_path` : par le code seul, son droit d'écriture date de 0002) ; vidés avec la personne effacée (0208, 0209) |
| `bot_lists`, `bot_list_entries`, `bot_list_answers` | Listes sans demande, leurs entrées et les réponses des visiteurs (migration 0145, §17) | Une liste s'archive ; une entrée se supprime ; une réponse ne se modifie pas |
| `bot_version_images` | Images que montre chaque version (migration 0143, §17) | Écrites avec la version, retirées à son caviardage seulement |
| `bot_answers` | Réponses données au bot avant d'écrire : question, valeur, version, vérifiée ou non (migration 0142, §17) | Écrites à la création de la demande, jamais modifiées ; supprimées avec l'effacement du contact |
| `bot_stats_daily` | Jour (UTC), version, langue, canal, bloc, événement, nombre (migration 0151, `store::bot_stats`) | Ni heure, ni adresse, ni identifiant ; 5 000 au plus par compteur et par jour ; purge à 25 mois |

Ces tables remplacent la table `bot_trees` prévue jusqu'ici. « En ligne » n'est pas un état écrit dans la version : c'est le pointeur ; une
version qui cesse d'être en ligne n'est donc pas modifiée.

Deux empreintes : celle du **contenu** (plan, textes de chaque langue servie, textes fixes, liens, langues) peut se répéter, par exemple après un
retour arrière ; celle de l'**enregistrement** ajoute le numéro, l'origine et la note, et c'est elle qui entre dans le journal d'audit chaîné.
Au chargement, l'empreinte recalculée est comparée à celle de l'audit : une ligne réécrite en base est détectée. Le public ne reçoit qu'un jeton
opaque propre à la version, jamais son numéro.

## 6. Vie d'une version

1. **Relire et mettre en ligne.** L'empreinte du contenu de la future version est calculée à l'affichage de la page de relecture. À la
   confirmation, **dans une seule transaction** : verrou, reconstruction de la version (plan en attente et dernières révisions des réponses),
   vérification complète, comparaison avec l'empreinte affichée, contrôle de la clé d'accès liée à cette empreinte, contrôle de l'accord si le
   changement est à risque, création de la version, déplacement du pointeur, audit, alerte (outbox). Tout réussit ou rien. Un texte de la
   bibliothèque changé après la relecture fait donc échouer la mise en ligne. L'alerte porte, face à la version qui était en ligne, les
   langues touchées et des codes de risque (X48) : traduction changée sans le français, chiffres ajoutés ou déplacés, lien touché,
   parcours public changé, ancienne version illisible ; jamais un texte. Aucun code ne veut pas dire aucun risque. L'email d'alerte ne les écrit pas encore.
2. **Mettre en ligne une correction** (**Existe**, P5-T6b, `store::bot_fix`). Même transaction, mêmes contrôles, avec sa propre clé d'accès. La
   nouvelle version part de la version en ligne et remplace un seul élément, toutes langues : une réponse, ou les textes d'un bloc (pas ses
   sorties ni sa sorte). Seule une faute que la correction ajoute la refuse : une faute déjà en ligne ne doit pas empêcher de corriger
   ailleurs. Exception : un lien sorti de la liste ne se remet jamais en ligne ; corriger ou retirer le sujet qui le porte passe, le reste attend. Un texte écarté (point 5) ne repart pas par ce chemin. Le reste demeure en attente.
3. **Retirer un sujet maintenant** (**Existe**, P5-T6b). Correction particulière : le bloc devient « Équipe » ; ce que lui seul ouvrait part avec
   lui. Les changements en attente ne bougent pas : le sujet y est marqué comme écarté, et la mise en ligne suivante demande s'il revient.
4. **Mettre en ligne sans un sujet incomplet.** La version est construite sans les sujets ajoutés que la personne écarte ; ils restent en attente.
5. **Revenir à une version.** Copie du contenu d'une ancienne version sous un nouveau numéro, après revérification des liens et des coordonnées
   avec les listes du jour. Les écarts entre la version quittée et la version remise restent en attente, marqués « écartés par le retour
   arrière » ; la mise en ligne suivante les refuse tant qu'ils ne sont pas confirmés ou annulés un par un (annulé :
   l'élément a repris exactement la valeur en ligne ; tout autre texte, même corrigé, se confirme, et de même quand le bloc a changé de sorte ou de sorties).
   Un bouton retiré ou ajouté ne compte que pour la suite de son bloc : les autres se retrouvent par leur libellé, puis par le bloc où ils
   mènent. La marque d'un libellé porte le rang du bouton dans la version en ligne, qui ne bouge pas ; elle retient aussi la mise en ligne
   quand ce libellé passe à un autre bouton du bloc ; si le nombre de boutons avait changé, tout libellé du bloc qui diffère dans sa langue la retient. Un bouton
   que le retour écarte en entier (ajouté) a sa propre marque, à part de la suite du bloc.
   Une langue servie d'un seul côté est marquée aussi. Le texte d'une réponse s'annule par une nouvelle révision de la bibliothèque ; une
   traduction remise ainsi est « à revoir ». La marque d'une réponse que la version en ligne ne montre plus attend qu'elle soit citée de nouveau. Les macros reviennent aussi.
   Après une correction seule ou un retrait, un retour marque aussi l'écart avec la version quittée, et garde les marques qui restaient ;
   un sujet retiré qu'il rend tel que les changements en attente l'ont n'est plus marqué.
   Le retour ne compte pas dans le quota des mises en ligne ; il a le sien, 10 par compte sur 24 heures écoulées.
6. **Arrêter, relancer.** L'indicateur d'arrêt est posé puis levé ; la version désignée ne change pas. Pendant un arrêt, les rédacteurs peuvent
   mettre en place une version corrigée, servie seulement à la relance. L'écran de relance montre la différence entre la dernière version
   servie et la version désignée, ou tout le contenu s'il n'y a pas de version de comparaison lisible (**Existe**, P5-T5c2 ; la version en
   marche est notée à l'arrêt, `bot_live.stopped_version`) ; la clé d'accès de l'administrateur est liée à l'empreinte de celle-ci, et tout
   changement depuis l'ouverture de la page (autre version, autre arrêt, motif aggravé), revérifié sous verrou, renvoie à la relire. La relance refait le contrôle du
   chargement (§8) : une version réécrite en base (même avec des empreintes recalculées quand le journal d'audit est lisible, secret
   `db_ro_password`), illisible ou qui cite un lien sorti de la liste du jour ne se relance pas ; le refus est
   noté à l'audit (`bot.resume.refused`) et le bot reste arrêté.
7. **Caviarder.** Un administrateur, avec sa clé d'accès, peut effacer les textes d'une version qui n'est plus en ligne (donnée personnelle ou
   contenu illicite publiés par erreur). La note part aussi. L'empreinte d'origine et une ligne d'audit restent ; la version ne peut plus être remise
   en ligne ni exportée (écran `/bot/history/{numéro}/redact`, P5-T3g). C'est la seule exception à l'ajout seul : un déclencheur de la base n'admet que ce changement (P5-T3d,
   `store::bot_redact`). La version désignée ne se caviarde pas, même bot arrêté : en mettre d'abord une autre en ligne. **Le même texte peut
   rester ailleurs**, à effacer à part : toute autre version mise en ligne tant qu'il y était (chacune est une copie complète), les changements en attente et leurs gestes, la
   bibliothèque, un fichier exporté, les sauvegardes et, un temps, les fichiers de la base (journal, lignes pas encore nettoyées). L'empreinte de
   l'enregistrement, gardée, couvre la note : qui a accès à la base peut retrouver une note très courte par essais, et celle
   du contenu un numéro, si une version presque identique existe encore. Les images restent jusqu'à la purge, si rien d'autre ne les cite. L'écran dit tout cela avant la clé d'accès, et que les demandes arrivées
   par cette version perdent l'intitulé des questions. Une version réécrite en base ne s'exporte pas, mais ses textes s'effacent.

- **Première mise en service** : le contenu entre par import dans les changements en attente ; la première version est créée par une commande
  d'administration lancée sur le serveur, après vérification. Le bot démarre arrêté ; l'administrateur le relance quand l'équipe a relu.
- De deux mises en ligne simultanées, une seule réussit. Une action rejouée (double clic, renvoi après coupure) porte un identifiant
  d'opération et n'a pas de second effet.
- **Quota** : 20 mises en ligne ou corrections seules par compte sur 24 heures écoulées. Revenir et retirer un sujet n'y comptent pas : ils ont
  leurs propres limites (10 et 20), pour qu'un quota épuisé n'empêche jamais une urgence.
- Après chaque mise en ligne, toute l'équipe voit « X a mis en ligne la version N ». Les administrateurs reçoivent un email qui ne contient
  aucun texte du bot, seulement des codes : langues touchées, traduction changée sans changement du français, chiffres ajoutés, lien touché.

## 7. Gestes d'urgence

| Situation | Geste | Qui |
|---|---|---|
| Une réponse en ligne est fausse | « Retirer ce sujet… », dans le panneau du bloc de la version en ligne : le sujet mène à l'équipe | Rédacteur ou administrateur, clé d'accès |
| La dernière mise en ligne a cassé quelque chose | « Revenir à la version d'avant » | Rédacteur ou administrateur, clé d'accès |
| Doute sérieux, compte peut-être volé | « Arrêter le bot » : le public ne voit plus que le formulaire | Tout agent, sans clé d'accès (V4) ; motif en liste fermée ; un deuxième arrêt du même compte en 24 h exige sa clé d'accès |
| Reprise après un arrêt | « Relancer le bot », après lecture de ce qui a changé depuis l'arrêt | Administrateur, ou agent à qui on a donné le droit de relancer (D12, sauf après un arrêt « compte à risque », G11), clé d'accès ; il faut au moins deux administrateurs actifs, sauf pour qui peut publier seul un changement à risque (P5-T17) |

Les quatre gestes fonctionnent sur téléphone (390 px).

## 8. Fichier d'échange, import, export

- Format **JSON** (pas YAML : aucune bibliothèque YAML n'est approuvée). Le fichier porte le plan, les textes courts et les réponses citées avec
  leurs textes et leur identifiant : tout sort en un fichier.
- **Import** (`store::bot_exchange::import`, écran `/bot/import`, P5-T3f) : administrateur seul, avec clé d'accès signée pour ce fichier précis. Il n'écrit que
  des changements en attente : le plan remplace celui en attente ; une réponse absente de la bibliothèque est créée, sous l'identifiant du
  fichier ; une réponse déjà citée par la version désignée reçoit une nouvelle révision, sans effet avant la mise en ligne ; une réponse
  existante qui sert de macro sans être citée par cette version n'est pas modifiée et figure dans la liste des écarts à régler à la main. Rejouer
  le même import ne change rien. Un fichier dont un numéro de bloc ou de parcours atteint un million (`BOT_FILE_ID_MAX`) est refusé. Tout est écrit ou rien ; les prochains numéros de bloc et de parcours ne reculent jamais.
- **Écarts d'un import**, en codes : texte ou langue différents, titre, marque « procédure officielle », texte d'email distinct que le fichier ne porte pas,
  réponse archivée, réservée aux agents, ou sans aucun texte dans le fichier. L'import **pose** la marque « procédure officielle » sur une réponse
  citée par la version désignée, il ne la **retire** jamais. Une traduction réécrite par un import est « à revoir » : le fichier ne dit pas quel
  original elle traduit ; celles d'une réponse neuve sont tenues pour à jour. La marque « après action » (P6-T2b3) n'est pas dans le fichier : l'import la laisse à une réponse existante, et une réponse créée ailleurs se marque à la main.
- La même limite de 4 Mio (`BOT_FILE_MAX_BYTES`) vaut à l'écriture, pour les changements en attente comme pour une version : le plus grand
  graphe permis (600 blocs de neuf boutons) s'enregistre en français, arabe et anglais ; un geste qui la dépasse est refusé sans rien perdre ; un bot dont le fichier des textes la dépasse est refusé comme trop gros dès la relecture,
  puis à la mise en ligne et à la première version ; il n'est jamais mis en ligne pour être jugé illisible ensuite.
- Un fichier de plus de 4 Mio, d'un format futur, avec une clé inconnue ou en double, ou mal formé, est refusé en bloc ; l'erreur ne répète
  aucune valeur du fichier.
- L'import est permis sur le site d'essai comme en production, quelle que soit la source publique : un fichier importé ne devient que des changements
  en attente, que seule l'équipe connectée lit (éditeur, aperçu) ; ses réponses neuves sont aussitôt dans la bibliothèque, utilisables par les agents. La page publique du site d'essai reste sur l'exemple, ou éteinte.
- « Partir du modèle » n'est offert que s'il n'existe ni version ni changement en attente ; le modèle passe la vérification.
- **Export** (`store::bot_exchange::export`, écrans `/bot/export` et `/bot/history/{numéro}/export`, P5-T3g) : administrateur seul, avec clé d'accès, tracé, jamais mis en cache. Il porte soit les
  changements en attente, avec toutes les langues de la bibliothèque, soit une version, à l'octet près. Une réponse réservée aux agents ou
  archivée y figure sans titre ni texte : importé ailleurs, le fichier la rendrait publique.
- **Format 2** (graphe, ADR 0019) : `flows` (identifiant, nom, sorte `main` avec `trigger`, `default`, ou `sub` avec `exits`) et leurs `blocks` (identifiant, `type`, et seulement les champs de ce type : `next`, `text`, `buttons` avec `label` et `next`, `response`, `prompt`, `received`, `skipped`, `tag`, `flow`, `exits`, `exit`), puis `responses` comme au format 1. La disposition sur le canevas n'est pas dans le fichier.
- **Format 3** (P5-T15b, ADR 0027) : le format 2 où le bloc `question` remplace `ask_id`. Ses champs : `name`, `answer` (`short_text`, `long_text`,
  `number`, `date`, `email` ou `identifier`), `text` et `fallback` par langue, `received`, `skipped` (absent : on ne peut pas passer ; `null` : sortie
  à relier). Le lecteur lit les formats 1 à 3 ; le stockage et l'export écrivent le format 3. Un ancien `ask_id` devient une question
  « Réponse 12 » (12 : son numéro) de type identifiant, qu'on peut passer, dont l'intitulé reste à écrire. Un fichier qui mêle les deux est
  refusé. L'empreinte du contenu porte le format du fichier : une version écrite au format 2 garde la sienne.
  Depuis P5-T15e, il porte aussi `link` (`text`, `url`), `video` (`text`, `url`) et, dans un bloc `mark`, un seul champ parmi `tag`, `product` et `priority` ;
  aucune version n'étant en ligne, le numéro du format ne change pas. Une adresse y est sous sa seule écriture admise ; le format 2 refuse ces ajouts.
  Depuis P5-T16b, `list` (`text`, le remerciement ; `list`, le numéro de la liste), sans suite : il finit le chemin.
- La conversion de l'export privé d'un ancien outil vers ce format se fait **hors du dépôt**, sur le poste qui détient le contenu (P5-T9) : un
  convertisseur public décrirait la forme du contenu privé.

## 9. Service au public et aperçu

- Le serveur compile, pour chaque parcours et chaque langue servie, ses **écrans** (textes, boutons, écran suivant, boutons fixes compris),
  une fois par changement du pointeur. Le visiteur les reçoit en une page et les suit par des liens (§3).
- L'adresse publique ne sert que la version désignée et non arrêtée, n'accepte aucun paramètre de version et ignore tout cookie. Réponse à
  revalider à chaque ouverture, sans copie périmée ; débit borné (120 visites par minute et par IP, 1 200 par réseau). **Existe** (P5-T4b) : le
  pointeur est relu à chaque visite ; le contenu, gardé en mémoire, est rechargé et recontrôlé avec le journal d'audit dès que le pointeur
  change (`bot_live::load_running`), et un chargement en échec ne se retente qu'après 30 s. Une base servie par une autre instance que celle
  du dernier démarrage (restauration) ne montre rien.
- Toute réponse autre qu'une table fraîche (arrêt, absence, erreur, réseau coupé) fait afficher le formulaire de contact ; le composant ne suit
  jamais une table gardée en mémoire après un refus. Une erreur publique ne révèle ni libellé, ni numéro de version, ni message interne.
- Si, au chargement, la version désignée cite un site ou une coordonnée sortis des listes, ou si son empreinte ne correspond pas à l'audit, le
  bot passe à l'arrêt avec une alerte. Rien n'est retiré en silence d'une version. Après toute restauration de la base, le service démarre bot
  arrêté.
- Un parcours commencé sur une version qui vient d'être remplacée se termine sur la table déjà reçue ; ses compteurs sont acceptés 24 heures.
- Le chemin joint à une demande n'est accepté que pour la version en ligne ou celle remplacée depuis moins de 24 heures ; sinon il est écarté,
  la demande est créée et la réponse publique est la même. Le serveur garde la version, le dernier bloc (`bot_version`, `bot_from`) et, quand elles y mènent, les sorties
  prises (`bot_path`), jamais un libellé ; l'agent lit le chemin suivi, « déclaré par le visiteur ». Sorties absentes (demande d'avant P1-T22w) ou qui n'y
  mènent pas : « Chemin suivi non connu », avec le seul geste sûr (« Je ne sais pas », « Écrire à l'équipe »), jamais le plus court chemin. **Existe** (P5-T4c2, `domain::bot::graph::trail`, `store::bot_trail`) : le lien vers le formulaire porte le début de
  l'empreinte de la version, jamais son numéro ; un bloc qu'aucun visiteur n'atteint est écarté ; une version caviardée ne montre plus rien. Le bot
  d'exemple ne dit rien.
- La **source publique** se règle par environnement : « exemple » sur le site d'essai, quelle que soit la base ; « version en ligne » en
  production. Réglage `bot_source` : absent, l'écran « Site public » décide (P2-T37d), éteint au départ ; `off` ou `example`, l'écran n'y peut rien ; `live`, version en ligne jusqu'au premier choix à l'écran
  (P5-T4b ; exige `db_ro_password`, à n'allumer qu'une fois P5-T3c4 en service). Le vrai contenu peut aller sur le site d'essai (décision du propriétaire, 26 déc. 2026) pour que l'équipe l'essaie : il ne s'y lit qu'après connexion, dans l'éditeur et l'aperçu, et la source publique y reste `example` ou `off` : règle d'exploitation, `live` ne s'y allume pas. Il n'entre par aucun autre chemin que l'écran d'import, depuis le poste qui le détient, et jamais dans le dépôt.
- **Aperçu** : même composant et même compilation que le bouton public, dans un cadre isolé, sans accès à la page de l'éditeur ni à la session,
  sans droit d'appeler le réseau ; la table lui est fournie au rendu. Il ne compte rien et ne crée rien. La page de relecture ne charge aucun
  script du composant. Un essai technique au début du palier 1 confirme ce montage sous la CSP actuelle ; en cas d'échec, l'aperçu est rendu
  par le serveur à partir de la même table et un test compare les deux rendus. **Existe** (P5-T5b, `GET /bot/preview?flow=&lang=`,
  `web::bot_preview`) : essai concluant. Les changements en attente passent par la même compilation, le même gabarit et le même script que la page
  publique, avec les derniers textes de la bibliothèque. Le cadre est une origine à part (`sandbox` sans `allow-same-origin`, dans la page et dans la
  réponse) : ni cookie, ni appel, ni formulaire. Il montre le même choix de langue que le visiteur (P5-T9b), et ne peut que le
  dire à l'éditeur (`waqf-apercu.js`), qui recharge le cadre dans cette langue, au premier écran, comme après chaque geste : l'éditeur n'accepte de lui qu'un code de langue déjà proposé au-dessus. Les images encore privées sont écrites dans la page (8 Mio en
  tout, chaque apparition comptée, leur description au-delà) ; quatre aperçus se préparent à la fois. Les fichiers `/static/`, publics, répondent `Access-Control-Allow-Origin: *`, sans quoi leur empreinte ne se
  vérifie pas depuis cette origine.
- **Existe** (P5-T5e, `GET /bot/site?lang=&version=`, `web::bot_site`, mêmes droits que l'aperçu) : la page d'accueil d'un site inventé, son bouton
  « Aide » et la fenêtre du bot, en ordinateur ou en téléphone. La fenêtre est le cadre isolé de l'aperçu, avec `flow=visitor` : le parcours
  que suivrait un visiteur de cette page (canal site, chemin `/`), par la même décision que la page publique (`bot_page::meets`) et parmi les langues servies, choisi à nouveau quand il change de langue. La page elle-même ne porte aucun texte du bot. Différences avec un vrai
  site : la fenêtre ouvre le bot sans passer par l'accueil du cadre, une phrase remplace le formulaire, et la langue une fois choisie se change par celles du site, pas dans la fenêtre.
- La page publique `/demo` du site d'essai montre un site fictif avec le bouton, dans trois langues ; elle ne charge que le bot d'exemple et ne
  crée aucune demande. **Existe** (P5-T4d, `web::contact_page::demo`) : 404 sans `bot_source = "example"` et formulaire ouvert. Le cadre ouvert
  depuis elle remplace le formulaire par une page sans champ ni script d'envoi.

## 10. Droits

Droits de SPEC §0 (modèle validé le 17 déc. 2026, ADR 0020 ; **Prévu**, P5-T14). Le **rédacteur** est désormais un agent de support à qui
l'on a coché D10 (modifier) et, pour les gestes à clé, D11 (mettre en ligne) : le raccourci « Responsable du bot » coche les deux. Le rôle
`kb_editor` disparaît. Un propriétaire a tous les droits de l'administrateur. D10, D11, D12 et D22 se règlent par rôle (P2-T39, SPEC F-RBAC-6) : au départ, tout
agent a D10 ; la colonne « Agent » ci-dessous est celle d'un agent à qui D10 est retiré.

| Geste | Droit | Observateur | Agent | Rédacteur (agent + D10, D11) | Administrateur |
|---|---|---|---|---|---|
| Voir le plan et l'aperçu de la version en ligne, les chiffres | D7 | oui | oui | oui | oui |
| Voir les changements en attente, l'historique, la page de relecture | D8 | non | oui | oui | oui |
| Signaler une réponse | D8 | non | oui | oui | oui |
| Exporter les chiffres (masqués) | D8 | non | oui | oui | oui |
| Voir les sujets que le bot ne couvre pas, avec le début des messages (P6-T8) | D8 | non | oui | oui | oui |
| Arrêter le bot | D9 | non | oui | oui | oui |
| Écarter un signalement | D10 | non | non | oui | oui |
| Modifier un texte, traduire, modifier la structure, annuler un changement, partir du modèle | D10 | non | non | oui | oui |
| Mettre en ligne, mettre en ligne une correction, retirer un sujet, revenir à une version | D11 | non | non | clé d'accès | clé d'accès |
| Donner son accord à la mise en ligne d'un autre | D11 | non | non | clé d'accès | clé d'accès |
| Relancer le bot | D12 | non | non | si D12 coché, clé d'accès | clé d'accès |
| Importer, exporter le bot, caviarder une version | D22 | non | non | non | clé d'accès |

Deux changements par rapport au tableau du 15 déc. 2026 : le mot « rédacteur » désigne un agent qui a D10 et D11 (une personne qui traduit
peut n'avoir que D10), et la **relance** devient un droit en plus (D12) que l'administrateur peut confier à une personne nommée, pour 1 à 90
jours ou sans fin. D11 et D12 donnés en plus ne se donnent pas en cascade et ne dispensent ni du délai de sécurité, s'il est coché (y compris après le droit
donné), ni de la deuxième personne (V1). Après un arrêt pour « compte à risque », seul un administrateur relance (G11) ; un arrêt « compte à risque » sur un bot déjà
arrêté pour un autre motif aggrave le motif. Modifier un texte et modifier la structure passent aujourd'hui par la même capacité
(`CanEditBot`, D10) ; un droit « traduire » demandera de les séparer. Les règles de
sécurité de ces gestes (clé d'accès liée au contenu, blocage du compte, deuxième personne et leur réglage, réglages du serveur) sont dans `SECURITY.md` §4bis.

## 11. Chiffres et vie privée

- Compteurs par jour, sans cookie, sans identifiant, sans texte saisi, conservés 25 mois (recommandation de la CNIL pour la mesure d'audience
  exemptée de consentement). L'adresse IP sert en mémoire, sous forme d'empreinte, à limiter le débit ; elle n'est jamais stockée.
- Événements en liste fermée, lots de 20 événements et 4 Kio au plus, débit borné, aucun lot journalisé. Un événement hors liste, incohérent
  avec le sujet, ou d'une version remplacée depuis plus de 24 heures est ignoré, avec la même réponse qu'un succès. Au-delà d'un plafond
  journalier par sujet, les chiffres sont marqués « douteux » et sortent de « À faire ».
- **Existe** (P5-T8a, `domain::bot::count`, `web::bot_events` ; `waqf-parcours.js` compte, `waqf-formulaire.js` envoie) : la page dit les écrans vus (`shown`) et comment chacun a été
  quitté (`next`, `solved`, `team`, `listed`), quand elle se cache ou se ferme. Dans une visite, un bloc est vu une fois, et sa dernière sortie
  seule compte ; vu sans sortie, le visiteur est parti, ou revenu en arrière, sans répondre. Une visite est un chargement de la page : la
  recharger, ou changer de langue en route, en commence une autre. Si la page s'est cachée entre-temps (autre onglet), la sortie déjà dite
  ne se corrige plus. `team` dit que le visiteur est allé au formulaire, pas qu'il a écrit. Seuls les blocs qui ont un écran comptent. Un
  compteur s'arrête à 5 000 par jour (`BOT_COUNT_DAY_MAX`) : c'est lui qui rend un chiffre « douteux ». La version, le bloc et la langue sont
  comparés à la version en service ; ce que le visiteur déclare avoir fait ne se prouve pas : une seule adresse peut atteindre un plafond en
  une demi-journée environ, ou fausser un chiffre sans l'atteindre (l'écran le dit). Le choix de la langue ne se compte pas. Le
  formulaire de contact ouvert sans passer par le bot non plus.
- Affichage : quatre ou treize semaines entières (UTC), jamais au jour près ; quatre issues (vers un autre écran, terminé, vers le formulaire,
  parti sans suite) ; « moins de 5 » sous 5 et aucun pourcentage sous 20 affichages, export compris ; à côté des clics, le nombre de
  demandes réellement créées depuis ce bloc. Les chiffres suivent le bloc renommé ou déplacé ; l'aperçu et la démonstration n'y entrent pas.
- **Existe** (P5-T8b2, demande du propriétaire du 28 déc. 2026 ; `bot::figures::visits`, `web::bot_chart`) : la page montre d'abord des courbes et un
  schéma, les tableaux sont repliés dessous. Treize semaines par défaut. **Visites** : celles commencées au premier écran d'un parcours à
  déclencheur ou par défaut (`bot::figures::entries`), celui de leur version : ajouter un écran devant ne change pas les semaines passées. S'il est
  dans un sous-parcours, ses passages depuis d'autres parcours comptent aussi. Chacune est terminée, passée au formulaire ou partie, une courbe
  par semaine ; revenir d'une issue pour en prendre une autre compte pour les deux. Un nombre masqué ne se calcule ni par sa ligne ni par sa
  colonne : on masque aussi la plus petite voisine (propriété testée). « Terminées » disparaît si le bot n'offre pas de terminer. Limite
  connue : quand un seul écran offre une issue, les totaux du haut peuvent dire ce que son tableau masque. En tête, le nombre
  de visites, puis une barre et une courbe par façon de finir, et ce qu'il faut regarder. **Le chemin des visiteurs** : un
  schéma par parcours, une carte par écran avec ses issues ; le ruban est large comme les visites de l'écran où il mène, sauf si plusieurs
  écrans y mènent (on ne compte pas le bouton choisi), si le nombre est masqué ou douteux : un trait. Trois suites au plus par écran, les plus
  visitées (`BOT_FIGURES_NEXT_MAX`) ; toutes celles du premier. Celles qui n'ont pas de ruban, ou déjà tracées sous un autre écran, sont comptées. SVG écrit par le serveur, sans script.
- **Existe** (P5-T8b1, `/bot/figures`, `domain::bot::figures`, `web::bot_figures`) : la page « Chiffres du bot », ouverte à qui voit le bot (D7). Un
  tableau par parcours de la version en ligne, un écran par ligne, dans l'ordre du plan. « À regarder » en montre cinq au plus : les
  écrans qu'au moins 20 % des visites (20 visites ou plus) quittent sans suite, et les réponses après lesquelles autant vont au
  formulaire. Quitter une réponse n'est pas compté comme une perte : elle a pu suffire. Un chiffre douteux est marqué et n'entre pas dans cette liste ; un nombre masqué dans le tableau l'est aussi dans la liste. Un import
  numérote les blocs à sa façon : dès sa mise en ligne, seules les versions qui gardent cette numérotation s'additionnent. Sans accès au
  journal d'audit (`app_ro`), qui date les imports, la page dit que les chiffres ne sont pas disponibles. Limites acceptées : un import annulé
  avant la mise en ligne fait aussi repartir les chiffres (son annulation n'est pas au journal ; les compteurs restent en base) ; comparer
  4 et 13 semaines, deux lundis ou deux écrans voisins peut laisser deviner un petit nombre. Il ne dit rien d'une personne : ces
  compteurs n'ont ni identifiant, ni jour affiché.
- **Existe** (P5-T8b5) : les mêmes nombres là où l'on travaille, sur quatre semaines et masqués pareil. Couche « Chiffres » du dessin (§17) et
  liste des parcours : visites commencées dans chacun, et combien de ses écrans sont à regarder. Un bloc en préparation garde son numéro, donc
  ses visites, sauf après un import (`bot::figures::numbered_as_draft`) : l'écran le dit. Le petit nombre d'un parcours masque aussi le plus
  petit des autres. Un parcours jamais mis en ligne ne dit rien. Une panne des chiffres, ou plus de 2 secondes d'attente,
  ne cache ni le dessin (qui le dit) ni la liste.
- **Existe** (P5-T8b4) : ces tableaux s'exportent en CSV (`/bot/figures/csv`), par semaine ou par écran (avec le numéro du bloc), pour qui suit le bot (D8). Les cases sont
  celles de la page, déjà masquées ; la colonne « Remarque » marque les chiffres douteux. Chaque export écrit une ligne d'audit (qui, quel
  tableau, quelle période, aucun chiffre) et compte dans la limite horaire des exports de chiffres de l'équipe. Rien à exporter : pas de fichier.
- **Existe** (P6-T8, `/bot/uncovered`, `domain::bot::handoff`, `bot_stats::handed`, `web::bot_uncovered`) : la page « Sujets que le bot ne couvre
  pas », pour qui suit le bot (D8, qui lit déjà les demandes). Les demandes venues du bot en ligne depuis quatre ou treize semaines, indésirables mises à part,
  regroupées par l'écran d'où elles sont parties, avec le plus court chemin qui y mène, le début des trois dernières (`BOT_GAP_REQUESTS_MAX`) et ce qu'on peut faire ;
  20 endroits au plus (`BOT_GAPS_MAX`), les autres sont comptés. Chaque demande a une raison, déduite de `bot_from` et prise dans une liste
  fermée. Sont des manques : « Je ne sais pas », un passage à l'équipe sans réponse ni étiquette, et écrire juste après une réponse. N'en
  sont pas : « Écrire à l'équipe » depuis un écran qui n'est pas une réponse, ou après « C'est réglé », et un sujet que le bot classe d'une
  étiquette avant de le confier à l'équipe (étiquette posée, ou bloc « Classer » sur le plus court chemin, même si elle est archivée) ; ils sont comptés
  à part. Limites acceptées : un bouton « Parler à quelqu'un » qui mène droit à l'équipe compte comme un manque tant qu'aucune étiquette n'est
  posée devant ; une étiquette posée très tôt réserve à l'équipe tout ce qui la suit ; un message, un lien ou un article montré en route n'est
  pas compté comme une réponse. Les nombres sont exacts : cette page montre les demandes elles-mêmes, pas les compteurs
  anonymes. Un import fait repartir la page, comme les chiffres. Rien ne change tout seul : la page propose, une personne modifie le bot. Les
  raisons de l'IA (coupée, budget, aucune source, sujet réservé) viendront avec elle.
- L'identifiant numérique demandé au visiteur ne vit que dans la demande créée.
- Aucun texte du bot, aucune note, aucune saisie n'entre dans les journaux, l'audit, les messages d'erreur publics ni les emails : seulement des
  numéros et des codes.
- La politique de confidentialité que l'outil publie dit ces compteurs et l'empreinte d'IP en mémoire. Une association qui publie la sienne
  (`widget_privacy`) y ajoute ces deux lignes avant de mettre son bot en ligne.

## 12. Décisions du propriétaire (15 déc. 2026)

| N° | Décision |
|---|---|
| V1 | Une deuxième personne donne son accord pour les seuls changements à risque : lien ajouté ou modifié, demande d'identifiant ajoutée ou modifiée, réponse marquée « procédure officielle » touchée ou dont la marque est retirée, langue ajoutée ou retirée, retour à une version autre que la précédente. Depuis le 27 déc. 2026, chaque association règle cette règle et le délai de sécurité, éteint par défaut (P5-T17) ; depuis le 2 janv. 2027, l'accord n'est demandé que si l'association le choisit (P5-T17c) |
| V2 | Paliers 1 et 2 construits ; le palier 3 se décide après l'essai du palier 2 |
| V3 | Une traduction en retard est un avertissement daté ; un texte manquant bloque |
| V4 | Tout agent arrête le bot sans clé d'accès ; l'administrateur seul relance ; au moins deux administrateurs (relance délégable par le droit D12 depuis l'ADR 0020, sauf après un arrêt « compte à risque » ; une personne qui publie seule relance seule, P5-T17) |
| V5 | Un responsable du bot et un suppléant nommés, revue mensuelle de 30 minutes guidée par la vue « À faire » |
| V6 | Le bot de l'ancien outil reste en service jusqu'à la réussite de l'essai du palier 2, avec un plafond en mois fixé par le propriétaire |

Préalables à l'import du vrai contenu (P5-T9), fournis par le propriétaire : sauvegarde chiffrée hors du serveur ; liste des sites vers lesquels
le bot a le droit de pointer et des coordonnées officielles ; les deux lignes de confidentialité ; les noms du responsable, du suppléant et d'un
deuxième administrateur (hors dépôt).

## 13. Écrans

L'écran « Bot » suit `DESIGN.md` et l'organisation de la boîte de réception. Quatre vues : **Plan** (ouverture des observateurs et des agents),
**À faire** (ouverture des rédacteurs), **Historique**, **Chiffres**.

- **Plan** : trois zones (plan, panneau du sujet, aperçu) ; une bande du haut avec la version en ligne et les changements en attente, un seul
  sélecteur de langue pour les trois zones (indépendant de la langue de l'interface), « Relire et mettre en ligne… » seul bouton plein,
  « Arrêter le bot… » neutre et à l'écart. Une ligne par thème et par sujet, dans l'ordre vu par le visiteur, avec une marque écrite pour
  l'exception seulement (« à corriger », « arabe à mettre à jour », « modifié », « souvent transmis »), jamais une couleur seule. La première
  ligne, « Accueil et boutons fixes », porte l'accueil, la question de fin et les textes des boutons fixes. Recherche dans la page (rien dans
  l'adresse), sans casse, accents ni voyelles brèves, dans les trois langues. L'observateur voit la version en ligne, sans marque.
- **Corriger** : « Enregistrer » répond « Enregistré. Le public et les macros ne changent qu'à la mise en ligne. » ; « Mettre en ligne cette
  correction… » n'apparaît que pour un texte déjà en ligne et montre l'avant et l'après dans chaque langue, y compris le changement en attente
  d'une collègue sur ce texte, avec son nom. La case « Simple correction de forme » évite de signaler les traductions ; elle est tracée et
  montrée à la mise en ligne. Avant de modifier une réponse qui sert à plusieurs sujets, le panneau l'annonce et propose une copie.
- **Traduire** : le français est rappelé au-dessus, en lecture seule ; chaque traduction retient la révision du français qu'elle traduit et
  passe seule à « à mettre à jour » quand le français change. Chaque champ porte sa langue et son sens d'écriture ; un texte du bot placé dans
  une phrase de l'interface est isolé.
- **Deux personnes en même temps** : refus seulement si le même texte, dans la même langue, a changé (pour la structure, si l'ordre du plan a
  changé) ; l'écran montre les deux textes, garde la saisie, propose « Garder mon texte » ou « Garder le texte de X ». Une saisie non
  enregistrée survit à un rechargement et à une session expirée, pour le même compte et le même onglet seulement, et s'efface à la déconnexion.
- **Relire et mettre en ligne** (**Existe**, P5-T6c, `/bot/review`, `web::bot_publish`, `store::bot_proposal`) : cinq parties (à corriger, à vérifier sans blocage, accord d'une deuxième personne, ce que les visiteurs verront
  de différent avec tous les auteurs, note pour l'équipe). Le bouton reste visible quand la mise en ligne est bloquée, et dit pourquoi. La note
  est préremplie, ne peut pas être vide et suit les règles des textes du bot. « Annuler ce changement » un par un ; pas de « tout abandonner ».
  Aucun « Êtes-vous sûr ? » : la page est la confirmation, la clé d'accès la signature. Qui suit le bot (D8) lit la page ; seul D11 y met en
  ligne. Le contenu, ses constats et son empreinte sont lus dans un même état de la base : l'empreinte signée vaut pour ce qui est montré, et un texte changé depuis fait refuser.
  Un texte du bot changé dans une langue et pas dans les autres est « à vérifier ». Les langues servies se choisissent ici ; par défaut, celles
  de la version en ligne. Un bot trop lourd le dit. Avant la première version, la page donne la commande du serveur à lancer. L'accord d'une deuxième
  personne se donne ici (P5-T6e, `POST /bot/approve`) : qui a D11 donne le sien, signé pour ce contenu ; une autre met en ligne. La page dit qui
  l'a donné et quand, et pourquoi il ne compte pas pour vous si vous avez invité son auteur. Quand il est demandé se règle dans « Délais et conservation »
  (P5-T17, `/admin/settings#bot`) ; avant le premier réglage, `bot_second_person` du serveur vaut (absent : jamais, P5-T17c). La page suit le rôle de qui la lit. Accord et retour envoient
  aussi la version en ligne montrée : si une autre l'a remplacée, le geste est refusé.
  « Annuler ce changement » (`POST /bot/changes/{bloc ou parcours}`, `web::bot_take_back`, `domain::bot::graph::take_back`) : la ligne d'un bloc ou d'un
  parcours reprend en un geste ce que la version en ligne en dit ; un bloc ajouté ou retiré emporte ou retrouve ses liens, le chemin restant fermé autant que possible. S'il reste à corriger, la page le dit. Pas de bouton pour les blocs d'un parcours ajouté ou retiré (le parcours s'annule entier), ni pour un nombre de sorties qu'un import a changé. Le geste s'annule comme un autre geste. Refusé si la page est
  périmée ou si un autre changement est à annuler d'abord. Les langues se choisissent plus haut, le texte d'une réponse se corrige dans la bibliothèque.
- **Historique** (**Existe**, P5-T5c1, `/bot/history`, `web::bot_history`) : les versions, 50 par page, avec qui, quand, l'accord et la note ; une version
  montre ce qu'elle change par rapport à celle d'avant (`web::bot_changes`) : parcours, blocs, réponses et langues, l'avant et l'après de chaque
  texte dans sa langue, et où mène chaque sortie. Les empreintes de la ligne sont recalculées (note et
  origine dès la liste, textes à l'ouverture) ; les liens ne sont pas revérifiés, ni l'auteur et la date. Une ligne réécrite avec des empreintes
  recalculées se lit ici comme intacte : seule la mise en marche la compare au journal d'audit (§6.6).
  L'état du bot est en tête de page (en marche ou
  arrêté, motif, qui, quand, et si ce site montre ou non cette version au public), avec « Arrêter le bot… » (motif à choisir, aucun coché
  d'avance) et « Relancer le bot… » (`/bot/resume`, P5-T5c2, `web::bot_switch`). « Revenir à la version N… » y est
  proposé pour la version d'avant, et sur la page de chaque ancienne version (**Existe**, P5-T6d, `/bot/history/{n}/back`, `web::bot_back`) :
  ce que les visiteurs verraient de différent, l'accord d'une deuxième personne si l'organisation l'a choisi et que ce n'est pas la version d'avant, une note, et le bouton plein
  « Laisser la version N » ; revenir est le bouton neutre, après la clé d'accès. Un lien sorti de la liste ou une version illisible se dit avant la clé.
  Ensuite, « Relire et mettre en ligne » liste les changements écartés par le retour qui bloquent, et eux seuls (`bot_rollback::blocking`, même
  règle que la mise en ligne) : chacun se reprend d'un geste (la valeur en ligne revient, dans la bibliothèque pour le texte d'une réponse ; sans valeur en ligne, la page dit quoi faire) ou se
  garde avec la clé d'accès (`web::bot_discarded`). Une langue se tranche par le choix des langues, l'ordre des blocs seulement en le gardant.
- **Un seul changement** (**Existe**, P5-T6b, `/bot/fix/{élément}`, `web::bot_fix`) : quand plusieurs changements attendent, ou que l'ensemble est
  bloqué, chaque ligne de la relecture qui peut partir seule porte « Mettre en ligne seulement ce changement… ». La page montre l'avant et
  l'après de ce seul changement et le fait signer. « Retirer ce sujet… » s'ouvre depuis la version en ligne (`/bot?version=live`) ; « Laisser
  la version N » y est le bouton plein. Un geste impossible se dit avant la clé.
- **Compte bloqué après un changement** (`SECURITY.md` §4bis) : toute page du bot qui demande la clé d'accès dit le délai et son heure de fin à la place du bouton (`bot_locked.html`).
- **Réorganiser** (palier 3, remplacé par le canevas et la vue Plan de la §16 ; texte gardé pour le cas d'un seul parcours) : « Monter », « Descendre », « Déplacer… », « Retirer », appliqués aux changements en attente, avec une bande
  « Sujet retiré. [Annuler] ». Annuler défait le dernier geste de la personne par l'opération inverse, refusé avec la raison si une collègue a
  modifié la cible depuis. Pas de glisser-déposer. Un thème plein n'offre plus « Ajouter » ; seul le retrait d'un thème non vide ouvre un
  dialogue, qui compte ses sujets.
- **Signaler un texte** (**Existe**, P5-T5d, `/bot/report`, `web::bot_reports`) : depuis le panneau d'un bloc où le visiteur lit quelque chose, ou depuis une
  demande venue du bot : c'est alors le dernier texte lu avant le formulaire, sur le chemin que la demande affiche ; chemin inconnu, l'écran d'où il est venu écrire, s'il est sûr. La page montre le bloc tel qu'il a été lu (la version suivie par le visiteur, avec ses textes copiés ; sinon les
  changements en attente, dits comme tels ; une version effacée ou modifiée depuis est nommée), puis un motif (texte faux ou dépassé, le bot aurait dû répondre, traduction fausse dans une langue
  où le bloc est écrit) et une précision facultative. La même personne ne signale pas deux fois la même chose tant qu'elle attend une réponse.
- **À faire** (**Existe**, P5-T5d, `/bot/todo`, `web::bot_todo` et `web::bot_due`) : les signalements ouverts, vus par qui suit le bot (D8), classés par qui
  le modifie (D10) : corrigé, déjà à jour, déjà signalé, voulu ainsi ; la suite est définitive, et son auteur la lit 30 jours. La version
  lue s'ouvre d'ici. Puis ce que le bot en préparation demande, vide si rien n'attend : ce qu'une mise en ligne changerait, les articles
  dont la carte ne s'affiche pas en ce moment (pas en ligne, hors période, centre d'aide éteint ; avec les langues), les traductions qui ne suivent plus l'original (la plus ancienne en tête, marquée
  au-delà de 14 jours) et les réponses non vérifiées depuis six mois (182 jours). Les deux délais se règlent dans « Délais et
  conservation » (P2-T40a, D17).
  Une réponse réservée aux agents ou archivée n'entre dans aucune de ces listes. Un texte de la bibliothèque qui ne se lit plus est dit, jamais compté « à jour ». **Existe** (P5-T8b3a) : les écrans à
  regarder, ceux de la page des chiffres sur quatre semaines (§11), sauf un chiffre douteux. **Existe** (P5-T8b3b, `bot::review`,
  `store::bot_reviews`) : la revue du bot, en bas de la page. Qui modifie le bot (D10) la dit faite ; qui le suit lit la dernière et la prochaine. L'organisation
  règle l'intervalle (30 jours sans choix, de 7 à 366, ou jamais). Sans revue encore, le délai court depuis la première mise en ligne. À 7 puis 14 jours de retard, la page et le menu de l'éditeur le rappellent. Une
  deuxième « Revue faite » dans l'heure ne compte pas. Une petite équipe n'est pas rappelée à l'ordre sur son nombre de personnes (ADR 0028).
- **Vocabulaire** : thème, sujet, réponse, changement en attente, version en ligne, mettre en ligne, clé d'accès. Les mots « nœud », « arbre »,
  « orphelin », « brouillon », « fiche » et les noms techniques des rôles n'apparaissent pas à l'écran (un test le vérifie). Messages en phrases
  complètes qui nomment le sujet, disent la règle et proposent une action ; jamais « OK », « Oui », « Non » ni « erreur » seule ; pluriels
  arabes (duel, 3 à 10).
- **Clavier** : tout au clavier seul et à la souris seule. Le plan suit le modèle « Tree View » des pratiques WAI-ARIA (un seul arrêt de
  tabulation, niveaux et positions annoncés, flèches gauche et droite inversées en arabe). Aucun raccourci à une seule lettre (inopérant avec un
  clavier arabe) : Ctrl K, F2, Alt ↑ et Alt ↓, Suppr, Ctrl Entrée, Échap. Après chaque geste, le curseur est à un endroit prévu et le résultat est
  annoncé.
- **Petits écrans** : sous 60 rem, une zone à la fois par trois onglets ; tout reste faisable sans défilement horizontal jusqu'à 320 px.
  Corriger, revenir à la version d'avant, retirer un sujet et arrêter le bot sont essayés sur téléphone à chaque livraison. Contrôle
  d'accessibilité WCAG 2.2 AA en clair et en sombre, en français, arabe et anglais.

## 14. Ce qui ne sera pas construit

| Fonction | Verdict |
|---|---|
| Dessin à flèches modifiable | Oui depuis le 17 déc. 2026 : canevas sur un graphe borné (§16) |
| Traduction automatique mise en ligne | Non |
| Tests A/B, mise en ligne progressive, programmée, ou délai d'annulation après mise en ligne | Non à ce volume |
| Conditions (pays, appareil, heure) | Langue, page, canal et heures d'ouverture au lot 2 (§16, W4) ; pays et appareil non |
| Annonce temporaire dans le bot | Non : les bulletins (F-BULLETIN) la portent |
| Glisser-déposer | Oui depuis le 17 déc. 2026, toujours doublé d'un geste au clavier et d'un menu (§16) |
| Question libre au visiteur | Plus tard, si un sujet exige un identifiant dans une demande sur cinq |
| Dates de début et de fin par sujet | Plus tard, si deux sujets saisonniers par an le demandent |
| Présence en direct des collègues (P5-T12b) | Oui depuis le 31 déc. 2026, sans attendre les trois refus « modifié entre-temps » par mois : le propriétaire a demandé tous les lots (§17) |
| Commentaires entre rédacteurs | Plus tard ; les notes de l'équipe sur un bloc en tiennent lieu (§17) |
| Suggestions par l'IA | Plus tard, hors de l'éditeur, après trois mois de chiffres |

## 15. Réutilisation par d'autres associations

Aucun thème, site ni texte propre à une association dans le code (ADR 0014) ; langues servies, langue source et coordonnées
officielles dans la configuration du serveur, sites autorisés réglés à l'écran (P2-T37c). Les règles propres à une écriture (voyelles brèves de l'arabe, pluriels) sont attachées à la langue, pas à
l'association.

## 16. Éditeur à canevas et plusieurs parcours (17 déc. 2026, ADR 0019)

> Complétée et en partie remplacée par la §17 (26 déc. 2026) : questions au visiteur, images, articles, liens, aperçu permanent, ordre de livraison.

Le 17 décembre, le propriétaire a validé un éditeur visuel (décisions W1 à W8, `DECISIONS.md`). Il **remplace la règle 1 de la §1** (le plan
indenté devient une des deux vues d'un graphe borné) et les lignes « Dessin à flèches modifiable » et « Glisser-déposer » de la §14. Tout le
reste de ce document (versions, mise en ligne, urgence, droits, chiffres, règles de texte) s'applique sans changement. Les §3, §4, §5 et §13
décrivent encore le plan indenté d'un seul parcours. **En cas d'écart, cette §16 et le code de `domain::bot::graph` l'emportent** ; chaque section
est réécrite par le lot qui la code (§5 avec P5-T3e, §3 avec P5-T4, §4 et §13 avec P5-T5). La mise en page suit `design/DIRECTION.md`, pas les
trois zones de la §13. La marque « sujet délicat » n'existe plus (17 déc. 2026) : dans V1, elle est remplacée par la réponse marquée
« procédure officielle ».

### Modèle

- Un **bot** = des **parcours** ordonnés par priorité (un déclencheur chacun ; le parcours par défaut, « tout le reste », toujours en dernier) et
  des **sous-parcours** (sans déclencheur, sorties nommées, appelés par un bloc « Aller à », un seul niveau).
- **Blocs** (catalogue fermé) : Début (porte le déclencheur), Message, Boutons (2 à 9 sorties), Réponse (bibliothèque), Identifiant (remplacé par
  Question, §17), Équipe (fin), Marquer (devenu « Classer la demande » : étiquette, produit ou priorité, §17), Aller à, Fin de sous-parcours. Lot 2 :
  Condition (langue, page, canal, heures d'ouverture, « Sinon » obligatoire, 6 branches). Refusés : question libre, appel d'un service, IA.
- Chaque **sortie** porte un lien au plus, vers un bloc du même parcours. Les boutons fixes restent ajoutés par le moteur (§3).
- **Déclencheur** : conjonction de critères en liste fermée : canal (bouton du site, application), préfixes de chemin pris dans la liste des
  sites autorisés (10 au plus), langues. De la page visitée, seul le début lisible compte (« /ar/ » pour un titre arabe encodé) ; elle est
  déclarée par le visiteur : elle choisit un parcours, jamais un contrôle d'accès. Ni cookie, ni identifiant, ni historique du visiteur. Le serveur choisit le parcours (fonction pure
  unique, aussi utilisée par l'outil « Qui voit quoi ? ») ; un parcours arrêté est passé : le suivant qui
  correspond prend sa place, puis le parcours par défaut, puis le formulaire (AC-BOT-11).

### Règles du graphe (s'ajoutent à la §4)

| Règle | Bien formé | Prêt | Conseil |
|---|---|---|---|
| Boucles | Aucune, sous-parcours dépliés | | |
| Taille d'un chemin (du Début à une fin, sous-parcours dépliés ; ADR 0027) | 12 écrans et 40 blocs au plus ; le formulaire compte pour un écran, un Message ou « Marquer » pour aucun | | Au-delà de 6 écrans |
| Blocs | 150 par parcours, 600 dans le bot | | Au-delà de 80 par parcours |
| Parcours et sous-parcours | 20 au plus | Un parcours par défaut | Parcours masqué par un plus prioritaire |
| Liens | Un par sortie au plus, même parcours | Chaque sortie reliée ; chaque bloc atteint (par une sortie que le sous-parcours rend vraiment) | |
| Fin | | Toute marche en avant finit sur Réponse, Équipe ou fin de sous-parcours | |
| Sous-parcours | Un niveau d'appel | Existant et prêt | Appelé par un seul parcours ; sortie qu'aucune fin atteinte ne rend |

Ces limites sont des constantes `BOT_*` de `domain::limits`, non réglables.

### Écran

- **Liste des parcours** : nom, déclencheur en une phrase, état écrit, changements en attente, chiffres sur 4 semaines ; priorité changée par
  glisser-déposer ou Alt ↑ / Alt ↓ ; parcours masqués et sous-parcours inutilisés signalés ; arrêt d'un seul parcours par tout agent.
- **Canevas** : blocs et liens dessinés, déplacer (glisser, Espace, deux doigts, flèches), zoom 25 à 200 % (moins à la main, pour voir en entier un grand parcours) avec détail selon le zoom,
  « Ajuster », mini-carte, grille de 8 px, « Ranger » (disposition en couches déterministe), guides d'alignement, sélection multiple, copier-coller, notes internes sur un bloc,
  couches « Traductions », « Changements », « Chiffres », erreurs marquées par un texte et une forme, jamais par la couleur seule.
- **Vue Plan** : le même graphe en Tree View, un bloc à plusieurs entrées montré une fois puis en renvoi ; tous les gestes logiques y existent.
- **Clavier** : un seul arrêt de tabulation ; les flèches suivent les liens (pas la géométrie) ; Alt + flèche déplace d'une case ; Ctrl L
  « Relier à… » (liste cherchable) ; Entrée ouvre le panneau, F2 écrit sur le bloc ; Ctrl K, Ctrl Z, Ctrl Maj Z, Ctrl C / V / D, Suppr, Ctrl Entrée ; aucune touche-lettre
  seule. Une table d'équivalence des gestes (souris, clavier, menu) est vérifiée par un test bout en bout.
- **Arabe** : le canevas suit le sens de l'interface (Début à droite) ; positions stockées en coordonnées logiques, miroir à l'affichage.
- **Téléphone** (sous 60 rem) : vue Plan par défaut ; le canevas se lit (pincer, deux doigts) sans glisser-déposer ; les gestes de la §13
  restent faisables jusqu'à 320 px.

### Enregistrement et versions

- Chaque geste logique est une opération décidée par `domain`, avec identifiant de rejeu ; annuler (50 gestes) remet le graphe gardé avant le dernier (§17). La **disposition**
  (place des blocs déplacés, notes de l'équipe : **existe**, §17) est gardée à part, dans `bot_layout` et `bot_notes`, sans audit ; elle n'entre ni dans l'empreinte signée ni dans la table d'écrans.
- Une mise en ligne fige **tous les parcours ensemble** ; la relecture montre une comparaison sur le canevas et en liste. Changements à risque
  ajoutés (V1) : déclencheur ajouté ou modifié, priorité qui change le parcours vu, sous-parcours appelé par deux parcours ou plus modifié,
  parcours supprimé.
- Chiffres (§11) comptés par **bloc** ; entonnoir par parcours ; liste « À regarder » des blocs qui perdent le plus de visiteurs.
- L'administrateur confie « mettre en ligne » (D11) et « relancer » (D12) à un agent nommé par un droit en plus, pour 1 à 90 jours ou sans
  fin, sans contourner le blocage du compte ni la deuxième personne (§10 ; P5-T13 absorbée par P5-T14, 17 déc. 2026).

### Décisions du propriétaire (17 déc. 2026)

| N° | Décision |
|---|---|
| W1 | Graphe borné sans boucle à la place du plan indenté (ADR 0019) |
| W2 | Une mise en ligne fige tous les parcours ensemble |
| W3 | Déclencheurs du premier lot : canal, page, langue ; heures d'ouverture et pays plus tard |
| W4 | Bloc Condition au lot 2, après l'essai |
| W5 | Pas de question libre au visiteur (seul l'identifiant numérique reste) |
| W6 | Sur téléphone, le canevas se lit ; on modifie par la vue Plan |
| W7 | Profondeur maximale d'un parcours : 12 blocs. Changé le 26 déc. 2026 : 12 écrans et 40 blocs (§17) |
| W8 | Remplacé le 24 déc. 2026 : le bot en ligne d'abord, avec la vue Plan ; le canevas (lecture, puis modification) ensuite |

## 17. Éditeur modulaire (26 déc. 2026, ADR 0027)

Le 26 décembre, le propriétaire a demandé un bot que l'équipe compose librement, « comme Intercom et les autres », avec l'aperçu. Cette section
**l'emporte sur les §2, §3, §13, §14 et §16** quand elles disent autre chose. Tout ce chapitre est **Prévu**, sauf ce qui porte **Existe**.

### Ce que l'étude des autres outils change

| Constat | Ce que nous faisons |
|---|---|
| Intercom : l'aperçu demande d'enregistrer et de corriger d'abord toutes les erreurs ([aide](https://www.intercom.com/help/en/articles/6611595-using-the-bot-builder)) | Aperçu toujours ouvert à côté, qui suit chaque geste, même sur un parcours inachevé |
| Intercom : versions et retour arrière arrivés en [mars 2026](https://www.intercom.com/changes/en/134017-workflow-version-history-and-rollback) seulement ; le journal ne dit pas ce qui a changé ([demande](https://community.intercom.com/ideas/more-granular-information-in-change-log-15613)) | Annuler et refaire (50 gestes), versions figées, liste de ce qui change bloc par bloc |
| Intercom : un collègue peut écraser le travail d'un autre, pas de relecture avant la mise en ligne ([demande](https://community.intercom.com/ideas/better-more-collaborative-workflow-edit-process-8273)) | Conflit dit sans perte, page « Relire et mettre en ligne », deuxième personne pour un changement à risque, au choix de l'organisation |
| Intercom : un très grand parcours peut ne plus s'enregistrer ([rapport](https://community.intercom.com/workflows-7/workflow-not-saving-or-setting-live-13623)) | Bornes connues d'avance ; chaque geste s'enregistre seul |
| Landbot : page encombrée quand le parcours grandit ([avis](https://wotnot.io/blog/landbot-review), écrit par un concurrent) | « Ranger », vue en liste, sous-parcours, conseil au-delà de 80 blocs |
| Typebot : relier les blocs et régler les variables déroute au début ([avis](https://www.capterra.com/p/233968/Typebot/reviews/)) | « + » sur chaque sortie, menu « Où ça mène », bouton « Insérer : Prénom » au lieu d'un code à taper |
| Visiteurs : l'absence d'accès facile à une personne est un des premiers motifs d'agacement ([Berkeley](https://cmr.berkeley.edu/2026/04/chatbot-frustration-is-real-hidden-costs-and-best-practices/)) ; ils n'aiment pas taper ce qu'un bouton peut dire ([NN/g](https://www.nngroup.com/articles/chatbots/)) | « Écrire à l'équipe » sur chaque écran ; boutons d'abord, question seulement si l'équipe a besoin de la valeur |

### Blocs

| Bloc | Ce que règle l'équipe | Ce que voit le visiteur |
|---|---|---|
| Message | Texte par langue | Le texte, avec l'écran suivant |
| Question | Intitulé par langue, nom de la réponse, type, mot de remplacement, « on peut passer » | Un champ, « Continuer », « Passer » |
| Boutons | Texte, 2 à 9 boutons, leur ordre, où mène chacun | Les boutons |
| Image | Fichier, description par langue (obligatoire) | L'image nettoyée, chargée seulement à son écran |
| Article | Un article publié du centre d'aide | Titre et résumé dans sa langue, lien vers l'article |
| Vidéo | Titre par langue, adresse YouTube, début en secondes | Titre et « YouTube » ; s'ouvre ailleurs, sans lecteur ni traceur |
| Lien | Texte par langue, site de la liste autorisée, page | Le texte et le site où il mène |
| Réponse | Réponse de la bibliothèque | Le nom du bouton qui y mène, s'il est le même par tous les chemins et s'il a au moins 4 caractères (sinon « Réponse » : « Oui » ne dit rien sans sa question, P1-T22t), le texte, « C'est réglé » |
| Écrire à l'équipe | Phrase d'accompagnement facultative | Le formulaire, sur la même page |
| Ajouter à une liste | La liste, le remerciement par langue | Ce qu'il va envoyer, « Envoyer », puis le remerciement ; aucune demande |
| Classer la demande | Une étiquette, un produit ou une priorité par bloc (un thème se dit par une étiquette ; la répartition suit l'étiquette, F-COLLAB-6) | Rien |
| Aller à, Fin de sous-parcours | §16 | Rien |

- **Bien formé** : 12 écrans et 40 blocs au plus sur un chemin (remplace les 12 blocs de la §16) ; 5 questions au plus sur un chemin, chacune
  posée une seule fois, sous-parcours dépliés ; nom de réponse de 30 caractères, unique dans le bot ; texte court de 120 caractères,
  texte long de 1 000, email comme au formulaire, nombre et identifiant de 10 chiffres, dans toutes les écritures de chiffres.
- **Prêt** : un bloc « Ajouter à une liste » vient après une question sur un de ses chemins au moins (sur un autre, la page dit qu'il n'y a rien à envoyer), et sa liste n'est pas archivée ; une réponse n'est insérée que dans un bloc placé après sa question ; image copiée et saine, décrite dans chaque langue servie ;
  article publié dans chaque langue servie ; lien dans la liste du jour.
- Un texte cite une réponse par le numéro de sa question, jamais par son nom : renommer ne casse rien. En base et dans le fichier, la citation
  s'écrit `{{12}}` ; l'éditeur montre « Prénom ». Toute autre double accolade ouvrante est refusée, comme un texte fait de citations seules. Un
  bouton ou un mot de remplacement ne cite rien. Un numéro cité reste réservé, même si sa question manque. Les coordonnées se cherchent dans le texte sans ses citations : une citation ne peut pas cacher un numéro.
- **Existe** (P5-T15b, `domain::bot::graph`, sans écran) : le bloc `Question` et ses bornes, les types et leur lecture (`AnswerKind::read`), la
  citation, « posée avant » (`asked`), le mot de remplacement. Une date est un jour du calendrier, même ancien ; un email est gardé en minuscules ;
  les marques de direction invisibles autour d'un nombre, d'une date ou d'un email sont ôtées. Une réponse citée est une erreur « prêt » si **aucun** chemin ne pose la question
  avant le texte, et un mot de remplacement écrit dans une langue mais pas dans une autre langue servie est un conseil. Un texte qui, avec ses mots de remplacement, montre une
  adresse ou un numéro est une erreur « prêt ».
- Si un chemin arrive au texte sans passer par la question, ou si la question est passée, le mot de remplacement s'affiche ; vide est permis.
- **Existe** (P5-T15e, `domain::bot::graph`, `domain::youtube`, sans écran d'édition) : les blocs Lien, Vidéo et Classer. Un lien ou une vidéo se
  montre avec l'écran suivant, dans l'ordre du parcours, et s'ouvre dans un nouvel onglet : les réponses déjà tapées restent. Le site, ou « YouTube »
  et le début, est écrit à côté. Une seule adresse pour toutes les langues, sous une seule écriture ; une vidéo ne garde que son identifiant et son
  début. Un site sorti de la liste : erreur « prêt », import et mise en service refusés, brouillon toujours lisible pour le corriger. Une adresse ou
  un libellé neufs sont des changements à risque (deuxième personne, si l'organisation l'a choisie), comme un lien dans une réponse.
- **Classer** : le classement se déduit de la suite des sorties rejouée par le serveur, jamais de ce que dit la page ; sans chemin vérifié, aucun
  classement. Chaque étiquette une fois ; le dernier produit et la dernière priorité du chemin l'emportent, et le produit choisi par la personne
  passe avant celui du bot. Appliqué à la création, avant la répartition, au nom du système. Une étiquette fusionnée depuis cède la place à celle
  qui la remplace ; une étiquette archivée ou un produit retiré s'oublie : la demande est créée quand même. Un renvoi garde le classement du premier envoi.
- **Article** : seul bloc dont le contenu n'est pas figé. Titre et résumé sont relus à part du bot gardé en mémoire (10 s au plus), et comptés à
  leur longueur maximale dans le poids de la page : corriger un article ne peut jamais éteindre le bot. Le dépublier prévient la personne que le bot le
  cite ; sa carte disparaît alors, le reste du parcours demeure, et « À faire » le signale. Centre d'aide éteint : la carte ne s'affiche pas.
- **Existe** (P5-T15g, `domain::bot::graph`, `store::help_public::cards`, `web::bot_cards` ; l'éditeur le montre par son titre en ligne, « Introuvable » sans page en ligne) : le bloc Article. Il porte le
  numéro de l'original, rien d'autre : la page prend la traduction dans la langue du visiteur, et l'ouvre dans un nouvel onglet. La carte se
  montre avec l'écran suivant, à sa place parmi les messages. Une page en ligne manque dans une langue servie : erreur « prêt ». Hors de sa période
  de validité, une page en ligne passe « prêt », mais sa carte ne se montre pas. Base muette : le parcours part sans ses cartes ; une page abîmée ne retire que la sienne. Dépublier ou archiver
  une page le dit avant de confirmer si la version désignée du bot, même arrêté, la montre dans une langue qu'il sert. Changer d'article ne demande
  pas de deuxième personne : publier un article a déjà son droit (D14). Conséquence acceptée : une adresse ou un numéro écrits dans
  le titre ou le résumé d'un article se montrent sur sa carte, sans le contrôle fait sur les textes du bot.
- **Image** : même chemin que les images d'articles (`article_images`, copie par `render`). Publique si la version en marche la cite, même
  centre d'aide éteint. Gardée tant qu'une version non caviardée, le brouillon ou un geste annulable la cite. L'envoyer demande le droit de modifier
  le bot. Le fichier d'échange porte son identifiant, pas son contenu : importée ailleurs, elle est « à remettre ».
  Sa fiche la montre, et l'ouvre en grand dans un onglet (P5-T7e) ; le texte écrit dans l'image n'est lu par aucune vérification.
- **Existe** (P5-T15f, `domain::bot::graph`, `store::article_images`, table `bot_version_images` ; envoi depuis le bloc, P5-T7e) : le bloc Image. Il se
  montre avec l'écran suivant, à sa place parmi les messages, et ne se télécharge que quand cet écran s'affiche. Sa description, obligatoire dans
  chaque langue servie, tient en 300 caractères sur une ligne, sans citation ni coordonnées. Quatre images au plus avec un
  même écran, leur place réservée : les boutons ne bougent pas quand elles arrivent. La bibliothèque est celle du centre d'aide : qui modifie
  l'un ou l'autre (D10 ou D13) envoie une image et revoit toutes celles qui y sont rangées. Copie en attente, refusée ou absente : erreur « prêt ».
  Une image neuve, remplacée ou décrite autrement est un changement à risque (deuxième personne, si l'organisation l'a choisie). Bot arrêté : ses images ne sont plus publiques. Une version caviardée
  libère les siennes, effacées 30 jours après leur envoi si rien d'autre ne les cite. La règle CSP de la page n'admet les images de l'outil que si le
  parcours montré en a une.

### Réponses du visiteur

- **Existe** (P5-T15c, `web::bot_page`, `waqf-parcours.js`) : les champs, « Continuer » et « Passer », la recopie dans les textes, la suite des
  sorties, la liste au-dessus du formulaire avec « Retirer », l'avertissement de sortie, l'envoi avec la demande.
- **Existe** (P5-T15d, `domain::bot::graph::joined`, `store::bot_trail`, table `bot_answers`) : ce que le serveur en fait. Version encore admise
  (§9) : la suite des sorties est rejouée et doit finir au bloc déclaré ; seules restent les questions répondues sur ce chemin, chaque valeur lue
  selon son type. Le reste est écarté et l'agent le sait. Une question répondue dont la valeur manque est normale : la personne l'a retirée.
- Avant l'envoi, elles n'existent que dans la page. Une ligne le dit sous chaque question.
- Une question a **une seule valeur**, recopiée dans tous les écrans dépliés où elle paraît ; l'`id` d'un champ vient du rang de l'écran.
- Champs hors de tout formulaire, `autocomplete` éteint : Entrée vaut « Continuer », et rien ne peut finir dans une adresse. « Continuer » refuse un
  format faux avant de suivre le lien.
- Chemin rejoué : **Existe** (P5-T15a, `domain::bot::graph::trail::replay`) ; une suite que la page ne pouvait pas envoyer ne donne aucun chemin.
- Page rechargée, ou adresse d'un écran ouverte telle quelle : le chemin est inconnu, donc retour au début. L'historique du navigateur ne
  garde qu'un numéro, ni réponse ni sortie.
- La page tient la suite des sorties prises (un écran n'y paraît qu'une fois, donc 12 au plus, et la sortie du dernier vers le formulaire : 13). « Retour au début » et le retour du navigateur la raccourcissent ; les réponses d'une
  branche quittée ne partent pas.
- Quitter la page ou changer de langue avec des réponses tapées avertit, comme le formulaire le fait pour le message.
- À l'envoi, le formulaire les montre ; la personne peut en retirer une. Elles comptent dans l'empreinte qui reconnaît un renvoi.
- L'agent les voit en tête de la demande, « déclarées par le visiteur », comme du texte. Elles suivent la demande : anonymisation (P2-T8b5), effacement
  d'un contact, export d'une personne, export complet. La base garde le numéro de la question, jamais son intitulé, lu dans la version.
- Jamais dans un journal, un compteur, une adresse, un email d'alerte ni l'objet de la demande.
- Une réponse refusée par le serveur ne bloque pas la demande : elle est écartée, et l'agent voit « une réponse n'a pas pu être lue ».
- Bot arrêté ou version remplacée depuis plus de 24 heures pendant la visite : les réponses arrivent quand même, comme texte « non vérifié », dans
  les mêmes bornes (5 réponses, 1 000 caractères), sans étiquette. De même si la page n'a pas dit de version connue (bot d'exemple).
- Version caviardée depuis, ou inconnue : la valeur reste, l'intitulé devient « question effacée ou inconnue ».

### Listes sans demande

Pour ce qui n'attend pas de réponse : une idée, une traduction à corriger, une offre d'aide. L'équipe crée ses listes (20 au plus) et leur nom.

- Une **entrée** garde les réponses du parcours, la langue, la date, le bloc et la version suivis, et un état : nouvelle, retenue, faite, écartée.
- L'écran **Listes** : filtrer par état, chercher, regrouper les doublons (l'entrée gardée dit combien de personnes l'ont demandée), note interne,
  supprimer, exporter en CSV (formules neutralisées). Pas d'échéance, pas d'assignation, pas d'alerte : le nombre de nouvelles se lit dans l'écran.
- **« En faire une demande »** si la personne a laissé un email : même création qu'au formulaire, adresse non vérifiée.
- L'écran d'envoi rappelle « Vous attendez une réponse ? Écrire à l'équipe », pour qu'une demande d'aide ne se perde pas dans une liste.
- Envoi public : preuve de travail et champ piège du formulaire, mais **compteurs séparés**, par IP et en tout : une vague d'idées ne ferme jamais
  le formulaire. Un renvoi ne crée qu'une entrée.
- La liste grandit sans fin, par pages. Effacer ou exporter une fiche cherche aussi ses entrées par email et prend toutes leurs réponses.
  Une personne sans fiche, qui n'a que rempli une liste, se cherche dans l'écran **Listes** (lot c), avant toute mise en ligne du bloc.
  Sinon l'email s'efface 24 mois après l'envoi, une entrée faite ou écartée 36 mois après ce geste (durées réglables, 1 à 120 mois, « Délais et conservation », D20, P2-T40b) ; une idée ouverte reste. Un administrateur peut
  chercher un nom dans les textes pour répondre à une demande d'effacement.
  La politique de confidentialité le dit (P5-T16c4), comme les réponses au bot jointes à une demande.
- Droits : D2 pour lire et traiter, le droit de modifier le bot pour créer ou archiver une liste.
- **Existe** (P5-T16a, `domain::bot::list`, `store::bot_lists`, migration 0145, sans écran pour l'équipe) : listes, entrées, états, note, doublons,
  suppression, effacement, conservation, exports. Un doublon suit l'état de l'entrée gardée ; sorti de dessous, ou l'entrée gardée supprimée, il
  redevient une entrée. Une page périmée est refusée, pour l'état, la note, un rangement ou une suppression. Tout geste s'inscrit à l'audit, avec le
  nombre d'entrées changées, sans nom de liste ni texte. 200 listes en tout, archivées
  comprises ; une liste archivée garde ses entrées, et son nom redevient libre. Un mois se compte en jours pleins, arrondi vers le haut : 24 et 36 mois font 731 et 1 096 jours.
- **Existe** (P5-T16b, `BlockKind::List`, `domain::bot::graph::joined`, `store::bot_lists::send`, `web::bot_entry`) : le bloc et l'envoi. Le bloc
  finit le chemin : la page montre ce qui partira, chaque réponse avec « Retirer », dit à quoi cela sert, puis remercie ; le remerciement peut
  citer une réponse. « Écrire à l'équipe » et « Retour au début » restent là, avant et après l'envoi. Sans script, ou en démonstration, rien ne
  part et la page le dit. L'éditeur montre la carte du bloc, sans encore permettre de la créer (P5-T5a).
  - Le serveur rejoue le chemin sur la version suivie : la liste vient de lui, jamais du navigateur. Tout ou rien, à l'inverse d'une demande :
    bot arrêté, version remplacée depuis plus de 24 heures ou réponse que le chemin n'explique pas, rien n'est gardé ; la page garde le texte et
    propose d'écrire à l'équipe. Une liste archivée reçoit encore 24 heures, pour les pages déjà ouvertes, puis refuse ; la prévenance avant
    d'archiver une liste que le bot en ligne utilise vient au lot c. La langue gardée est celle que la page déclare.
  - Le numéro d'une entrée se calcule sur la clé du navigateur et le contenu : un renvoi retrouve la même, sans table de plus.
  - Mêmes limites que le formulaire, comptées à part : 10 essais par IP et 60 par réseau en 10 minutes, 30 envois gardés par réseau et 120 en
    tout par heure. 50 000 entrées par liste ; au-delà, l'envoi est refusé, la page le dit, et une ligne `ERROR` aussi.
  - Ajouter ou modifier le bloc est un changement à risque, comme une question (deuxième personne, si l'organisation l'a choisie) : la page y envoie des réponses.

- **Existe** (P5-T16c1 à c4, `web::bot_lists`, `web::bot_entries`, `store::bot_entries`, `/bot/lists`) : l'écran. Toutes les listes ensemble par défaut ; l'état se change sur la ligne, qui reste en place pour pouvoir se raviser ; note, doublons et
  suppression sur la page de l'entrée. La recherche ignore accents et casse, lit réponses, emails et notes de toutes les listes, archivées
  comprises, et montre alors aussi les doublons rangés : c'est par elle qu'on retrouve une personne sans fiche.
  Elle lit une forme stockée et indexée (migration 0146). Une liste archivée reste dans la navigation tant qu'elle a des
  nouvelles. Le nombre de nouvelles se recompte au chargement de la page.
  « En faire une demande » (migration 0147) ouvre la demande comme le formulaire, avec les réponses hors adresse pour message ; une entrée
  n'en donne qu'une, un doublon rangé peut avoir la sienne, et son état ne change pas. Ni accusé de réception (la personne n'attendait rien),
  ni répartition : elle s'ouvre sous les yeux de qui l'a faite. Sans boîte en service pour le formulaire, le geste est refusé. L'export CSV
  suit la recherche affichée, au plus 10 000 entrées et 8 Mio de textes (au-delà, il demande de préciser), un seul à la fois. Il part d'une
  page à lui (`/bot/lists/export`), qui redemande la clé d'accès pour chaque fichier : il porte les adresses des visiteurs. Les formules y sont
  neutralisées, même après un séparateur, et un doublon rangé que la recherche trouve y est signalé.
  La gestion des listes dit laquelle le bot en ligne remplit, avant de l'archiver, et l'écran le dit en haut si
  elle l'est déjà (version en ligne, même si le bot est arrêté : il peut être relancé) ; une liste à 45 000 entrées sur 50 000 est
  signalée en haut de l'écran. L'éditeur et l'historique nomment la liste d'un bloc (`bot_canvas::Names::lists`).

### Rien de perdu depuis Intercom

| Intercom | Chez nous |
|---|---|
| Message, boutons, collecte de données, parcours réutilisable, article, image | Blocs ci-dessus |
| Étiqueter, priorité, données de la conversation | « Classer la demande » |
| Assigner | Règles de répartition sur l'étiquette (P1-T13) ; une seule règle, au même endroit pour l'email et le bot |
| Délai de réponse affiché, heures d'ouverture | Phrase du bloc « Écrire à l'équipe » ; branche selon les heures avec le bloc Condition (W4) |
| Relance et clôture d'une demande sans réponse | F-CONV-4, hors du bot |
| Note de satisfaction | P2-T15 |
| Ticket sans réponse attendue | « Ajouter à une liste » |
| Fin (IA) | P7 |
| Attendre, mettre en pause | Sans objet : le parcours ne garde personne en ligne |
| Appel d'un service extérieur, visite guidée, GIF animé | Non : fuite de données ou poids, sans besoin exprimé |

Vérifié le 26 déc. 2026, hors du dépôt : chaque fonction utilisée par le parcours en service a un équivalent. Rien ne passe en ligne tant qu'une
fonction utilisée n'a ni équivalent ni abandon décidé.
Une réponse de plus de dix liens se convertit en déplaçant ses liens dans des blocs Vidéo et Lien placés avant elle ; la liste des sites
autorisés se remplit avant l'import.

### Fiable par construction

- **Le serveur décide.** L'éditeur envoie un geste, `domain` l'accepte ou le refuse, l'écran affiche le résultat. Les gestes partent un par un, dans
  l'ordre, avec la révision lue et un identifiant : une coupure ou un double clic ne perd et ne double rien. « Enregistré » ne s'affiche qu'après
  la réponse ; sinon « Pas encore enregistré », et la saisie reste. **Existe** (P5-T7a, `POST /bot`, `web::bot_gesture`, 64 Kio au plus) pour
  les textes et les réglages d'un bloc. Un champ s'enregistre quand on le quitte (Entrée sur une ligne, Ctrl et S partout) ; il part avec ce qu'il
  contenait à l'ouverture, donc deux personnes ne se gênent que sur le même champ : le second lit ce qui est écrit, sa saisie reste, et
  il choisit : remplacer, ou garder l'autre texte. Si le bloc a disparu, son texte reste à copier en tête de page. La réponse est la page entière, dessin, liste, panneau et erreurs ; le script la met à la
  place de l'ancienne en gardant la saisie, le clavier et l'endroit regardé. Une réponse citée s'écrit par son nom, `{{Prénom}}`, et se garde par
  son numéro.
- **Un bloc se décrit à un seul endroit** (`BlockKind`) : le compilateur refuse un nouveau type tant que chaque règle, écran, comparaison, export et
  réglage ne le traite pas. **Existe** (P5-T15a) : une règle qui regarde toutes les sortes les nomme, et une règle de style vérifiée par la CI
  refuse un cas « le reste » dans `domain::bot::graph`.
- **Changements à risque** (deuxième personne, V1) : question, lien, vidéo, image et liste d'arrivée ajoutés ou modifiés. **Existe** pour la
  question (P5-T15b : intitulé, nom, type, mot de remplacement et « on peut passer »), le lien et la vidéo (P5-T15e), l'image (P5-T15f).
- **Insérer** un bloc entre deux autres et **retirer** un bloc en raccordant sont un seul geste chacun, avec son inverse exact. Si une collègue a
  changé un bloc touché depuis, « Annuler » est refusé en la nommant, sans rien perdre. **Existe** (P5-T15a, `GraphOp`) : `InsertBlock` pose le
  bloc sur une sortie, et sa première sortie mène là où elle menait (s'il finit la marche, l'ancienne suite reste, à relier) ;
  `BypassBlock` retire le bloc et fait mener ses entrées à la suite donnée. Annuler un retrait ne relie que les sorties encore dans l'état laissé par le
  geste. Défait dans l'ordre inverse, chaque geste rend exactement l'état d'avant. Ces inverses servent à
  l'historique ; dans l'éditeur, annuler ne vaut que pour le tout dernier geste (plus bas).
  Dans l'éditeur (P5-T7b, `web::bot_new`, `waqf-blocs.js`, **existe**) : le « + » d'une sortie, ou « Ajouter un bloc ici » dans le panneau, ouvre la
  palette (message, boutons, question, réponse, article, lien, vidéo, classement, liste, demande à l'équipe) ; le bloc neuf arrive sans texte, à remplir, et s'ouvre. « Mène à » relie, change
  ou coupe une sortie ; un bloc qui ferait tourner en rond est grisé. « Retirer ce bloc » referme le chemin quand le bloc n'a qu'une suite,
  sinon laisse ses entrées à relier. Chaque geste part avec la suite que montrait la page : changée entre-temps, rien n'est écrit et l'écran se met à jour.
  Un refus n'arrête pas les autres gestes demandés, et une réponse tardive ne prend jamais le clavier à qui écrit déjà ailleurs. Rendre une question
  facultative fait mener « Passer » au même endroit que la réponse.
- **Choisir ce que le bloc va chercher** (P5-T7d, `web::bot_choices`, **existe**) : réponse, article, liste ou classement se choisissent par leur nom,
  avec une recherche, parmi ce qui peut servir aujourd'hui (publique et active, publié, en service). Le serveur revérifie au moment d'écrire :
  on n'y choisit rien d'archivé ni de privé. Annuler remet le choix d'avant sans le revérifier : la relecture avant la mise en ligne le signale.
- **Image d'un bloc** (P5-T7e, **existe**) : le fichier part seul par `POST /kb/images`, sans son nom, puis la fenêtre attend sa copie, 30 s environ,
  avant de demander le bloc, qui s'ouvre sur sa description. Fenêtre fermée, ou autre fichier choisi entre-temps : l'envoi s'arrête et rien n'est ajouté. Copie plus lente : le bloc arrive, et
  « pas encore prête » bloque la mise en ligne. Une image refusée ou inconnue n'entre pas dans le bot.
- **Boutons d'un bloc** (P5-T7c, **existe**) : ajouter, monter, descendre, retirer, avec leurs textes et leur suite ; deux au moins, neuf au plus, et
  l'écran le dit au lieu d'offrir un geste refusé.
- **Annuler et rétablir** (P5-T7c, `store::bot_undo`, **existe**) : les 50 derniers gestes, import compris, dans l'ordre inverse, d'un bouton ou de
  Ctrl Z et Ctrl Maj Z (dans un texte en cours, Ctrl Z reste celui du navigateur). Le bloc touché s'ouvre, dans son parcours. Annuler est un geste de
  plus, jamais un effacement du journal : il remet le graphe gardé avant le geste. Il ne vaut donc que pour le tout dernier : si c'est celui d'une
  autre personne, il est refusé en la nommant. Un nouveau geste vide ce qui restait à rétablir ; la mise en ligne vide tout.
- **Déplacer un bloc** (P5-T7f, `store::bot_layout`, `waqf-canevas.js`, **existe**) : glisser à la souris (Échap abandonne), Alt et une flèche, ou
  les quatre flèches du panneau (« Place dans le dessin », pour qui ne peut pas glisser), sur une grille de 8 px (de là où il est, avec les flèches) ; ses liens le suivent. Seul l'**écart** avec la place calculée est gardé : un bloc ajouté ou retiré ailleurs décale tout le
  parcours ensemble, et le bloc garde son écart. Là où un bloc en cacherait un autre, l'un des deux se dessine juste au-dessus ou au-dessous, au plus près ; la place demandée reste gardée. « Ranger » rend à tous leur place calculée. Ni la version, ni
  l'empreinte, ni le journal ne changent. « Annuler » rend d'abord les places déplacées depuis le dernier changement du bot, tant que la page
  reste ouverte. Deux personnes qui déplacent le même bloc : la dernière place l'emporte. La version en ligne se dessine à ses places calculées. Au doigt, le dessin défile sans rien déplacer.
  **Guides** (P5-T7d4) : à la souris, à 6 pixels d'écran ou moins du haut ou du bord de départ d'un autre bloc, le bloc tenu s'y aligne, et un trait pointillé relie les deux ; sinon, la grille.
- **Note de l'équipe sur un bloc** (P5-T7d4, `store::bot_notes`, `domain::bot::note`, **existe**) : une par bloc, 500 caractères, écrite dans son panneau, lue aussi
  sur le bloc et dans la vue Plan, et trouvée par la recherche. Jamais dans une version, l'aperçu, l'exemple, la comparaison, le fichier d'export du bot ni l'empreinte ; ni la révision ni le journal ne changent.
  Qui suit les changements en attente (D8) la lit, qui modifie le bot (D10) l'écrit. Comme tout champ : gardée quand on la quitte, rejouée après une coupure, et la note d'une autre personne n'est
  jamais remplacée sans le dire. « Annuler » rend d'abord la note d'avant, comme une place, tant que la page reste ouverte ; elle ne se rétablit pas. Un bloc copié n'emporte pas sa note ; un bloc retiré la retrouve
  s'il revient. Un import les efface toutes, même annulé ensuite : les blocs changent de numéro, et la page d'import le dit.
- **Copier un bloc** (P5-T7k, `GraphOp::CopyBlocks`, `web::bot_gesture`, `waqf-blocs.js`, **existe**) : « Dupliquer » (Ctrl D) pose la copie juste avant la suite de l'original,
  ouverte, avec les mêmes suites ; rien n'y mène encore, et la page le dit. « Copier » (Ctrl C), puis « Coller la copie » dans la palette (Ctrl V) la pose sur une
  sortie, même d'un autre parcours, comme un bloc neuf : sa première suite reprend le chemin, les autres se relient. Ctrl V colle sur la seule suite du bloc, ou
  sur la première à relier ; si toutes mènent déjà quelque part, il demande où ; dans la vue Plan, sur la sortie de la ligne. Une touche sans effet se dit. Le navigateur ne garde, pour l'onglet et ce compte, que le numéro du bloc, son nom et une
  empreinte de son contenu : le serveur copie lui-même, et refuse un bloc changé depuis qu'on l'a vu (où il mène ne compte pas). Une question copiée porte
  un nom numéroté ; un texte cite toujours la même réponse. Ni le Début, ni une « Fin du sous-parcours » hors du sien, ni un appel dans un
  sous-parcours. Un bloc que rien n'atteint se dessine juste avant sa suite, sous ceux du chemin ; sans suite, sous le Début.
- **Plusieurs blocs à la fois** (P5-T7d3, `waqf-groupe.js`, `GraphOp::CopyBlocks`, `GraphOp::RemoveBlocks`, **existe**) : Maj (ou Ctrl) et un clic ajoute ou enlève un
  bloc ; avec Maj, un cadre tracé dans le vide choisit ceux qu'il touche ; au clavier, Maj et Espace, ou Ctrl A pour tous ; Échap laisse. Une seule fiche
  dit combien, et chaque geste vaut pour tous, en un seul « Annuler » : déplacer (glisser l'un d'eux, Alt et les flèches, les flèches de la fiche), dupliquer,
  copier, coller, retirer. Les copies se mènent et se citent entre elles comme les originaux, et sont choisies à leur tour. Collées sur une sortie, elle mène
  à la première copie où rien ne mène et d'où l'on peut continuer, et la première sortie libre en suivant le chemin mène à l'ancienne suite ; s'il n'y en a pas, le geste est refusé,
  pour ne jamais laisser une suite sans chemin. Retirer rattache ce qui précède à la suite, quand il n'en reste qu'une. Le Début se déplace avec les autres, mais ne se
  copie ni ne se retire. Changer de vue le défait ; la liste ne montre qu'un bloc choisi ; pas au doigt.
- **En faire un sous-parcours** (P5-T7l, `GraphOp::IntoSub`, `domain::bot::graph::into_sub`, `web::bot_subs`, **existe**) : dans la fiche de plusieurs blocs choisis, un
  nom et un bouton. Les blocs passent dans un nouveau sous-parcours avec leurs numéros : textes, notes, chiffres et réponses citées suivent. À leur place, un bloc « Aller à
  un sous-parcours », qui s'ouvre ; il s'appelle ensuite de n'importe quel bloc d'un parcours, par la palette. Rien ne change pour le visiteur, et un seul « Annuler » défait tout. Chaque endroit où menaient
  ces blocs devient une sortie, nommée d'après le début de ce que dit le bloc suivant, sinon sa sorte (à renommer sur la page « Parcours ») ; les suites à relier en font une aussi, « Suite ». Refusé, avec la raison : on y entre par
  plusieurs blocs, plus de neuf sorties, l'un d'eux appelle déjà un sous-parcours, tout se finit dans ces blocs (en laisser une fin dehors), ou le chemin serait compté trop long (un appel compte
  pour tout son sous-parcours). Le Début reste. Pas offert dans un sous-parcours. Jusqu'à la mise en ligne, un bloc ainsi déplacé ne se corrige ni ne s'annule plus seul (« mettre en ligne cette
  seule correction », « Annuler ce changement ») : tout part ensemble, ou « Annuler ». Une marque d'écart (§6.3, §6.5) sur un tel bloc attend toujours une décision (`store::bot_rollback`, `elsewhere`).
- **Relier à la souris** (P5-T7g, `waqf-canevas.js`, **existe**) : glisser le « + » d'une sortie jusqu'à un bloc. Les blocs qui feraient tourner en rond
  s'effacent, le bloc visé se marque ; lâché ailleurs, ou Échap, rien ne change. Au bord, le dessin défile. Au clavier et au doigt : « Mène à ».
- **Commencer, appeler, finir** (P5-T7h, **existe**) : un bot vide ne montre aucun dessin, que l'on prendrait pour le sien ; le bot d'exemple a sa page (`/bot?version=example`), qui se dit exemple dans son titre, ses onglets et son aperçu, sans aucun geste sur le vrai bot. Un bot vide se commence d'un bouton, avec un parcours « Accueil » (nommé dans la langue de l'écran) et son Début ; un import peut
  toujours le remplacer. « Aller à un sous-parcours » n'est offert que dans un parcours, quand il y a un sous-parcours ; il arrive avec une suite par
  sortie : la première reprend le chemin où il se pose, les autres restent à relier. « Fin du sous-parcours » n'est offerte que dans un sous-parcours, avec sa sortie. Créer un parcours : page « Parcours », ci-dessous. Créer un sous-parcours : même page.
- **Liste des parcours** (P5-T12a1, `/bot/flows`, `web::bot_flows`, **existe**) : une page à part, dans l'ordre où le serveur essaie les parcours, chacun
  avec qui le voit en une phrase et ce qui est à corriger. Qui modifie le bot (D10) y crée un parcours, vide ou copié d'un autre, le renomme, change
  qui le voit (site ou application, langues, pages), le monte ou le descend d'un rang, le supprime. Un nouveau parcours se place juste avant celui de
  tous les autres visiteurs et s'ouvre dans l'éditeur. Il lui faut au moins un critère ; cocher les deux provenances vaut n'en cocher aucune. Le parcours de tous les autres
  reste dernier et ne se supprime pas. Une copie a ses propres blocs, liens et noms de réponses ; elle appelle les mêmes sous-parcours. Chaque
  formulaire part avec l'état lu : changé entre-temps par une autre personne, rien n'est écrasé, et la saisie reste. **Prévu** :
  chiffres, arrêt d'un seul parcours.
- **Sous-parcours** (P5-T12a3, `web::bot_subs`, **existe**) : sur la même page, sous les parcours, chacun avec ses sorties et les parcours qui
  l'appellent. Qui modifie le bot (D10) en crée un, vide ou copié d'un autre (la copie garde les sorties), le renomme avec ses sorties, en ajoute ou
  en retire. Les noms des sorties d'un même sous-parcours diffèrent, sans regarder les majuscules. Une sortie ne se retire que si aucune « Fin du
  sous-parcours » ne la rend, et il en reste une ; elle quitte alors aussi chaque bloc qui appelle le sous-parcours. Ajoutée, elle y arrive sans
  suite, à relier. Un sous-parcours appelé ne se supprime pas : retirer d'abord les blocs qui l'appellent. Une sortie retirée décale le rang des
  suivantes : un geste de l'éditeur porte donc aussi le nom que montrait la page (« Fin », suite d'un appel), et il est refusé si ce nom n'est
  plus à ce rang.
- **« Qui voit quoi ? »** (P5-T12a2, AC-BOT-11, `web::bot_who`, **existe**) : sur la même page, pour qui suit le bot (D8). On décrit un visiteur
  (site ou application, langue, page, dont on peut coller l'adresse entière) et la page nomme le parcours qu'il suit aujourd'hui, et celui qu'il
  suivra une fois le bot en préparation mis en ligne. La réponse vient de la même fonction que la page publique (`bot_page::meets`) : bot arrêté ou
  sans parcours pour lui, le formulaire ; langue que le bot ne sert pas, il en choisit une autre. Rien n'est gardé.
- **Table d'équivalence des gestes** (AC-BOT-13, P5-T7i, **existe** pour les gestes ci-dessus ; les flèches du panneau n'apparaissent qu'à côté du dessin, donc
  jamais sous 60 rem ni dans la vue Plan). Tout le reste (réglages, choix, image, sous-parcours, bot vide) est fait de boutons, de listes et de champs
  ordinaires, à la même place pour tous :

  | Geste | À la souris | En simples clics | Au clavier |
  |---|---|---|---|
  | Ouvrir un bloc | Clic | Clic | Flèches le long des liens, Entrée |
  | Déplacer un bloc | Glisser | Flèches « Place dans le dessin » | Alt et une flèche |
  | Rendre toutes les places | « Ranger » | « Ranger » | « Ranger » |
  | Relier une sortie | Glisser son « + » | « Mène à » | « Mène à » |
  | Écrire le texte d'un bloc | Double clic sur le texte | Champ du panneau | F2, Tab vers le texte suivant, Entrée |
  | Insérer un bloc entre deux | « + » de la flèche | « Ajouter un bloc ici » | « Ajouter un bloc ici » |
  | Défaire un lien | Clic droit sur la flèche | « Mène à » | « Mène à » |
  | Ajouter un bloc | « + » du bloc | « Ajouter un bloc ici » | Ctrl Entrée, ou « Ajouter un bloc ici » |
  | Dupliquer un bloc | « Dupliquer » | « Dupliquer » | Ctrl D, ou « Dupliquer » |
  | Copier, coller un bloc | « Copier », puis « Coller la copie » de la palette | Les mêmes boutons | Ctrl C, Ctrl V, ou les mêmes boutons |
  | Choisir plusieurs blocs | Un cadre tracé avec Maj | Maj et un clic | Maj et Espace, Ctrl A |
  | Déplacer, copier, retirer plusieurs blocs | Glisser l'un d'eux ; boutons de leur fiche | Boutons de leur fiche | Alt et une flèche, Ctrl C, Ctrl D, ou les boutons |
  | Faire un sous-parcours de plusieurs blocs | Bouton de leur fiche | Bouton de leur fiche | Le nom, puis Entrée |
  | Retirer un bloc | « Retirer », ou clic droit | « Retirer » | Suppr, ou « Retirer » |
  | Ajouter, monter, descendre, retirer un bouton | Boutons du panneau | Boutons du panneau | Boutons du panneau |
  | Annuler, rétablir | Boutons en tête | Boutons en tête | Ctrl Z, Ctrl Maj Z, ou les boutons |
  | Agrandir, tout voir | Ctrl et molette | « + », « − », « Tout voir » | « + », « − », « Tout voir » |
- **Un seul rendu** pour l'aperçu et le public.
- **Preuves et essais** : suites de gestes au hasard (jamais de graphe illisible, annuler revient au départ, format aller-retour identique) ;
  chaque parcours permis finit et garde un accès à l'équipe (K10) ; navigateur en français et en arabe, clavier, téléphone, coupure
  réseau, deux personnes à la fois ; chaque bug trouvé devient d'abord un test.

### Écran

- **Existe** (P5-T11b, `/bot`, lecture seule, `CanFollowBot`) : un parcours dessiné, un lien par parcours au-dessus ; blocs en HTML et liens en SVG,
  placés par `web::bot_canvas` à partir de `layout`, chaque bloc en face de la sortie qui y mène (P5-T7j) ; défilement de la page elle-même (molette, doigts), glisser à la souris, zoom de 25 à
  200 % (boutons, Ctrl et molette), « Tout voir » (jamais sous 40 %, où rien ne se lirait : le bouton dit alors « Vue large »), mini-carte, texte seul en grand sous 50 %. Une sorte de bloc ajoutée à `BlockKind` se dessine
  avec son texte et ses sorties ; seuls son nom et son icône sont à donner (`face`). Sans script, une liste. **Clavier** (P5-T11c) : un seul arrêt de tabulation ; vers l'avant, le bloc
  suivant (le dernier pris) ; vers l'arrière, celui d'où l'on vient ; haut et bas, les autres sorties du même bloc ; Début (Home), le premier bloc ;
  un bloc que rien n'atteint se trouve, au clavier, à côté du Début ; avant et arrière s'inversent en arabe. Un lecteur d'écran lit tout le bloc et où mène chaque
  sortie. Pas encore : positions enregistrées.
- **Existe** (P5-T5a) : **panneau du bloc choisi** (clic, Entrée ou Espace) : ce qu'il dit dans chaque langue, ses réglages, où mène chaque
  sortie et d'où l'on vient, chaque voisin étant un bouton (la langue de l'écran d'abord ; un lien d'une réponse par son
  libellé, suivi du site où il mène) ; « Fermer » ou Échap ramène au bloc. **Vue Plan** (« Liste ») : les blocs qui se
  suivent restent au même niveau, chaque sortie nommée en ouvre un ; toujours dépliée. **Recherche** dans tous les textes du parcours affiché ;
  Entrée passe au bloc suivant. Sous 60 rem, la liste s'ouvre d'office et le panneau prend toute la place.
  **Version en ligne** pour qui a D7 : l'observateur ne voit qu'elle ; qui a D8 passe de « En préparation » à « En ligne ». D'un bot arrêté, la
  dernière version, dite comme telle ; si le public ne voit pas la version en ligne, la page le dit. Elle passe les contrôles du public
  (empreintes, liens, et journal d'audit quand le serveur sait le lire) ; refusée, elle n'est pas montrée.
- **Quatre zones** à partir de 1180 px : ajouter, la page des blocs, régler le bloc choisi, « Ce que voit le visiteur ». En dessous : trois onglets
  Blocs, Régler, Essayer. Sur téléphone, « Blocs » s'ouvre sur la vue en liste (W6).
- **Ajouter** : cliquer (le bloc se relie à la sortie libre du bloc choisi), glisser, ou « + » sur une sortie. Ajouté entre deux blocs, il s'y insère.
- **Relier** : tirer un point vers un bloc, ou « Où ça mène ». Un lien qui ferait tourner en rond est refusé, avec la raison.
- **Supprimer** ne demande rien : « Annuler » le remet. Un bloc à une seule suite se retire sans casser le chemin.
- **Erreurs** écrites sur le bloc même et dans son réglage. Elles n'empêchent ni d'enregistrer ni d'essayer, seulement de mettre en ligne.
  **Existe** (P5-T11d1), pour les changements en attente : la première erreur du bloc et le nombre des autres, toutes dans son panneau, avec les
  conseils ; en tête de page, le compte et la liste des blocs à corriger, chacun menant à son bloc. Langues vérifiées : celles de la version
  désignée, ou français, arabe et anglais avant la première. Si un texte cité de la bibliothèque ne se lit plus, la page dit qu'elle ne sait pas.
  Le poids de la page publique, lui, n'est vérifié qu'à la relecture (`/bot/review`).
- **Couches** : « Montrer : Textes, Traductions, Changements, Chiffres » ajoute une ligne à chaque bloc ; au téléphone, ce choix est dans « Gérer le bot » (P1-T31). **Existe** (P5-T11d2), pour les changements en
  attente. « Traductions » : dans quelles langues vérifiées un texte du bloc manque, ou ne suit plus l'original (réponses de la bibliothèque), et
  le compte en tête de page. « Changements » : ce qu'une mise en ligne changerait depuis la version désignée, réponses de la bibliothèque
  comprises ; le détail est dans le panneau du bloc, et ce qu'aucun bloc ne montre (langues, parcours, blocs retirés) en tête de page.
  « Chiffres ». **Existe** (P5-T8b5, `web::bot_figures`), pour la version en ligne et pour les changements en attente : les visites de chaque
  écran sur les quatre dernières semaines entières, et ce qu'en perdent les écrans « à regarder » (§11) ; le détail est dans le panneau du bloc.
- **Gestes sur le dessin** (P5-T18, `waqf-ecrire.js`, `waqf-menu.js`, **existe**), pour qui modifie le bot (D10) : un double clic sur un texte du bloc
  l'écrit sur place ; le texte passe par le champ du panneau (`data-ecrit`), donc par les mêmes contrôles. Un clic droit ouvre les actions du bloc,
  ou de la flèche (insérer, défaire). Dupliquer, copier et retirer sont en haut du panneau. « ? » montre les touches. Rien de tout cela n'est
  le seul chemin : chaque geste a son bouton ou son champ dans le panneau. Sur téléphone, un bloc ouvert réduit l'en-tête à l'essentiel.
  La palette s'ouvre à côté du « + » (au milieu sur un petit écran) ; quelques lettres ou les flèches y mènent à une sorte. Entrée dans le texte
  d'un bouton va au suivant, en ajoute un après le dernier, et retire le dernier resté vide.
- **Avant et après** (P5-T12c, `web::bot_editor`, `web::bot_changes::show_drawn`, **existe**), pour qui suit le bot (D8) : dans la couche « Changements », « Avant »
  dessine la version en ligne, avec ce qui va disparaître (« Retiré ») et ce qui change ; « Après », les changements en attente. Une version de
  l'historique se dessine pareil (`/bot?version=12`), telle qu'elle a été mise en ligne (texte des réponses compris, titres du jour), à côté de celle d'avant.
  Toujours en lecture seule. À la relecture, dans l'historique et en tête du dessin, le titre d'un changement mène à son bloc, du côté où il se
  voit. Une version effacée ou réécrite ne se dessine pas ; la suivante se dessine alors sans comparaison. Limite : « Voir sur le dessin »
  compare dans les langues de la version en ligne, pas dans celles choisies à la relecture.
- **Plusieurs personnes à la fois** (P5-T12b, `store::bot_presence`, `web::bot_presence`, `waqf-collegues.js`, **existe**), entre personnes qui modifient
  le bot (D10) : en tête de page, qui est là, et sur quel bloc (« modifie » ou « regarde ») ; une marque sur ce bloc, dans le dessin et la liste ;
  un avertissement dans le panneau d'un bloc qu'un collègue a ouvert. Rien n'est réservé : la protection reste le refus « modifié entre-temps ».
  Quand un collègue change le bot, la page se met à jour seule, en gardant le bloc ouvert, le zoom et la recherche ; jamais pendant que l'on tape,
  dans une fenêtre ouverte ou dans l'aperçu : elle le dit et attend. Une mise en ligne se voit au battement suivant (10 s au plus).
  Deux fenêtres visibles de la même personne : la dernière qui bat compte, donc son nom peut passer de l'une à l'autre toutes les 10 s. Un onglet caché ne dit rien, et ces requêtes, cadre de l'aperçu compris (`alone=1`), ne prolongent pas la session.
- **Aperçu** : le rendu du bouton public, demandé au serveur après chaque geste, dans un cadre isolé ; langue au choix, bloc affiché teinté sur la
  page, « Recommencer ». Il ne crée ni demande ni chiffre. À la fin, il montre ce que l'équipe reçoit. **Existe** (P5-T5b) : le cadre à côté du
  dessin ou de la liste (le panneau du bloc choisi passe devant ; troisième vue sous 960 px), la langue, « Retour au début » ; un texte manquant nomme le bloc à compléter. Rechargé après chaque geste (P5-T7a), au même écran ; il va à l'écran du bloc choisi, et le dessin marque les blocs de l'écran montré (P5-T7j). **Prévu** :
  montré jusqu'au premier trou d'un parcours inachevé, ce que l'équipe reçoit (P5-T7) ; version en ligne, pour
  l'observateur aussi (P5-T6).
- **Maquette** utilisable : <https://claude.ai/artifact/SadA1nsvQeG6kNuReyye9L>. Elle fixe les gestes ; l'habillage suit `design/DIRECTION.md`.

### Décisions du 26 décembre 2026

| N° | Décision |
|---|---|
| W9 | Le visiteur peut saisir des informations (remplace W5) : types fermés, 5 au plus, envoyées seulement avec sa demande |
| W10 | Blocs Image, Article, Vidéo et Lien |
| W11 | Aperçu toujours visible, même sur un parcours inachevé |
| W13 | Listes sans demande : une idée est rangée et remerciée, sans ticket |
| W12 | L'éditeur complet avant la mise en ligne du bot (remplace l'ordre du 24 décembre) ; un seul essai avec l'équipe, juste avant (remplace les essais par palier, V2) |
