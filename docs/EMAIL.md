# EMAIL — réception, threading, envoi, délivrabilité

L'email est **la partie la plus risquée** du projet : c'est là qu'on perd des messages, qu'on crée des boucles et qu'on se fait
classer en spam. Ce document est la référence ; toute divergence est un bug.

## 1. Environnements de messagerie

| Environnement | Réception | Envoi | Usage |
|---|---|---|---|
| Tests automatiques | `MemorySource` + **Dovecot** (Docker, IMAP, `just mail-test`) | `MemorySender` + **Mailpit** | CI, développement |
| Développement du propriétaire | Boîte créée par lui chez un fournisseur avec **IMAP + SMTP + mot de passe d'application** (ex. Infomaniak, OVHcloud, Migadu, Fastmail) | SMTP de la même boîte | Essais réels sans toucher à l'association |
| Marche parallèle | **Copie** du flux de l'association (transfert automatique ou boîte dédiée en BCC) | **Désactivé** (lecture seule) | Comparer avec Intercom sans risque |
| Production | Boîte support de l'association en IMAP IDLE (pas de changement DNS) | SMTP de la boîte ou fournisseur transactionnel UE avec DKIM `example.org` | Après validation |

Éviter Gmail et Outlook.com personnels pour le développement : ils imposent OAuth2 pour IMAP ou en restreignent l'accès.

**Agnosticisme** : l'outil ne suppose aucun fournisseur (ni cloud, ni service email). Il ne s'appuie que sur IMAP et SMTP standard.
Les capacités qui varient d'une boîte à l'autre sont des **réglages de la boîte** (table `mailboxes`), jamais du code spécifique :
dossier des indésirables, copie dans « Envoyés » (`sent_copy`), adresses `+` (`plus_addressing`), méthode d'authentification.
L'adaptateur IMAP DOIT supporter `LOGIN`/`PLAIN` sur TLS **et** `XOAUTH2` (pour le cas où la boîte de l'association est sur Google Workspace ou Microsoft 365).

## 2. Pipeline de réception

```
IMAP IDLE (UIDVALIDITY + dernier UID), sur le dossier de réception ET le dossier des indésirables ──► récupérer le brut (FETCH BODY.PEEK[])
  ·  Email présent dans la boîte (la recherche IMAP le trouve) mais que le serveur ne rend pas : le lot s'arrête avant lui, voir plus bas
  ·  Dossier des indésirables introuvable (renommé) ou refusé : ligne `ERROR` avec son nom et `indesirables_introuvables` sur `/tasksz`, la réception continue à son rythme habituel
  1. Bornes (domain::limits) : taille ≤ 25 Mio, en-têtes ≤ 1 Mio  → sinon ligne `rejected` du registre `inbound_emails`
  2. Stocker le brut (BlobStore, clé SHA-256) ; si le SHA-256 existe déjà → fin (idempotent)
  ·  Avant l'étape 3, le traitement (tâche séparée de la relève) inscrit un début en base (`inbound_starts`, P1-T18c) : un email
     pendant lequel le processus meurt 3 fois (mémoire épuisée) passe en `failed` sans être relu, au lieu d'être repris sans fin
  3. Parser (mail-parser) : RFC 5322, 2045-2049, 2047 (en-têtes encodés), 2231 ; jeux de caractères dont Windows-1256 / ISO-8859-6 ;
     profondeur MIME ≤ 20 et parties ≤ 200 (limites de mail-parser) → sinon refusé, brut gardé pour un humain, aucune réponse automatique
  ·  Sonde du canari (P2-T17) : un email dont le sujet porte un jeton que l'outil a envoyé depuis cette boîte et n'a pas encore vu
     revenir (sonde de moins de 24 h) marque la sonde vue et s'arrête là (issue `canary`, ni message ni conversation). Jeton inconnu, déjà vu ou d'une autre
     boîte : l'email continue comme tout autre et reste visible des agents
  4. Authentification : SPF, DKIM, DMARC, ARC lus dans l'Authentication-Results du seul serveur de confiance de la boîte (authserv_id ; tout
     autre Authentication-Results est ignoré, ADR 0015) → auth_results ; sans en-tête de confiance : « inconnu » ; suspicious si domaine protégé sans DMARC pass
  5. Classification (domain::classify, P1-T4) : une seule catégorie, par priorité ; elle ne fait jamais perdre ni cacher un email,
     elle ne règle que les effets automatiques (accusé, statut, spam, notification) :
       boucle (notre propre boîte authentifiée, ou même expéditeur > 20 messages / heure, décompte de P1-T5 :
         seuls comptent les emails dans le même cas d'authentification que celui qu'on classe (DMARC `pass` du serveur de
         confiance pour le domaine du `From`, ou non), pour que des emails usurpés ne fassent pas taire un expéditeur authentifié)
       spam : signaux du fournisseur seulement (dossier des indésirables, X-Spam-Flag / X-Spam-Status à yes), aucune heuristique de contenu ;
         une réponse rattachée à une conversation existante y entre, marquée « venue des indésirables », sans la passer en spam ni accusé.
         Avant tout en-tête que l'expéditeur pose lui-même (audit du 9 déc., M2 : un `List-Id` ou un `X-Waqf-Loop` faisait sortir un spam).
         Donc un bounce ou une auto-réponse rangés aux indésirables sont du spam ; une réponse rattachée y entre sans rouvrir ni notifier.
         Un avis de non-remise qui cite exactement une de nos réponses entre dans sa demande et la rouvre même s'il est classé spam (P2-T4c2, §4.4)
       boucle par l'en-tête X-Waqf-Loop (non vérifié à la réception : il ne sert qu'à se taire, jamais à sortir du spam)
       bounce / DSN (RFC 3464 : multipart/report; report-type=delivery-status ; ou mailer-daemon / postmaster ET sujet de non-remise connu)
       accusé de lecture (RFC 8098 : multipart/report; report-type=disposition-notification)
       auto-réponse par en-tête (RFC 3834 : Auto-Submitted ≠ no, X-Autoreply, X-Autorespond, Precedence: auto_reply) → statut inchangé
       envoi de masse (Precedence: bulk/junk/list, List-Id) → pas d'accusé
       auto-réponse par le seul sujet (expressions entières en tête, 7 langues) → pas d'accusé, mais rouvre (signal faible)
  6. Rattachement (§3)
  7. Extraction du texte nouveau (§5) ; HTML → nettoyé (ammonia, liste blanche) ; texte → normalisé
  8. Pièces jointes : type par signature (magic bytes), nom de fichier nettoyé, ClamAV INSTREAM ; quarantaine si exécutable, archive chiffrée, macro Office
  9. Transaction : messages + email_meta + attachments + conversation (création ou mise à jour) + événement + NOTIFY
 10. Marquer l'email \Seen côté IMAP **après** COMMIT (jamais avant), puis avancer last_uid
```

Reprise après panne : si le processus s'arrête entre 9 et 10, l'email est relu au redémarrage. L'étape 2 ou la contrainte
d'unicité de `message_id_hash` le rend sans effet. **Aucune perte, aucun doublon.**

**Email que le serveur IMAP ne rend pas** (audit du 22 déc. 2026, E3). Un `FETCH` qui finit par `NO` est lu comme un succès par async-imap :
l'email manque dans la réponse, sans erreur. La relève compare donc chaque fenêtre à une recherche (`UID SEARCH`), qui dit quels emails existent.
Un email trouvé mais non rendu, ni avec sa taille ni avec son contenu, suit cette règle :
1. le lot s'arrête **avant** lui ; premier du lot, il arrête la relève de ce dossier (jamais « rien de neuf », un avertissement au journal) ; l'autre dossier est relevé quand même. Nouvel essai à chaque cycle, toutes les minutes environ ;
2. après `IMAP_UNREADABLE_PATIENCE` (30 min), et **seulement si un email plus récent de la même fenêtre (200 UID) est rendu**, il est dépassé, pour ne pas bloquer la boîte ; de même un lot entier d'emails non rendus. Un email trop gros pour la garde de taille compte comme rendu : le serveur l'envoyait. Si aucun autre n'est rendu, c'est le serveur qui est en panne : la relève continue d'attendre, et une ligne `ERROR` « relève bloquée » le dit, puis le redit une fois par jour ;
3. dépassé, il laisse deux traces : une ligne `ERROR` au journal (boîte, dossier, UIDVALIDITY, UID, aucun contenu), et un écart « absent du registre » au rapprochement du jour (§4.7), donc une alerte. Il n'a pas de ligne au registre : rien n'a été reçu. Il reste non lu dans la boîte, où une personne peut l'ouvrir.
L'attente est gardée en mémoire : un redémarrage la recommence. Limite dite : une fenêtre entière (200 UID) sans aucun email rendu n'est jamais dépassée ; la ligne « relève bloquée » le signale.

**Texte en plusieurs parties** (audit du 22 déc. 2026, E1) : un téléphone coupe le texte autour de chaque photo. Toutes les parties texte sont jointes dans l'ordre, séparées par une ligne vide, et de même les parties HTML ; une photo placée avant le texte ne le cache plus. Dans un `multipart/alternative`, une partie identique à la précédente n'est pas répétée. La limite de longueur vaut pour l'ensemble.

## 2bis. Adresses email : deux usages à ne jamais mélanger

- **`EmailAddress`** (`domain::email`) est **strict** et sert aux adresses que le produit *valide* : formulaire du widget, fiche contact, destinataire d'un envoi.
  Il accepte uniquement `local@domaine` en **ASCII**, en minuscules, sans guillemets, commentaires, nom d'affichage ni adresse IP ; les domaines internationaux s'écrivent en punycode (`xn--…`).
- **L'expéditeur brut d'un email entrant** (en-têtes `From`, `Reply-To`, `Sender`, enveloppe) est **toujours conservé tel que reçu**, même s'il ne passe pas `EmailAddress::parse`.
  Un expéditeur illisible ne fait jamais perdre ni rejeter le message : l'email est ingéré, rattaché sans l'étape « adresse connue » (§3), marqué `sender_mismatch`, et aucun envoi automatique n'a lieu.
  Un test de P1 le prouvera (P1-T2).

**Limite connue (décision du propriétaire, 2 déc. 2026)** : les adresses internationalisées (EAI, RFC 6531 : partie locale en arabe ou accentuée) et certains signes rares de la RFC 5322
(`! # $ % & * / ? ^ ` { | } ~`, guillemets) sont refusés par `EmailAddress`. On réévaluera avec le corpus réel d'emails.

## 3. Rattachement à une conversation (threading)

Ordre de priorité, le premier qui réussit gagne :

1. **Adresse de réponse signée** (seulement si `plus_addressing` est activé pour la boîte ; sinon l'étape est sautée et la réponse sort sans `Reply-To` : le contact répond à l'adresse de la boîte, §4.1) dans `To`/`Cc`/`Delivered-To` : `support+r.<conv_b32>.<mac>@<reply_domain>`,
   avec `mac` = 10 premiers caractères base32 de `HMAC-SHA256(clé_réponse, conv_id)`. Adresses lues dans l'ordre `Delivered-To` (posé par notre
   serveur), `To`, `Cc`, 50 au plus. Si le MAC est invalide, on passe à l'étape suivante : seul un compteur l'enregistre, jamais le jeton ni l'adresse.
   Deux jetons valides pour deux conversations différentes sont ignorés (étape suivante), avec une alerte qui ne cite que l'identifiant du registre.
2. **`In-Reply-To` puis `References`** (du plus récent au plus ancien) comparés à nos `Message-ID` sortants (`<uuidv7@reply_domain>`) et aux `Message-ID` entrants déjà connus.
3. **Jeton dans le sujet** `[WS-1234]` : accepté **seulement** si l'expéditeur est un email du contact de cette conversation.
4. Sinon : **nouvelle conversation**.

Règles de sécurité :
- Seul le **jeton signé** (étape 1) rattache un expéditeur qui n'est pas un email connu du contact (un collègue en copie) : on rattache, on marque `sender_mismatch`,
  on affiche un bandeau à l'agent, **aucun envoi automatique** (accusé, IA) n'a lieu, et les réponses de l'agent partent toujours vers le contact.
- Étape 2 (Message-ID entrant ou sortant) sans jeton : rattachement **seulement** si l'expéditeur est le contact du fil (un fil cité dont il est le contact
  l'emporte). Sinon, nouvelle conversation liée à l'ancienne pour l'agent, marquée `sender_mismatch` : un Message-ID se devine ou se recopie (copie,
  transfert), et le message d'un tiers ne doit jamais entrer dans le fil, ni plus tard dans le widget, d'un autre client (décision D6 de P1-T5).
- Rattaché par les en-têtes (étape 2) ou le sujet (étape 3) **sans DMARC `pass` du serveur de confiance pour le domaine exact du `From`** (ou sans serveur de
  confiance réglé) : le message reste dans le fil, marqué `attached_unverified` (migration 0021), et l'agent voit « Cet expéditeur n'est pas authentifié ». Un `From`
  usurpé peut en effet citer un `[WS-n]` ou un Message-ID. Le jeton signé n'est pas concerné. Décision de Bello du 7 déc. 2026 (relecture de sécurité).
- Si la conversation trouvée est `Closed` : nouvelle conversation avec `previous_conversation_id`.
- Si la conversation trouvée est `Spam` : message ajouté silencieusement, sans notification.

`resolve_thread()` est une **fonction pure** de `domain` (entrées : jeton vérifié, conversations des Message-ID et du numéro trouvées par la base, avec leur état
et la concordance de l'expéditeur) : elle est testée par propriétés, prouvée (K7) et vérifiée sur le corpus. Le MAC passe par un port (`ReplySigner`) :
le HMAC-SHA256 et la clé (secret `reply_key`, et `reply_key_previous` pendant une rotation) restent hors du domaine (`mail::reply`, P1-T5c2).
On signe toujours avec `reply_key` ; `reply_key_previous` ne sert qu'à vérifier.

## 4. Envoi

### 4.1 Format
- `From: "<Nom agent> — Waqf Support" <support@…>` (nom d'affichage configurable : prénom seul possible).
- `Reply-To: support+r.<conv>.<mac>@<reply_domain>`, **seulement** si la boîte a `plus_addressing`. Sinon, aucun `Reply-To` : le contact répond à l'adresse de la boîte (`From`) et le rattachement se fait par les en-têtes (§3, étape 2).
- `Message-ID: <uuidv7@reply_domain>` (généré **avant** la mise en file, stocké dans l'outbox ; la ligne d'outbox est liée au message par la colonne `outbox.message_id`, clé étrangère, et non par le JSON).
- `In-Reply-To` = dernier `Message-ID` du client (auteur = le contact de la conversation, jamais un tiers rattaché par jeton) ; `References` = chaîne existante + celui-ci (au plus 20 éléments, on garde le premier et les 19 derniers).
- `Subject: Re: <sujet d'origine> [WS-1234]` : un seul numéro de l'instance, à la fin. Tout autre, où qu'il soit (demande d'avant, close, à laquelle celle-ci fait suite), est retiré, sinon la réponse du contact serait rattachée à elle.
- `multipart/alternative` : texte brut + HTML sans script, image, pixel de suivi ni ressource distante ; `dir="rtl"` et alignement à droite pour l'arabe.
- **Fichiers joints (P1-T7d2)** : sans fichier, le message reste exactement ce `multipart/alternative`. Avec des fichiers (au plus 5, 15 Mio en tout, F-MAIL-OUT-7), le message est un `multipart/mixed` : le `multipart/alternative` d'abord, puis une partie par fichier, dans l'ordre d'ajout, au type lu dans le contenu (`Content-Type: image/png`…), `Content-Disposition: attachment` avec le nom nettoyé encodé selon RFC 2231 (`filename*`) et, pour les anciens clients, `name="…"` ASCII dans `Content-Type` (le nom s'il est ASCII, sinon `piece-jointe.<ext>`), `Content-Transfer-Encoding: base64` en lignes de 76 caractères. Les fichiers sont rattachés au message dans la transaction de la mise en file, seulement si le lot trouvé sous verrou est celui que l'agent a vu (identifiants envoyés par le formulaire ; sinon refus 409 et la liste se relit) ; « Annuler l'envoi » et un échec définitif les rendent au brouillon, datés de la restitution (pas un résultat inconnu, ni `attachment_missing`, ni une réponse retenue en marche parallèle) ; le travailleur relit chaque contenu au moment de l'envoi (le stockage vérifie l'empreinte, le type est relu dans le contenu et doit être celui de l'ajout). Contenu absent, empreinte ou type différents, ou aucun stockage configuré : **rien ne part**, échec définitif `attachment_missing` (jamais une réponse sans sa pièce) ; stockage momentanément illisible : nouvel essai au barème du réseau (`attachment_unavailable`). Un brut de plus de `MAX_RAW_EMAIL_BYTES` (25 Mio) n'est jamais composé (`compose_failed`). Le journal ne cite ni nom ni empreinte. La session SMTP dure au plus 120 s plus 1 s par 256 Kio de brut, jamais plus de 240 s (`limits::smtp_session_secs`), sous le bail de 5 minutes.
- **Mise en forme du HTML (P1-T19a)** : une carte de 600 px au plus, en tableaux et styles en ligne (la seule mise en page lue par tous les logiciels de messagerie), polices du système. Le texte de l'agent passe par `domain::richtext::blocks` : une ligne vide sépare deux paragraphes ; des lignes qui commencent par `- `, `* ` ou `• ` font une liste à puces ; des lignes numérotées `1. `, `2. `, `3. `… (ou `1) `) font une liste numérotée : seul le numéro suivant continue la liste, les numéros écrits ne sont donc jamais remplacés, et tout autre numéro reste du texte ; une liste continue après une ligne vide. Une adresse écrite en entier (`http://` ou `https://` en minuscules, précédée d'autre chose qu'une lettre ou un chiffre, au plus `RICH_LINK_MAX_CHARS` caractères) devient un lien dont le texte affiché **est** l'adresse (il ne peut pas en montrer une autre), marqué `dir="ltr"` ; la ponctuation qui la suit n'en fait pas partie. Reste du texte une adresse qui contient un guillemet, une apostrophe, un chevron, une barre oblique inversée, un caractère invisible ou une marque de sens d'écriture, ou un `@` dans le nom du site. **Gras et lien avec libellé (P1-T19c, `authored_blocks`)** : dans le texte de l'agent seulement, `**texte**` devient du gras (sur une ligne, sans étoile ni blanc au bord, au plus `RICH_BOLD_MAX_CHARS` caractères) et `[libellé](https://adresse)` un lien qui montre son libellé ; l'adresse suit les règles ci-dessus et va jusqu'à la parenthèse qui ferme le lien. Le gras collé à une lettre ou à un chiffre (`2**3**4`) reste du texte. Un libellé ne contient que des lettres, des chiffres et une ponctuation courante (donc aucun caractère invisible, aucune marque de sens d'écriture, aucun faux point). Un libellé qui pourrait se lire comme une adresse (`://`, `@`, `www.` en toute casse, un point suivi d'une lettre ou d'un chiffre comme dans `site.org`, sauf un seul nombre à virgule comme `version 2.1`, en chiffres ASCII ou arabes seulement) ou qui dépasse `RICH_LABEL_MAX_CHARS` caractères est refusé : rien n'est habillé, l'adresse reste écrite en entier. Tout le reste est échappé. Suivent la formule de politesse, la signature (initiale, nom affiché de l'agent, marque), le dernier message du contact dans un bloc gris, puis le rappel « répondez simplement à cet email » avec le numéro de la demande. **Le texte cité vient du contact : il n'est jamais mis en forme** (ni lien, ni liste), seulement échappé. La partie texte brut garde le texte de l'agent tel qu'il l'a écrit, sauf le gras (écrit sans ses étoiles) et le lien avec libellé (écrit « libellé (adresse) ») : `authored_plain`.
- **Liens** (audit du 22 déc. 2026, T3) : une adresse n'est un lien que si son hôte est en ASCII (`xn--` compris) ; un sosie de `/` ou une lettre d'une autre écriture ferait lire un autre site. Sinon elle reste du texte, dans l'email envoyé comme à l'écran.
- **Aperçu avant l'envoi (P1-T19c2)** : la partie HTML est fabriquée par `mail::compose::preview_html`, que l'envoi appelle aussi ; l'agent peut donc la voir avant d'envoyer (`/c/{number}/preview`), dans une iframe isolée servie comme un email reçu (§6). L'aperçu ne montre ni les en-têtes ni la partie texte brut ; le message cité est celui qui serait cité au moment de l'aperçu.
- Historique cité : le dernier message du client uniquement, tronqué à 2 000 caractères, et seulement s'il est aussi le dernier message reçu, classé « humain » et pas « rattaché sans authentification ». Sinon rien n'est cité : ni le texte d'un tiers ou d'un expéditeur non prouvé, ni un message plus ancien que celui auquel l'agent répond.
- **Destinataire figé et trace de remise** : l'adresse est choisie à la mise en file (`recipient::primary`, validée par `EmailAddress`) et écrite dans `outbox.recipient` ; l'envoi et un renvoi humain utilisent cette adresse, même si le contact change ensuite (seule une ancienne ligne, sans adresse figée, retombe sur le calcul du moment). Après la composition et AVANT de présenter le message au serveur de courrier, le travailleur inscrit une ligne dans `outbound_emails` (destinataire réel, empreinte SHA-256 et taille du brut, numéro de tentative) : si cette écriture échoue, rien ne part et la ligne est reprise plus tard comme après une panne de réseau (jamais « résultat inconnu » : on sait que rien n'est parti). Cette ligne dit ce qui a été présenté et à qui ; l'issue se lit dans `outbox`. L'adresse figée est celle du contact au moment où la réponse est mise en file (pas forcément celle affichée quand la page a été ouverte). La base refuse de modifier le genre, le message et le destinataire d'une ligne d'outbox une fois écrits. Un renvoi humain refuse une adresse figée qui n'appartient plus au contact ou qui rebondit. Pendant un retour à la version précédente de l'image, ni l'adresse figée ni la trace ne sont écrites. Le destinataire n'est jamais journalisé.
- En-têtes ajoutés : `X-Waqf-Loop: <hash court>` (anti-boucle), `Auto-Submitted: auto-replied` pour les accusés automatiques uniquement.

### 4.2 Accusé de réception automatique
- Envoyé uniquement pour une **nouvelle** conversation, au plus 1 par adresse et par 24 h, jamais en réponse à une auto-réponse, un bounce, un expéditeur suspect, un `sender_mismatch` ou une adresse `noreply`.
- Contenu fixe et traduit, **sans aucune chaîne fournie par l'expéditeur** (pas même le sujet), plus le numéro WS et le lien vers le centre d'aide.
- Boîte en marche parallèle (§4.6) : l'accusé n'est pas envoyé, il est retenu comme une réponse (il irait au public).

### 4.3 Délivrabilité (production)
- SPF incluant l'émetteur ; DKIM 2048 bits, rotation annuelle ; DMARC `p=none` (rapports) → `quarantine` → `reject` sur 6 semaines ; alignement sur le domaine `From`.
- Si un fournisseur transactionnel est utilisé : UE de préférence (ex. Scaleway TEM, Brevo), avec DPA.
- Surveillance : taux de bounce > 2 % sur 24 h ou plainte → alerte.

### 4.4 Échecs et doublons
- Erreur SMTP permanente (5xx **sur le message** : `MAIL FROM`, `RCPT TO`, `DATA`, contenu), relances épuisées ou résultat inconnu → événement `PublicReplyFailed`, pas de relance. La demande revient à « ouverte » si elle ne l'était plus
  (en attente, reportée, résolue), donc dans la file de l'équipe, et les pages ouvertes se relisent (`conv_changed`). Aucune annonce n'est envoyée à l'auteur.
- Erreur temporaire (4xx, réseau) → relance avec backoff (1, 5, 15 puis 60 minutes, 5 essais). Une boîte injoignable (réseau, chiffrement, identifiants, coupure en plein envoi) est écartée jusqu'à la fin du passage : ses autres réponses attendent sans tentative comptée, celles des autres boîtes partent. Limite : les annonces, envoyées juste avant, n'en disent rien aux réponses ; une boîte muette coûte donc deux attentes par passage, pas une.
- **Boîte inutilisable** (audit du 22 déc. 2026, E4) : identifiants refusés à `AUTH` (535, ou aucun mécanisme commun), secret illisible ou
  chiffrement refusé. Le refus vise la boîte, pas le message : la réponse reste en file, avec le même barème puis un essai par heure,
  jusqu'à 24 heures après son départ prévu (`limits::OUTBOX_HOLD_MAX`) ; après, échec définitif et la demande revient à l'équipe.
  Rien n'est parti avant `AUTH`, donc aucun doublon n'est possible. Code gardé : `smtp_transient:535` (ou `smtp_transient` sans réponse
  du serveur), `tls` pour les deux autres cas. Chaque refus d'identifiants écrit une ligne `ERROR`, et `/tasksz` rend `envoi_bloque` dès qu'une réponse
  attend après deux essais (OPERATIONS §4). Le secret est relu à chaque essai : une fois corrigé, tout part dans l'heure, sans redémarrage.
- **Avis de non-remise (DSN) reçu après l'envoi** (P2-T4c2, `domain::bounce`, `store::bounce`). Un avis standard (RFC 3464) est relié à notre réponse si **tout** correspond : le Message-ID
  d'origine cité est exactement `<id de la réponse>@<reply_domain>` ; l'avis est arrivé dans la boîte qui a envoyé la réponse ; `Final-Recipient` est la dernière adresse à laquelle elle a été
  remise (`outbound_emails`, donc jamais une réponse qui n'a pas été présentée au serveur). Il entre alors dans la demande de cette réponse, sans en ouvrir une autre, marqué
  `sender_mismatch` (et `attached_unverified` sans DMARC aligné).
  - `Action: failed` : la réponse passe en échec, avec l'événement `PublicReplyFailed`, et la demande revient à « ouverte » comme après un refus à l'envoi (même effet, une seule fois par réponse). La ligne d'outbox prend
    le code `smtp_permanent` ; `sent_at` y reste si l'envoi était inscrit, ce qui distingue un rebond d'un refus immédiat. Un résultat inconnu devient ainsi un échec connu : ni renvoi, ni contrôle d'« Envoyés ».
  - Échéances SLA (F-SLA-1) : un rebond ne les arrête ni ne les relance. La réponse en échec ne compte plus comme une première réponse, et la demande rouverte retrouve l'échéance d'origine,
    comptée depuis le premier message du client : elle peut donc être aussitôt « en retard », ce qui est vrai (le client n'a rien reçu). Seule exception, la règle de toute réouverture : après une résolution, les échéances repartent de la réouverture.
    Un avis de retard n'y change rien.
  - `Action: delayed` : le message entre dans la demande, le statut et la réponse ne changent pas. Comme tout message entré sans rouvrir, il empêche l'auto-résolution de cette période d'attente.
  - Demande fermée : une demande liée, sans toucher à la réponse. Demande en spam : l'avis y entre, l'échec est noté, le statut reste.
  - Rafale (plus de 20 avis par heure du même `mailer-daemon`, classés « boucle ») : reliés quand même. Avis rangé aux indésirables : relié aussi, avec le même effet, si les trois correspondances y sont (sa catégorie reste `spam`) ; sinon il reste du spam, dans une autre demande.
  - Tout autre avis (non standard, Message-ID inconnu, autre boîte, autre destinataire, autre action) garde le chemin ordinaire : §3, donc en général une autre demande.
  - **Ce qu'un faux avis peut encore faire.** Un DSN n'est pas authentifié. Celui qui connaît à la fois le Message-ID de la réponse et l'adresse de son destinataire (le destinataire lui-même, ou quelqu'un à
    qui il a transmis l'email avec ses en-têtes) peut : faire passer **cette** réponse pour non remise et rouvrir la demande si elle n'est ni fermée ni en spam ; retirer le renvoi d'une réponse au résultat inconnu ; retenir l'auto-résolution
    par un faux retard ; ajouter du texte dans la demande, visible de l'équipe, signalé « autre expéditeur ». Il ne peut ni lire quoi que ce soit, ni faire partir un email, ni changer le contact ou
    l'adresse des réponses, ni résoudre, fermer ou mettre en spam, ni toucher à une autre demande. Le seul vrai secret est le Message-ID (une adresse se devine) : son identifiant porte une part aléatoire (`uuidv7`), il ne se devine pas en pratique. Le texte d'un avis ne devra jamais être montré au client (widget).
  - Limites connues : une adresse qui transfère vers une autre donne un `Final-Recipient` différent, donc aucun lien (`Original-Recipient` n'est pas lu) ; un Message-ID recopié en majuscules, ou replié sur la ligne suivante dans une partie `text/rfc822-headers`, n'est pas lu, donc aucun lien non plus ; l'adresse du contact n'est pas marquée « en échec ».
- **Copie dans « Envoyés »** : si `sent_copy = append`, l'application dépose la copie par `IMAP APPEND` après un envoi réussi (pour que l'historique reste complet dans le webmail).
- **Résultat inconnu** (coupure ou délai APRÈS le début du contenu, `DATA`) : le message n'est **jamais relancé automatiquement**, parce qu'il a peut-être déjà
  été remis. Il passe en échec avec le code `unknown_result` et la page demande de vérifier le dossier « Envoyés » avant de renvoyer. Tout ce qui arrive avant le
  contenu n'est jamais « inconnu » : rien n'est parti. Une coupure ou un délai (connexion, TLS, `EHLO`, `AUTH`, `MAIL FROM`, `RCPT TO`, `DATA`) est une
  relance normale ; un refus du serveur suit les règles ci-dessus (4xx relancé, 5xx définitif, sauf à `AUTH`).
  Même règle quand le travailleur a réservé la ligne puis n'a inscrit aucune issue (arrêt du processus, base injoignable juste après l'accord du serveur) :
  son bail (`outbox.lease_until`, 5 minutes) arrive à échéance et la ligne finit en `unknown_result` dès la première tentative, sans renvoi automatique.
  Le « renvoyer » est une action humaine, auditée, réservée à `unknown_result`, qui garde le même `Message-ID` (le client ne verra qu'un message si le premier est arrivé). Il n'écrit pas d'événement de conversation, seulement l'audit chaîné (`reply.resent`).
  La recherche dans « Envoyés » est en lecture seule (`EXAMINE`, `UID SEARCH HEADER Message-ID`), sur un `Message-ID` que l'application a écrit (reparsé : `SentMessageId`), jamais sur un identifiant tiers. Dossier non réglé ou inconnu du serveur : « contrôle impossible », jamais « absent ».
  Si `sent_copy = server` (et `sent_folder` réglé), la tâche `jobs::outbox::settle_unknown` cherche le `Message-ID` dans « Envoyés » après la fin de la ligne : 3 contrôles, à 1, 5 et 15 minutes, au plus 20 lignes par passage (un passage par minute), plus rien au-delà d'un jour. Seul un « trouvé » change l'état : le message passe en `sent`, avec l'audit chaîné `reply.settled_sent` (acteur système, sans contenu) ; la ligne d'outbox garde `unknown_result` (historique). Dossier inconnu, serveur injoignable ou identifiant illisible : rien ne change, le contrôle n'est pas compté et il est refait au passage suivant. « Absent » aux trois contrôles : le message reste en échec et **aucun renvoi automatique** n'est déclenché, c'est l'agent qui décide (bouton « renvoyer »). Un renvoi humain entre-temps (message de nouveau en file) arrête le contrôle ; seule la dernière ligne d'outbox d'un message est contrôlée. Sous le verrou de la demande, elle doit encore être `unknown_result` : un avis de non-remise arrivé pendant la recherche l'emporte sur la copie trouvée (P2-T4c2).
  Si `sent_copy = append`, ce contrôle est impossible (la copie n'est déposée qu'après un succès connu) : seul l'agent décide.

### 4.5 Annonces aux membres de l'équipe (P5-T14e, SECURITY §4 G5)
- Les annonces sont des lignes `notify_agent` de l'outbox, écrites dans la transaction du changement (rôle, droits en plus, compte désactivé ou réactivé, propriétaire nommé ou retiré, compte créé par invitation, accès remis à zéro). La charge utile porte le nom de l'annonce, le compte qui la lit, le compte concerné et l'instant du changement : jamais d'adresse ni de nom.
- Liste fermée (`domain::notice`) : annonces de l'équipe et des propriétaires (lot e1), alertes du compte (connexion, passkey ajoutée ou retirée, code de récupération utilisé ou renouvelé, autres sessions fermées : SPEC F-AUTH-6, lues par le compte lui-même, `about` = lui) et annonces du bot (mis en ligne, retour, arrêt, relance, restauration, version refusée : lues par l'administration active, sans `about`) (lot e2). Annonces d'une demande (P1-T10c2) : mention dans une note interne (une par collègue nommé, écrite avec la note) et assignation par quelqu'un d'autre (jamais à soi-même) ; lues par l'agent seul (`about` = lui), seulement tant que son compte est actif ; la charge utile porte en plus le numéro de la demande (`conversation`), jamais son texte. Une ligne au nom inconnu n'est jamais réservée.
- Réservation à bail comme une réponse (§4.4) : tentative comptée, bail de 5 minutes, issue inscrite (`store::notices`). Le délai d'une reprise est celui que donne le travailleur (lot e1b : le même que pour les réponses) ; un refus définitif clôt la ligne.
- Un balayage (`store::notices::sweep`, au plus `NOTICE_SWEEP_MAX` lignes de chaque sorte) clôt en `unknown_result`, sans renvoi, une annonce dont le bail est échu sans issue ; clôt une annonce aux tentatives épuisées ; annule (`cancelled_at`) une annonce qui n'est pas partie 24 heures après le changement (`NOTICE_MAX_AGE`, depuis `at_us`, sinon depuis la mise en file), parce qu'arrivée trop tard elle tromperait ; annule une annonce dont le lecteur n'a plus à la recevoir. Il rend le nombre de lignes de chaque sorte, que le travailleur journalise en alerte (sans donnée personnelle) : une annonce G5 qui ne part pas doit se voir. La réservation ne prend jamais ces lignes, balayées ou non.
- Lecteur revérifié à la réservation : la personne concernée (même désactivée), ou un administrateur ou propriétaire encore actif. Une mention ou une assignation ne part qu'à l'agent lui-même, encore actif et pas lecteur, et une assignation seulement s'il a toujours la demande : sinon elle est annulée au balayage. Un administrateur désactivé ou rétrogradé après la mise en file ne reçoit plus les annonces de l'équipe.
- Boîte d'envoi : la première boîte activée (même règle que l'empreinte d'audit). Sans boîte activée, le travailleur ne réserve rien. Serveur de la boîte injoignable ou identifiants refusés (erreur `network`, `tls` ou refus à `AUTH`, rendue par l'envoi lui-même : la connexion ne s'ouvre qu'à ce moment) ou secret illisible : l'annonce réservée est rendue sans compter de tentative (`store::notices::release`, reprise une minute plus tard) et le passage s'arrête ; une panne de la boîte n'épuise donc pas les tentatives, seul `NOTICE_MAX_AGE` borne l'attente. Limite : un serveur qui répond par un refus temporaire (4xx) compte, lui, comme une tentative ; au bout de 81 minutes de tels refus, l'annonce est close. Si la base refuse un instant d'écrire « envoyé » juste après l'envoi, la ligne finit en `unknown_result` au bail échu : une fausse alerte au balayage, jamais un second email.
- Mise en service : au premier passage du travailleur, les annonces écrites depuis le lot d1 et restées en file plus de 24 heures sont annulées, pas envoyées. Une alerte du compte mise en file avant le lot e2 n'a pas d'`about` : elle part au compte seulement s'il est administrateur ou propriétaire actif (c'est toujours de son propre compte qu'elle parle, avec le lien de ses passkeys), sinon elle est annulée. Le stock d'alertes de connexion jamais lues depuis P0-T8 est annulé au premier passage, par paquets de `NOTICE_SWEEP_MAX` : le journal porte alors quelques alertes « stale », attendues une seule fois.
- L'adresse et la langue (`agents.locale`) sont relues au moment d'envoyer. L'email (lot e1b) est en texte brut, dans la langue du compte, marqué `Auto-Submitted: auto-generated`, avec `Message-ID: <notice-<ligne>@<domaine de réponse>>`. Il dit ce qui a changé, à « vous » ou à « un membre de l'équipe », et donne un lien, seul sur sa ligne (en arabe, une adresse collée au texte s'afficherait de travers) : la page de l'équipe pour un changement de l'équipe lu par qui la gère, la page des passkeys pour une alerte du compte, l'outil pour le bot et pour la personne concernée par un changement d'équipe, aucun lien pour un compte qui vient d'être désactivé, la page de la demande (`/c/WS-12`) pour une mention ou une assignation, dont le sujet porte aussi le numéro (`Notice::link`). Le conseil final est le même partout, sauf pour une mention ou une assignation : si vous ne l'attendiez pas, prévenez un propriétaire.

### 4.6 Marche parallèle : envoi coupé par boîte (P2-T10a)
- Réglage par boîte, `mailboxes.send_mode` : `live` (valeur de toute boîte, ancienne ou nouvelle) ou `parallel`. Il se change seulement par la commande du serveur `app mailbox-send-mode --address <adresse> parallel [--force]|live` (`store::send_mode`, OPERATIONS §2), jamais par une route ; chaque geste écrit `mailbox.send_mode.changed` au journal d'audit (acteur système, boîte visée, mode avant et après, nombre de réponses retenues), dans la transaction du changement. Le mode déjà en place ou une adresse inconnue sont refusés sans rien écrire. Couper l'envoi (`parallel`) alors que des réponses de la boîte attendent encore (délai d'annulation, relance après une panne) est refusé, avec leur nombre, sauf `--force` : sinon elles seraient retenues pour toujours sans que personne l'ait voulu. Au-delà de `SEND_MODE_HOLD_MAX` (1 000) réponses en attente, refus, avec un message qui dit comment en sortir (OPERATIONS §2).
- En marche parallèle, la boîte est relevée et ses emails traités comme d'habitude, et l'équipe peut répondre ; aucune réponse ne part vers une mosquée ou un fidèle. Quand une réponse arrive au moment où elle partirait (délai d'annulation passé), le travailleur d'envoi la **retient** au lieu de la réserver (`store::send::claim`) : sa ligne d'outbox est arrêtée sans envoi (`cancelled_at` et `held_at` au même instant, contrainte `outbox_held_check`), et le message passe en `held`, un état distinct de « envoyé » et d'« échec ». Aucune trace de remise n'est écrite : rien n'a été présenté au serveur de courrier. La page de la demande l'affiche : « retenue, non envoyée (marche parallèle) » (`reply-held`, FR, AR, EN), sans bouton d'annulation ni de renvoi.
- Concurrence : le changement de mode prend la boîte `FOR UPDATE` avant tout ; le travailleur d'envoi (chaque boîte, dans l'ordre, avant de lire le mode) et la mise en file d'une réponse (sa boîte) la prennent `FOR KEY SHARE`. Une réservation ou une mise en file pendant un changement non validé attend sa fin, puis voit le nouveau mode. La relève prend ses curseurs `FOR NO KEY UPDATE`, compatible avec ce verrou partagé.
- Le travailleur retient au plus `HOLD_BATCH_MAX` (50) réponses par passage (le reste au passage suivant) et écrit pour chacune `reply.held` au journal d'audit (acteur système, le message seulement). La retenue a sa propre transaction, avant la réservation (`store::send::hold`, puis `claim`) : l'audit attend le verrou de la chaîne (2 s au plus) ; s'il échoue, la retenue est remise au passage suivant et la réservation des boîtes en service a lieu quand même (elle ne prend jamais une boîte en marche parallèle). Le changement de mode écrit aussi un `reply.held` par réponse qu'il retient, avant sa propre ligne. Le renvoi d'un résultat inconnu prend la boîte `FOR KEY SHARE`, comme la mise en file. Le renvoi d'un résultat inconnu est refusé en marche parallèle (bouton masqué). Avant d'écrire, l'agent lit près du bouton d'envoi « Marche parallèle : rien ne partira. » (FR, AR, EN), après l'envoi « Réponse enregistrée. Marche parallèle : elle ne partira pas. », et à la fin du délai d'annulation « Délai d'annulation écoulé : réponse enregistrée, elle ne partira pas (marche parallèle) » (au lieu de « partie en file d'envoi »).
- **Une réponse retenue ne part jamais**, ni seule ni au rallumage. La base le garantit, même pour le rôle de l'application : une fois `held_at` posé, ni lui ni `cancelled_at` ne changent (déclencheur `outbox_frozen_columns`), et un message `held` le reste (déclencheur `messages_held_is_final`). Ce rôle peut encore rallumer l'envoi d'une boîte et écrire de nouvelles lignes : un web compromis pourrait faire partir de nouvelles réponses, pas une réponse retenue. Le changement de mode retient, dans sa transaction, toutes les réponses de la boîte qui attendaient encore (dans un sens comme dans l'autre) : rien de ce qui a été écrit avant le geste ne part après lui. Seules les réponses écrites après le passage en `live` partent. Raison : pendant l'essai, la mosquée a déjà reçu la réponse de l'ancien outil ; un envoi tardif ferait un doublon, parfois contradictoire. Une réponse déjà remise au travailleur (bail en cours, quelques secondes) au moment du passage en `parallel` n'est pas touchée et finit son envoi.
- Une réponse retenue ne fait pas avancer la demande : elle ne la passe pas « en attente » et n'exécute pas les actions de macro (elles suivent l'envoi réel, §4.4 et SCHEMAS §6) ; l'agent change le statut lui-même (décision confirmée avec le rapprochement, §4.7).
- Les autres envois de l'outil, boîte en marche parallèle :

| Envoi | En marche parallèle | Pourquoi | Test |
|---|---|---|---|
| Réponse d'un agent (`send_email`) | retenue | elle irait au public | `ac_p2_t10_worker_sends_nothing_for_a_parallel_mailbox` |
| Email canari (P2-T17) | part | de la boîte à la boîte, il ne touche personne ; c'est lui qui prouve, pendant l'essai, que la réception tient | `ac_p2_t10_canary_still_probes_a_parallel_mailbox` |
| Empreinte d'audit (P2-T18) | part | elle va à l'adresse réglée par le propriétaire ; la couper laisserait le journal sans témoin pendant l'essai | `ac_p2_t10_audit_anchor_still_sent_from_a_parallel_mailbox` |
| Annonces à l'équipe (§4.5, dont mentions et assignations) | partent | elles vont aux comptes de l'équipe, jamais au public, et les alertes G5 ne doivent pas se taire | `ac_p2_t10_team_notice_still_sent_from_a_parallel_mailbox` |
| Accusé de réception (§4.2, P1-T16) | pas encore codé ; sera **retenu** | il irait au public | à écrire avec P1-T16 |
| Résumé et notifications par email aux agents (P2-T12) | pas encore codés ; partiront | comme les annonces : vers l'équipe | à écrire avec P2-T12 |

### 4.7 Rapprochement permanent de la boîte et du registre (P2-T10b)
- But : savoir chaque jour, pour chaque boîte, que tout email arrivé dans la boîte a été inscrit au registre des emails reçus (`inbound_emails`) et traité. En service pendant la marche parallèle **et après la bascule** (décision du 14 déc. 2026), quel que soit `send_mode`. Il ne fait que lire la boîte : `EXAMINE` (lecture seule), `BODY.PEEK` ; rien n'est marqué lu, déplacé ni supprimé.
- Tâche `rapprochement` (`jobs::reconcile`) : toutes les heures, pour chaque boîte activée sans rapport abouti depuis 24 h (`RECONCILE_PERIOD`), un rapport. Un rapport impossible est retenté au passage suivant. Lancée dès que les secrets des boîtes sont lisibles, comme la relève. Un passage ne commence plus de boîte après 20 min (`RECONCILE_PASS_BUDGET`) : 50 boîtes injoignables (120 s chacune) ne rendent pas la tâche muette, les suivantes attendent le passage d'après. Les boîtes dues passent dans l'ordre : sans rapport abouti d'abord (la moins récemment tentée en tête), puis le rapport abouti le plus ancien ; une boîte activée sans rapport abouti depuis 26 h (`RECONCILE_OVERDUE`) donne `rapprochement_en_retard`. Deux passages concurrents (deux instances) n'inscrivent qu'un rapport abouti par boîte et par période (verrou consultatif le temps de l'inscription, puis nouvelle vérification, même face au rapport plus récent d'une instance à l'horloge en avance).
- **Période** (`domain::reconcile::window`) : depuis le dernier rapport abouti de la boîte, ou depuis ce qu'il a laissé non vérifié s'il est plus ancien (`open_since` : arrivée, `INTERNALDATE`, du plus ancien email pas encore relevé ; début de la période d'un dossier sauté), moins 2 h (`RECONCILE_OVERLAP`, plus long que la grâce d'une heure : un email arrivé juste avant un rapport est revu par le suivant) ; à défaut depuis son premier rapport (en panne depuis le début) ; 24 h pour un premier rapport. Jamais plus de 72 h (`RECONCILE_MAX_SPAN`) : après une longue panne, ou un dossier sauté ou un email non relevé qui durent, le rapport est marqué `partial` et `/tasksz` rend `rapprochement_incomplet`. Un email pas encore relevé dont la date d'arrivée est inconnue compte comme le plus ancien possible : le rapport suivant repart du plafond, partiel ; la période ne peut pas échouer (une erreur arrêterait le passage de toutes les boîtes).
- **Repère des emails pas encore relevés** (`reconcile_pending`, migration 0067) : chaque rapport abouti garde, par dossier, l'UIDVALIDITY, le plus grand UID et l'arrivée du plus ancien de ces emails. Le rapport suivant reprend ce repère tant que la relève ne l'a pas dépassé (même UIDVALIDITY, dernier UID relevé au moins le sien), **même si ces emails sont sortis de sa recherche** (plus de 96 à 120 h) : la période reste retenue à leur arrivée (donc `partial` au plafond), `pending` compte au moins un, et l'alerte reste. Un dossier listé sous une nouvelle UIDVALIDITY (renuméroté) ne le fait pas tomber : ses anciens UID ne disent plus rien, il garde son arrivée et passe à la nouvelle numérotation, avec le plus grand UID du dossier entier (`UIDNEXT` − 1 lu à l'`EXAMINE`, à défaut le plus grand listé, à défaut 1) : la relève qui reprend la nouvelle numérotation depuis le début ne le fait pas tomber au premier lot, seulement quand elle a tout passé. Le repère tombe tout de suite si le curseur de la relève, lu avec lui, a déjà la nouvelle numérotation et l'a dépassé (pas de fausse alerte d'un jour). Un dossier sauté le garde tel quel. Le repère est relu dans le même instantané que le curseur de la relève, après la lecture de la boîte : une relève qui le dépasse pendant cette lecture ne donne pas de fausse alerte. Un repère arrivé avant le rapport abouti précédent donne `rapprochement_en_attente` **dès le premier constat** (relève bloquée alors que la boîte répond, ou dossier renuméroté que la relève n'a pas suivi). Un dossier sauté retient la période (`open_since`) mais ne donne que `rapprochement_incomplet`, pas `en_attente`.
- **Côté boîte** : pour la réception, et les indésirables quand le dossier est réglé, la recherche `SINCE` du jour UTC qui précède le début de la période (un jour de marge : le serveur compte les jours dans son propre fuseau), puis la date d'arrivée (`INTERNALDATE`) et le seul en-tête `Message-ID` des UID trouvés, et d'eux seuls, par paquets de 200 (`RECONCILE_FETCH_BATCH`, `BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)]`), normalisé comme à la réception (`mail::parse::message_id_of_headers`). Au plus `RECONCILE_MAX_UIDS` (2 000) emails par dossier ; au-delà, rien n'est lu de ce dossier (`too_many`), jamais tronqué en silence : le dossier est sauté, le rapport des autres dossiers est fait et marqué `partial` (une inondation des indésirables ne coupe pas le rapport de la réception).
- **Écart « absent du registre »** (`missing`) : la relève a dépassé l'email (même UIDVALIDITY que son curseur, UID au plus le dernier relevé), il n'a ni ligne ni copie connue de cette boîte sous son UID, et son `Message-ID` n'est celui d'aucun email reçu par cette boîte (`email_meta`, par la demande). Copie connue (`inbound_copies`, migration 0067) : la relève qui revoit un brut déjà inscrit sous un autre UID (dossier renuméroté, copie déplacée d'un dossier à l'autre) l'ignore, mais inscrit son UID ; sans cela, une sonde du canari ou un email sans `Message-ID` revus après une renumérotation passeraient pour perdus. Le `Message-ID` écarte encore la copie dont le brut a changé. Un email après le curseur, ou d'un dossier renuméroté, n'est pas encore relevé (`pending`) : compté, pas un écart. Comparaison lue dans un seul instantané de la base (`REPEATABLE READ`).
- **Écarts du registre**, reçus depuis le début de la période : stocké sans issue depuis plus d'une heure (`unprocessed`, `RECONCILE_UNPROCESSED_GRACE`), rejeté à la relève (trop gros) ou refusé ou en échec au traitement (`refused`). Un email ingéré, doublon ou sonde du canari n'est pas un écart.
- Résultat (`store::reconcile`, migrations 0066 et 0067) : une ligne `reconcile_reports` par rapport (abouti avec ses nombres, le début de sa période `covered_from`, `partial` et `open_since` (plus ancien instant pas encore vérifié, d'où repart le suivant), ou impossible avec un code court : `unavailable`, `auth_failed`, `folder_missing`, `protocol`, `secret_unavailable`) et une ligne `reconcile_pending` par dossier qui a des emails pas encore relevés, une ligne `reconcile_gaps` par écart, au plus `RECONCILE_MAX_GAPS` (200) de chaque sorte (les nombres, eux, sont exacts) : dossier, UIDVALIDITY et UID pour un email absent, identifiant interne de la ligne du registre sinon. **Jamais d'adresse, de sujet, de `Message-ID` ni de contenu** : les `Message-ID` de la boîte ne servent qu'à la comparaison, en mémoire. Rapports de plus de 90 jours supprimés (`RECONCILE_KEEP`).
- Alerte : le dernier rapport d'une boîte porte un écart → `/tasksz` rend `rapprochement_ecart` ; il n'a pas couvert toute sa période (plafond, dossier sauté) → `rapprochement_incomplet` ; il est impossible, ou la tâche n'a pas pu faire son passage → `rapprochement_en_panne`. Le rôle de lecture seule lit les rapports, et les écarts sans UID ni ligne du registre. Le verdict est relu en base à chaque passage (juste après un redémarrage) ; chaque alerte se déclenche au premier constat et s'efface quand le rapport suivant de la boîte est propre (`rapprochement_incomplet` aussi : seul le rapport, gardé 90 jours, en garde la trace). Le journal porte une ligne `ERROR` par rapport à écart ou impossible : identifiant de la boîte, nombres ou code, rien d'autre.
- Un email que la recherche trouve mais dont le serveur ne rend pas l'en-tête reste dans la liste, sans identifiant : si la relève l'a dépassé (§2), c'est un écart.
- Limites dites : un email arrivé et supprimé de la boîte avant la relève n'est vu par personne ; après une renumérotation, les emails refusés ou rejetés de la période sont réannoncés comme `refused` par le rapport suivant (le registre est lu par date de réception, pas par UID) ; au passage de 0066 à 0067, les copies relevées avant 0067 n'ont pas de ligne `inbound_copies` : une renumérotation ou une copie de cette époque peut donner une fausse alerte `missing`, une fois ; un email déplacé garde sa date d'arrivée (`INTERNALDATE`) d'origine sur la plupart des serveurs : déplacé longtemps après, il peut tomber avant la période et n'être jamais comparé ; une alerte `unprocessed` s'efface d'elle-même au rapport suivant si l'email a été traité entre-temps, sans que personne ne l'ait regardée (le rapport reste en base 90 jours) ; le budget d'un passage ne garantit pas le battement pour une boîte extrêmement lente (`limits.rs`) ; une boîte n'a pas de date d'activation : elle est datée par sa création (son identifiant), et une boîte réactivée après plus de 26 h sans rapport donne `rapprochement_en_retard` jusqu'à son premier rapport abouti, au plus une heure ; une boîte toujours derrière le budget d'un passage n'est pas signalée autrement que par `rapprochement_en_retard`, qui suffit ; le repère d'un dossier garde le plus grand UID : tant qu'il en reste un seul pas relevé, l'alerte reste, même si les plus anciens l'ont été ; un email en attente supprimé de la boîte avant la relève laisse un repère orphelin : l'alerte `rapprochement_en_attente` reste jusqu'à ce que la relève dépasse son UID, donc jusqu'au prochain email du dossier (à vérifier dans la boîte : l'email n'y est plus, rien n'est perdu) ; de même, après une renumérotation, un dossier vide laisse un repère orphelin jusqu'au prochain email relevé dans ce dossier, et si le dernier email du dossier a été supprimé avant le rapport, le repère (`UIDNEXT` − 1) attend lui aussi le prochain email ; à l'inverse, avec un serveur qui ne donne pas `UIDNEXT` et un dossier non vide dont aucun email n'est dans la recherche, le repère prend l'UID 1 et tombe dès le premier lot de la relève : l'alerte peut alors s'éteindre avant que l'email en attente soit relevé ; le canari (P2-T17) reste la preuve de bout en bout heure par heure, le rapprochement est le contrôle exhaustif du jour. L'inverse (une ligne du registre dont l'email n'est plus dans la boîte) n'est pas un écart : une personne peut supprimer un email dans la boîte, c'est normal. Le tableau des écarts pour l'administration est P2-T10c.
- Décision du lot (22 déc. 2026) : une réponse retenue en marche parallèle **ne fait toujours pas avancer la demande** (pas de fait `PublicReplyHeld`, ni « en attente », ni actions de macro). Raison : l'essai compare la réception, pas le suivi ; faire comme si la réponse était partie ajouterait un fait et des effets (macros) qui ne doivent jamais se produire sans envoi réel. L'agent change le statut lui-même ; à revoir si l'essai montre une gêne.

## 5. Extraction du texte nouveau

Heuristiques combinées, testées sur le corpus :
- Couper au premier séparateur de citation reconnu : `On … wrote:` ; `Le … a écrit :` ; `El … escribió:` ; `Il … ha scritto:` ; `Am … schrieb:` ; `في … كتب:` ; `بتاريخ … كتب` ;
  `-----Original Message-----` ; `De : … Envoyé : …` (Outlook, aussi `Da: … Inviato: …`) ; blocs `>` en fin de message ; `<blockquote type="cite">` ; `div.gmail_quote` ; `#divRplyFwdMsg`.
- Retirer les signatures : `-- ` standard, « Envoyé de mon iPhone » / « Sent from my … » / « أرسلت من … », seulement si le reste de la ligne ne nomme qu'un appareil connu.
- Si le résultat fait moins de 2 caractères : garder le corps complet (ne jamais afficher un message vide).
- Le corps complet reste toujours accessible : le bouton « ••• » du message montre ce qui suit le texte nouveau (« Signature et message cité ») ou, si le texte nouveau n'ouvre pas le message, tout le texte d'origine (« Afficher tout »). Ce texte n'est jamais mis en forme.
- Garde-fous (P1-T6a, `domain::quote`) : on ne coupe qu'en début de ligne et on ne retire qu'une fin du corps. Un en-tête « Le … a écrit : »
  doit contenir un chiffre (la date) et tenir en 300 caractères ; sur deux lignes, seulement si la coupure tombe autour de l'adresse (Gmail coupe juste après l'adresse, ou juste avant quand le nom est long) et que la 2e ligne n'est pas à elle seule un en-tête ; un en-tête coupé en trois lignes n'est pas reconnu. Le texte nouveau est calculé à la réception : un email déjà reçu garde son découpage.
  Une réponse écrite **sous** une citation marquée `>`, ou entre ses lignes, est gardée, avec l'en-tête et les lignes `>` au-dessus d'elle (audit du 22 déc. 2026, T2) :
  on ne coupe qu'après la dernière ligne `>` suivie d'un texte de la personne (une signature seule n'en est pas un). Un en-tête suivi d'un texte **sans** `>` ne coupe que
  s'il porte une adresse entre chevrons (`<…@…>`) ; sinon c'est une phrase (« Le 12, l'imam nous a écrit : »). « Von meinem … » n'est une signature que si la ligne finit par « gesendet ».
  Une citation **sans marque** (en-tête à adresse, bloc `De : … Envoyé : …` ou « message d'origine » dont le texte ne commence pas par `>`) se retire jusqu'au bout,
  même si elle contient des lignes `>` puis du texte : c'est le cas de nos propres réponses, dont le pied suit le message cité.
  Une ligne « Envoyé de mon … » qui contient un mot inconnu (« Envoyé de mon téléphone hier, sans réponse. ») est une phrase et s'affiche ; une signature d'appareil inconnu aussi.
  **Restent cachés** (rien ne les distingue d'une citation ou d'une signature ; « ••• » les montre) : une réponse sous une citation que la messagerie ne marque pas d'un `>`
  (Outlook, Yahoo), y compris si la personne a effacé le début de la citation marquée et écrit juste sous l'en-tête à adresse, et un texte de 10 lignes ou moins sous une ligne `--`. À l'inverse, une longue ligne citée que la messagerie a coupée sans remettre le `>` fait afficher la citation entière.
- **Email en HTML seul** (audit du 22 déc. 2026, E10 et T5) : sans partie texte, ou si elle est blanche, le corps est le texte tiré du HTML
  **nettoyé** (§6, donc après ses bornes de taille, de balises et de recopies ), 200 000 caractères au plus
  (`mail::html_text`). Un `<blockquote>` y devient des lignes `> `, que les règles ci-dessus reconnaissent. La recherche, l'extrait, l'écran et la
  citation lisent ce corps comme un autre. Un lien n'y garde que son texte : sa destination se voit dans la version HTML. Un HTML refusé par les bornes
  donne son texte brut, sans balise ni citation reconnue (`text_of_refused`), jamais un message vide. Un texte caché par le style du HTML (amorce
  d'infolettre) apparaît dans ce corps. **Non rattrapé** : un email en HTML seul reçu avant cette version reste sans texte (ni recherche, ni extrait, ni
  citation) ; sa version HTML reste lisible. Le relire depuis son brut demanderait une tâche à part.
- Corpus : `fixtures/mail/quotes/` (`*.in.txt` et `*.out.txt`).

## 5bis. Langue de la demande (P1-T13c)

`domain::language::detect(objet, corps, Content-Language)` est pure et sans dépendance. Elle lit ce que la personne a écrit elle-même
(`quote::own_text` : ni citation, ni signature ; les lignes `>` restantes, les adresses et les liens sont écartés), 4 000 caractères au plus.
Règle d'or : **dans le doute, la langue reste inconnue**. Une langue fausse est pire qu'une langue inconnue.

1. **Écriture.** Plus de la moitié des lettres sont arabes : c'est de l'arabe (`ar`), sauf si au moins 3 % de ces lettres n'appartiennent
   pas à l'alphabet arabe (ک ی ے پ چ گ ڪ ږ ڤ… : persan, ourdou, sindhi, pachto, malais) ou si le texte porte deux mots courants du persan
   (`است`, `در`, `از`…) : la langue reste alors inconnue. Les signes de vocalisation ne sont pas des lettres. Plus de la moitié des lettres
   sont latines : étape 2. Sinon (autre écriture, mélange) : inconnue.
2. **Mots courants** (écriture latine) : français, anglais, italien, espagnol, allemand, néerlandais, portugais, turc. La langue retenue a
   au moins 3 mots courants, qui font au moins 20 % des mots du texte, dont 2 mots différents d'au moins 3 lettres, et moitié plus de
   mots courants que la langue suivante. Sinon : inconnue.
3. **Moins de 20 lettres** : inconnue, quelle que soit l'écriture.
4. **Objet.** Le corps décide seul s'il suffit. Sinon l'objet s'y ajoute, sauf celui d'une réponse ou d'un transfert (`Re:`, `TR:`, `Fwd:`,
   `رد:`…), qui n'a pas été écrit dans ce message.
5. **`Content-Language`** : seulement si le texte n'a pas conclu, si l'en-tête nomme une seule vraie langue (pas `und`, `mul`…) et s'il ne
   contredit pas l'écriture (un texte en lettres arabes n'est jamais `en`, un texte cyrillique jamais `ar` ni `fr`). Pour un texte latin
   de 20 lettres ou plus que l'étape 2 n'a pas reconnu, l'en-tête ne peut nommer qu'une langue hors de notre liste : un logiciel de
   messagerie écrit souvent sa propre langue (`en-US`) dans cet en-tête.

Ordre de priorité (`language::resolve`) : langue choisie par la personne (widget, plus tard) > langue détectée > langue du contact > inconnue.
L'agent voit la langue de la demande dans « Détails » et la corrige (P1-T13c3, événement `LanguageChanged` et audit) ; la réception ne
remplace jamais une langue déjà connue, donc jamais une correction.
Les seuils sont dans `domain::limits` (`LANGUAGE_*`). Corpus : `fixtures/language/corpus.txt`, 176 textes inventés, dont 40 qui doivent
rester inconnus (indonésien, suédois, polonais, roumain, bosniaque, albanais, haoussa, wolof, somali, arabe écrit en lettres latines,
russe, persan, ourdou, sindhi, pachto…).

Limites connues : une langue hors de la liste reste inconnue ; un texte très court ou sans mots de liaison aussi (« écran noir
mosquée ») ; deux langues très proches d'une des nôtres peuvent être prises pour elle (galicien pour le portugais, afrikaans pour le
néerlandais) ; un message qui mêle deux langues reçoit celle qui domine ; une réponse écrite sous une citation sans marque `>` n'est pas lue, donc sa langue reste inconnue ; sous une citation marquée, elle est lue sans les lignes `>`.
**À la réception (T13c2).** `mail::parse` appelle `detect` et range le résultat dans `ParsedEmail.language`. Sans partie texte (ou avec une
partie texte vide), le texte est tiré du HTML, coupé à sa première citation (`<blockquote>`) ; un `Content-Language` écrit plusieurs fois
est ignoré. `store::ingest` écrit ensuite, dans la transaction de l'email :
- `messages.language` : la langue de chaque message reçu, quelle que soit sa catégorie ;
- `conversations.language` : fixée **une fois**, à l'ouverture de la demande ou, si elle était inconnue, par le premier message concluant
  du contact (`language::for_request`). Elle ne change plus ensuite : un message dans une autre langue, un tiers qui écrit dans le fil,
  une réponse automatique ou un avis de non-remise (langue d'un logiciel) ne la touchent pas. Un message rattaché par ses en-têtes ou
  son sujet sans preuve de l'expéditeur (§3, `attached_unverified` : ni DMARC `pass`, ni adresse de réponse signée) ne la fixe pas non
  plus : un numéro de demande se devine. Un email relu (doublon) ne change rien.

Effet : l'email envoyé au contact prend les formules de cette langue (§4.1 : français, arabe ; anglais pour une langue sans
traduction ; français si la langue est inconnue). L'agent ne voit pas encore la langue et ne peut pas la corriger (T13c3) ; les
demandes ouvertes avant cette version gardent une langue vide. Limites connues : dans un email en HTML seul, une citation sans
`<blockquote>` ou un texte caché par son style sont lus comme le reste ; aucun événement ne note quand la langue a été fixée.

## 6. Rendu sécurisé du HTML reçu
- `ammonia` avec liste blanche stricte (pas de `style` inline au-delà d'une petite liste, pas de `form`, `input`, `iframe`, `object`, `svg`, `math`).
- Affichage (P1-T6c) dans `<iframe sandbox src="/c/WS-n/m/{id}/html">` **sans** `allow-scripts` ni `allow-same-origin`, repliée par défaut.
  La route vérifie la session et que le message est bien dans la conversation, et répond avec sa propre CSP : `default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none';
  frame-ancestors 'self'; sandbox allow-popups allow-popups-to-escape-sandbox` (enfermée même ouverte directement), `no-store`, `no-referrer`.
- Images distantes bloquées par défaut ; bouton « Afficher les images » qui passe par un proxy interne (pas de fuite d'IP de l'agent, pas de pixel de suivi).
- Liens : `http`, `https` et `mailto` seulement, `target="_blank"` et `rel="noopener noreferrer"` ; le `title` d'un lien est retiré
  (il pourrait afficher une autre adresse), le navigateur montre la vraie au survol. URL relatives refusées.
- Nettoyage (P1-T6b, `mail::html::sanitize`) à la réception (`body_html_clean`) puis de nouveau à l'affichage ; au-delà de 512 Kio ou
  20 000 balises, à l'entrée comme à la sortie, seul le texte s'affiche. Sous cette taille le HTML n'est jamais coupé ; au-delà, un email sans texte écrit garde celui tiré de son HTML. Contrôles bidirectionnels retirés. Images `cid:` retirées jusqu'à P1-T7 (analyse antivirus).

- **Recopies bornées** (audit du 22 déc. 2026, E2) : l'analyse HTML5 recopie dans chaque nouveau paragraphe les balises de mise en forme restées ouvertes ; `n` balises puis `n` paragraphes donnent `n²` éléments, et 30 Kio pouvaient épuiser la mémoire de l'application. Avant l'analyse, `mail::html_copies` majore cette mémoire ; au-delà de `EMAIL_HTML_MAX_COPIED_KIB` (64 Mio), seul le texte s'affiche. Une balise y est comptée ouverte jusqu'à la fin, sauf si tout ce qui la sépare de sa fermeture est exactement équilibré : compter « ouvertes moins fermées » se contourne (fermeture dans un commentaire, un script, une cellule, après 8 blocs). Deux exceptions vérifiées contre l'analyse réelle : un `<a>` mal fermé ne compte plus dès le lien suivant (moins de 8 balises entre les deux, ni tableau ni cellule), et un `svg`, `object`, `select` ou `template` au contenu simple est lu d'un coup, sans effet sur la suite. Une grande infolettre ou un long fil cité restent sous 20 % de la borne (`ac_p1_t6_real_layouts_stay_accepted`).
- **Temps borné** : au plus 256 attributs par balise et 3 000 éléments ouverts les uns dans les autres, sinon texte seul. `mail::html_nest` majore cette profondeur en suivant les fermetures certaines : une balise oubliée dans un bloc qui se ferme ne compte plus. Après une construction qu'il ne sait pas suivre (fermetures croisées dans un tableau, élément `svg`, `object` ou `select` au contenu compliqué…), ce qui était ouvert reste compté : au pire, un email très long et très mal formé s'affiche en texte seul. Le nettoyage se fait hors de la boucle asynchrone, trois à la fois au plus.
- **Résultat stable** : le nettoyage est refait jusqu'à ne plus rien changer (deux fois pour un email ordinaire, cinq au plus, sinon texte seul). Ce qui est gardé est donc accepté tel quel par le nettoyage de l'affichage.

## 7. Corpus de tests (`fixtures/mail/`)

**État (15 déc. 2026).** Le corpus compte 37 fichiers `.eml` écrits à la main (aucun email réel), plus les fils de `threads/` et les cas de `quotes/` et `html/` ; l'attendu est dans `expected-parse.txt` et `expected-category.txt` (pas de `expected.json`). L'outil `tools/anonymize-eml` n'existe pas. Ce qui suit est la cible de P1-T17.

Au moins 100 fichiers `.eml` **anonymisés** + `expected.json` (conversation attendue, texte nouveau attendu, classification attendue) :
Gmail web et mobile, Outlook (desktop, web, mobile), Apple Mail, Thunderbird, Yahoo, clients arabes ; FR, AR, EN, TR, UR, ID, DE ;
UTF-8, Windows-1256, ISO-8859-6, ISO-8859-1 ; quoted-printable, base64 ; transferts, réponses à des transferts, CC multiples ;
auto-réponses de 5 fournisseurs ; DSN de 3 fournisseurs ; boucles ; sujet sans jeton, jeton falsifié, MAC invalide ;
pièce jointe EICAR (antivirus), zip chiffré, docm ; bombe MIME (profondeur), 26 Mio, en-têtes géants ; emails sans `Message-ID` ; email déposé dans les indésirables.
Fils (P1-T5c2b) : `fixtures/mail/threads/NN-*/`, des emails dans l'ordre et `expected.txt` (une étiquette de conversation par email, `mismatch`,
`prev=<étiquette>` pour une conversation liée, `!close` pour fermer). Les adresses signées et numéros s'écrivent `{{reply:A}}`, `{{reply-old:A}}`
(clé précédente), `{{reply-forged:A}}` (autre clé) et `{{number:A}}`, remplacés au moment du test.

**Anonymisation** (`tools/anonymize-eml`, sans IA) : règles déterministes (emails, téléphones, IP, IBAN, URLs à jetons, noms repérés dans les en-têtes `From`/`To`
puis remplacés partout dans le corps), en préservant la structure MIME et les jeux de caractères. Un outil de détection de données personnelles sans LLM
(ex. Microsoft Presidio, à évaluer comme outil externe, pas comme dépendance de l'application) peut compléter les règles. Si ce n'est pas suffisant, un petit
modèle local peut servir en dernier recours. **Chaque fichier est relu par un humain** avant d'entrer dans le dépôt. Seul un membre de l'équipe support
autorisé par l'association extrait et anonymise de vrais emails ; les autres fichiers du corpus sont écrits à la main.
