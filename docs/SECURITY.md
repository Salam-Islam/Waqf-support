# SECURITY — modèle de menaces, contrôles, RGPD, réponse aux incidents

Référentiels : **OWASP ASVS 5.0** niveau 2 partout, niveau 3 pour l'authentification, les sessions, l'audit, l'email et le stockage de fichiers ;
**OWASP Top 10 for LLM Applications (2025)** ; **OWASP Top 10 for Agentic Applications** pour l'usage de Claude Code ; RGPD ; AI Act article 50.
Ce document est **protégé** : Claude Code ne le modifie que sur demande explicite.

## 1. Actifs à protéger
| Actif | Pourquoi |
|---|---|
| Contenu des conversations et identités des contacts | Données personnelles (RGPD), confiance de la communauté |
| Comptes des agents | Accès à tout le reste |
| Capacité d'envoyer des emails au nom de l'association | Phishing, réputation du domaine |
| Procédures « propriété de mosquée » | Prise de contrôle de l'affichage des horaires dans une mosquée |
| Base de connaissances et bot | Désinformation à grande échelle si elle est modifiée : le bot est une surface de diffusion de masse vers le public (§4bis) |
| Clés (DKIM, HMAC, API LLM, stockage) | Usurpation, coûts |

## 2. Modèle de menaces (STRIDE) et contrôles

| Menace | Scénario concret | Contrôles (fichier ou section) |
|---|---|---|
| **S** – usurpation | Email forgé « From: admin@example.org » ; fraudeur se faisant passer pour l'imam ; vol de session agent | DMARC affiché, `suspicious` et `sender_mismatch` (EMAIL §2-3) ; procédure publique de l'association pour les changements d'admin, justificatifs, bot limité au lien (F-SENSITIVE) ; passkeys ; cookies `__Host-` |
| **T** – altération | Article modifié pour donner une fausse procédure ; effacement de traces | RBAC + versions d'articles + relecture ; `conversation_events` en ajout seul ; audit chaîné exporté en Object Lock |
| **R** – répudiation | « Je n'ai pas envoyé cette réponse » | Chaque événement porte l'acteur ; audit inaltérable |
| **I** – divulgation | XSS via un email HTML ; conversation d'un autre utilisateur via le lien de suivi ; données personnelles vers le LLM ; journaux trop bavards | ammonia + iframe sandbox + CSP ; jetons de 128 bits hachés ; masquage IA ; journaux sans contenu |
| **D** – déni de service | Inondation du widget ; bombe MIME ; boucle d'auto-réponses ; facture LLM qui explose | Limites TigerStyle ; preuve de travail ; limites de débit ; budget LLM plafonné ; anti-boucle |
| **E** – élévation de privilèges | Agent qui s'auto-promeut admin ; injection de prompt qui pousse l'IA à agir | Capacités typées ; rôle et droits en plus gérés seulement par une autre personne, un administrateur ne touche ni aux administrateurs ni aux propriétaires, propriétaires nommés par commande du serveur, chaque changement audité et annoncé (§4, G5 à G13) ; IA sans outil |

## 3. Authentification et sessions (ASVS V6, V7 — niveau 3)
- WebAuthn (passkeys) avec `webauthn-rs`, `userVerification=required`, origine et RP ID vérifiés. `residentKey=discouraged`, imposé par
  `webauthn-rs` 0.6.2 : connexion par adresse email d'abord, comme le recommande la bibliothèque (décision du propriétaire, 3 déc. 2026, plan de P0-T8b).
- Codes de récupération : 10, chacun de 128 bits d'aléa (`OsRng`), stockés hachés en SHA-256, usage unique, régénération qui invalide les anciens.
  Un hachage lent (Argon2id) est inutile pour un secret aléatoire et ferait de la vérification (jusqu'à 10 hachés testés) un levier de déni de service.
  Tentatives limitées en débit par IP, par réseau (/24 en IPv4, /48 en IPv6) et par couple (IP, adresse) ; jamais par compte seul, ce qui
  permettrait de bloquer la récupération d'un agent dont on connaît l'adresse (décision du propriétaire du 9 déc. 2026, `docs/DECISIONS.md`, audit M5).
- Identifiant de session : 256 bits aléatoires (`OsRng`), stocké haché (SHA-256), cookie `__Host-sid; Secure; HttpOnly; SameSite=Strict; Path=/`
  (`Strict` plutôt que `Lax`, décision du propriétaire du 3 déc. 2026 : un lien ouvert depuis un email arrive sans session ; après la connexion,
  retour à la page demandée, par un chemin relatif seulement). Rotation à la connexion et à toute élévation ; 12 h d'inactivité ; 7 jours au maximum (réglables par un propriétaire vers le bas seulement, AC-AUTH-7)
  (fonction SQL `session_usable` et contrainte de la migration 0007) ; désactiver un compte révoque ses sessions, le réactiver aussi
  (aucune session ouverte entre-temps ne revient).
- **Une seule garde de session** (`web::session::Signed`, P2-T21) : toute route refuse une requête sans session complète, sauf la liste
  publique ci-dessous. Le test `ac_p2_t21_public_routes_declared` lit toutes les routes du code et les compare à cette liste. En ajouter une
  se décide, une par une :
  - pages et fichiers : `GET /`, `GET /login`, `GET /invitation/{token}`, `GET /static/{file}`, et pour l'outil installé sur un téléphone (P2-T12c)
    `GET /manifest.webmanifest`, `GET /offline`, `GET /sw.js` : ne dépendent que de la langue et du nom de l'outil, sans lecture de la base ni donnée personnelle ;
  - connexion et invitation : `POST /login/options`, `POST /login/finish`, `POST /login/recovery`, `POST /invitation/{token}/options`,
    `POST /invitation/{token}/passkey` ;
  - gestes sans donnée : `POST /logout`, `POST /preferences/language`, `POST /ping` (essai du squelette) ;
  - centre d'aide (P4-T2a), éteint par défaut (404), allumé à l'écran « Site public » (P2-T37a : l'ouvrir au public est réservé au propriétaire ; `help_center` dans la
    configuration ne vaut que jusqu'au premier enregistrement) : `GET /{lang}` (accueil),
    `GET /{lang}/{collection}`, `GET /{lang}/{collection}/{slug}` (article) et `GET /media/{id}` : image servie si une version en ligne la cite, ou
    si la version en marche du bot la montre (P5-T15f, même centre d'aide éteint) ; sinon droit D13 ou D10 (aperçu d'un brouillon, même centre d'aide éteint). Seul le contenu en ligne et dans sa période sort ; le reste donne 404 ;
    `GET /{lang}/search` (P4-T2b ; articles en ligne seulement, `no-store`, `noindex`, mots cherchés jamais au journal) ; `GET /sitemap.xml`
    (404 sauf centre d'aide ouvert au public) ; `GET /robots.txt` (toujours servi ; interdit tout sauf dans ce cas ; ne nomme aucune adresse de
    l'outil). `GET/POST /{lang}/{collection}/{slug}/avis` (P4-T2c) : avis anonyme sur un article en ligne.
  - logo de l'organisation (P2-T35b, accord du propriétaire du 30 déc. 2026) : `GET /logo/{version}` : seulement la copie PNG refaite par `render` et mise en service
    dans `/admin/organisation`, 404 pour toute autre version ou sans logo ; ni l'original ni un logo seulement proposé ne sortent sans session. `noindex`, gardé 5 min, mêmes limites par IP que `/media`.
  - politique de confidentialité (P2-T34) : `GET /privacy/{lang}`, 404 tant qu'un administrateur n'a pas rempli `/admin/organisation` ; ne montre
    que ces champs, destinés au public, et les durées de conservation en vigueur ; mêmes limites que les pages du centre d'aide, `no-store`.
  - formulaire de contact (P3-T1d, P3-T3), éteint par défaut (404), ouvert à l'écran « Site public » (P2-T37a : par un propriétaire seulement ; `widget_enabled` dans la configuration ne vaut que jusqu'au premier enregistrement) : `GET /w/v1/home` (accueil du cadre, P3-T5 : page gardée 10 s en mémoire, qui lit en base, dans les places du public, les bulletins servis, l'existence d'un article et celle d'un bot en marche ; aucun cookie), `GET /w/v1/bot` (parcours du bot, P5-T4, éteint sauf choix à l'écran « Site public » (P2-T37d) ou `bot_source` : bot d'exemple du binaire, sans base, ou version en marche, comparée au journal d'audit avec `app_ro` à chaque changement du pointeur ; cartes des articles en ligne qu'elle montre (P5-T15g), lues dans les places du public et gardées 10 s, aucune si le centre d'aide est éteint ; mêmes limites par IP que le centre d'aide, comptées à part ; rien après une restauration de la base ; aucun cookie ; toute erreur mène au formulaire), `GET /demo` (démonstration du site d'essai, P5-T4d : 404 sans le bot d'exemple ; ni base, ni cookie, ni demande), `GET /w/v1/form` (la page, P3-T2a), `GET /w/v1/button.js` (le bouton, P3-T2b), `GET /w/v1/challenge` (défi
    de preuve de travail), `POST /w/v1/conversations` (demande et 3 fichiers au plus), `POST /w/v1/entries` (P5-T16b : réponses rangées dans une liste, sans demande, ni adresse email demandée, ni fichier ; éteinte avec le formulaire, refusée si la version du bot en marche, ou remplacée depuis moins de 24 h, n'explique pas le chemin suivi), `POST /w/v1/bot/events` (P5-T8a : nombres d'utilisation du bot, sans rien d'une personne ; 404 si le formulaire est fermé, sinon toujours 204, que l'envoi compte ou non ; une écriture à la fois), et `GET/POST /w/v1/track/{token}` (page de suivi : le lien
    secret reçu par email tient lieu d'accès, §4). La réponse à un envoi ne donne ni jeton, ni identifiant, ni numéro de demande.
  - sondes : `GET /healthz`, `GET /readyz`, `GET /tasksz`. Caddy répond 404 au public pour les deux dernières (réseau interne seulement).
  Une session ouverte par un code de récupération n'ouvre en plus que l'ajout d'une passkey (`/passkeys/new` et ses deux `POST`).
  Les routes publiques en `POST` passent aussi le contrôle CSRF (§5). Exceptions, hors CSRF car ni cookie ni session n'y sont lus :
  l'avis du centre d'aide exige `Origin` égal à l'origine publique et `Sec-Fetch-Site` absent ou `same-origin` ; l'envoi du
  formulaire, celui vers une liste, celui des chiffres du bot (sans lui, rien ne compte) et les gestes de la page de suivi exigent un `Origin` égal au nôtre.
- **Corps borné à 64 Kio** (`AUTH_BODY_MAX_BYTES`) sur les `POST` de connexion, d'invitation, d'ajout de passkey et de ré-authentification,
  en plus de la limite générale de 1 Mio : la plupart sont ouverts à tous.
- **Fermer les sessions d'un compte** (P2-T21b) : geste de l'écran Équipe (`POST /admin/team/{id}/sessions`), droit D16, ré-authentification,
  règles G8 et G10. Le rôle et les droits en plus ne changent pas. Toujours écrit au journal d'audit ; annoncé par email si une session
  encore utilisable a été fermée. Chacun ferme ses propres autres sessions par `POST /sessions/others`.
- **Le compte est verrouillé d'abord** : connexion, ré-authentification, code de récupération et changement de passkey prennent le compte
  avant toute session, passkey ou code (`sessions::lock_account`), comme la désactivation et la remise à zéro. Un accès lancé au même moment
  attend, puis voit le résultat : aucune session ne survit à une désactivation. Un code de récupération faux ne prend aucun verrou : une
  attente ne trahit donc pas l'existence d'un compte.
- Ré-authentification (passkey) exigée pour : changer un rôle, exporter des données, effacer un contact, gérer les clés, désactiver l'IA ou une boîte mail.
  Et, depuis le modèle du 17 déc. 2026 (ADR 0020, **Prévu** P5-T14), pour chaque droit marqué « clé » dans SPEC §0 : D3, D11, D12, D16, D19 à D22.
  Et pour les gestes du bot listés au §4bis, avec un jeton lié au geste et à l'empreinte du contenu visé.
- Droits sans session, une seule exception (décision du propriétaire du 16 déc. 2026, P1-T12e3) : quand une réponse est partie
  (après son délai d'annulation), le travailleur d'envoi exécute les actions de macro que son auteur y a jointes, avec les droits du
  compte de l'auteur relus à cet instant (`authn::for_queued_actions` : compte désactivé ou inconnu, rien ne s'exécute). Ces droits ne
  servent qu'à ces actions, une seule fois par réponse, et chaque action s'inscrit au journal de la demande au nom de l'auteur.
- Protection contre l'énumération : réponses identiques que l'email existe ou non.

## 4. Autorisation (ASVS V8)
- Refus par défaut. Capacités typées (ARCHITECTURE §4). Test exhaustif rôle × commande.
- **Rôles et droits** (validés par le propriétaire le 17 déc. 2026, ADR 0020, SPEC §0 ; **Prévu**, P5-T14) : un seul rôle par personne parmi
  quatre emboîtés (`viewer`, `agent`, `admin`, `owner`), plus au plus huit droits en plus sur un agent ; liste fermée de 24 droits, calculés
  par une fonction pure à partir du rôle et des droits en plus, jamais copiés ; test exhaustif 4 rôles × 256 combinaisons × 24 droits.
  Depuis P2-T39, le propriétaire règle 14 de ces droits pour l'agent et l'administrateur (SPEC F-RBAC-6, avec sa clé, audité et annoncé) ;
  D19 à D21 restent à lui seul.
  L'observateur n'ouvre pas les pièces jointes (justificatifs des mosquées). Garde-fous :

| N° | Règle | État |
|---|---|---|
| G1 | Refus par défaut : ce qui n'est pas dans le tableau de SPEC §0 est interdit | Existe |
| G2 | Le serveur vérifie chaque geste ; cacher un bouton ne suffit jamais | Existe |
| G3 | Clé d'accès redemandée pour les gestes marqués « clé » (§3) | Existe en partie |
| G4 | Compte désactivé : tous les droits et toutes les sessions tombent tout de suite | Existe : la requête suivante est refusée. Seul reste : un flux temps réel déjà ouvert (`/events`) relit sa session avant une annonce, toutes les 30 s au plus (`EVENTS_SESSION_RECHECK`). Il peut donc encore dire pendant 30 s environ quelle demande a changé (un identifiant, jamais un contenu), puis se ferme à l'annonce suivante, ou au bout de 5 min s'il est muet |
| G5 | Chaque changement de rôle ou de droit est écrit au journal d'audit et annoncé par email à la personne, à tous les administrateurs et à tous les propriétaires | Existe (`store::team`, `store::notices`, `jobs::notices`, P5-T14d1 et e1 : audit et annonce dans la même transaction, email dans la langue de chaque lecteur quand l'envoi des emails est réglé (note ci-dessous) ; une panne ou un refus temporaire du serveur d'envoi ne la fait jamais abandonner, elle part ensuite avec la date des faits (P2-T40a) ; une annonce qui ne partira pas (refus définitif, résultat inconnu, lecteur qui n'a plus à la recevoir, ou plus de 24 heures avant la toute première annonce partie) est close et signalée au journal) |
| G6 | Si un propriétaire coche le délai de sécurité (**éteint par défaut**, décision du propriétaire du 30 déc. 2026 ; de 1 à 168 heures, P5-T17b), aucun geste à clé d'accès du bot pendant ce délai après la création du compte, un changement de rôle, un droit en plus coché, l'ajout d'une clé d'accès ou l'usage d'un code de secours | Existe pour tous ces gestes, côté serveur (`store::bot_key`, `agents.security_changed_at`, P5-T3c) et à l'écran, qui dit la fin du délai avant de demander la clé (P5-T5c, P5-T6). Ne s'applique pas aux gestes de l'équipe (D16), décision du propriétaire du 19 déc. 2026 : ré-authentification par passkey et emails G5 à la place |
| G7 | Les tâches automatiques (réception, envoi des emails) ont leurs propres droits et ne passent par aucun rôle | Existe |
| G8 | Personne ne change son propre rôle ni ses propres droits | Existe (`rights::may_change` appelé par `store::team`, P5-T14d1 ; base : `agent_grants_not_self`) ; appelé par les gestes de l'écran Équipe (P5-T14d2b) |
| G9 | Un propriétaire n'est nommé ou retiré que par une commande lancée sur le serveur, écrite au journal et annoncée par email aux autres propriétaires ; la commande refuse de retirer le dernier | Existe en partie (`app owner-add`, `owner-remove`, P5-T14b2 : audit et annonce écrite dans l'outbox, envoyée par `jobs::notices` quand l'envoi des emails est réglé (note ci-dessous) ; tient au code : `app_rw` peut modifier `agents`) |
| G10 | Un administrateur ne peut ni nommer, ni modifier, ni désactiver un administrateur ou un propriétaire | Existe (`store::team` pour modifier et désactiver, rôles de l'auteur et de la cible relus sous verrou, P5-T14d1 ; invitation par `store::team::invite` avec la même règle, écran Équipe, P5-T14d2b3) |
| G11 | Après un arrêt du bot pour « compte à risque », seul un administrateur ou un propriétaire relance ; D12 donné à un agent ne suffit pas | Existe (`store::bot_live::resume`, P5-T14c2b) |
| G12 | Une page « Qui peut quoi » montre chaque personne, son rôle, ses droits en plus avec leur date de fin et sa dernière connexion, pour la revue trimestrielle des accès (§15) | Existe (`/admin/team`, P5-T14d2a) |
| G13 | S'il ne reste qu'un propriétaire actif, un avertissement s'affiche aux propriétaires et aux administrateurs jusqu'à ce qu'un deuxième soit nommé | Existe : sur `/admin/team` (P5-T14d2a) et en haut de `/admin` (P1-T22p), avec un avertissement à part quand il n'en reste aucun ; pas sur la liste des demandes |

« Envoi des emails réglé » (P2-T37b) : l'envoi s'allume à l'écran « Envoi des emails », par un propriétaire. Une fois réglé là, « Rien » arrête
ce qui part aux personnes, pas les annonces à l'équipe. `send_replies` dans la configuration ne vaut que jusqu'au premier enregistrement, sauf
`send_replies = false`, un verrou que l'écran ne lève pas et qui arrête tout, annonces comprises. Une adresse publique changée arrête tout aussi,
jusqu'à une nouvelle confirmation.

- Un droit en plus retiré, ou arrivé à sa date de fin (D11 et D12 seulement, 1 à 90 jours ou sans fin), tombe dès l'action suivante ; il ne
  se donne pas en cascade et ne dispense ni du délai de sécurité, s'il est coché, ni de la deuxième personne.
- Pourquoi le serveur pour les propriétaires : si un propriétaire pouvait en nommer un autre depuis l'application, le voleur d'un seul compte
  de propriétaire pourrait écarter tous les autres. L'accès au serveur est une deuxième barrière, gardée par une clé distincte ; c'est aussi la
  porte qui crée le premier compte et rétablit un propriétaire qui a perdu ses clés d'accès et ses codes de secours.
- **Accès perdu ou compte volé** : `app agent-reset --email <adresse>`, lancée sur le serveur seulement, jamais par un écran
  (`store::access_reset`, SPEC F-AUTH-7). Elle vaut pour tout rôle. En une transaction, elle supprime les passkeys, les codes de récupération
  et les invitations en cours envoyées par ce compte, et ferme toutes ses sessions. Elle affiche une seule fois, jamais dans les journaux, un
  lien à usage unique valable 1 heure. Ce lien suit les règles d'un code de récupération : session de 15 min qui ne sert qu'à ajouter une
  passkey, mêmes limites, même alerte. Elle est écrite à l'audit (`agent.access.reset`) et annoncée à la personne, aux administrateurs et aux
  propriétaires. Un compte désactivé est refusé et le reste ; désactiver un compte annule son lien. Marche à suivre : `OPERATIONS.md`.
- Les jetons de suivi du widget ne donnent accès qu'aux messages **publics** d'une seule conversation, révocables, expirant 90 jours après la dernière activité.

## 4bis. Bot et éditeur du bot (ajouté le 15 déc. 2026, ADR 0016, détails dans BOT.md)

Le bot parle au public au nom de l'association, pour moitié en arabe : un compte de rédacteur volé pourrait y diffuser un faux lien ou un faux
numéro. Les règles ci-dessous s'ajoutent au §3 et au §4.

- **Gestes à clé d'accès** : mettre en ligne, mettre en ligne une correction, retirer un sujet, revenir à une version, donner son accord
  (rédacteur ou administrateur) ; relancer le bot, importer, exporter, caviarder une version (administrateur seul). Le jeton de
  ré-authentification existant (`ReauthPurpose` : gestes du compte, gestes de l'équipe, effacement d'une personne) est **étendu** : une valeur par geste du bot, et l'empreinte du contenu
  visé dans ce qu'il couvre. Un jeton émis pour un geste ou une empreinte est refusé pour un autre. L'empreinte est recalculée dans la
  transaction de mise en ligne : un texte de la bibliothèque changé entre la relecture et la signature fait échouer la mise en ligne.
  Depuis le 17 déc. 2026 (ADR 0020) : rédacteur = agent avec D10 et D11 ; la relance peut être confiée à un agent par le droit en plus D12
  (clé d'accès, date de fin possible), sauf après un arrêt pour « compte à risque » (G11).
- **Délai de sécurité, en option** (éteint par défaut : rien n'attend ; décision du propriétaire du 30 déc. 2026, voir « Réglages des protections »). Coché : aucun geste à clé d'accès du bot, ni accord, pendant ce délai écoulé après l'ajout d'une clé d'accès, l'usage
  d'un code de récupération, la création du compte, un changement de rôle ou un droit en plus coché. Coché ou non, chacun de ces événements alerte le
  titulaire, les administrateurs et les propriétaires (G5, G6 au §4, qui étend ce délai à tous les gestes à clé).
- **Deuxième personne, en option** (décision du propriétaire du 2 janv. 2027, P5-T17c, qui remplace la valeur de départ de V1) : `jamais` par défaut ;
  au choix `changements à risque sauf si un administrateur ou un propriétaire publie`, `changements à risque` ou `toujours` (voir « Réglages des
  protections »). Un choix déjà enregistré à l'écran, ou écrit dans `config.toml`, reste. **Risque accepté** : qui tient un compte qui a le droit de
  publier, et sa clé d'accès, met seul en ligne un lien trompeur ; restent la clé, la relecture, l'email à l'administration, le journal, le retour arrière et l'arrêt d'urgence. Changements à risque : lien ajouté ou modifié, demande d'identifiant ajoutée ou modifiée, sujet délicat touché ou dont
  la marque est retirée, langue ajoutée ou retirée, retour à une version autre que la précédente. L'accord vient d'un autre rédacteur ou
  administrateur, hors blocage, que le demandeur n'a ni créé ni promu ; il vaut pour une empreinte précise et toute modification l'annule. Les
  chemins courts (correction seule, retrait d'un sujet) y sont soumis.
- **Arrêt d'urgence** : tout agent, sans clé d'accès, motif en liste fermée ; un deuxième arrêt du même compte en 24 heures exige sa clé
  d'accès. Relance par un administrateur, ou par un agent qui a le droit en plus D12 (hors arrêt pour « compte à risque », G11), après
  lecture de la différence, clé d'accès liée à l'empreinte de la version désignée. Au moins deux administrateurs actifs, sauf pour qui peut
  mettre en ligne seul un changement à risque (P5-T17) : une personne seule n'a pas de deuxième administrateur.
- **Réglages des protections** (P5-T17, demande du propriétaire du 27 déc. 2026, `/admin/settings#bot`, `domain::bot_rules`, `store::bot_rules`) :
  une association peut n'avoir qu'une personne, ou séparer les droits ; elle règle donc le délai de sécurité et la deuxième personne à l'écran.
  - **Qui** : un propriétaire (D20), avec sa clé d'accès, et jamais depuis un compte lui-même bloqué. Un administrateur (D17) lit ces réglages et
    annule sans clé un assouplissement en attente : annuler ne fait que protéger.
  - **Délai décoché (valeur de départ, installations existantes comprises, migration 0181)** : tout changement de ces réglages vaut tout de
    suite. Restent la clé d'accès redemandée à chaque geste, l'email à l'administration, le journal, la relecture, l'accord d'une deuxième
    personne s'il est choisi, et l'arrêt d'urgence. **Risque accepté par le propriétaire** (30 déc. 2026) : qui tient le compte et la clé d'accès d'un
    propriétaire baisse l'accord et publie aussitôt ; l'alerte et l'arrêt du bot viennent après, pas avant.
  - **Délai coché (de 1 à 168 heures)** : un compte volé ne baisse pas une protection pour publier aussitôt. Resserrer vaut tout de suite ;
    assouplir, raccourcir le délai ou le décocher attend le délai en vigueur. Redemander la même chose n'avance pas la date.
  - **Trace** : une ligne au journal par réglage (ancienne valeur, nouvelle, attente ou non), une par attente annulée ou remplacée ; un email à
    chaque administrateur et propriétaire actif, quand l'envoi des emails est réglé (note sous le tableau G) ; et, sans dépendre de l'email, une phrase avec un lien sur les
    pages du bot tant que l'assouplissement attend, pour qui peut l'annuler.
  - Délai coché : un accord donné moins longtemps après un changement de compte que le blocage d'aujourd'hui ne compte pas, même si le blocage était plus court ce jour-là.
  - Base restaurée (X39) : un assouplissement demandé dans la sauvegarde, même arrivé à sa date, est retiré (un délai décoché ainsi se recoche), avec journal et alerte ; il a pu être annulé depuis.
  - La signature vaut pour un réglage sensible (`SensitiveSettings`), pas pour les valeurs demandées, comme pour les durées de conservation ;
    l'attente et l'annulation couvrent ce cas.
  - Une valeur illisible en base arrête le geste ; elle ne vaut jamais « pas de protection ».
  - Limite acceptée, délai coché : l'attente ne protège que si une personne prévenue agit. Dans une association d'une seule personne, l'alerte n'arrive qu'à
    elle. Un voleur qui tient la clé d'accès d'un propriétaire peut aussi désactiver les administrateurs depuis l'écran Équipe, avant ou après
    sa demande ; ils reçoivent alors l'email de leur désactivation (G5), qui doit suffire à donner l'alarme. Un second propriétaire, que
    l'écran ne peut pas retirer (G9), garde le pouvoir d'annuler : en avoir deux est le vrai remède.
- **Sites autorisés** (P2-T37c, `/admin/links`) : hôte et début de chemin, seuls sites que les réponses et le bot peuvent citer, et que peut viser le
  déclencheur d'un parcours (`AllowedLinks::pages` ; refusés à la saisie, puis de nouveau à la mise en ligne, P5-T12a). Réservés au propriétaire,
  avec sa clé d'accès, à une page de confirmation qui montre ce qui s'ajoute et se retire ; ligne au journal et email à chaque administrateur et
  propriétaire. La liste est relue en base à chaque contrôle : une liste illisible refuse, jamais « tout est permis ». Sans enregistrement, `allowed_links` du serveur vaut.
  - Limite acceptée (décision du propriétaire du 30 déc. 2026) : aucune attente, sauf si le délai de sécurité est coché. Un compte administrateur
    volé ne peut pas élargir la liste ; un compte de propriétaire volé, avec sa clé, le peut, et l'email aux autres est alors l'alarme, si l'envoi des emails est allumé.
- **Bot montré au public** (P2-T37d) : montrer la version en ligne est au propriétaire ; la cacher, à un administrateur aussi. Le geste ne met rien en
  ligne : seule paraît une version déjà signée d'une clé d'accès et contrôlée avec le journal d'audit ; il laisse une ligne au journal. Ses langues
  font partie de cette version signée. Un site d'essai écrit `bot_source = "off"` ou `"example"` au serveur : aucun écran ne peut alors y montrer le vrai bot.
- **Configuration du serveur, pas l'écran** : coordonnées officielles, langue source. Un compte volé, même
  administrateur, ne peut pas les élargir. Un réglage inconnu ou une liste vide empêchent le démarrage.
- **Contenu** : liens stockés en parties et reconstruits par le serveur ; coordonnées refusées sur une copie repliée du texte ; caractères de
  contrôle, de direction et invisibles refusés ; tous les textes affichés comme du texte ; le composant de parcours ne contient aucune fonction
  d'insertion de HTML et revérifie protocole et hôte avant d'afficher un lien.
- **Aperçu** : cadre isolé, sans session ni réseau ; la page de relecture ne charge aucun script du composant.
- **Intégrité** : versions en ajout seul pour le rôle SQL de l'application (seul le caviardage par une fonction réservée efface des textes) ;
  empreinte de chaque version inscrite à l'audit chaîné et comparée au chargement ; en cas d'écart, ou d'un site sorti des listes, le bot
  s'arrête avec une alerte, rien n'est retiré en silence ; après une restauration de la base, le bot démarre arrêté.
- **Quota** : 20 mises en ligne par compte sur 24 heures écoulées (retour à la version précédente et retrait d'un sujet hors quota).
- **Confidentialité** : adresse publique aveugle à la session ; la page publique du site d'essai ne sert que le bot d'exemple, et un vrai bot
  importé là (décision du propriétaire, 26 déc. 2026) ne se lit qu'après connexion ; le dépôt public ne contient que le bot d'exemple (test) ; aucun texte du bot, aucune note ni saisie dans les journaux, l'audit, les
  erreurs publiques ou les emails ; export réservé à l'administrateur, tracé, jamais mis en cache.
- Limite connue : un site autorisé peut lui-même héberger une redirection ou une page écrite par un tiers ; la liste ne doit contenir que des
  adresses tenues par l'association.
- Les lots P5-T3b, c, d, P5-T4b, P5-T5c, P5-T6a, b, c, e et P5-T8a passent une relecture de sécurité séparée.

## 5. Web : en-têtes, CSRF, XSS (ASVS V3, V4, V5)
- CSP (inbox et centre d'aide) : `default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types htmx`
  (seule la politique Trusted Types « htmx » peut être créée ; décision de Bello du 2 décembre 2026).
  htmx 4 n'évalue aucun code : l'extension `waqf-htmx.js` refuse `eval` (`hx-on`, `js:`) et n'exécute jamais un script reçu ; l'extension `hx-csp` n'est pas utilisée (elle exige des nonces).
- Page du formulaire du site (P3-T2a, ADR 0024), montrée dans un cadre (iframe) : le site hôte ne peut ni lire ce qui est tapé, ni envoyer à sa place.
  CSP propre : `default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; connect-src 'self'; base-uri 'none'; form-action 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; frame-ancestors 'self' <sites de widget_origins>`.
  Le parcours du bot (`GET /w/v1/bot`, P5-T4a) porte ce formulaire en dernier écran, donc la même CSP (P5-T15c) : les réponses du visiteur restent en mémoire de la page jusqu'à l'envoi, leurs champs sont hors du formulaire et sans nom (rien dans une adresse), l'historique ne garde qu'un numéro, et elles s'affichent par `textContent`. Sans formulaire (démonstration, langue non servie), il a la CSP de l'accueil. Un parcours qui montre une image (P5-T15f, ADR 0027) a `img-src 'self' data:` : seules les copies refaites par `render` sortent, à `/media/{id}`, et seulement tant qu'un article en ligne ou la version du bot en marche les montre.
  Quand l'organisation a un logo en service (P2-T35b), et seulement alors, les pages du cadre qui le montrent (formulaire, accueil, parcours du bot) ont aussi `img-src 'self' data:`, pour `/logo/{version}`. Sans logo ni image, `img-src data:`.
  Avec l'accueil du cadre (`GET /w/v1/home`, P3-T5 ; un script qui transmet Échap au bouton : `default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; base-uri 'none'; form-action 'self'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; frame-ancestors 'self' <sites de widget_origins>`), seules pages de l'outil qu'un autre site peut montrer ; `widget_origins` : 20 origines exactes au plus, joker et séparateurs de CSP refusés au démarrage.
  Elle est servie par l'origine de l'outil, comme la page de suivi, sans sous-domaine à part : elle ne montre rien de ce qui est reçu, n'insère aucun
  HTML et ne lit aucun cookie. Elle ne pose pas de cookie et **ne stocke aucun jeton ni aucune donnée**, ni chez elle, ni côté site hôte (ni `localStorage`, ni `sessionStorage`).
  Le lien de suivi n'est envoyé que par email (SPEC F-WIDGET-4), ce qui prouve que le demandeur contrôle l'adresse.
- Aperçu du bot pour l'équipe (P5-T5b, `GET /bot/preview`, droit D8), dans un cadre à côté du dessin : session vérifiée, `no-store`, `sandbox` sans `allow-same-origin` dans l'en-tête et sur
  le cadre, donc une origine à part, sans cookie, qui ne peut lire ni l'éditeur ni la session. CSP propre : `default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; frame-ancestors 'self'; sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox`.
  Rien ne s'envoie. Les images encore privées sont écrites dans la page (8 Mio en tout), jamais rendues publiques ; 4 aperçus préparés à la fois.
- Bouton du formulaire (P3-T2b, `GET /w/v1/button.js`) : seul fichier qu'un autre site peut charger (`Cross-Origin-Resource-Policy: cross-origin`, pour lui
  seul). Il s'exécute dans la page du site hôte, qui nous fait donc confiance ; il n'y lit que la langue, n'insère aucun HTML, ne stocke rien et n'obéit
  qu'aux quatre messages sans donnée de son propre cadre (fenêtre et origine vérifiées). Un script piraté du site hôte peut toujours imiter le bouton ou
  le remplacer par un faux formulaire : aucun cadre n'en protège.
- `Strict-Transport-Security: max-age=63072000; includeSubDomains; preload`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: strict-origin-when-cross-origin`,
  `Permissions-Policy` restrictive (micro : voir la ligne suivante), `Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Resource-Policy: same-site` (sauf le bouton ci-dessus).
- Micro (P1-T25d) : `microphone=(self)` seulement sur les pages qui portent « Parler » : session valide, droit de répondre, voix installée et allumée ; `microphone=()` partout ailleurs (lecteurs, connexion, formulaire, bot, centre d'aide, fichiers). Le navigateur demande encore l'accord de la personne, et le script n'ouvre le micro qu'à l'appui. `POST /parole/voix` : session, droit de répondre et jeton CSRF vérifiés, 15 s de WAV au plus (`VOICE_CLIP_MAX_BYTES`), une voix à la fois.
- Pages publiques du centre d'aide (P4-T2a) : ni cookie, ni script exécuté. Limites (`domain::limits`) : 120 pages et 600 images par minute et
  par IP, 1 200 et 6 000 par réseau ; 4 lectures de la base à la fois ; 8 images envoyées à la fois au public, dont 4 au plus par réseau, et 4
  de plus réservées à l'aperçu de l'équipe, chacune en 30 s au plus ; 2 recherches à la fois, 100 caractères et 20 réponses au plus ; accueil,
  collections et plan du site gardés 10 s en mémoire ; 2 rendus à la
  fois. Au-delà : 429 ou 503, avec `Retry-After`.
- Avis (P4-T2c) : corps de 8 Kio, 10 par heure et par IP hachée, 100 par réseau ; 100 000 avis au plus, 180 jours sans réglage (§7) ; commentaire jamais au journal.
- Fichier du bot importé (P5-T3f, `POST /bot/import`) : droit D22 vérifié avant de lire le corps, clé d'accès pour l'empreinte des octets reçus ; 4 Mio au plus, mêmes places et mêmes délais que les fichiers d'une réponse ; refus en bloc, sans valeur du fichier dans la réponse ni le journal.
- Image envoyée par l'éditeur d'article (P4-T1f3b, `POST /kb/images`) : droit D13 ou, pour le bot, D10 (P5-T15f), session vérifiée avant de lire le corps ; type jugé par les octets,
  ni nom ni type du fichier reçus ; 10 Mio au plus, 3 envois à la fois avec les fichiers des réponses ; seule la copie PNG reconstruite par `render`
  (8 Mio au plus) est servie, jamais l'original ; 1 000 images et 2 Gio en tout ; jamais citée, effacée après 30 jours.
- Envoi vers une liste (P5-T16b) : même preuve de travail à usage unique, même délai, même taille de texte et mêmes limites de débit que le formulaire, comptées à part : remplir une liste ne ferme jamais le formulaire. Rien n'est écrit sur un refus ; la réponse ne donne aucun identifiant ; ni réponse, ni IP en clair dans les journaux ; 50 000 entrées par liste.
- Formulaire de contact (P3-T1d, P3-T3d) : preuve de travail à usage unique, jugée avec le nombre et le poids des fichiers avant d'en recevoir
  un seul octet ; corps JSON de 64 Kio en 10 s ; 10 envois par 10 min et par IP, 60 par réseau ; 120 demandes admises par heure en tout, 30 par
  réseau. Fichiers : 10 Mio par demande, 6 envois à la fois (2 par réseau), coupés après 15 s sans octet ou 3 min ; 300 Mio par jour, 60 par
  réseau ; format jugé par les octets. Compteurs en mémoire : un redémarrage les remet à zéro.
- Page de suivi (P3-T3b) : ni script ni cookie, `no-store`, `noindex` ; adresse de la personne jamais affichée ; le journal des requêtes garde le
  modèle de la route, jamais le jeton. Lien inconnu, échu ou révoqué : même 404. Ouvrir le lien ne change rien (les antivirus l'ouvrent) ;
  seul un geste confirme l'adresse, pour cette demande. 60 requêtes par 10 min et par IP, 300 par réseau ; 10 réponses par heure et par demande.
- CSRF : jeton synchronisé (en-tête `HX-CSRF` envoyé par htmx) **et** vérification d'`Origin`/`Sec-Fetch-Site` sur toute requête qui modifie un état.
- CORS : aucune route n'en ouvre, sauf `GET /static/{file}` (`Access-Control-Allow-Origin: *`, sans `Allow-Credentials`, P5-T5b) : feuilles de style, polices, icônes et scripts, publics, sans
  cookie et les mêmes pour tous. L'aperçu du bot, d'une origine à part, ne peut sinon ni vérifier leur empreinte ni charger les polices. Aucune donnée ne passe par là. Le formulaire envoie à sa propre origine (P3-T2a).
- Askama échappe automatiquement ; `|safe` est interdit sauf sur du HTML sorti d'`ammonia` (règle vérifiée par un test qui scanne les templates).

## 6. Fichiers et emails (ASVS V5, V12)
- Voir EMAIL §6 pour le rendu. Pièces jointes servies **par l'outil lui-même**, sans domaine ni DNS de plus, pour qu'une autre association déploie l'outil sans rien configurer (décision du propriétaire du 21 déc. 2026, qui remplace le domaine distinct `files.…` et l'URL signée de 5 min). L'isolement vient de la réponse : `Content-Security-Policy: sandbox; default-src 'none'; frame-ancestors 'none'` (le navigateur traite le fichier comme une origine opaque, sans accès aux cookies ni à la page de l'outil, même ouvert seul), `nosniff`, `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, session obligatoire et droit D2 (l'observateur reçoit 403).
  - **Copie reconstruite** (image, ou première page d'un PDF, redessinée par le service isolé `render`, P1-T7c1 et P1-T7b3 : pixels seuls, ni script, ni lien, ni fichier joint) : `Content-Type: image/png`, `Content-Disposition: inline`, contenu revérifié comme PNG avant l'envoi.
  - **Vignette de l'aperçu** (tirée de cette copie par `render`, audit R3) : `Content-Type: image/jpeg`, `Content-Disposition: inline`, contenu revérifié comme JPEG avant l'envoi (sinon la copie est servie), mêmes droit et en-têtes que la copie ; effacée avec elle.
  - **Original** (P1-T7c2) : seulement si l'antivirus l'a dit sain, toujours `Content-Type: application/octet-stream` et `Content-Disposition: attachment` (jamais affiché dans le navigateur), geste journalisé avant l'envoi (`attachment.downloaded`, sans le nom du fichier ; sans cette ligne, rien ne part). Un format hors de la liste fermée (programme, archive, document bureautique) reste fermé même dit sain. Un fichier infecté perd aussi sa copie et sa vignette.
  - **Page d'un PDF** : refusée si le fichier a un mot de passe, si une image, une police non latine ou un morceau du dessin est illisible ou absent, ou si le dessin dépasse 10 s ou 1,5 Gio (le processus s'arrête, la pièce est « illisible »). `hayro` ne signale pas tout (formulaire rempli sans dessin de ses champs, fichier ou photo coupés, dessin imbriqué illisible) : l'écran dit donc « première page seulement, peut-être incomplète », et l'original fait foi. Les PDF passent après les images : une série de PDF piégés les retarde d'un lot (20 PDF, 10 s chacun) au plus, à chaque passage.
- Images téléversées dans la KB : réencodées (suppression EXIF et polyglottes), taille bornée.
- ClamAV (P1-T7c2, option de la pile) : signatures cherchées toutes les heures. On échoue en mode fermé : sans antivirus, `clamd` arrêté ou muet, signatures absentes ou vieilles de plus de 7 jours, fichier analysé en partie seulement ou chiffré, l'original n'est **pas** téléchargeable. Seule la réponse exacte `stream: OK` ouvre.
  - Un avis (`attachments.antivirus`) ne change plus une fois donné : l'application ne peut pas rouvrir un fichier refusé (déclencheur). Seul « infecté » peut remplacer un autre avis. L'original est relu et son empreinte revérifiée à chaque téléchargement.
  - Isolement : `clamd`, qui lit des fichiers hostiles, n'a ni réseau, ni secret, ni accès à la base ou aux emails ; `app` ne le joint que par un socket Unix. `freshclam`, seul à sortir (HTTPS et DNS, pont filtré `waqf-av`), ne voit ni fichier ni socket.
  - Limites : un fichier dit sain n'est pas réanalysé quand les signatures changent (mais il se ferme si le même contenu, reçu de nouveau, est reconnu) ; l'export des données d'une personne, réservé à l'administration, contient les fichiers tels que reçus, avec l'avis de l'antivirus dans le JSON ; si l'antivirus reste arrêté, seule une ligne `WARN` le dit ; un `clamd` compromis pourrait dire sain un fichier infecté. une archive chiffrée cachée derrière un en-tête PDF est dite saine (essayé ; un vrai PDF ou zip à mot de passe, lui, reste fermé). Un antivirus ne reconnaît que ce qu'il connaît : le poste de l'agent garde le sien.
- **Mot de passe d'envoi refusé par le serveur SMTP** : un seul essai pour toute la boîte, réponses, accusés de réception et annonces à l'équipe ensemble
  (`store::send::refusal`) ; le reste attend son issue sans se connecter. Relances après 1, 5, 15 et 60 min, puis une fois par heure et par
  boîte, même quand une autre ligne prend le relais : un mot de passe faux ne martèle pas le serveur. Limite : le contrôle se fait juste avant
  l'envoi, sans verrou, donc au plus deux connexions si une réponse et une annonce arrivent à échéance au même instant (l'empreinte et la sonde, ci-dessous, peuvent
  de même tomber sur cet instant). Une réponse attend 24 heures environ (`OUTBOX_HOLD_MAX`), puis passe en échec et la
  demande revient à l'équipe ; une annonce de sécurité attend sans limite (exception au §4, G5), un avis de demande aussi sauf délai réglé par l'organisation (EMAIL §4.5) ; un accusé de réception est abandonné après 24 heures (`ACK_MAX_AGE`). Limite
  acceptée : si l'équipe répond avant qu'un accusé refusé soit relancé, `envoi_bloque` peut rester allumé jusqu'à cet abandon, même le mot de
  passe corrigé.
  L'empreinte d'audit et la sonde du canari n'essaient pas non plus pendant cette attente. Sans réponse ni annonce en file, elles essaient chacune
  une fois par heure au plus.
  L'exploitant est alerté par le journal d'erreurs (jamais le mot de passe) et par `envoi_bloque` dans `/tasksz`. `envoi_bloque` ne dit rien quand
  seules la sonde du canari ou l'empreinte sont refusées : leur propre alerte reste (`canari_perdu`, `empreinte_en_panne`). Une sonde retenue
  compte comme perdue : `canari_perdu` sonne alors comme une panne de réception, alors que c'est l'envoi qui attend.

## 7. Données personnelles (RGPD)

| Donnée | Durée par défaut (à valider par l'association) | Ensuite |
|---|---|---|
| Email brut (.eml) | 90 jours | Suppression du blob (le texte reste dans la conversation) |
| Emails dans la boîte mail (réception) | 24 mois après leur arrivée (réglable, P2-T16) | Déplacement dans le dossier d'archives de la même boîte ; **pas de suppression** (choix du propriétaire, 30 déc. 2026) |
| Conversations et messages | Gardés ; **option décochée au départ** : 24 mois (réglable, 6 à 120) après la fin de toutes les demandes de la personne (P2-T8b5, choix du propriétaire, 30 déc. 2026) | Anonymisation : contact effacé, textes supprimés ; restent numéro, dates, langue et étiquettes |
| Pièces jointes reçues | 90 jours après la réception (réglable, P2-T40b) | Suppression du contenu ; le nom et la taille restent |
| Fichiers envoyés | 12 mois après la clôture (réglable, P2-T8a) | Suppression du contenu ; le nom et la taille restent |
| Idée envoyée par le bot vers une liste | email : 24 mois après l'envoi ; l'idée : 36 mois après qu'elle est faite ou écartée (réglables, P2-T40b) | Suppression |
| Signalement du bot traité, avis sur un article | 366 jours, 180 jours (réglables, P2-T40b) | Suppression |
| `ai_runs` (sorties masquées) | 12 mois | Suppression |
| Voix d'un membre de l'équipe (« Parler », P1-T25d) | Le temps de l'appel, en mémoire (30 s au plus) | Rien n'est écrit ni journalisé, ni le son ni le texte ; au serveur du modèle de ne rien garder non plus |
| Journaux techniques | 30 jours | Rotation |
| Traces d'accès en base : sessions finies, invitations expirées (utilisées ou non) | 30 jours après leur fin (`ACCESS_TRACE_KEEP`) | Suppression, un passage par heure (`jobs::access_purge`) ; la session vue le plus récemment de chaque compte reste, pour la revue des accès (G12) |
| Audit | 5 ans | Archive immuable |
| Sauvegardes | 35 jours | Rotation (l'effacement RGPD s'y applique au fil de la rotation, mentionné dans la politique) |

- Base légale : intérêt légitime (traiter les demandes), **y compris pour le widget** : pas de case de consentement, mais une mention d'information claire sous le formulaire avec un lien vers la politique de confidentialité ; information rappelée dans l'accusé de réception.
- Sous-traitants avec DPA : hébergeur (OVHcloud ou autre), stockage objet, fournisseur LLM (AWS Bedrock EU ou Anthropic), fournisseur email.
- AIPD légère (IA + volume) à faire **avant P6** (premiers envois de messages d'utilisateurs à un fournisseur LLM). Registre des traitements tenu par l'association.
- Voix de l'équipe (ADR 0021) : elle ne se masque pas, donc elle reste sur le serveur ; jamais celle d'un contact, aucune reconnaissance de qui parle. Avant de l'allumer : l'inscrire au registre et prévenir l'équipe ; le clavier suffit toujours.
- Droits : accès/export (F-CONTACT-5), effacement (F-CONTACT-4), rectification (fiche contact).
- **Copies coupées** : au démarrage, les restes d'écriture de plus d'une heure sont supprimés du stockage (`FsBlobStore::sweep`), pour
  qu'aucune copie d'email n'échappe à la purge ni à l'effacement.

## 8. Secrets et cryptographie
- Secrets hors du dépôt : fichiers d'identifiants systemd (`LoadCredential`) ou `sops` + `age`. `gitleaks` en pre-commit et en CI.
- Clés distinctes par environnement ; rotation semestrielle.
- **Clés exigées au démarrage** : sans `csrf_key` ou `ip_hash_key` valide (au moins 32 octets), `app` refuse de démarrer. De même sans `reply_key`
  quand l'envoi est actif ou qu'une boîte utilise les adresses de réponse signées, et sans le secret de chaque boîte activée. L'erreur nomme
  le secret, jamais sa valeur. Base injoignable au démarrage : les boîtes sont contrôlées par la relève, avant de commencer.
- **Mot de passe d'une boîte mail** (P2-T38c) : un fichier du serveur, tapé par `mailbox-secret.sh`, jamais dans la base ni à l'écran, qui dit seulement s'il est présent. Les réglages d'une boîte se changent à
  l'écran, par un propriétaire avec sa clé, avec une ligne au journal et un email aux administrateurs et aux propriétaires. La base
  (`mailbox_servers`) tient chaque secret aux serveurs de sa première utilisation : ni un compte volé, ni une faille du web limitée au rôle SQL de
  l'application ne l'envoient ailleurs. Limite acceptée : ce rôle peut mettre une boîte hors service ou changer son `authserv_id` (à qui l'outil fait
  confiance pour l'authentification) ; le journal le montre si le geste passe par l'écran, et l'email aux administrateurs aussi tant qu'une boîte reste en service pour l'envoyer.
  **Une boîte en service mais mal réglée retarde les alertes, sans les perdre** (audit du 31 déc. 2026, P2-T40a6). Les alertes de l'équipe, du compte et du bot partent toutes par la première boîte en service, jamais par une autre :
  - serveur injoignable ou mot de passe refusé : elles attendent en file jusqu'à la réparation (24 heures au plus sur une installation qui n'a encore envoyé aucune annonce) ;
  - serveur qui accepte le mot de passe mais refuse l'expéditeur ou le message (erreur 5xx) : elles attendent de même (avec la même limite de 24 heures sur une installation neuve), chacune un essai par heure (trois annonces en attente font trois refus par heure), et `/tasksz` le dit (`envoi_bloque`) si le refus dure plus d'une heure. Une alerte n'est abandonnée que si elle est refusée cinq fois alors que d'autres emails partent de la boîte : adresse disparue, ou destinataire que le fournisseur n'autorise pas encore.

  Restent perdues : les alertes que le serveur accepte puis jette, ou renvoie plus tard en non-remise.

  Après tout changement de boîte, « Tester » (`/admin/mailboxes`) montre le premier cas, pas le second, car il n'envoie rien : vérifier aussi qu'un vrai email arrive.
  Un mot de passe posé sur le serveur mais pas encore lié à une boîte n'est pas tenu : enregistrer la boîte d'abord (OPERATIONS §2).
- Clé HMAC de réponse, deux cas :
  - **rotation normale** : l'ancienne clé reste valable **en vérification seule pendant 6 mois** (les clients qui répondent à d'anciens emails restent rattachés) ;
  - **compromission** : l'ancienne clé est **révoquée immédiatement**. Les réponses signées avec elle tombent alors en `sender_mismatch` (si un en-tête les rattache) ou en nouvelle conversation, ce qui est sûr (EMAIL §3).
- TLS 1.3 (Caddy) ; chiffrement au repos du volume (LUKS si le fournisseur le permet) ; sauvegardes chiffrées **côté client** (restic/pgBackRest avec clé hors serveur).
- Aléa : `OsRng` uniquement pour les secrets. Comparaisons en temps constant (`subtle`) pour les jetons et les MAC.

## 9. Chaîne d'approvisionnement
- Contexte : compromission de `arrayref`, `internment` et `append-only-vec` sur crates.io le 20 août 2026 (dépendance typosquattée `proc-macro1` exécutant un malware **à la compilation**).
- `cargo-deny` : licences autorisées (MIT, Apache-2.0, BSD, ISC, Unicode, Zlib, MPL-2.0), sources limitées à crates.io, **liste blanche** des crates directes, bannissement des doublons de versions majeures.
- **Délai de 3 jours** avant d'adopter une nouvelle version (Renovate `minimumReleaseAge: 3 days`) : une version piégée est en général repérée et retirée dans ce délai (npm n'autorise le retrait que pendant 72 h). Cargo applique le même délai (`.cargo/config.toml`). **Aucun délai** pour le correctif d'une alerte de sécurité publiée (RustSec, GHSA) sur une version déjà utilisée : laisser une faille connue en place pendant sept jours coûte plus cher que le risque d'une version piégée. Il se vérifie à la main : diff lu, mêmes propriétaires et publieur sur crates.io, `build.rs` et macros qui n'écrivent que dans `OUT_DIR` et n'ouvrent ni réseau ni processus.
- `cargo-audit` / RustSec chaque jour ; `Cargo.lock` versionné ; `cargo vet` (facultatif) pour les crates critiques.
- Builds CI sans secret de production ; les builds de pull requests venant de forks n'ont **aucun** secret (pas de `pull_request_target`).
- GitHub Actions épinglées par SHA ; permissions `contents: read` par défaut ; Dependabot ou Renovate pour les Actions.
- Images Docker : base distroless ou `debian:stable-slim` épinglée par digest, utilisateur non-root, SBOM CycloneDX, scan Trivy, signature **cosign**, attestation de provenance (SLSA niveau 2 via GitHub).
- Widget : **zéro dépendance runtime** ; dépendances de build épinglées.

## 10. Serveur et réseau
- Debian 13 ou Ubuntu 24.04 LTS minimal ; `unattended-upgrades` (sécurité) ; redémarrage planifié si nécessaire.
- SSH : clés uniquement, pas de root, accès via **WireGuard ou Tailscale** (port 22 fermé publiquement) ; `fail2ban` ou CrowdSec.
- Pare-feu : seuls 80/443 publics ; `clamd` sans aucun réseau, joint par un socket Unix (§6).
- PostgreSQL (décision du propriétaire, 2 déc. 2026) : **aucune connexion en clair sur un réseau**. Même machine : socket Unix uniquement, aucun port TCP
  (`listen_addresses` vide), dossier du socket monté seulement dans les conteneurs `app` et `postgres` (droits 0770). Base sur une autre machine : TLS
  `verify-full` obligatoire. Toujours `scram-sha-256`, jamais `trust` en staging ni en production. L'application refuse une `database_url` qui ne respecte pas cette règle.
- **Rôle SQL de l'application** (`app_rw`) : ni superutilisateur, ni propriétaire d'un objet, ni membre d'un autre rôle, ni porteur de
  `CREATEROLE`, `CREATEDB`, `REPLICATION` ou `BYPASSRLS`. Sinon `app` refuse de démarrer (`store::setup::check_app_role`). Le contrôle est
  refait à chaque nouvelle connexion et par `/readyz` : une base absente au démarrage ne le contourne pas. Même contrôle pour `app_ro`.
- Conteneurs : `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges`, limites mémoire et CPU, profil AppArmor par défaut.
- `auditd` sur les fichiers sensibles ; surveillance d'intégrité légère (AIDE) facultative.

## 11. Journalisation et détection
- Journaux structurés sans donnée personnelle (identifiants internes uniquement, IP hachée par HMAC).
- Alertes : connexion d'un admin, nouvelle passkey, utilisation d'un code de récupération, export, effacement, désactivation de l'IA,
  plus de 20 refus 403 en 5 minutes, pic d'envois sortants, taux de bounce > 2 %, outbox morte, coût LLM > 80 % du budget, échec de sauvegarde.
- Alertes du bot (codes seulement, jamais de texte) : mise en ligne (langues touchées, traduction changée sans le français, chiffres ajoutés,
  lien touché), retour arrière, arrêt et relance, version refusée au chargement, import, export, caviardage.

## 12. Sécurité de l'IA (OWASP LLM 2025)
| Risque | Contrôle |
|---|---|
| LLM01 Injection de prompt | Données délimitées ; aucun outil ; vérifications V1-V10 ; tests d'injection |
| LLM02 Divulgation d'informations sensibles | Masquage avant envoi ; contexte minimal ; pas de secret dans le prompt |
| LLM05 Mauvaise gestion des sorties | Sortie JSON validée ; Markdown rendu puis nettoyé ; URLs en liste blanche |
| LLM06 Autonomie excessive | Aucune action possible ; brouillons validés par un humain |
| LLM07 Fuite du prompt système | Rien de secret dedans (on considère qu'il est public) |
| LLM08 Faiblesses des vecteurs | Pas de base vectorielle en v1 ; sources validées uniquement |
| LLM09 Désinformation | Citations exactes vérifiées ; abstention ; gardes horaires et religieuse |
| LLM10 Consommation non bornée | Budgets, plafonds, délais, limites de débit |

**Essais de l'IA par un administrateur** (P6-T7a, table `ai_sandbox`) : la question doit être inventée, mais rien n'empêche d'y coller un vrai message. La question et la réponse sont donc effacées après 2 jours
(`AI_SANDBOX_KEEP`, passage toutes les heures), et absentes de l'export complet. Une sauvegarde faite entre-temps les garde jusqu'à sa propre purge.

## 13. Risques propres au code écrit par une IA (et contre-mesures)
| Risque | Contre-mesure |
|---|---|
| Paquets inventés ou typosquattés (slopsquatting) | Aucune dépendance sans accord humain ; liste blanche cargo-deny ; délai de 3 jours |
| Tests qui ne testent rien | Mutation testing (`cargo-mutants`) avec seuils ; revue des tests `ac_*` d'abord |
| Contournements silencieux (`#[allow]`, `#[ignore]`, seuils baissés) | Interdits dans CLAUDE.md + vérification CI (grep) + fichiers protégés |
| Sur-confiance dans le code généré | Preuves Kani et simulation sur le cœur ; revue croisée par une session « relecteur sécurité » séparée |
| Injection via le contenu du dépôt (fichiers, issues, PR) | Claude Code en mode permissions restreintes (`.claude/settings.json`), pas de secrets sur la machine de dev, pas de lecture des `.env` |
| Agent qui agit hors périmètre | Session par tâche, `deny` sur `git push --force`, `rm -rf`, `curl \| sh`, et accès réseau limité si possible |

## 14. Réponse aux incidents
- 2 admins d'astreinte (bénévoles) ; canal d'alerte dédié ; contact `security@` publié avec `/.well-known/security.txt`.
- **Runbooks** (dans `OPERATIONS.md`) : compte agent compromis · fuite de données · domaine utilisé pour du spam · article falsifié · LLM qui dérape (coupe-circuit) · perte du serveur (restauration) · clé DKIM ou HMAC compromise.
- Violation de données personnelles : évaluation sous 24 h ; notification à la CNIL sous 72 h si nécessaire ; information des personnes si risque élevé.
- Post-mortem sans recherche de coupable, publié en interne sous 7 jours.

## 15. Vérifications de sécurité planifiées
- À chaque PR : revue par une session Claude « relecteur sécurité » séparée (sans contexte de l'auteur) + CI (clippy, deny, audit, gitleaks, tests de sécurité).
- Avant la bascule en production : **test d'intrusion** du staging par le propriétaire (expert sécurité) avec la checklist ASVS ; scan ZAP de base automatisé.
- Mensuel : restauration de sauvegarde testée. Trimestriel : revue des accès et des rôles, sur la page « Qui peut quoi » (G12). Semestriel : rotation des clés.
