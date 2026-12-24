# SPEC — spécification fonctionnelle

Conventions :
- `F-XXX` désigne une exigence.
- `AC-XXX-n` désigne un critère d'acceptation vérifiable : chaque `AC` correspond à au moins un test nommé `ac_<phase>_<tache>_<cas>` (ex. `ac_p1_t5_reply_to_closed_creates_new`) ou à une preuve (voir `TESTING.md` et `VERIFICATION.md`). La correspondance exigence → tâche → test est tenue dans `TRACEABILITY.md` et vérifiée en CI.
- Toutes les limites chiffrées (tailles, débits, essais, délais) sont des constantes de `domain::limits`, exprimées en unités binaires (Kio, Mio) pour les tailles. Le texte ci-dessous cite la constante et sa valeur par défaut.
- **DOIT** signifie obligatoire, **DEVRAIT** signifie recommandé, **PEUT** signifie optionnel.

---

## 0. Rôles et permissions

Modèle validé par le propriétaire le 17 déc. 2026 (décisions R1 à R8, ADR 0020). **Prévu** (P5-T14) : jusqu'à son lot **b**, le code
connaît encore les quatre rôles `admin`, `agent`, `kb_editor`, `viewer` et six capacités (ARCHITECTURE §4) ; le rôle `kb_editor` y vaut
« agent avec D10, D11, D13 et D14 ».

**Un rôle, plus des droits en plus.** Chaque personne a **un seul rôle** parmi quatre, emboîtés : chacun peut tout ce que peut le précédent.
Un agent de support peut recevoir jusqu'à **huit droits en plus**. Il n'existe ni rôle sur mesure, ni droit retiré à un rôle, ni double rôle :
si une personne ne doit pas tout pouvoir, elle reçoit le rôle du dessous et les droits en plus qu'il lui faut. Partout où une règle dit
« administrateur », un propriétaire compte aussi.

| Rôle (écran) | Code | Pour qui | Ce qu'il ajoute |
|---|---|---|---|
| Observateur | `viewer` | Personne en formation, membre du bureau qui veut suivre | Lit les conversations, le bot en ligne et les rapports ; ne change rien |
| Agent de support | `agent` | Les bénévoles qui répondent | Traite toutes les conversations, macros personnelles, suit le bot, l'arrête en urgence |
| Administrateur | `admin` | Les responsables du support | Contenus publics (bot, centre d'aide), macros partagées, étiquettes, réponse groupée, équipe des agents et des observateurs, réglages courants, journal, données d'une personne |
| Propriétaire | `owner` (nouveau) | Deux ou trois personnes de confiance (« administrateur global ») | Nomme et retire les administrateurs, réglages sensibles, sortie complète des données ; nommé seulement par une commande du serveur |

**Liste fermée de 24 droits**, écrite dans le code. Un droit est **calculé** à partir du rôle et des droits en plus, jamais copié sur la
personne. « Clé » : la clé d'accès est redemandée au moment du geste (§1, SECURITY §3). « En plus » : le droit peut être coché sur un agent.

| N° | Droit | Actions comprises | Observateur | Agent | Admin. | Propr. | En plus |
|---|---|---|---|---|---|---|---|
| D1 | Voir les conversations | Boîte de réception, conversation, historique d'une adresse, recherche, fiche du contact, **sans les pièces jointes** | oui | oui | oui | oui | |
| D7 | Voir le bot | Version en ligne, aperçu, chiffres | oui | oui | oui | oui | |
| D15 | Voir les rapports | Tableaux et chiffres de l'équipe ; chacun voit ses propres chiffres, l'administrateur ceux de chacun (F-REPORT-4) | oui | oui | oui | oui | |
| D2 | Traiter les conversations | Ouvrir les pièces jointes, répondre, annuler un envoi, note, assigner, étiqueter, priorité, langue, mettre en attente, résoudre, rouvrir, fusionner, indésirable, corriger un contact ; suggestions de l'IA | non | oui | oui | oui | |
| D4 | Macros personnelles | Utiliser les macros, créer et modifier les siennes | non | oui | oui | oui | |
| D8 | Suivre le bot | Changements en attente, historique, signaler une réponse, exporter les chiffres masqués | non | oui | oui | oui | |
| D9 | Arrêter le bot | Arrêt d'urgence du bot ou d'un parcours, sans clé | non | oui | oui | oui | |
| D5 | Macros partagées | Créer, modifier, retirer les macros de l'équipe | non | non | oui | oui | oui |
| D6 | Catalogue des étiquettes | Créer, renommer, fusionner, archiver une étiquette | non | non | oui | oui | oui |
| D24 | Réponse groupée | Même réponse à toutes les conversations liées à un bulletin (F-BULLETIN-3) | non | non | oui | oui | oui |
| D10 | Modifier le bot | Modifier un texte, traduire, modifier la structure, annuler un changement, écarter un signalement | non | non | oui | oui | oui |
| D11 | Mettre en ligne le bot | Mettre en ligne, corriger en ligne, retirer un sujet, revenir à une version, approuver la mise en ligne d'un autre | non | non | clé | clé | oui, exige D10 ; date de fin possible |
| D12 | Relancer le bot | Relancer après un arrêt, après lecture de ce qui a changé | non | non | clé | clé | oui ; date de fin possible |
| D13 | Modifier le centre d'aide | Créer et modifier articles et bulletins, traduire, proposer à la relecture | non | non | oui | oui | oui |
| D14 | Publier le centre d'aide | Publier, dépublier, archiver un article ou un bulletin | non | non | oui | oui | oui, exige D13 |
| D23 | Réception des emails | Sortir une demande des indésirables, page des emails non traités | non | non | oui | oui | |
| D3 | Données d'une personne | Exporter ou effacer un contact (RGPD, F-CONTACT-4) | non | non | clé | clé | |
| D22 | Administrer le bot | Importer, exporter, caviarder une version | non | non | clé | clé | |
| D16 | Gérer l'équipe | Inviter un agent ou un observateur, changer son rôle entre ces deux-là, donner ou retirer ses droits en plus, désactiver ou réactiver son compte, fermer ses sessions | non | non | clé | clé | |
| D17 | Réglages courants | Délais et objectifs de réponse, signatures, horaires, équipes, widget, bac à sable de l'IA, couper ou relancer l'IA (avec la clé) | non | non | oui | oui | |
| D18 | Journal d'audit | Consulter le journal | non | non | oui | oui | |
| D19 | Gérer les administrateurs | Nommer ou retirer un administrateur, désactiver son compte | non | non | non | clé | |
| D20 | Réglages sensibles | Boîtes mail connectées, durées de conservation, clôture automatique, modèles et budgets de l'IA | non | non | non | clé | |
| D21 | Sortie des données | Export complet de la base (F-GDPR-3), export du journal d'audit | non | non | non | clé | |

Hors de cette liste, exprès : **son propre compte** (clés d'accès, codes de secours, sessions, langue, pour tout rôle) ; **le serveur**
(machine, dépôt, nom de domaine, secrets, qui ne se règlent pas dans l'application).

**Droits en plus.** Huit droits se cochent sur un **agent** seulement : D10, D11, D12, D13, D14, D5, D6, D24. L'observateur reste en lecture
seule ; l'administrateur les a déjà. Deux raccourcis de l'écran cochent d'un coup : **Responsable du bot** (D10 et D11) et **Rédacteur du
centre d'aide** (D13 et D14) ; seuls les droits cochés sont enregistrés. Pour D11 et D12, celui qui coche choisit une durée de 1 à 90 jours
ou sans fin ; à la date de fin, le droit tombe seul. Un droit en plus ne se donne pas en cascade et n'exempte ni du blocage de 24 heures
ni de l'accord d'une deuxième personne (BOT §10, §12).

- **F-RBAC-1** : chaque route et chaque commande de domaine DOIT vérifier le droit via une capacité typée (voir ARCHITECTURE §4). Refus par
  défaut : ce qui n'est pas dans le tableau est interdit, et cacher un bouton ne suffit jamais.
  - **AC-RBAC-1-1** : un `viewer` qui tente `POST /c/{id}/reply` reçoit 403 et aucun événement n'est écrit.
  - **AC-RBAC-1-2** : la table des permissions est testée de façon exhaustive (rôle × commande).
- **F-RBAC-2** : les droits d'une personne sont calculés par **une seule fonction pure** de `domain` à partir de son rôle et de ses droits en
  plus ; la liste des droits et celle des droits en plus sont fermées.
  - **AC-RBAC-2-1** : pour les 4 rôles × 256 combinaisons de droits en plus × 24 droits, la fonction rend exactement le tableau ci-dessus ; un
    droit en plus posé sur un observateur, un administrateur ou un propriétaire est refusé, de même que D11 sans D10 et D14 sans D13.
  - **AC-RBAC-2-2** : un observateur qui demande une pièce jointe reçoit 403.
  - **AC-RBAC-2-3** : la migration convertit chaque compte `kb_editor` en `agent` avec D10, D11, D13 et D14, sans date de fin, et la valeur
    `kb_editor` n'est plus attribuable.
- **F-RBAC-3** : un droit en plus retiré, ou arrivé à sa date de fin, tombe dès l'action suivante de la personne. Seuls D11 et D12 portent une
  date de fin.
  - **AC-RBAC-3-1** : après retrait ou à la date de fin, le geste suivant est refusé, même avec une session ouverte avant ; une durée hors de
    1 à 90 jours, ou une date de fin sur un autre droit, est refusée.
  - L'écran Équipe dit « à venir, sans effet aujourd'hui » à côté d'un droit en plus dont la fonction n'est pas livrée (`Extra::in_effect` : aujourd'hui D11, D12 et D24).
- **F-RBAC-4** : **on ne donne que ce qu'on a.** Personne ne change son propre rôle ni ses propres droits (G8). Un administrateur gère les
  agents et les observateurs ; il ne nomme, ne modifie ni ne désactive un administrateur ou un propriétaire (G10). Seul un propriétaire gère les
  administrateurs (D19). Un propriétaire n'est nommé ou retiré que par une **commande lancée sur le serveur**, écrite au journal et annoncée par
  email aux autres propriétaires ; elle refuse de retirer le dernier propriétaire actif (G9). Aucune invitation ne crée un propriétaire, sauf celle du premier compte (sans créateur, tant qu'aucun compte n'existe : `app bootstrap-admin`).
  - **AC-RBAC-4-1** : une personne qui change son propre rôle ou ses propres droits reçoit 403 et rien n'est écrit.
  - **AC-RBAC-4-2** : un administrateur qui nomme, modifie ou désactive un administrateur ou un propriétaire reçoit 403 ; aucune route de
    l'application ne nomme un propriétaire.
  - **AC-RBAC-4-3** : la commande du serveur refuse de retirer le dernier propriétaire actif ; chaque nomination ou retrait écrit une ligne
    d'audit et un email aux autres propriétaires dans la même transaction.
- **F-RBAC-5** : **garde-fous** (SECURITY §4, G5 à G13). Chaque changement de rôle ou de droit est écrit au journal d'audit et annoncé par email à
  la personne, à tous les administrateurs et à tous les propriétaires (G5). Aucun geste à clé d'accès pendant 24 heures après la création du
  compte, un changement de rôle, un droit en plus coché, l'ajout d'une clé d'accès ou l'usage d'un code de secours (G6) ; ce délai vaut pour les gestes du bot, pas pour les
  gestes de l'équipe, protégés par la ré-authentification et les emails de G5 (décision du propriétaire du 19 déc. 2026, comme Intercom). Après un arrêt du bot
  pour « compte à risque », seul un administrateur relance (G11). Une page « Équipe » montre chaque personne, son rôle, ses droits en
  plus avec leur date de fin et sa dernière connexion, pour la revue trimestrielle des accès (G12). S'il ne reste qu'un propriétaire actif, un
  avertissement s'affiche aux propriétaires et aux administrateurs (G13).
  - **AC-RBAC-5-1** : chaque changement de rôle ou de droit écrit, dans la même transaction, une ligne d'audit sans donnée personnelle et un
    email (outbox) à la personne, à chaque administrateur et à chaque propriétaire actifs.
  - **AC-RBAC-5-2** : pendant les 24 heures qui suivent chacun des cinq événements de G6, tout geste du bot marqué « clé » est refusé (AC-BOT-7 ;
    les gestes de l'équipe, D16, n'attendent pas), et accepté à 24 heures écoulées.
  - **AC-RBAC-5-3** : après un arrêt pour « compte à risque », un agent qui a D12 ne peut pas relancer ; un administrateur le peut.
  - **AC-RBAC-5-4** : la page « Équipe » liste chaque compte actif avec son rôle, ses droits en plus et leur date de fin ; avec un seul
    propriétaire actif, l'avertissement de G13 s'affiche aux administrateurs et aux propriétaires.
- Bot : tout `agent` PEUT arrêter le bot en urgence (D9) ; la relance (D12), l'import, l'export et le caviardage (D22) suivent le tableau. La
  table complète des gestes est dans BOT §10.
- Reportés exprès (R7, à revoir après l'essai avec les deux pilotes) : rôles sur mesure, conversations réservées à une équipe ou à l'assigné,
  droits par langue, double rôle, date de fin ailleurs que sur D11 et D12. Chacun peut s'ajouter par une ligne de la liste et un test.

---

## 1. Authentification des agents (F-AUTH)

- **F-AUTH-1** : la connexion se fait par **passkey (WebAuthn)** uniquement. Il n'y a pas de mot de passe.
- **F-AUTH-2** : l'enrôlement se fait par un lien d'invitation à usage unique, valable 48 h, créé par un admin.
- **F-AUTH-3** : chaque agent DOIT enregistrer au moins 1 passkey et DEVRAIT en enregistrer une 2ᵉ : tant qu'elle manque, un rappel s'affiche à chaque connexion. Il reçoit 10 codes de récupération à usage unique (128 bits d'aléa chacun), montrés une seule fois et stockés hachés en SHA-256 (comme les autres jetons, INV-9 ; un hachage lent est inutile pour un secret aléatoire et coûteux en ressources).
- **F-AUTH-4** : la session expire après 12 h d'inactivité et au maximum après 7 jours. Elle est révocable par un admin et par l'agent (« déconnecter mes autres sessions »).
- **F-AUTH-5** : un compte désactivé perd immédiatement toutes ses sessions.
- **F-AUTH-6** : chaque connexion, ajout ou suppression de passkey, utilisation de code de récupération et changement de rôle est journalisé (audit) et notifié par email à l'agent.
- **F-AUTH-7** : une personne qui a perdu ses passkeys et ses codes, ou dont le compte a été volé, retrouve un accès par une **commande lancée sur le serveur** (`app agent-reset`), jamais par un écran. Elle ferme passkeys, codes, sessions et invitations en cours du compte, puis donne un lien à usage unique valable 1 h, qui ne sert qu'à ajouter une passkey ; elle est journalisée et annoncée par email à la personne, aux administrateurs et aux propriétaires. Elle ne réactive pas un compte désactivé.
- **AC-AUTH-1** : test E2E avec un authentificateur virtuel Playwright, de l'invitation à la connexion. **Chromium uniquement** : l'authentificateur virtuel n'existe pas sous Firefox ni WebKit.
- **AC-AUTH-2** : un lien d'invitation utilisé une fois est refusé la deuxième fois.
- **AC-AUTH-3** : une session est refusée après sa date d'expiration (horloge simulée).
- **AC-AUTH-4** : un code de récupération ne fonctionne qu'une fois.
- **AC-AUTH-5** : un agent avec une seule passkey voit le rappel « ajoutez une 2ᵉ passkey » à chaque connexion ; avec deux, il ne le voit plus.
- **AC-AUTH-6** : après une remise à zéro, aucun ancien accès du compte n'ouvre plus ; le lien ouvre une seule fois, pendant 1 h, et pour ce compte seulement ; un refus n'écrit rien.

---

## 2. Réception des emails (F-MAIL-IN) — détails dans EMAIL.md

- **F-MAIL-IN-1** : le système relève une ou plusieurs boîtes en IMAP (IDLE, avec repli en scrutation toutes les 60 s), **dossier de réception et dossier des indésirables** (Junk/Spam, nom découvert par l'attribut IMAP `\Junk` ou configuré). Un email venant des indésirables est ingéré comme les autres et classé `Spam` par le système, visible dans la vue *Spam*. Aucun fournisseur n'est supposé (IMAP standard). D'autres sources (JMAP, webhook) arriveront plus tard, derrière le même port.
- **F-MAIL-IN-2** : chaque email brut est stocké tel quel (stockage objet, clé = SHA-256) **avant** tout traitement.
- **F-MAIL-IN-3** : l'ingestion est **idempotente** : le même email (même `Message-ID` **et** même expéditeur `From`, ou même SHA-256 si `Message-ID` absent) ne crée jamais deux messages. Une même clé avec un brut différent n'est jamais écartée en silence : la seconde copie est inscrite au registre (statut `duplicate`, brut gardé), et si la première n'avait pas DMARC `pass` et la seconde l'a, c'est la seconde qui est ingérée (P1-T5).
- **F-MAIL-IN-4** : le rattachement à une conversation suit l'ordre de priorité de EMAIL.md §3.
- **F-MAIL-IN-5** : les auto-réponses (reconnues par leurs en-têtes RFC 3834), accusés de lecture, bounces et boucles sont détectés et ne rouvrent pas une conversation. Une auto-réponse reconnue par son seul sujet ne reçoit pas d'accusé mais rouvre la conversation. Aucune catégorie ne fait perdre ni cacher un email. Un DSN qui cite exactement une réponse que nous avons envoyée, sur la même boîte et pour son destinataire, entre dans la demande de cette réponse ; un échec définitif met la réponse en échec et rouvre la demande (P2-T4c2, EMAIL §4.4). Les bounces marquent l'adresse comme « en échec », seulement si le DSN cite un Message-ID que nous avons envoyé et dit, par son code `5.1.x`, que l'adresse n'existe pas ; un email prouvé de cette adresse ou un agent la remet en service (P2-T27, EMAIL §4.4).
- **F-MAIL-IN-6** : le texte nouveau est extrait (citations et signatures retirées), et le corps complet reste consultable.
- **F-MAIL-IN-7** : les résultats SPF/DKIM/DMARC sont conservés et affichés. Un message qui se réclame d'un domaine protégé (celui d'une boîte, sous-domaines compris) sans DMARC `pass` du serveur de confiance pour ce domaine exact (échec, absent, inconnu, ou `pass` évalué pour un autre domaine) est marqué « suspect ». Un message sans `From`, avec plusieurs `From` ou plusieurs adresses dans le `From` l'est aussi. Un message d'un domaine extérieur dont le nom affiché imite un domaine protégé (homoglyphes courants compris) l'est aussi. L'agent voit la raison.
- **F-MAIL-IN-8** : les pièces jointes sont analysées (ClamAV) et typées par signature. Elles ne sont téléchargeables que si elles sont saines.
- **F-MAIL-IN-9** : un email reçu sur une conversation `Closed` crée une nouvelle conversation liée à la précédente.
- **AC-MAIL-IN-1** : le corpus `fixtures/mail/` (au moins 100 emails) produit exactement les fils attendus de `expected.json` (100 %).
- **AC-MAIL-IN-2** : le même email ingéré 2 fois, ou 2 fois en parallèle, donne 1 seul message (test de concurrence).
- **AC-MAIL-IN-3** : une auto-réponse (`Auto-Submitted: auto-replied`) ne change pas le statut d'une conversation `Pending`.
- **AC-MAIL-IN-4** : un email de 30 Mio (au-delà de `limits::MAX_RAW_EMAIL_BYTES` = 25 Mio) est rejeté proprement, avec un événement `MessageRejected` et sans plantage.
- **AC-MAIL-IN-6** : un email déposé dans le dossier des indésirables est ingéré et apparaît dans la vue *Spam* (test sur un vrai serveur IMAP).
- **AC-MAIL-IN-5** : un email en Windows-1256 (arabe) est décodé correctement (snapshot).

## 3. Envoi des emails (F-MAIL-OUT)

- **F-MAIL-OUT-1** : une réponse publique passe par l'outbox et est envoyée **au plus une fois** par clé d'idempotence, avec relances exponentielles (`limits::OUTBOX_MAX_ATTEMPTS` = 5 essais au total, puis état `dead` et alerte). Un échec définitif, ou une non-remise, prévient l'auteur par email, une fois par réponse, sinon l'agent assigné, sans rien du message ni du contact. Si la boîte elle-même est inutilisable (mot de passe ou chiffrement refusé, serveur injoignable), la réponse attend en file, un essai par heure, 24 heures au plus (`limits::OUTBOX_HOLD_MAX`).
- **F-MAIL-OUT-2** : les en-têtes de threading (`Message-ID`, `In-Reply-To`, `References`) et l'adresse de réponse signée sont corrects (EMAIL.md §4).
- **F-MAIL-OUT-3** : le format est `multipart/alternative` (texte + HTML simple), avec la signature de l'équipe dans la langue du contact. Le HTML met en forme le texte de l'agent (paragraphes, listes, liens vers les adresses qu'il a écrites en entier ; gras `**texte**` et lien avec libellé `[libellé](adresse)`, que seul un agent peut écrire, P1-T19c), sans image, script ni ressource distante ; le texte cité du contact n'est jamais mis en forme (P1-T19, EMAIL.md §4.1). La signature de l'équipe se règle à l'écran (P2-T32b) : un texte brut par langue (français, arabe, anglais), facultatif, 4 lignes et 300 caractères au plus, affiché sous le nom de l'agent à la place de « Waqf Support » ; jamais interprété ; une réponse déjà en file garde la sienne, et l'aperçu montre celle en vigueur.
- **F-MAIL-OUT-4** : l'agent peut annuler un envoi pendant un délai réglable dans la configuration du serveur (**10 secondes** par défaut, de 0, pas d'annulation, à 30) (« Annuler l'envoi »).
- **F-MAIL-OUT-5** : une note interne ne peut **jamais** produire d'email (garanti par le type, et prouvé).
- **F-MAIL-OUT-6** : chaque réponse envoyée a une copie dans le dossier « Envoyés » de la boîte, une seule même après un renvoi (exceptions : EMAIL §4.4). Selon la boîte (réglage `mailboxes.sent_copy`) : soit le serveur l'enregistre lui-même (`server`), soit l'application la dépose par `IMAP APPEND` après l'envoi (`append`, cas de beaucoup de serveurs SMTP). Le contrôle du « résultat inconnu » (EMAIL §4.4) n'est possible qu'en mode `server`.
- **F-MAIL-OUT-7** : l'agent peut joindre des fichiers à sa réponse (P1-T7d) : images JPEG, PNG, GIF, WebP et PDF, reconnus par leur contenu ; au plus 5 fichiers, 10 Mio chacun et 15 Mio en tout (`limits::REPLY_FILES_MAX`, `REPLY_FILE_MAX_BYTES`, `REPLY_FILES_TOTAL_MAX_BYTES`), pour que l'email tienne sous 25 Mio une fois encodé. Les fichiers joints restent privés à l'agent jusqu'à l'envoi et se retirent un par un ; ils partent avec la réponse, ou sont effacés au bout de 7 jours s'ils ne sont jamais envoyés (`limits::REPLY_FILE_DRAFT_RETENTION`). Une réponse ne part jamais sans l'un de ses fichiers.
- **AC-MAIL-OUT-1** : snapshot des emails sortants (en-têtes et corps) pour FR, AR, EN.
- **AC-MAIL-OUT-2** : en simulation, un SMTP qui échoue 3 fois puis réussit envoie exactement 1 email.
- **AC-MAIL-OUT-3** : propriété/preuve : aucune séquence de commandes ne produit un `OutboundEmail` à partir d'une `InternalNote`.

---

## 4. Boîte de réception des agents (F-INBOX)

- **F-INBOX-1** : vues standard : *Non assignées*, *Mes conversations*, *En attente de réponse client*, *En pause* (demandes reportées, P1-T20b), *En retard* (SLA), *Toutes ouvertes*, *Résolues*, *Spam* ; *Mes conversations* se partage en ouvertes, en attente et en pause (P1-T22c).
- **F-INBOX-2** : filtres combinables : produit, thème, langue, tag, agent, canal, dates. Tri par priorité puis par ancienneté (dernière activité, la plus ancienne d'abord). Ranger une demande (assigner, désassigner, changer la priorité ou la langue, étiqueter, noter) n'est pas une activité : elle garde sa place (dans sa nouvelle priorité, à la même ancienneté) ; un message reçu, une réponse et un changement de statut comptent.
- **F-INBOX-3** : mise à jour en temps réel (SSE) : nouveaux messages, changements d'assignation, verrous. Aucun rechargement manuel nécessaire.
- **F-INBOX-4** : raccourcis clavier : `j/k` (suivant/précédent), `r` (répondre), `n` (note), `a` (assigner), `e` (résoudre), `?` (aide). Après « Résoudre », « Mettre en pause », « Spam », « Passer à » un collègue ou « Remettre dans Libres », la page reste sur la demande (P1-T22f) : un bandeau prend la place du champ, dit ce qui est fait et offre un geste pour revenir dessus (« Rouvrir », « Reprendre », « Me l'assigner » ; si la personne en a le droit), « Continuer ici » et « Demande suivante » de la liste affichée (ou la tête de la liste si la demande n'est pas dans la page chargée), qui a le focus. Résoudre une demande à laquelle personne n'a répondu demande une confirmation : compte comme réponse celle qui est partie, en file ou au résultat inconnu, pas celle en échec définitif, retenue (marche parallèle) ou annulée.
- **F-INBOX-5** : l'interface est utilisable sur mobile (largeur ≥ 360 px) et accessible (WCAG 2.2 AA sur les parcours principaux).
- **F-INBOX-6** : l'interface s'installe sur un téléphone comme application web (PWA : manifeste, icône, plein écran), sans application native. Le service worker ne garde en cache que des fichiers statiques versionnés, jamais une page ni une donnée personnelle ; sans réseau, il affiche une page « pas de connexion ».
- **F-INBOX-7** : l'habillage suit la direction en vigueur (`docs/design/DIRECTION.md`, P1-T22 ; avant elle `docs/design/CIBLE.md`, P1-T21) : une seule source de couleurs, de caractères, de mesures et de durées (`docs/design/jetons.json`), en clair et en sombre ; les polices (Readex Pro pour tout le texte, IBM Plex Mono pour les touches, licence SIL OFL 1.1) sont servies par l'application, jamais par un autre site.
- **F-INBOX-8** : l'écran a quatre zones (P1-T22b et T22c, `docs/design/DIRECTION.md` §2) : la navigation, la liste, la demande, son panneau. La navigation (une icône et un mot par entrée) mène à À moi, Libres, Mentions et Toutes, aux autres pages et aux réglages, et compte ce qui attend quelqu'un. La liste porte trois onglets (à traiter, en attente, en pause), les demandes en retard en tête s'il y en a, et range le reste dans « Trier et filtrer ». Sans demande ouverte, elle est toujours visible ; à côté d'une demande, elle se replie (bouton ou touche `[`) en laissant la navigation, ouverte d'office dès 992 px de large ; le dernier choix est gardé sur l'appareil.
- **F-INBOX-9** : la demande se lit en un seul flux (P1-T22b, `docs/design/DIRECTION.md` §2), de haut en bas : l'en-tête, la conversation (la seule partie qui défile), puis un seul champ. L'en-tête porte l'objet en titre ; dessous, le nom du contact, l'exception « adresse non confirmée » écrite en mots seulement si l'adresse n'est pas vérifiée (P1-T22i : elle l'est quand tous les emails qu'elle a écrits dans cette demande ont un DMARC `pass` du serveur de confiance pour son domaine exact, EMAIL §3 ; sans `authserv_id` réglé, rien n'est prouvé et l'alerte reste), l'état (statut, reprise d'une demande en pause, priorité haute ou urgente, à qui elle est), puis tous les gestes : « Me l'assigner » (demande libre), « Passer à » (un collègue par ligne, jamais la personne qui l'a déjà ; le menu dit s'il n'y a personne d'autre, et « Remettre dans Libres » rend la demande à l'équipe), « Mettre en pause », « Autres actions » (spam) et « Résoudre ». Chaque message porte son auteur, avec ses initiales au premier d'une suite ; contact, équipe et note interne ont chacun leur fond, et la note le dit aussi en mots. Le champ a deux onglets, « Répondre » et « Note interne », qui gardent chacun leur texte ; le destinataire est écrit au-dessus de la réponse, « Réponse type » porte son nom, et un seul bouton est plein, « Envoyer ». L'annulation de 10 s est juste au-dessus du champ. À côté, un panneau repliable : le contact et ses demandes, puis le classement (numéro, priorité, langue, étiquettes) ; ouvert d'office à partir de 1360 px, il garde le dernier choix sur l'appareil ; plus étroit, il passe par-dessus la page, et Échap le ferme.
- **F-INBOX-10** : une réponse type insérée et pas encore retouchée est une proposition (P1-T21d1, CIBLE §7) : le champ de réponse passe en pointillé lapis et ses gestes « Modifier » et « Écarter » sont juste dessous. Écarter remet le texte et les actions en file d'avant la première insertion ; taper dans le champ ou Modifier l'adopte. Rien n'est envoyé sans le geste « Envoyer ». La palette montre chaque touche gauche à droite, même en arabe, et rappelle en pied les touches pour choisir, valider et fermer.
- **F-INBOX-11** : un champ d'ordre au-dessus de la réponse (P1-T21d2, CIBLE §9), caché et montré par la commande « Dire un ordre » de la palette depuis P1-T22b, reçoit un ordre tapé (il deviendra « Parler » avec la voix, ADR 0021). Un interpréteur sans IA (`domain::parole`, tables de mots en français, anglais et arabe) en tire au plus un ordre : aller à une vue ou placer le curseur (fait tout de suite), un geste qui change la demande (Résoudre, Mettre en pause, Reprendre, Rouvrir, Me l'assigner, Spam : « Compris : … » puis Valider ou Annuler), ou une réponse type nommée par les mots de son titre (insérée en proposition ; plusieurs candidates ou aucune : la palette s'ouvre sur ces mots). Envoyer et publier sont refusés : ils restent au clavier ou à la souris. Deux ordres différents, une négation (« ce n'est pas un spam ») ou aucun ordre : « Pas compris », et la phrase reste dans le champ pour être reformulée. La barre ne fait qu'un geste déjà offert à ce rôle par la page (la commande de la palette du même nom) ; le texte d'une demande n'est jamais lu comme un ordre ; la phrase n'est ni gardée ni journalisée.
- **AC-INBOX-1** : un message reçu apparaît chez un autre agent connecté en moins de 2 s (E2E à deux navigateurs).
- **AC-INBOX-2** : axe-core ne signale aucune erreur critique sur les 5 écrans principaux.
- **AC-INBOX-4** (P1-T22c) : la navigation montre, dans l'ordre, À moi, Libres, Mentions et Toutes, chacune avec une icône et un mot, et compte ce qui est à traiter (rien sur Toutes) ; À moi et Toutes ont trois onglets (à traiter, en attente, en pause) dont le nombre est celui de leur liste ; une vue n'a qu'une place dans l'écran (À moi et Toutes : l'entrée de la navigation et son premier onglet), en plus de la palette ; « En retard » est en tête de la liste seulement s'il y en a ; une demande urgente le dit en toutes lettres, une demande où j'ai un brouillon dit « Mon brouillon », jamais pour le brouillon d'un collègue ; dans un navigateur, en français et en arabe, à côté d'une demande, la liste se replie par le bouton ou `[` en laissant la navigation, garde ce choix au rechargement, est ouverte à 1100 px, repliée à 800 px et derrière un bouton à 390 px ; sans demande ouverte, elle est toujours visible, sans défilement horizontal ; les menus s'ouvrent au clavier, tiennent dans la fenêtre et rendent le focus.
- **AC-INBOX-5** (P1-T22b) : sur la page d'une demande, l'en-tête, la conversation et le champ se suivent dans cet ordre, le panneau vient après ; « adresse non confirmée » s'y lit une seule fois si l'adresse n'est pas vérifiée et jamais sinon ; l'état se lit une fois ; les gestes sur la demande sont tous dans l'en-tête, aucun dans le panneau ; « Passer à » ne propose ni la personne qui a la demande, ni soi quand elle est libre ; les deux onglets sont reliés à leur panneau ; un seul bouton plein, « Envoyer » ; l'annulation d'un envoi est au-dessus du champ, jamais dans le message ; dans un navigateur, en français et en arabe, la liste, la demande et le panneau se suivent (miroir en arabe), les trois parties de la demande ont la même largeur, un seul bouton visible a le fond d'action, les flèches passent d'un onglet à l'autre sans perdre de texte, le panneau garde son état au rechargement, `p` l'ouvre sur la priorité, et à 390 px rien ne déborde.
- **AC-INBOX-8** (P1-T22f) : après chacun de ces gestes, la réponse est `HX-Location` vers la même demande et la même vue, avec le geste (`fait`), le collègue à qui elle est passée (`vers`) et la suivante (`suite`) dans l'adresse ; reprendre la demande d'un collègue ne montre pas de bandeau ; le bandeau remplace le champ, qui garde son texte, et la même action quitte l'en-tête tant qu'il est là ; il ne s'affiche que si l'état lu en base est celui annoncé (rouverte entre-temps, mot inconnu, observateur : rien), et une suivante mal formée ou égale à la demande n'est pas offerte ; « Ce n'est pas un spam » n'y est offert qu'à l'admin ; résoudre sans réponse publique (note interne, réponse annulée, retenue ou en échec définitif ne comptent pas) répond 409 avec le bouton « Résoudre sans répondre », sans rien écrire, et `confirm=1` n'est accepté que pour résoudre ; dans un navigateur, en français et en arabe, tout se fait au clavier sans recharger la page, une relecture en direct garde le bandeau tant qu'il est vrai et l'oublie sinon (il ne revient pas pendant que la personne écrit), garde la confirmation et son focus si la demande n'a pas changé et la retire sinon ; « Continuer ici », `r` ou la palette rendent le champ avec son texte ; la palette offre les actions du nouvel état. Limite connue : une réponse encore annulable compte comme une réponse ; l'annuler ensuite laisse la demande résolue, avec « Rouvrir » dans l'en-tête.
- **AC-INBOX-6** : sur la page d'une demande, les gestes « Modifier » et « Écarter » sont des boutons à trait cachés sous le champ, absents pour un observateur ; dans un navigateur, après une insertion, le champ est en pointillé et les gestes visibles ; Écarter rend le texte d'avant et le focus au champ ; taper ou Modifier (au clavier) retire le pointillé ; un seul bouton visible a le fond d'action ; axe vert en français et en arabe. Toute touche de la palette est une `.touche` en `dir="ltr"` et son pied dit choisir, Entrée, Échap.
- **AC-INBOX-7** : `POST /parole` (session et jeton CSRF exigés, un seul champ `texte`, corps borné) rend `show`, `act`, `prepare`, `refused` ou `unknown` ; chaque cible rendue existe dans la page d'une demande ; dans un navigateur, « réponse type <titre> » insère la réponse en pointillé sur sa propre ligne, « envoie » ne change rien, « résoudre » attend Valider (Annuler et Échap ne font rien), Valider fait le geste, une vue s'ouvre tout de suite ; axe vert en français et en arabe.
- **AC-INBOX-12** (P1-T22a) : chaque couple de couleurs texte et fond de la direction atteint 4,5:1, et le trait d'un champ 3:1, en clair et en sombre.
- **AC-INBOX-3** : les jetons de `waqf.css` sont exactement ceux de `docs/design/jetons.json` (clair et sombre) ; chaque fichier de police servi a une empreinte figée, la licence nomme chaque famille, et l'écran, en français comme en arabe, s'affiche en Readex Pro sans aucune requête vers un autre site.
- **F-NAV-1** (P1-T22e) : les pages hors des demandes (recherche, équipe, étiquettes, emails non traités, compte) gardent la navigation, la palette et l'aide du clavier ; seule la colonne de droite change : un titre, une phrase, l'action principale, le contenu. Elles ne relisent rien en arrière-plan. Les pages d'avant la connexion et l'ajout d'une passkey par un code de récupération n'ont pas de navigation.
  - **AC-NAV-1** : chacune porte la navigation, au même endroit que sur les demandes, avec au plus une entrée marquée (la page ouverte est aussi marquée dans « Réglages »), un seul titre et au plus un bouton plein ; rien ne déborde à 390 px ; axe sans violation en français et en arabe, clair et sombre ; Échap dans la recherche ramène à ma file.
  - **AC-NAV-2** : la page des comptes s'appelle « Équipe » partout, inviter est un bouton, et une date se lit en toutes lettres dans la langue de l'agent (« 23 décembre 2026 »).
  - **AC-NAV-3** : `/` mène un agent connecté à ses demandes et un visiteur à une page d'accueil qui offre de se connecter ; « Mon compte et sécurité » (`/passkeys`, depuis le menu du profil) réunit les passkeys, les codes de récupération et la déconnexion des autres sessions, avec les mêmes confirmations qu'avant ; après une confirmation, les autres gestes de la page marchent encore (déconnexion, langue, autres sessions) ; des codes ou un lien d'invitation montrés une seule fois ne se perdent pas d'un clic : quitter la page demande confirmation tant qu'ils ne sont pas copiés.

## 5. Conversation (F-CONV)

- **F-CONV-1** : cycle de vie : `Open`, `Pending`, `Snoozed{until}`, `Resolved`, `Closed`, `Spam`. Les transitions sont définies **uniquement** par la table de ARCHITECTURE §5. Un agent peut rouvrir une conversation `Resolved` (`Reopen`) et réveiller une conversation `Snoozed` avant l'échéance (`Unsnooze`). `Closed` est définitif. Le statut passe à `Pending` à l'**envoi effectif** d'une réponse, pas à sa mise en file.
- **F-CONV-2** : la page d'une conversation montre la chronologie (messages, notes, événements système), la fiche contact, les conversations précédentes du contact, le parcours du bot et les attributs (produit, plateforme, version, langue).
- **F-CONV-3** : priorité `Low`, `Normal`, `High`, `Urgent`, calculée par règles (ex. « écran de mosquée hors service le vendredi » → High) et modifiable par un agent. Une règle qui dépend du jour (ex. « vendredi ») utilise le **fuseau horaire de la mosquée** s'il est connu ; sinon la règle ne s'applique pas.
- **F-CONV-4** : une conversation `Pending` sans réponse du client pendant 168 heures (comptées depuis la dernière réponse envoyée) passe en `Resolved` (configurable). Une conversation `Resolved` sans activité pendant 720 heures passe en `Closed` ; « activité » = un message du client, qui la rouvre (une note, une étiquette ou une assignation ne repoussent pas la clôture) : les 720 h se comptent depuis la résolution. Un message du client entré dans la demande sans la rouvrir (rangé en indésirable) depuis le début du statut empêche l'une et l'autre. Un avis de non-remise de notre réponse la remet devant l'équipe : la demande n'est donc plus résolue seule (P2-T4c2, EMAIL §4.4). L'auto-clôture, irréversible, ne tourne que si l'exploitant l'allume (`auto_close = true`, OPERATIONS). Tous les délais (SLA compris) sont des durées écoulées en UTC, sans calendrier ni changement d'heure. Les deux délais se règlent (`auto_resolve_hours`, de 24 à 8 760 h ; `auto_close_hours`, de 168 à 8 760 h ; OPERATIONS).
- **F-CONV-5** : *(reportée après la bascule, hors PLAN actuel)* fusion de deux conversations du même contact. L'historique est conservé et l'opération est réversible pendant 24 h.
- **AC-CONV-1** : la table des transitions est vérifiée exhaustivement (Kani + proptest).
- **AC-CONV-2** : l'auto-résolution à 168 h est testée avec une horloge simulée (juste avant, juste après).

## 6. Collaboration (F-COLLAB)

- **F-COLLAB-1 — Assignation** : à un agent ou à une équipe. Il y a au plus un assigné à la fois. L'assignation à une équipe et le round-robin attendent un besoin réel, après la bascule (PLAN, P2-T25 et P1-T13).
  Un agent peut retirer l'assigné (« Remettre dans Libres », dans « Passer à »). Une demande ouverte, en attente ou reportée dont l'assigné est désactivé ou passé observateur revient dans *Non assignées* dans la minute ; une demande résolue y revient si elle se rouvre.
- **F-COLLAB-2 — Notes internes** : en Markdown limité, avec mentions `@agent` (qui notifient l'agent). Elles sont visuellement distinctes (fond jaune) et jamais envoyées.
- **F-COLLAB-3 — Tags** : un catalogue géré par les admins, avec couleurs et descriptions. Un agent ne peut pas créer de tag à la volée (pour éviter les doublons), mais peut en proposer. Une conversation porte au plus `limits::MAX_TAGS_PER_CONVERSATION` = 20 tags.
- **F-COLLAB-4 — Présence et collision** :
  - un indicateur « X consulte » et « X est en train d'écrire » (soft-lock `composing`, TTL de 30 s renouvelé par battement) ;
  - à l'envoi, un **verrou optimiste** : si la conversation a changé depuis l'ouverture du brouillon (nouveau message, autre réponse), l'envoi est refusé avec « La demande a changé pendant que vous écriviez (…). Relisez-la avant d'envoyer. » et le brouillon est conservé (bouton « Recharger en gardant ma réponse », P1-T11d) ;
  - si un autre agent a le soft-lock `composing`, l'envoi demande une confirmation explicite.
- **F-COLLAB-5 — Brouillons** : sauvegarde automatique toutes les 5 s, par agent et par conversation.
- **AC-COLLAB-3** : une note interne s'ajoute au fil de la demande, marquée « Note interne » avec son auteur et la mise en forme d'une réponse (gras, listes, liens écrits en entier) ; elle n'envoie jamais rien au contact (ses seules lignes d'outbox sont les annonces `notify_agent` aux collègues nommés, sans texte, P1-T10c), la base refuse qu'elle soit mise en file d'envoi, elle n'apparaît ni dans l'aperçu de la file ni dans la recherche ; un lecteur (`viewer`) ne peut pas en écrire (403) ; au clavier, `N` place le curseur dans son champ.
- **AC-COLLAB-4** : dans une note, `@` suivi du nom d'un collègue le mentionne : le champ propose les agents actifs qui peuvent être assignés (flèches, Entrée ou Tab, Échap), la mention est gardée avec la note (au plus `limits::NOTE_MENTIONS_MAX` = 10 personnes, l'auteur jamais), et la note affiche « Pour : » suivi des noms ; un nom inconnu, un agent désactivé, un nom porté par deux collègues ou un `@` collé à un mot ne mentionne personne.
- **AC-COLLAB-1** : E2E : deux agents répondent simultanément, il y a exactement 1 envoi et l'autre agent voit l'avertissement avec son brouillon intact.
- **AC-COLLAB-2** : simulation de 10 000 graines (1 000 tant que le dépôt est privé, TESTING §6) mêlant agents concurrents et emails entrants, sans jamais deux réponses publiques envoyées pour la même `version`.

## 7. Macros (F-MACRO)

- **F-MACRO-1** : une macro a un titre, des corps par langue (FR, AR, EN…) et des actions optionnelles (ajouter des tags, changer le statut, assigner).
- **F-MACRO-2** : variables autorisées (liste fermée) : `{{contact.prenom}}`, `{{agent.prenom}}`, `{{conversation.numero}}`, `{{article:<slug>}}`. Une variable inconnue est une erreur à la **sauvegarde**, pas à l'envoi.
- **F-MACRO-3** : l'insertion choisit automatiquement la langue du contact, avec repli vers l'anglais (puis la langue d'origine de la réponse, F-MACRO-5) et un avertissement. Dans la palette (P1-T21f1, CIBLE écran 08), chaque réponse est une ligne qui montre ses langues dans l'ordre de l'outil : la langue choisie d'office est pleine, une traduction à revoir (qui ne traduit pas la dernière révision de l'original) est en pointillé ; ← → prennent une autre langue de la réponse (dans le sens de lecture de la page), et l'insertion dit qu'une traduction est à revoir. Une langue choisie par l'agent n'est pas un repli.
- **F-MACRO-4** : les macros et les réponses du bot viennent d'une **bibliothèque de réponses partagée** (P1-T12) : une réponse a un identifiant stable, une portée (publique ou réservée aux agents), des révisions immuables par langue. Une réponse citée par la version en ligne du bot ne change, pour les macros comme pour le public, qu'à la mise en ligne du bot (BOT §5, ADR 0016). La réponse réservée aux agents (hors procédure officielle) n'est réécrite, retirée, restaurée, vérifiée, transférée ou changée de portée que par son responsable, un administrateur ou le propriétaire : « macros partagées » (D5) et « modifier le bot » (D10) ne suffisent pas pour celle d'un collègue (décision du 23 déc. 2026). Le contenu réel s'importe hors du dépôt (P5-T9).
- **F-MACRO-5** (ADR 0022) : chaque réponse a sa **langue d'origine** ; les autres langues traduisent son original. Une traduction note la langue et la révision de l'original qu'elle traduit, toujours la dernière au moment où elle est écrite ; l'original n'en note aucune. Une traduction est « à revoir » dès qu'elle ne traduit plus le texte en vigueur de l'original (texte commun, texte d'email et liens) : un retour de l'original à un texte déjà traduit la remet à jour. Les réponses écrites avant P1-T21f2 sont d'origine française. Une nouvelle réponse prend la langue d'origine de l'équipe (réglage, français au départ, que change qui gère les réponses partagées), et la personne qui la crée peut en choisir une autre dans la liste de l'outil ; changer le réglage ne touche aucune réponse existante.
- **F-MACRO-6** (ADR 0022) : un texte se découpe en **passages**, les paragraphes séparés par une ligne vide, au plus 20 par texte (refus au-delà, à la saisie seulement : un texte déjà enregistré, une version du bot ou un fichier d'échange se relisent). L'état de chaque passage d'une traduction est déduit, jamais écrit : à jour (le passage de l'original qu'il traduit existe encore tel quel), à revoir (l'original a changé à cet endroit : l'ancien et le nouveau texte ; ou le passage a été déplacé), à traduire (passage nouveau), à retirer (passage retiré de l'original). Une langue est validée quand tous ses passages sont à jour. Une traduction enregistrée d'un bloc traduit chaque passage de même place du texte de l'original qu'elle cite.
- **AC-MACRO-1** : propriété : le rendu d'une macro valide ne contient jamais `{{`.
- **AC-MACRO-2** : la liste d'insertion d'une demande donne pour chaque réponse ses langues, celles à revoir, la langue choisie d'office et le repli ; `?lang=` insère une langue de la réponse sans repli et signale une traduction à revoir ; une langue absente, mal écrite ou donnée deux fois est refusée ; dans un navigateur, ← → changent la langue choisie (sens inversé en arabe) et Entrée insère son texte ; axe vert en français et en arabe, clair et sombre.
- **AC-MACRO-3** : une réponse d'origine arabe insère l'arabe, en repli, pour un contact allemand quand elle n'a pas d'anglais ; sa traduction française cite l'arabe, est refusée si elle cite une autre révision que la dernière de l'original, et passe « à revoir » dans la liste, à l'insertion et sur sa page quand l'arabe change ; l'original n'envoie ni ne note aucune source ; une traduction écrite avant la migration se lit comme traduction du français ; la base refuse une source sans langue, sans numéro, ou dans la langue même de la révision.
- **AC-MACRO-5** : propriété : une langue est validée si et seulement si chaque passage traduit exactement le passage de l'original à la même place, et chaque passage de l'original et de la traduction paraît une fois, dans l'ordre ; les scénarios de l'ADR 0022 (un paragraphe corrigé, ajouté, retiré, retour à l'ancien texte) donnent l'état attendu, et la liste comme la réponse lue disent « à revoir » selon le texte en vigueur ; un texte de 21 paragraphes est refusé à la création, un texte déjà enregistré se relit.
- **AC-MACRO-6** (P1-T21f4a, écran 10) : la page d'une réponse montre chaque passage d'une traduction face au passage de l'original, avec son état et, à revoir, le texte que l'original avait ; qui peut modifier la réponse valide un passage à revoir, en corrige ou en traduit un (un seul paragraphe) ou retire un passage à retirer : une nouvelle révision où seul ce passage change de source, les autres gardant la leur, dans l'ordre de l'original ; un geste sur une révision lue périmée ou sur un original changé depuis est refusé (409), un geste mal formé aussi (400) ; propriété : un geste rend sa ligne à jour sans rien défaire ni perdre ; une traduction est « à revoir » dans la liste et la réponse lue tant que ses sources ne sont pas, une à une, les passages de l'original en vigueur.
- **AC-MACRO-7** (P1-T21f4b) : seule une traduction validée passage par passage (texte d'email compris) devient l'original, par qui peut modifier la réponse (« Faire de cette langue l'original », offert à elle seule) ; elle prend une révision de même texte sans source, l'ancien original et chaque traduction validée une révision de même texte qui la traduit (ils restent à jour), les autres passent à revoir ; refus d'une traduction à revoir, d'une lecture périmée (409), sans le droit (403) ; une entrée au journal avec le nombre de langues gardées à jour ; app_rw ne change dans `responses` que la langue d'origine en plus ; « Ajouter une langue » ouvre la section vide d'une langue de la liste de l'outil, un code hors liste est ignoré.
- **AC-MACRO-8** (P1-T21f5, ADR 0022 point 7) : une traduction peut avoir son titre (facultatif, mêmes règles que le titre de la réponse, refus d'un titre mal formé avec la saisie gardée) ; l'original n'en a pas d'autre que celui de la réponse ; changer l'original demande le titre de la réponse dans la nouvelle langue (pré-rempli par celui de la traduction, refus s'il manque), qui devient celui de la réponse, et l'ancien original garde l'ancien comme titre de sa langue ; la liste d'insertion donne le titre de la langue de l'interface s'il existe, sinon celui de l'original avec sa langue, et tous les titres : la palette et la barre de parole trouvent une réponse par n'importe lequel.
- **AC-MACRO-9** (P1-T22d) : la liste des réponses types reste à côté de la réponse ouverte, dans la navigation commune, où « Réponses types » est l'entrée en cours ; deux onglets, toutes et à revoir (sans les archivées), dont le nombre est celui de leur liste, une vue inconnue étant introuvable (404) ; chaque ligne dit l'état des langues en toutes lettres et donne le titre dans la langue de l'agent s'il existe ; la page montre une langue à la fois, d'abord une langue à revoir, chaque onglet disant son état ; après un enregistrement on reste sur la même langue, après un refus aussi, avec la saisie ; un texte commencé revient après un changement de langue ou l'enregistrement d'un autre passage, jusqu'à la déconnexion ; la création a sa page (`/responses/new`), seul endroit du réglage de la langue d'origine de l'équipe ; dans un navigateur, en français et en arabe, la liste se replie par `[`, les menus s'ouvrent au clavier, tiennent dans la fenêtre et rendent le focus, un seul bouton est plein, et à 390 px on voit la liste ou la réponse avec un lien de retour, sans défilement horizontal.
- **AC-MACRO-4** : le réglage de l'équipe vaut `fr` au départ ; seul qui gère les réponses partagées le change (403 sinon, 403 sans jeton CSRF), à une langue de la liste de l'outil, code exact (400 sinon), avec une entrée au journal, rien si la valeur ne change pas ; le formulaire de création part de ce réglage, garde la langue choisie après un refus, refuse une langue hors liste, et une réponse créée a son original dans la langue choisie ; les réponses existantes gardent la leur.

## 8. Contacts (F-CONTACT)

- **F-CONTACT-1** : fiche : nom (facultatif), emails (un ou plusieurs, avec statut vérifié ou en échec), langue, mosquée liée (identifiant externe, facultatif), notes.
- **F-CONTACT-2** : historique de toutes ses conversations.
- **F-CONTACT-3** : fusion de deux contacts (avec audit).
- **F-CONTACT-4** : **effacement RGPD** : un admin efface le contact. Les données personnelles et les pièces jointes sont purgées, les conversations sont anonymisées, les statistiques sont conservées. L'opération est journalisée sans données personnelles.
- **F-CONTACT-5** : **export RGPD** (droit d'accès) au format JSON + emails `.eml`, en un clic, par un admin.
- **AC-CONTACT-1** : après effacement, une recherche de l'email ou du nom ne renvoie rien (y compris dans `kb`, `ai_runs` et les fichiers).

## 9. Demandes de compte et de propriété de mosquée (F-SENSITIVE)

Contexte : « changer d'administrateur », « récupérer l'accès », « mot de passe/2FA », « changer nom/adresse » sont des cibles
d'**ingénierie sociale** : un fraudeur peut chercher à prendre le contrôle de l'affichage d'une mosquée. L'association a une
procédure et une documentation publiques pour ces demandes ; toute l'équipe les traite (décision du propriétaire du 9 déc. 2026).

- **F-SENSITIVE-1** : ces demandes sont traitées **comme les autres** par toute l'équipe : mêmes vues, mêmes droits, mêmes
  actions. Une **étiquette** ordinaire (par ex. `sensible`, créée par un admin dans le catalogue des étiquettes, F-INBOX-2) suffit
  à les repérer et à les filtrer, comme dans l'outil actuel. Pas de visibilité réservée, pas de vue dédiée, pas de 2ᵉ validation.
- **F-SENSITIVE-2** : les **justificatifs** (par ex. quand l'email du demandeur diffère de celui du compte) sont déposés par le
  demandeur en pièces jointes, purgées comme les autres après 90 jours (DATA_MODEL, `attachments`). L'alerte « expéditeur non vérifié » (EMAIL §2-3)
  s'affiche comme pour toute demande.
- **F-SENSITIVE-3** : l'IA (bot et brouillons) ne traite **jamais** ces demandes au-delà de l'**orientation vers la procédure
  officielle** (lien vers la documentation publique). Le bot à parcours (graphe, BOT §16) n'applique plus cette règle : le
  propriétaire a choisi le 17 déc. 2026 qu'une demande sensible y soit traitée comme les autres, avec une étiquette
  (DECISIONS). La règle reste pour les brouillons de l'IA (P6-T5) et pour le plan indenté tant qu'il sert.
- **AC-SENSITIVE-1** : un `viewer`, un agent et un admin voient les mêmes demandes et les mêmes compteurs, filtre par étiquette
  compris ; un agent classe en spam et réassigne toute demande ; aucune vue *Sensibles* (404). « Pas un spam » (sortir une
  demande du spam) reste réservé à l'admin et audité, pour toutes les demandes.

---

## 10. Widget web (F-WIDGET)

Le widget s'intègre aux sites de l'association par une seule balise `<script>` : elle pose le bouton et ouvre, au clic,
une page de l'outil dans un cadre (iframe ; ADR 0024). Rien n'est demandé à l'outil avant le clic, sauf ce script.

- **F-WIDGET-1** : un bouton flottant ouvre un panneau avec, dans l'ordre :
  1. bulletins actifs ;
  2. recherche instantanée dans le centre d'aide ;
  3. « Poser une question » (bot, voir F-BOT) ;
  4. « Écrire à l'équipe » et « Suivre ma demande » (le lien est dans l'email reçu).
  Une entrée éteinte ne se montre pas (P3-T5).
- **F-WIDGET-2** : la langue est détectée (attribut `lang`, navigateur) et modifiable. Le mode RTL est complet en arabe (propriétés CSS logiques).
- **F-WIDGET-3** : le formulaire de contact demande : email (obligatoire), message (obligatoire, 5 000 caractères maximum), produit (prérempli par le bot), pièces jointes (au plus 3, `limits::WIDGET_MAX_ATTACHMENTS_BYTES` = 10 Mio au total, images JPEG, PNG, GIF ou WebP et PDF, reconnus à leur contenu), et une **mention d'information** (pas de case à cocher) : finalité du traitement, base légale (intérêt légitime : traiter la demande), lien vers la politique de confidentialité.
- **F-WIDGET-4** : la création **ne renvoie aucun jeton au navigateur**. Le **lien magique** de suivi (jeton aléatoire de 128 bits, haché en base) est envoyé **uniquement par email**, dans l'accusé de réception. Cet email ne contient **aucun contenu fourni par l'utilisateur** (pour ne pas servir de relais de spam). Ainsi, seul le titulaire de l'adresse peut lire les réponses.
- **F-WIDGET-4b** : tant que le lien n'a pas été confirmé, l'adresse est **non vérifiée** : la demande est rattachée à un contact provisoire, **jamais** à la fiche existante du même email (pas d'historique visible, pas de pollution de la fiche). L'agent voit le bandeau « email non vérifié » et ne mène aucune procédure de compte ou de propriété de mosquée (F-SENSITIVE). L'agent peut répondre : la réponse part à l'adresse tapée, comme à une adresse ordinaire (décision du propriétaire, 23 déc. 2026). Tant qu'elle n'est pas prouvée, la page rappelle de demander une confirmation avant de changer un email ou des horaires. Ouvrir le lien ne change rien (les antivirus l'ouvrent tout seuls) ; « ce n'est pas moi » range la demande en indésirable, révoque le lien et dit pourquoi à l'agent ; le bouton « c'est bien ma demande » rattache le contact provisoire à la fiche existante (ou en fait la fiche), et la réponse part toujours à l'adresse confirmée.
- **F-WIDGET-5** : la page de suivi montre les échanges publics et permet de répondre, ce qui ajoute un message à la même conversation (adresse confirmée d'abord ; 10 messages par heure ; une demande fermée n'en reçoit plus). Ni compte, ni cookie, ni script.
- **F-WIDGET-6** : anti-abus sans CAPTCHA tiers : preuve de travail invisible auto-hébergée (type ALTCHA, écrite sans dépendance), champ piège, limites par IP, par réseau et globales (constantes `limits::WIDGET_RATE_*`, valeurs fixées en P3-T1) , et refus des domaines jetables (liste configurable). Par adresse email, seul l'accusé est limité (un par 24 h), jamais la demande : un tiers remplirait la limite d'une autre personne pour la faire taire.
- **F-WIDGET-7** : scripts de moins de 30 Kio en tout, sans compression, aucune dépendance, aucun cookie, aucun traceur. **Aucun jeton ni donnée de la demande stocké côté site hôte** (ni cookie, ni `localStorage`, ni `sessionStorage`). Le site hôte ne peut pas lire ce qui est tapé : la page vit dans un cadre d'une autre origine, que seuls les sites de `widget_origins` peuvent montrer.
- **F-WIDGET-8** : mention **« Assistant IA »** visible dès que le bot génère une réponse (AI Act art. 50), et bouton « Parler à l'équipe » toujours accessible.
- **AC-WIDGET-1** : 100 soumissions par minute depuis une même IP : au-delà de la limite, toutes sont refusées (HTTP 429), sans création de conversation.
- **AC-WIDGET-2** : la taille des scripts est vérifiée en CI (échec au-delà de 30 Kio sans compression).
- **AC-WIDGET-3** : Playwright en FR, AR et EN, avec capture en RTL ; axe-core sans erreur critique.
- **AC-WIDGET-4** : l'accusé de réception ne contient aucune chaîne fournie par l'utilisateur (propriété).
- **AC-WIDGET-5** : la réponse HTTP de création ne contient aucun jeton de suivi, et le widget n'écrit rien dans le stockage du site hôte (test E2E).
- **AC-WIDGET-6** : une demande du widget avec l'email d'un contact existant n'est pas rattachée à sa fiche tant que le lien n'a pas été confirmé.

## 11. Bot de qualification (F-BOT) — détails dans BOT.md

Le bot est un parcours à boutons écrit par l'équipe, sans IA jusqu'à P7. L'architecture est fixée par l'ADR 0016.

- **F-BOT-1** : le bot est **une donnée**, pas du code : un plan indenté (accueil, thèmes, sujets) dont chaque sujet mène à une réponse de la bibliothèque (F-MACRO-4) ou à l'équipe. Il est importé et exporté en **JSON** canonique numéroté par format, avec les réponses citées (BOT §8). Le seul bot du dépôt est l'exemple neutre `docs/bot-exemple.json` ; le contenu réel ne va jamais dans le dépôt ni sur le site d'essai. **Depuis le 17 déc. 2026 (ADR 0019)**, le plan indenté devient un **graphe borné sans boucle** de parcours et de blocs (BOT §16) ; le format d'échange passe au format 2, le format 1 restant lisible.
- **F-BOT-2** : écrans vus par le visiteur (BOT §3) : accueil (thèmes), thème (sujets), réponse, équipe (formulaire, avec au besoin un identifiant numérique de 10 chiffres au plus). Les boutons fixes « Je ne sais pas », « Écrire à l'équipe », « Retour », « Retour au début » et « C'est réglé » sont ajoutés par le moteur.
- **F-BOT-3** : vérification à trois niveaux (BOT §4) : **bien formé** à l'enregistrement (9 sujets par thème, 60/300/1 200 caractères, 3 liens, 100 lignes, caractères, liens limités aux sites de la configuration, aucune coordonnée hors liste officielle), **prêt** à la mise en ligne (au moins 2 sujets par thème, texte présent dans chaque langue servie, réponse existante, publique, non archivée et sans variable d'email, sujet délicat vers l'équipe ou une procédure officielle), **conseil** sans blocage (au-delà de 7 sujets, de 40 ou 600 caractères, traduction en retard).
- **F-BOT-4** : le chemin (dernier sujet et version suivie) est enregistré dans la conversation créée et montré à l'agent comme « déclaré par le visiteur ». Le produit et le thème deviennent des attributs.
- **F-BOT-5** : à partir de la phase P7, après le choix du sujet, l'utilisateur PEUT écrire en langage naturel. L'IA répond (F-AI-ANSWER) ou passe la main.
- **F-BOT-6** : **versions figées**. Rien n'atteint le public sans « Mettre en ligne », signé par la clé d'accès de la personne et lié à l'empreinte du contenu. Chaque mise en ligne crée une version qui copie le plan et tous ses textes, en ajout seul ; une seule version est désignée. « Enregistrer » ne change rien pour le public ni pour les macros d'une réponse citée en ligne. Retour à une version en un geste (copie exacte sous un nouveau numéro). Une deuxième personne donne son accord pour les changements à risque (BOT §12, V1).
- **F-BOT-7** : **urgence**. Tout agent arrête le bot (le public ne voit plus que le formulaire) ; seul un administrateur le relance, après avoir vu ce qui a changé. Un rédacteur retire un sujet tout de suite (il mène alors à l'équipe). Le bot démarre arrêté sans version, et après toute restauration de la base.
- **F-BOT-8** : **éditeur pour l'équipe**, en trois paliers essayés chacun avec cinq personnes (voir, corriger, réorganiser ; BOT §2 et §13) : plan, panneau, aperçu par le même moteur que le bouton public, vue « À faire », historique, signalement d'une réponse depuis une demande, faisable au clavier seul et jusqu'à 320 px. Depuis le 17 déc. 2026, l'éditeur a deux vues d'un même modèle : **canevas** (glisser-déposer, zoom, mini-carte, liens) et **vue Plan**, chaque geste à la souris ayant un équivalent au clavier et dans un menu (BOT §16).
- **F-BOT-9** : **langues**. Le français est la langue source ; chaque traduction retient la révision du français qu'elle traduit et passe à « à mettre à jour » quand il change. Les langues servies font partie de la version. Aucune traduction automatique n'est mise en ligne.
- **F-BOT-10** : **chiffres anonymes** par jour et par sujet (BOT §11), sans cookie ni identifiant, conservés 25 mois, petits nombres masqués.
- **F-BOT-11** : **plusieurs parcours** (BOT §16) : chacun a un déclencheur en liste fermée (canal, préfixe de chemin pris dans la liste des sites autorisés, langue) et un rang de priorité ; un parcours par défaut est toujours en dernier ; le serveur choisit le parcours par une fonction pure unique ; un agent peut arrêter un seul parcours. Une mise en ligne fige tous les parcours ensemble (W2).
- **F-BOT-12** : **canevas** (BOT §16) : blocs d'un catalogue fermé reliés par des liens, déplacer, zoomer (25 à 200 %), ajuster, mini-carte, grille, ranger automatiquement, sélection multiple, copier-coller, notes internes, couches Traductions, Changements et Chiffres ; la disposition est stockée à part, hors empreinte ; en arabe le canevas se lit de droite à gauche ; sous 60 rem, vue Plan par défaut.
- **F-BOT-13** : **sous-parcours** réutilisables : sans déclencheur, sorties nommées, appelés par un bloc « Aller à », un seul niveau d'appel.
- **AC-BOT-1** : preuve et propriété : pour tout plan prêt, « Écrire à l'équipe » est à un clic de tout écran et toute marche en avant aboutit à une réponse ou au formulaire en 3 clics au plus (K10, 8 lignes). Depuis le 17 déc. 2026 : sur le graphe, aucun cycle, toute marche en avant finit en 12 blocs au plus et tout bloc à écran est atteignable (K10 réécrite).
- **AC-BOT-2** : un plan mal formé est refusé à l'enregistrement, même par une requête forgée ou un import, et un plan bien formé mais pas prêt rend toutes ses erreurs, dans l'ordre du plan, sous forme de codes sans texte du bot.
- **AC-BOT-3** : modifier ou archiver une réponse ne change ni ce que voit le public ni la macro d'une réponse citée en ligne, jusqu'à la mise en ligne.
- **AC-BOT-4** : la mise en ligne est refusée si le contenu a changé depuis la relecture (texte de la bibliothèque compris), sans clé d'accès, ou avec un jeton émis pour un autre geste ou une autre empreinte.
- **AC-BOT-5** : une version ne peut être ni modifiée ni supprimée par le rôle SQL de l'application, hors caviardage ; une version dont l'empreinte ne correspond pas à l'audit arrête le bot avec une alerte.
- **AC-BOT-6** : l'adresse publique ne sert que la version désignée et non arrêtée, ignore la session, et toute autre réponse fait afficher le formulaire de contact.
- **AC-BOT-7** : un compte ne peut faire aucun geste à clé d'accès du bot ni donner son accord pendant 24 heures après l'ajout d'une clé d'accès, l'usage d'un code de récupération, sa création, un changement de rôle ou un droit en plus coché (étendu le 17 déc. 2026, G6, AC-RBAC-5-2).
- **AC-BOT-8** : la table des compteurs n'a que les colonnes autorisées, ignore les événements hors liste et purge après 25 mois.
- **AC-BOT-9** : un lien qui ferme une boucle, vise un autre parcours ou dépasse la profondeur de 12 est refusé par `domain`, y compris par requête forgée et par import.
- **AC-BOT-10** : un changement de disposition ne modifie ni l'empreinte du contenu, ni la table d'écrans, ni le journal d'audit.
- **AC-BOT-11** : pour un canal, une page et une langue, le serveur choisit le premier parcours non arrêté dont le déclencheur correspond, sinon le parcours par défaut, sinon le formulaire ; l'outil « Qui voit quoi ? » donne la même réponse.
- **AC-BOT-12** : la vue Plan contient chaque bloc et chaque lien exactement une fois (hors renvois) pour tout parcours bien formé.
- **AC-BOT-13** : chaque geste de la table d'équivalence (BOT §16) est réalisable au clavier seul et à un seul pointeur.
- **AC-BOT-14** : un plan prêt de format 1 se convertit en un graphe prêt aux mêmes marches, mêmes textes et mêmes boutons, sauf « Retour », remplacé par « Retour au début ». Refusé plutôt que perdu : un plan à un seul thème, dont le libellé n'aurait pas de place (P5-T1e4c).
- **AC-BOT-15** : un texte de bloc contenant du balisage s'affiche comme texte sur le canevas, dans le panneau et dans l'essai.
- **AC-BOT-16** : un agent qui a reçu D11 ou D12 en droit en plus (ce qui remplace la délégation, 17 déc. 2026) ne peut ni le donner, ni mettre en ligne ou relancer pendant le blocage de 24 heures, ni passer outre l'accord d'une deuxième personne.
- **AC-BOT-17** : un parcours arrêté donne au public la même réponse que l'absence de parcours.
- **AC-BOT-18** : le contrôle d'accessibilité automatique ne trouve aucune erreur sur la liste des parcours, le canevas, la vue Plan et le panneau, en clair et sombre, en français, arabe et anglais.

## 12. Centre d'aide (F-HC) et éditeur (F-KB)

- **F-HC-1** : pages publiques rendues côté serveur, URL `/{lang}/{collection}/{slug}`, `hreflang`, sitemap, `<html lang dir>`, données structurées `Article`/`FAQPage`, polices adaptées à l'arabe.
- **F-HC-2** : recherche plein texte multilingue (normalisation de l'arabe, voir ARCHITECTURE §8).
- **F-HC-3** : « Cet article vous a-t-il aidé ? » (oui/non + commentaire facultatif, limité en débit).
- **F-HC-4** : redirections 301 depuis les anciennes URL Intercom.
- **F-KB-1** : éditeur Markdown avec aperçu, images téléversées (redimensionnées, sans métadonnées EXIF), liens vidéo YouTube avec horodatage.
- **F-KB-2** : versions : brouillon → relecture → publié → archivé. Chaque publication crée une version immuable, avec diff entre versions.
- **F-KB-3** : métadonnées : produit(s), plateformes, plage de versions de l'application, langue, autorité (`official`, `team`), `valid_from` et `valid_until`, `last_reviewed_at`. Un rappel de relecture est envoyé tous les 6 mois.
- **F-KB-4** : traductions liées entre elles. Les traductions à mettre à jour sont signalées quand l'original change.
- **AC-HC-1** : l'import reprend tous les articles d'un jeu d'essai **inventé**, dans toutes leurs langues, sans perte d'image ni de lien ; le rapport nomme ce qui est écarté et une seconde passe ne crée aucun doublon.
- **AC-HC-2** : Lighthouse SEO ≥ 95 et accessibilité ≥ 95 sur un article FR et un article AR.

## 13. Bulletins d'incident (F-BULLETIN)

- **F-BULLETIN-1** : champs : titre et message par langue, produits et versions concernés, symptômes (mots-clés), contournement, sévérité, statut (`investigating`, `identified`, `monitoring`, `resolved`), début, fin prévue.
- **F-BULLETIN-2** : un bulletin publié apparaît en tête du widget et du centre d'aide et dans la vue agent en **moins de 60 s**. Il est prioritaire dans le contexte de l'IA.
- **F-BULLETIN-3** : un agent peut lier des conversations à un bulletin. À sa résolution, une personne qui a le droit **D24** (administrateur, ou agent à qui il est coché, SPEC §0) PEUT envoyer une réponse groupée (macro) aux conversations liées, avec prévisualisation et confirmation.
- **AC-BULLETIN-1** : un bulletin expiré n'est plus servi (horloge simulée).

## 14. IA (F-AI) — détails dans AI.md

- **F-AI-ASSIST** (agents) : brouillon de réponse dans la langue du contact, résumé de conversation, traduction à la demande, suggestion de tags et d'articles. **Jamais envoyé automatiquement.**
- **F-AI-ANSWER** (bot) : réponse sourcée ou abstention, au format de sortie contractuel (AI.md §4), avec vérifications déterministes. Désactivable globalement en 1 clic (coupe-circuit).
- **F-AI-SAFETY** : pas d'horaire de prière, pas d'avis religieux, pas de demande de compte ou de propriété de mosquée au-delà du lien vers la procédure (F-SENSITIVE-3), pas de données personnelles envoyées sans masquage, budget journalier plafonné.
- **F-AI-EVAL** : jeu doré, métriques, CI bloquante, mode ombre avant activation (AI.md §7).
- **F-AI-SANDBOX** : un administrateur peut essayer l'IA sur une question fictive et voir les sources trouvées, le brouillon, les vérifications et la décision de passer la main, sans rien écrire ni envoyer.
  - **AC-AI-1** : un essai dans le bac à sable ne crée aucune conversation, aucun message, aucune ligne d'outbox ni aucun compteur du bot ; il écrit une ligne d'audit sans le texte de la question.
- **F-AI-GAPS** : chaque passage de main du bot ou de l'IA porte une raison prise dans une liste fermée ; un rapport regroupe les demandes non couvertes et propose des améliorations qu'un humain valide.
  - **AC-AI-2** : une demande d'humain, un sujet réservé, l'IA coupée ou le budget atteint ne sont jamais comptés comme manque dans le rapport.

## 15. SLA, notifications, rapports (F-SLA, F-NOTIF, F-REPORT)

- **F-SLA-1** : objectifs de première réponse et de résolution par priorité, en durées écoulées configurables (par défaut 24 h et 72 h, en continu, UTC). Vues « En retard » et « Bientôt en retard » (4 h avant l'échéance). Seule une demande ouverte est en retard ; les deux comptent depuis le premier message du contact ; la première réponse court jusqu'à la première réponse publique partie ; la résolution jusqu'à la résolution, et une demande résolue puis rouverte retrouve ses échéances (première réponse si aucune n'est partie, résolution), comptées depuis la réouverture ; une demande sortie du spam (faux spam remis en « ouverte ») n'a pas été résolue et garde son départ au premier message (P2-T4c1). Calculées à la lecture ; l'annonce « SLA proche » (P2-T12a) est mise en file par la tâche `echeances`, pour la première réponse seule : quand il reste 25 % du délai (au moins 15 minutes), un email à l'agent assigné, une fois par échéance.
- **F-NOTIF-1** : notifications aux agents : mention, assignation, SLA proche. Par email (résumé) et par notification navigateur (Web Push, optionnel).
  - **AC-NOTIF-3** : dans l'outil, une demande dont une note nomme l'agent entre dans sa vue « Mentions » (tout statut) ; le nombre de demandes à mention non lue s'affiche sur la vue et la ligne porte la marque « Mention non lue » ; ouvrir la demande marque lues ses mentions pour lui seul, la demande reste dans la vue.
  - **AC-NOTIF-4** : par email, une note qui nomme un collègue et une demande assignée par quelqu'un d'autre lui envoient une annonce dans sa langue, avec le numéro et le lien de la demande, sans le texte de la note, ni nom, ni adresse ; jamais à soi-même, jamais à un compte désactivé.
- **F-NOTIF-2** : une notification Web Push ne contient aucun contenu de demande (ni texte, ni nom, ni adresse) : seulement le type d'événement et un lien interne. L'abonnement est retiré à la déconnexion, à la désactivation du compte et au retrait d'une passkey. Chaque agent choisit ses notifications et ses heures calmes. Fait (P2-T12f1) : le choix des emails d'avis liés à une demande ; les alertes de sécurité du compte ne sont pas réglables. Pas encore fait : Web Push et heures calmes.
  - **AC-NOTIF-1** : la charge utile de chaque notification Web Push ne contient que le type d'événement et un lien interne.
  - **AC-NOTIF-2** : après la déconnexion d'un agent, aucune notification n'est plus envoyée à son appareil.
Les chiffres servent à piloter le support : voir où l'équipe est débordée, si les réponses règlent vraiment les problèmes, et ce qu'il faut
mettre dans le bot. Ils se calculent à partir de ce que l'outil enregistre déjà (conversations, `conversation_events`, compteurs du bot) : aucune
collecte nouvelle sur les personnes qui écrivent. Une **semaine** va du lundi 00:00 au dimanche 24:00 UTC ; l'écran montre 4 ou 13 semaines
entières, jamais le jour en cours.

- **F-REPORT-1** (priorité 1, tableau de la semaine), par semaine :
  1. **demandes reçues** par canal, langue, produit et thème, avec l'écart à la moyenne des 13 semaines précédentes (« tendance ») ;
  2. **stock** : demandes `Open` au dimanche 24:00, réparties par âge depuis leur ouverture (moins de 3 jours, 3 à 7 jours, plus de 7 jours) ;
     les demandes `Pending` (en attente du client) et `Snoozed` sont comptées à part ;
  3. **première réponse** : délai entre l'ouverture et la première réponse publique d'un agent, médiane et p90, et part des demandes
     dans l'objectif de F-SLA-1 ;
  4. **résolution** : délai entre l'ouverture et le passage à `Resolved` par un agent, médiane et p90, et part dans l'objectif de F-SLA-1.
     Les demandes résolues par le système (sans réponse du client, F-CONV-4) sont comptées à part et n'entrent pas dans ce délai ;
  5. **bot et équipe** : issues du bot (réglé, transmis à l'équipe, parti sans répondre, BOT §11) à côté des demandes résolues par l'équipe ;
     part des demandes de l'équipe venues du bot, et les sujets du bot qui transmettent le plus ;
  6. **réouvertures** : part des demandes résolues qui reviennent dans les 7 jours (la même rouverte par le client, ou une nouvelle demande
     liée à elle par `previous_conversation_id`). Une demande compte une fois, même rouverte plusieurs fois ; satisfaction (CSAT 1 à 5 après
     résolution, facultatif, P2-T15) et coût IA par jour quand l'IA existe.
- **F-REPORT-2** : export CSV de chaque tableau, avec les mêmes masquages que l'écran (F-REPORT-5).
- **F-REPORT-3** (priorité 2, améliorer le bot et les réponses), par semaine :
  1. **échanges par demande** : nombre de réponses publiques avant résolution, par thème (médiane) ;
  2. **usage de la bibliothèque de réponses** : combien de fois chaque réponse est insérée, et les réponses jamais utilisées depuis 13 semaines.
     L'insertion écrit l'événement `ResponseInserted`, qui ne porte que l'identifiant de la réponse et sa langue, jamais de texte ;
  3. **sujets à automatiser** : thèmes fréquents dont la majorité des demandes est résolue en une seule réponse tirée de la bibliothèque,
     proposés comme candidats au bot (la décision reste humaine) ;
  4. **charge par jour et par tranche de 4 heures**, affichée dans le fuseau réglé par l'association, pour caler les créneaux des bénévoles.
- **F-REPORT-4** : **chiffres par agent** (décision du propriétaire, 16 déc. 2026) : demandes résolues, réponses publiques envoyées, délais
  médians de première réponse et de résolution des demandes qui lui étaient assignées. Un `admin` voit chaque agent ; un `agent` ne voit que
  les siens ; `kb_editor` hors `admin` et `viewer` ne voient que les totaux de l'équipe (après P5-T14b, `kb_editor` n'existe plus : ses titulaires sont des
  agents et voient les leurs). Les agents sont listés par ordre alphabétique, jamais
  classés, sans note ni palmarès : la justesse prime sur la vitesse.
- **F-REPORT-5** : **vie privée** : aucune adresse, aucun nom de contact, aucun texte de message ni de note dans un chiffre ou un export ;
  lecture par le rôle `app_ro` seulement ; « moins de 5 » sous 5 et aucun pourcentage sous 20 demandes, export compris, sans qu'une
  soustraction (total moins parts, autre période) ne rende un nombre masqué : une part voisine peut alors être masquée aussi, et un pourcentage
  n'être qu'une borne (mêmes règles que
  BOT §11) ; rien n'est envoyé à un service extérieur, tout est calculé par l'application. Un contact effacé (F-CONTACT-4) reste compté.
  - **AC-REPORT-1** : sur un jeu de données construit, les chiffres de F-REPORT-1 (volume, tendance, stock par âge, délais médian et p90,
    part dans l'objectif) sont exactement ceux attendus, semaine par semaine.
  - **AC-REPORT-2** : une demande résolue par le système n'entre pas dans le délai de résolution et est comptée à part ; une demande rouverte
    deux fois dans les 7 jours compte une seule réouverture ; une rouverte au 8ᵉ jour n'en compte aucune.
  - **AC-REPORT-3** : sous 5, l'écran et le CSV disent « moins de 5 » ; sous 20 demandes, aucun pourcentage, à l'écran comme dans le CSV.
  - **AC-REPORT-4** : un `agent` qui demande les chiffres d'un autre agent reçoit 403 ; un `viewer` ne voit aucun chiffre par agent ; un
    `admin` voit chaque agent, par ordre alphabétique.
  - **AC-REPORT-5** : aucun export ne contient d'adresse, de nom de contact ni de texte ; les requêtes passent par `app_ro`.
  - **AC-REPORT-6** : insérer une réponse de la bibliothèque écrit un `ResponseInserted` sans texte, et le compte de cette réponse augmente de 1.
  - **AC-REPORT-7** : 13 semaines de chiffres s'affichent en moins de 2 s sur 200 000 demandes synthétiques.

## 16. Administration et conformité (F-ADMIN, F-GDPR)

- **F-ADMIN-1** : gestion des agents, rôles, équipes, tags, signatures, horaires, boîtes mail connectées, modèles et budgets IA, durées de rétention (qui peut quoi : SPEC §0, droits D16 à D20).
  - **AC-ADMIN-1-1** (P2-T8a1) : la résolution automatique, le délai d'annulation d'une réponse et les objectifs par priorité (D17), la clôture automatique et les durées de conservation (D20, avec la clé) se changent dans l'application, dans les mêmes bornes que la configuration du serveur, tenues aussi par la base ; un groupe jamais enregistré garde les valeurs du serveur ; le changement vaut sans redémarrer, au passage suivant des tâches ; chaque réglage changé laisse une ligne au journal (ancienne et nouvelle valeur) ; une page périmée est refusée ; réglages illisibles : rien n'est fermé ni supprimé.
  - **AC-ADMIN-1-2** (P2-T8a2) : la page « Délais et conservation » montre chaque réglage avec ses limites et la valeur conseillée ; une saisie refusée nomme le réglage et reste affichée ; ce qui ferme ou supprime passe par une page qui montre avant, après et le nombre d'éléments touchés, puis par la clé du propriétaire ; un administrateur lit ces durées sans les changer ; les écrans suivent un réglage enregistré sans redémarrer.
- **F-ADMIN-2** : **journal d'audit** consultable et exportable, chaîné par hachage et exporté chaque jour vers un stockage immuable (Object Lock).
- **F-GDPR-1** : durées de rétention appliquées par un job au moins quotidien (valeurs par défaut dans SECURITY.md §7).
- **F-GDPR-2** : registre des traitements et politique de confidentialité publiés (textes fournis par l'association).
- **F-GDPR-3** : export complet des données de l'association (portabilité, sortie d'outil) : base + fichiers, avec un format documenté. Réservé au propriétaire (D21, SPEC §0).

## 17. Recherche (F-SEARCH)

- **F-SEARCH-1** : recherche agent sur conversations, messages, contacts et articles. Syntaxe simple (`tag:dst`, `lang:ar`, `from:x@y`), résultats en moins de 500 ms pour 100 000 messages. Lot a (P2-T5a, page « Demandes ») : les mots et le texte cherché passent par la même normalisation, dans le code (`domain::search::normalize`) et dans la base (fonction `search_normalize`, migration 0062) : minuscules Unicode ; retrait des accents combinants latins (U+0300 à U+036F), des signes coraniques (U+0610 à U+061A, U+06D6 à U+06DC, U+06DF à U+06E8, U+06EA à U+06ED), des harakat ou tashkil (U+064B à U+065F), de l'alif suscrit (U+0670), du tatweel (U+0640) et des invisibles (U+200B à U+200F, U+061C, U+202A à U+202E, U+2066 à U+2069, U+FEFF) ; lettres latines accentuées des blocs Latin-1 et Latin étendu A (et ș, ț) → lettre de base (é → e, ç → c, ł → l, ø → o…) ; أ إ آ ٱ → ا ; ى → ي ; ة → ه ; ؤ → و ; ئ → ي ; chiffres arabes-indiens ٠ à ٩ et persans ۰ à ۹ → 0 à 9 ; sigma final ς → σ ; enfin chaque suite de blancs Unicode (espace, tabulation, retours à la ligne, espace insécable U+00A0, U+2000 à U+200A, U+3000…) devient une espace. Ne sont pas transformés : les ligatures (œ, æ, ß : la normalisation ne fait jamais grandir le texte), la hamza seule ء, les lettres persanes (ی, ک), les formes de présentation arabes. Code et base donnent la même sortie sur tout Unicode, sauf 48 points de code (lettres dont Unicode 17, connu de Rust 1.100, a ajouté la minuscule, inconnue de PostgreSQL 18.7 ; aucune arabe ni française) : liste datée dans `crates/testkit/tests/search_normalize.rs`. La forme normalisée de l'objet, du nom et des adresses du contact et du texte des messages est stockée à l'écriture (colonnes générées, migration 0062) ; la recherche la lit sans la recalculer. Les mots restent cherchés comme une suite, n'importe où dans le texte (« مسجد » trouve « المسجد »). Des mots qui ne contiennent que des signes retirés (voyelles, tatweel) : la page dit « rien à chercher » au lieu de tout montrer. Un mot qui commence exactement par `tag:` (identifiant d'une étiquette), `lang:` (code de langue de 2 ou 3 lettres, `fr-FR` vaut `fr`) ou `from:` (adresse complète d'un contact, sans tenir compte de la casse) est un filtre ; les filtres s'ajoutent les uns aux autres et aux mots ; une étiquette inconnue ne trouve rien. Limites connues : une lettre précomposée hors de la table (ệ, ǎ, ş en dehors du Latin étendu A…) garde son accent, et les formes de présentation arabes (U+FB50 à U+FDFF, U+FE70 à U+FEFF) ne sont pas ramenées aux lettres ; les mots placés de part et d'autre d'un filtre sont recollés en une seule suite (« écran tag:x noir » cherche « ecran noir ») ; un texte qui contient littéralement `tag:…`, `lang:…` ou `from:…` ne peut pas être cherché. Lot b (P2-T5b, ADR 0023) : la suite est cherchée par un motif `LIKE` dont `\`, `%` et `_` sont échappés, servi par les index de trigrammes de `pg_trgm` (migration 0065) : le sens ne change pas pour l'agent (mêmes résultats, même ordre, les plus récentes d'abord) ; sous 3 caractères l'index ne sert pas, le sens reste le même. Pas de tolérance aux fautes de frappe ni de lemmatisation (« mosquées » ne trouve pas « mosquée » seul, comme avant).
  - **AC-SEARCH-1-1** : une recherche sans harakat trouve un texte avec harakat et inversement ; un texte coupé par une marque invisible ou un retour à la ligne est trouvé par les mêmes mots séparés d'une espace ; « مسجد » trouve « المسجد » ; « أذان » et « اذان » se trouvent l'un l'autre ; « mosquee » et « MOSQUÉE » trouvent « Mosquée » ; la normalisation est idempotente, ne fait jamais grandir le texte, et la fonction de la base donne la même sortie que le code sur tout Unicode, aux écarts listés près ; la recherche lit la forme stockée ; `%` et `_` restent de simples caractères.
  - **AC-SEARCH-1-2** : `tag:`, `lang:` et `from:` filtrent, seuls ou ensemble, avec ou sans mots ; un filtre mal formé ou répété : la page le dit (`role="alert"`, en français, en arabe et en anglais), garde le texte dans le champ et ne cherche rien ; de même pour des mots qui ne contiennent que des signes retirés (« rien à chercher ») ; une demande indésirable n'est trouvée par aucun filtre.
  - **AC-SEARCH-1-3** (P2-T5b) : 100 000 messages synthétiques, une recherche (mot rare, mot absent, mot présent partout, suite de mots, mot arabe sans article, mot fréquent sur la dernière heure) répond en moins de 500 ms (médiane de 5 essais) et l'index des messages sert ; lire 100 000 lignes par l'index avec un bitmap à pertes reste sous 500 ms ; pour chaque suite de 1 à 4 caractères tirée d'un jeu varié (dont `%`, `_`, `\`, emoji, arabe, indésirable, note, réponse annulée ou en échec), la recherche trouve exactement ce que trouvait `strpos` ; la base a le JIT coupé ; le rôle de l'application cherche et écrit des lignes indexées.
- **F-SEARCH-2** : page « Demandes » (`/search`, P1-T21e1, CIBLE écran 09), en lecture seule pour tout rôle connecté (D1). Un champ cherche des mots tels quels, sans tenir compte de la casse, dans l'objet, le nom et les adresses du contact et le texte des messages échangés (reçus, réponses publiques en file ou envoyées ; jamais une note interne ni une réponse annulée) ; les indésirables n'y sont jamais. Par défaut les 30 derniers jours d'activité, ou toute la période ; au plus 200 demandes, les plus récentes, et la page dit quand il y en a d'autres. Un seul regroupement à la fois : étiquette (par défaut ; une demande à plusieurs étiquettes est dans chacun de leurs groupes), personne, langue, état, ou rien. Les groupes vont du plus grand au plus petit, le groupe « sans » toujours en dernier ; chacun dit son nombre et combien sont encore en cours, montre 3 demandes et replie les autres derrière « N de plus ». L'aperçu montre le dernier message du contact de la ligne choisie et le nombre de messages. Clavier : `/` ouvre la page depuis la file (palette : « Chercher des demandes ») et y revient au champ, ↓ ↑ (ou `j` `k`, touches seules qui suivent le réglage de l'aide des raccourcis) passent d'une ligne à l'autre et l'aperçu suit, Entrée ouvre, Échap revient à ma file. La normalisation et la syntaxe de F-SEARCH-1 s'y appliquent depuis P2-T5a (un filtre mal formé ou répété est dit comme des mots trop longs) ; l'index de trigrammes depuis P2-T5b ; les gestes en lot à T21e2 (F-SEARCH-3) ; la fusion de demandes est une tâche à part, avec son ADR (décision du propriétaire du 20 déc. 2026). Articles d'aide (P2-T29a) : quand la recherche contient des mots, une section « Articles d'aide », sous la liste des demandes et à part (ni aperçu, ni case, ni flèches), montre au plus 5 articles en ligne (jamais un brouillon), de toutes les langues, qui contiennent tous les mots dans le titre ou le texte (normalisation de F-SEARCH-1, mots dans n'importe quel ordre, comme dans le centre d'aide ; titres d'abord), chacun avec sa langue et un lien vers sa page publique ; centre d'aide éteint : lien vers sa page dans l'outil, seulement pour qui a le droit d'écrire le centre d'aide (D13), pas de section pour les autres. `lang:` filtre la langue de l'article ; avec `tag:` ou `from:`, pas de section ; rien trouvé : pas de section. La période ne s'applique pas aux articles. La lecture est coupée par la base après 5 s ; en échec, la page montre les demandes seules.
  - **AC-SEARCH-2-1** : une recherche trouve par l'objet, le nom, l'adresse et le texte d'un message reçu ou envoyé, quelle que soit la casse ; une note interne, une réponse annulée et un indésirable ne font rien trouver ; `%` et `_` ne sont que des caractères ; une demande plus vieille que 30 jours n'apparaît que sur toute la période ; au-delà de 200 résultats, les 200 plus récents et l'indication qu'il y en a d'autres.
  - **AC-SEARCH-2-2** : un regroupement inconnu ou répété, une période inconnue : 400 ; des mots de plus de 100 caractères : la page le dit (`role="alert"`), les garde dans le champ et ne cherche rien ; sans session : vers `/login` ; un observateur cherche aussi.
  - **AC-SEARCH-2-3** : par étiquette, personne, langue ou rien, les groupes ont le titre, le nombre, le compte « en cours », l'ordre et le repli décrits ; le texte reçu est échappé ; dans un navigateur, `/` depuis la file ouvre la page, ↓ depuis le champ choisit la première ligne, l'aperçu suit la ligne choisie, Entrée l'ouvre, Échap revient à ma file ; axe vert en français clair et en arabe sombre.
- **F-SEARCH-3** : gestes en lot sur la page « Demandes » (P1-T21e2, CIBLE écran 09), pour qui peut traiter les demandes (`can_assign` ; un observateur ne voit ni case ni geste). Chaque ligne a une case à cocher, hors du lien ; une demande présente dans plusieurs groupes est cochée ou décochée partout à la fois, et n'est envoyée qu'une fois. Les gestes demandent le script (htmx, jeton CSRF) ; sans lui, un geste est refusé (403). Les gestes n'apparaissent qu'avec au moins une case cochée, avec le nombre de demandes cochées : « Étiqueter » (une étiquette active du catalogue) et « Passer à » (une personne qui peut recevoir des demandes). Au plus `limits::BULK_PICKS_MAX` (50) demandes par geste. Chaque demande passe seule par la machine à états, avec la version que la page montrait (un commit par demande) : une demande modifiée entre-temps, déjà dans cet état, au plafond d'étiquettes ou disparue est laissée telle quelle, sans bloquer les autres. Puis la page revient sur la même recherche et dit combien de demandes ont changé et combien sont restées telles quelles. Pas de fenêtre de confirmation : chaque geste se défait demande par demande. Clavier : `x` coche ou décoche la ligne choisie (touche seule, suit le réglage de l'aide des raccourcis).
  - **AC-SEARCH-3-1** : `POST /search/bulk` : sans cookie, 403 ; session close, vers `/login` ; un observateur : 403 ; sans jeton CSRF : 403 ; aucune case : 422 et un message ; plus de 50 demandes différentes : 422 et un message, rien n'est écrit ; une case mal formée, deux versions pour une même demande, un geste inconnu, une étiquette ou une personne mal formée, une recherche ou un regroupement inconnus : 400 ; une étiquette archivée ou une personne qui ne peut pas recevoir de demandes : 409, rien n'est écrit.
  - **AC-SEARCH-3-2** : « Étiqueter » sur trois demandes dont une modifiée entre-temps et une déjà étiquetée : une seule change (version +1, l'étiquette posée), les deux autres restent telles quelles ; même règle pour « Passer à » ; la réponse renvoie (`HX-Redirect`) sur la même recherche, même regroupement, même période, et la page dit « 1 changée, 2 telles quelles » ; une case en double ne compte qu'une fois, et la page n'envoie que la première case d'une ligne de deux groupes ; une panne de la base au milieu du geste dit combien de demandes ont déjà changé ; la page d'un observateur n'a ni case ni geste.
  - **AC-SEARCH-3-3** : dans un navigateur, cocher une ligne à la souris et une autre avec `x` fait paraître les gestes et leur nombre, cocher une ligne dans un groupe la coche dans l'autre ; « Étiqueter » recharge la page avec le compte rendu et les demandes dans le groupe de l'étiquette ; axe vert en français clair et en arabe sombre.

## 18. Exigences non fonctionnelles (NFR)

| ID | Exigence |
|---|---|
| NFR-1 | Disponibilité visée 99,5 % (bénévoles, maintenance annoncée autorisée). Aucune perte de message reçu : **RPO 15 min, RTO 4 h** |
| NFR-2 | Pages agent en moins de 300 ms p95 côté serveur ; widget interactif en moins de 1 s en 4G |
| NFR-3 | Fonctionne sur 1 VPS (4 vCPU, 8 Go) jusqu'à au moins 20 000 conversations/mois, sans IA locale ni antivirus (taille à mesurer avec eux, P8-T0) |
| NFR-4 | Démarrage à froid du binaire en moins de 2 s, migrations idempotentes |
| NFR-5 | Toutes les chaînes d'interface sont externalisées (Fluent `.ftl`) en FR, AR, EN |
| NFR-6 | Journaux JSON structurés sans donnée personnelle ; métriques Prometheus internes |
| NFR-7 | Le système reste utilisable si l'IA ou le LLM est indisponible (« mode sans IA ») |
| NFR-8 | Le code compile sur Linux x86_64 et ARM64 ; image Docker de moins de 100 Mio |
