# SCHÉMAS — l'application telle qu'elle est construite

Ces schémas décrivent **ce qui existe dans le code de `main`**, pas la cible. La cible reste dans `ARCHITECTURE.md` §1 et `PLAN.md` ;
la section 12 liste l'écart. Chaque schéma cite ses **sources de vérité** : en cas de divergence, le code a raison et le schéma se corrige.

Deux sortes de dessins :

- **cinq planches** (`docs/schemas/*.svg`), pour comprendre d'un coup d'œil : vue d'ensemble, déploiement sur une machine, installation,
  vie d'un email, livraison. Elles s'affichent aussi dans le `README.md` et dans `INSTALLER.md` : un seul fichier par dessin, jamais une copie ;
- **les schémas de détail**, en Mermaid, dans ce document.

Un test (`crates/testkit/tests/schemas.rs`, lancé par `just check`) compare au dépôt les services et leurs réseaux (§2), les crates (§3),
les tâches de fond (§4), les tables (§9) et les tâches de la CI (§11). Un changement de `compose.yaml`, de `Cargo.toml`, de `ci.yml`, des tâches
lancées par `crates/app/src/main.rs` ou d'une migration qui n'est pas reporté ici fait échouer le test. Le reste se relit à la main,
avec la liste de la section 12.

**En bref** (état de `main` au 29 déc. 2026) :

| Brique | Ce que c'est | Où le voir |
|---|---|---|
| Proxy | Caddy, seul point d'entrée public (HTTPS) | §2 |
| Application | un seul binaire Rust, `app` : les pages web **et** les tâches de fond | §3, §4 |
| Base de données | PostgreSQL 18, sans réseau, jointe par un socket Unix | §2, §9, §10 |
| Copie des images | `render`, même image, conteneur sans réseau ni secret | §2, §5 |
| Fichiers | brut des emails et pièces jointes, sur le disque du serveur | §2 |
| Extérieur | la boîte mail du support (IMAP et SMTP), et un service d'envoi SMTP séparé s'il est réglé (P2-T38a), rien d'autre | §1 |
| Pages publiques | formulaire de contact, bot, centre d'aide, page de suivi : dans l'application, éteints au départ ; allumés à l'écran, sauf si `bot_source` fixe le bot sur le serveur | §1, §12 |
| IA | brouillons proposés à l'agent par un modèle local ; facultative, éteinte au départ | §1, §4 |
| Personnes | quatre rôles emboîtés, huit droits en plus cochables sur un agent, des capacités typées | §13 |

Il n'y a **ni Redis, ni file de messages, ni moteur de recherche, ni microservice** : la file d'envoi est une table (`outbox`), le
registre des emails reçus en est une autre, et les fichiers sont sur disque.

![Vue d'ensemble : l'équipe et les visiteurs passent par Caddy vers les pages web ; la boîte mail est relevée par les tâches de fond à travers un filtre de sortie ; base PostgreSQL, fichiers et service d'images isolé à droite](schemas/vue-ensemble.svg)

Légende commune des planches : bleu, entrée publique ; vert, notre programme ; orange, données ; violet, service isolé ; rouge, barrière ou
contrôle ; bord en tirets, facultatif, ponctuel ou à faire. Entre deux programmes, une flèche part de qui ouvre la connexion ; entre deux étapes, elle dit l'ordre.

## 1. Contexte : qui parle à quoi

Sources : `deploy/stack/compose.yaml`, `crates/web/src/lib.rs` (routes), `crates/mail/src/imap/mod.rs`, `crates/mail/src/smtp.rs`.

La vue d'ensemble ci-dessus montre l'essentiel. En détail :

| Qui ouvre la connexion | Vers | Protocole | Pour quoi |
|---|---|---|---|
| l'équipe (navigateur) | Caddy, puis `app` | HTTPS, TLS 1.3 | travailler ; connexion par clé d'accès, session obligatoire |
| un visiteur | Caddy, puis `app` | HTTPS, TLS 1.3 | formulaire, bot et page de suivi (`/w/v1/…`), centre d'aide (`/{langue}/…`), politique de confidentialité ; sans compte, éteints au départ |
| `app` | la boîte mail | IMAP chiffré, 993 | relever les emails, marquer lu, contrôler et compléter « Envoyés » |
| `app` | la boîte mail, ou un service d'envoi séparé | SMTP chiffré, 465 ou 587 | envoyer réponses, accusés et avis à l'équipe |
| `app` | un modèle d'IA local | HTTP, réseau `internal` | préparer un brouillon (données personnelles masquées), si `[ai]` est configurée et l'IA allumée ; aucun service de modèle n'est fourni dans la pile, et `app` n'atteint pas la machine elle-même (`waqf-egress.sh`) |
| `app` | un modèle de voix local | HTTP, réseau `internal` | mettre par écrit un ordre dit par l'équipe (son gardé en mémoire le temps de l'appel), si `[voice]` est configurée, l'IA et la voix allumées ; le service `voice` de la pile (option, §2), sur son propre réseau sans sortie, ou un autre serveur de l'organisation |
| Caddy | l'autorité de certification | HTTPS, réseau `edge` | obtenir et renouveler le certificat (non dessiné) |
| la machine (`offsite.sh`, pas un conteneur) | un stockage d'un autre fournisseur | HTTPS | y déposer chaque nuit la copie déjà chiffrée, si `/srv/waqf/offsite.env` existe (non dessiné) |
| le propriétaire du serveur | la machine | SSH, par clé | installer, livrer, dépanner |

La livraison (registre d'images, signature) est dessinée à part, en §11.

Le serveur n'accepte aucune connexion entrante autre que HTTPS, HTTP pour le certificat (et SSH pour le propriétaire). L'application, elle, ne sort vers Internet
que pour le courrier et le DNS (§2). Deux emails de contrôle partent aussi par la boîte du support quand ils sont activés (§4) : l'email
canari, que l'outil s'envoie à lui-même, et l'empreinte quotidienne du journal d'audit, vers une adresse hors du serveur. Enfin,
les annonces d'équipe (rôle changé, compte désactivé, alerte de sécurité d'un compte, alerte du bot) partent vers l'adresse de
chaque membre concerné, par la même file d'envoi.

## 2. Déploiement : une machine, une pile

Sources : `deploy/stack/compose.yaml`, `Caddyfile`, `waqf-egress.sh`, `backup.sh`, `offsite.sh`, `restore-check.sh`, les unités `waqf-*.timer`, `Dockerfile`.

Dans un cluster (P2-T53), les mêmes services sont réunis dans un seul pod par le chart `deploy/helm/waqf`, sauf la copie hors du cluster et la recherche d'une nouvelle version, chacune une fois par jour dans un pod à part : [`KUBERNETES.md`](KUBERNETES.md).

![Déploiement sur une machine virtuelle : pare-feu de l'hébergeur, pare-feu de la machine, quatre conteneurs, disque de la machine, boîte mail et registre d'images à l'extérieur](schemas/deploiement-vm.svg)

Le dessin ne montre que les briques et leurs liens. C'est la même pile chez toute organisation. Pour l'installer, AWS compris : `INSTALLER.md`. Le détail, service par service :

| Service | Réseaux | Secrets lus | Stockage | Limites |
|---|---|---|---|---|
| `caddy` | `edge` (Internet), `internal` | aucun | certificats (volume) | 256 Mio ; seule capacité : écouter sur 80 et 443 |
| `app` | `internal`, `mail` (sortie filtrée) | `csrf_key`, `db_password`, `db_ro_password`, `ip_hash_key`, `reply_key`, `mailbox-support`, dossier `mailboxes` (lecture) | dossier blobs de l'hôte (0700), socket de la base, dossier d'échange | 1 Gio ; utilisateur 65532 ; aucune capacité |
| `postgres` | aucun | `superuser_password`, `migrator_password`, `db_password` | données (volume), socket Unix en mémoire (0770) | 1 Gio ; utilisateur 999 ; aucune capacité |
| `render` | aucun | aucun | dossier d'échange en mémoire (0700, 96 Mio) | 1,5 Gio, 1 processeur ; aucune capacité |
| `clamd` (option) | aucun | aucun | signatures en lecture seule (volume), socket en mémoire (0750) | 2 Gio (environ 1 utilisé), 1 processeur ; utilisateur 1000 ; aucune capacité |
| `freshclam` (option) | `signatures` (sortie filtrée) | aucun | signatures (volume) | 512 Mio ; utilisateur 1000 ; aucune capacité |
| `relay` (option) | `relay` (sans sortie, avec `app` seul), `ai` (sortie filtrée) | aucun | aucun | 128 Mio, 0,5 processeur ; utilisateur 65532 ; aucune capacité |
| `voice` (option) | `voice` (sans sortie, avec `app` seul) | aucun | modèle en lecture seule (`WAQF_STATE/voice`) | 768 Mio (0,4 utilisé), après les autres pour le processeur ; utilisateur 65532 ; aucune capacité |
| `migrate` | `internal` | `migrator_password` | socket de la base | lancé par `deploy.sh`, puis arrêté |
| `bootstrap` | `internal` | `superuser_password` | socket de la base | lancé une fois, à la première installation |
| `read-only-role` | aucun | `superuser_password`, `db_ro_password` | socket de la base | lancé par `deploy.sh` après `migrate` : donne au rôle de lecture seule son mot de passe, puis s'arrête |

Points à retenir :

- **Un seul point d'entrée** : `caddy` (TLS 1.3, en-têtes de sécurité). `app` n'a pas de port publié, `postgres` et `render` n'ont aucun réseau.
- **Tous les conteneurs** sont en lecture seule, sans élévation de privilège possible (`no-new-privileges`), avec plafond de mémoire et de processus.
- **Même image** pour `app`, `render`, `relay`, `migrate` et `bootstrap` (distroless, utilisateur 65532), désignée par son digest signé, jamais par une étiquette.
- **Base sans réseau** : `app` la joint par un socket Unix dans un dossier en mémoire, avec mot de passe (scram-sha-256).
- **Trois réseaux** : `edge` (Caddy vers Internet), `internal` (Caddy vers `app`, sans sortie) et `mail` (sortie de `app`). Sur l'hôte,
  `waqf-egress` ne laisse sortir de `mail` que le courrier (TCP 465, 587, 993) et le DNS ; le reste est jeté, IPv6 compris.
- **Option antivirus** (`compose.antivirus.yaml`, ajoutée par `deploy.sh` si la configuration règle `clamd_socket`) : `app` joint `clamd` par un
  socket Unix ; `freshclam` a son pont à lui, d'où ne sortent que HTTPS et DNS. Absente du dessin.
- **Option relais d'IA** (`compose.relay.yaml`, ajoutée de même si la configuration règle `ai_relay = "http://relay:3128"`, P6-T11c2) : `app` le joint par
  un réseau sans sortie ; lui seul a le pont `waqf-ai`, d'où ne sortent que HTTPS et DNS. Dans un cluster, c'est un pod à part. Absente du dessin.
- **Option voix** (`compose.voice.yaml`, ajoutée de même si `[voice]` règle `url = "http://voice:8080/v1"`, P1-T25e) : `app` seul joint le serveur
  whisper.cpp, image tierce sans secret ni sortie, qui ne garde aucun son. Pas proposée dans un cluster. Absente du dessin.
- **Sondes** : `/healthz` est public ; `/readyz` (base et rôle) et `/tasksz` (tâches de fond, §4) ne se lisent que depuis le
  réseau interne : Caddy les refuse de l'extérieur. Caddy écrase aussi l'en-tête `X-Waqf-Client-Ip`.
- **Sauvegardes** : `pg_dump` chaque nuit et avant chaque migration, contrôle d'ancienneté (36 h) chaque jour, exercice de restauration
  chaque semaine (comptes, chaîne d'audit, fichiers attendus présents sur le disque). Elles sont **sur le même serveur** : elles protègent d'une erreur, pas de la perte du serveur. Le brut des emails
  n'a pas de copie ; la boîte mail garde les originaux. La copie chiffrée hors serveur n'existe pas encore (§12).

## 3. Crates et sens des dépendances

Source : section `[dependencies]` de chaque `crates/*/Cargo.toml` (contrôlé par le test).

<!-- schema: crates -->
```mermaid
flowchart TD
  app --> web
  app --> jobs
  app --> ai
  app --> mail
  app --> store
  app --> kb
  app --> domain
  web --> authn
  web --> kb
  web --> mail
  web --> store
  web --> domain
  authn --> store
  authn --> domain
  jobs --> ai
  jobs --> authn
  jobs --> mail
  jobs --> store
  jobs --> domain
  mail --> domain
  store --> domain
  render --> domain
  testkit --> domain
  ai --> domain
  relay --> domain
  kb --> domain
  store --> kb
  sim --> store
  sim --> domain
```

| Crate | Rôle | Effets externes |
|---|---|---|
| `domain` | Règles pures : `decide`, machine à états, capacités, limites, classement, rattachement | aucun |
| `store` | PostgreSQL (`PgRepo`, sessions, registre des emails, outbox, audit) et blobs sur disque | base, disque |
| `mail` | IMAP, SMTP, analyse MIME, nettoyage HTML, composition, lecture des secrets des boîtes | réseau |
| `authn` | Seule à créer un `Principal`, depuis une session utilisable, avec les droits en plus actifs ; exception : l'auteur d'une réponse en file, pour ses actions de macro (P1-T12e3) | via `store` |
| `web` | Pages htmx, formulaires, CSRF, sessions, passkeys : demandes, réponses types, centre d'aide, recherche, équipe et droits, barre de parole, présence ; pages publiques du centre d'aide, leur recherche et leur plan du site, éteints par défaut (P4-T2a, P4-T2b) | HTTP |
| `jobs` | Relève, traitement, envoi, copie des images, purge, réveil, canari, empreinte d'audit, surveillance (§4) | via `mail` et `store` |
| `render` | Décoder puis réencoder en PNG une image ou la première page d'un PDF, avec sa vignette JPEG ; second binaire de l'image | fichiers du dossier d'échange |
| `app` | Binaire : configuration, démarrage, tâches, arrêt propre ; commandes `migrate`, `import-all`, `bootstrap-admin`, `owner-add`, `owner-remove`, `agent-reset`, `mailbox-send-mode`, `contact-export`, `articles-import`, `responses-import`, `bot-first-version`, `audit-check`, `audit-file`, `images-retry`, `update-due`, `update-seen` | tout |
| `ai` | Port du modèle d'IA (format compatible OpenAI, ADR 0018), masquage, budget, sommaire des fiches et choix par le modèle (ADR 0029, P6-T2b1), assemblage du contexte (sources entre marqueurs, P6-T2a), contrat de sortie et vérifications (P6-T5a), faux modèle, adaptateurs HTTP du texte et de la voix (`ai::speech`, P1-T25d) | réseau (vers les modèles de `[ai]` et de `[voice]`, services de la pile) |
| `relay` | Relais de sortie vers les services d'IA (ADR 0031, P6-T11c) : proxy `CONNECT` à liste fermée, sans secret ni déchiffrement ; troisième programme de l'image, option de la pile (§2) | réseau |
| `testkit` | Horloge et aléa de test, règles du dépôt vérifiées par des tests | aucun |
| `kb` | Fichier d'échange du bot (`bot_format`, JSON canonique) ; rendu d'un article en HTML sûr (`article_html`), ses sections pour l'IA (`article_sections`, P6-T2b2) | aucun |
| `sim` | Simulation (P2-T1, de développement seulement, jamais dans `app`) : trait `Repo` (le seul du dépôt) et `MemoryRepo`, qui passe la même batterie de contrat que `PgRepo` (`sim/tests/contract.rs`) ; simulateur à graine `sim::world` (P2-T1b, `just sim SEED=…`) ; rejeu du vrai code de `store` et `jobs` sur PostgreSQL, comparé au modèle (P2-T1c1, `just sim-pg`), et croisé avec un second processus (P2-T1c2) | aucun |

`domain` ne dépend d'aucune crate du dépôt : c'est le cœur fonctionnel, tout le reste est l'enveloppe.

## 4. Tâches de fond : ce qui tourne dans `app`

Sources : `crates/app/src/main.rs` (lancement, contrôlé par le test), `crates/jobs/src/`, `crates/domain/src/limits.rs`, `docs/OPERATIONS.md` §4.

Le conteneur `app` est **un seul processus** : le serveur web et vingt-quatre tâches de fond, chacune surveillée. Il n'y a pas de service
« worker » séparé : à l'échelle visée (quelques milliers de demandes par mois), un second service coûterait plus qu'il ne rapporte.

<!-- schema: tasks -->
```mermaid
flowchart TB
  subgraph proc["Processus app"]
    web["Serveur web<br/>pages et sondes"]
    subgraph tasks["Vingt-quatre tâches de fond, surveillées et relancées"]
      direction LR
      subgraph watch["Échéances et contrôles"]
        direction TB
        reveil["reveil"]
        echeances["echeances"]
        purge_brouillons["purge_brouillons"]
        purge_acces["purge_acces"]
        canari["canari"]
        rapprochement["rapprochement"]
        archivage["archivage"]
        empreinte_audit["empreinte_audit"]
        temps_reel["temps_reel"]
        copie_complete["copie_complete"]
        brouillons_ia["brouillons_ia"]
        versions["versions"]
      end
      subgraph outbound["Courrier envoyé"]
        direction TB
        envoi["envoi"]
        controle_envoyes["controle_envoyes"]
        accuses["accuses"]
      end
      subgraph inbound["Courrier reçu"]
        direction TB
        releve["releve"]
        traitement["traitement"]
        copie_images["copie_images"]
        antivirus["antivirus"]
        purge_pieces_jointes["purge_pieces_jointes"]
        effacement["effacement"]
        retention["retention"]
        anonymisation["anonymisation"]
        controle_file["controle_file"]
      end
    end
  end
  pg[("PostgreSQL")]
  box[("Boîte mail")]
  web --> pg
  tasks --> pg
  tasks --> box
```

| Tâche | Lancée quand | Ce qu'elle fait |
|---|---|---|
| `releve` | toujours | relève les boîtes activées, range le brut, inscrit le registre (§5) |
| `traitement` | si `blob_dir` est configuré | transforme chaque email du registre en message d'une demande (§5) |
| `copie_images` | avec `traitement`, si `render_dir` est configuré | fait recopier les images jointes, puis celles du centre d'aide, par `render` (§5) |
| `antivirus` | avec `traitement`, si `clamd_socket` est configuré | demande à `clamd` son avis sur chaque pièce jointe reçue, une à la fois (§5) |
| `purge_pieces_jointes` | avec `traitement` | supprime le contenu des pièces jointes après la durée réglée (90 jours après la réception, sans réglage ; P2-T40b) ; la ligne reste. Efface aussi les images du centre d'aide que rien ne cite, 30 jours après leur envoi |
| `effacement` | avec `traitement` | copie chaque contact effacé dans la liste hors base `<blob_dir>/erasures.list` (et la refait, avec une alerte, si elle a disparu), efface de nouveau ceux de la liste qu'une restauration a ramenés, purge les bruts dont l'empreinte est effacée, supprime du stockage les contenus effacés qui ne servent plus (P2-T8b) ; `releve` et `traitement` attendent son premier passage |
| `retention` | avec `traitement` ; ne fait rien sans durée réglée, dans l'application (`service_settings`) ou par `[retention]` | chaque heure, relit les réglages, puis compte (`mode = "count"`) ou marque (`"delete"`) les bruts et les fichiers envoyés dont la durée est passée ; `effacement` supprime leurs contenus (P2-T8b4) |
| `anonymisation` | avec `traitement`, après le premier passage d'`effacement` ; ne fait rien tant que l'option est décochée (`anonymise_months`) | chaque heure, par lots de 20, efface chaque personne dont toutes les demandes sont finies depuis la durée réglée ; ses demandes restent, vides (P2-T8b5) ; `effacement` supprime les fichiers |
| `controle_file` | avec `traitement` | au démarrage puis une fois par jour, compare la file `inbound_queue` au registre et remet en file un email stocké depuis plus d'une heure qu'elle aurait perdu (ligne `ERROR`) |
| `purge_brouillons` | toujours, avec `reveil` | oublie les brouillons de réponse non enregistrés depuis 30 jours, et ceux de l'IA (texte 30 jours, trace 12 mois) |
| `purge_acces` | toujours, avec `reveil` | oublie les sessions finies (sauf la dernière de chaque compte) et les invitations expirées depuis 30 jours ; l'email d'une entrée de liste 24 mois après l'envoi, une entrée faite ou écartée 36 mois après (P5-T16a) ; un signalement du bot un an après la suite donnée (P5-T5d) ; un avis sur un article après 180 jours ; ces durées se règlent (P2-T40b) et sont relues à chaque passage, sans quoi rien n'est effacé ; un compteur du bot après 757 jours (P5-T8a) |
| `envoi` | sauf verrou (`send_replies = false`, secret absent) ; attend l'écran (P2-T37b) | envoie les annonces d'équipe aux membres (EMAIL §4.5), puis les réponses en file (§6) ou retient celles des boîtes en marche parallèle ; une boîte injoignable est écartée jusqu'à la fin du passage |
| `controle_envoyes` | comme `envoi`, aussi quand l'écran dit « Rien » | tranche les envois au résultat inconnu en lisant « Envoyés », puis y dépose la copie des réponses envoyées (`sent_copy = append`) (§6) |
| `accuses` | comme `envoi` ; sans effet tant que les accusés sont éteints | envoie les accusés de réception en file (EMAIL §4.2), avec un lien de suivi pour une demande du formulaire (P3-T1c) ; ne touche pas à la demande |
| `reveil` | toujours | rouvre les demandes reportées dont l'échéance est passée (§7) ; rend à « Non assignées » celles d'un compte désactivé ou passé observateur |
| `echeances` | toujours, avec `reveil` | résout les demandes en attente du client depuis 168 h (`auto_resolve_hours`) ; si la clôture est allumée (`service_settings`, sinon `auto_close = true`), ferme les résolues depuis 720 h (`auto_close_hours`) (§7) ; jamais si le contact a écrit depuis ; puis met en file les avis « délai de première réponse proche » (P2-T12a, EMAIL §4.5) ; n'envoie rien elle-même |
| `canari` | si les secrets des boîtes sont lisibles ; sans effet tant qu'il est éteint | chaque boîte s'envoie une sonde ; alerte si elle ne revient pas en 15 min |
| `rapprochement` | si les secrets des boîtes sont lisibles (`$CREDENTIALS_DIRECTORY`) | une fois par jour et par boîte, compare la boîte IMAP (lecture seule) au registre des emails reçus ; alerte sur un écart ou un rapport impossible (EMAIL §4.7) |
| `archivage` | si les secrets des boîtes sont lisibles (`$CREDENTIALS_DIRECTORY`) | toutes les heures, range dans le dossier d'archives de chaque boîte en service les emails traités arrivés depuis plus de 24 mois (réglable, ou jamais) ; ne supprime rien (EMAIL §4.8) |
| `temps_reel` | toujours | écoute `NOTIFY conv_changed` (demande écrite, email reçu, envoi en échec ou au résultat inconnu ; bulletin publié, avancé, corrigé en ligne ou clos : « tout relire ») et le diffuse aux flux `/events` des navigateurs (identifiant seul ; « tout relire » après une coupure) ; sans annonce pendant 25 s, vérifie que la base répond encore, sinon change de connexion (ligne `WARN`) |
| `empreinte_audit` | si `audit_anchor_to` est renseigné (secret `db_ro_password` exigé) | envoie hors du serveur le numéro et l'empreinte de la dernière ligne d'audit |
| `copie_complete` | si `blob_dir` est lisible | écrit la copie de toutes les données qu'un propriétaire vient de demander (§12) ; chaque minute hors écriture, et avant chaque copie, supprime de `<blob_dir>/exports/` tout ce qui n'est pas la copie prête, et celle-ci au bout de 7 jours ou dès qu'une personne ou un texte du bot est effacé (P2-T13d) |
| `brouillons_ia` | si `[ai]` est configurée ; n'appelle pas le modèle tant que l'IA est éteinte (`service_settings.ai_on`, éteinte au départ) | prend un par un les brouillons demandés, masque le message, appelle le modèle local et note la proposition ou la raison de son absence (AI §4, P6-T5b2b) ; quand aucun agent n'attend, propose aussi une étiquette pour chaque nouvelle demande, si cette fonction est allumée (`ai_tags`, P6-T4a) ; n'écrit à personne |
| `versions` | si `updates_file` est configuré (dans un cluster) | toutes les 10 minutes, relit la liste des versions déposée par un pod à part, garde la plus récente et prévient les propriétaires une fois ; n'installe rien, ne sort pas vers le Web (P2-T53e) |

À l'arrêt, chaque lot (`envoi`, `traitement`, `copie_images`) finit l'élément en cours sans commencer le suivant. Les délais courent ensemble : 250 s pour
`envoi`, 10 s pour les autres tâches, 30 s pour les requêtes web (OPERATIONS, « Arrêt de `app` »).

Surveillance, en trois étages :

- **Tâche morte** (panique, erreur) : journalisée, relancée après 30 s (`jobs::supervise`).
- **Tâche bloquée** : chaque boucle bat quand elle se met en attente ; sans battement une heure après l'attente annoncée, `/tasksz`
  la nomme (`jobs::heartbeat`).
- **Email perdu ou journal retouché** : `/tasksz` rend `canari_perdu`, `canari_en_panne`, `rapprochement_ecart`, `rapprochement_incomplet`, `rapprochement_en_attente`, `rapprochement_en_retard`, `rapprochement_en_panne`, `audit_ecart` ou `empreinte_en_panne`.
- **Réponses bloquées par leur boîte** (mot de passe ou chiffrement refusé, serveur en panne depuis une vingtaine de minutes, ou trois destinataires refusés sans rien de parti depuis) : `/tasksz` rend `envoi_bloque`.
- **Dossier des indésirables introuvable** : `/tasksz` rend `indesirables_introuvables`.
- **Effacement** : `/tasksz` rend `effacement_en_panne` (dernier passage en échec, ou liste perdue puis refaite il y a moins d'une heure) ou `efface_revenu` (message d'un contact en service venu d'un email effacé).

**Qui lit `/tasksz`** : sur une machine, `waqf-watch.timer` toutes les 5 minutes (`waqf status --local`), qui dit à un outil posé sur une autre machine que tout va bien, ou non, une fois
réglé par `sudo waqf watch` (P2-T7c, OPERATIONS §4). Dans un cluster, rien encore. L'empreinte d'audit est une option de la pile (`compose.audit.yaml`, ajoutée par `deploy.sh` quand la configuration règle `audit_anchor_to`) : elle
déclare la commande ponctuelle `audit-check`. De même, `compose.send.yaml` (ajoutée si `waqf.env` contient `WAQF_SEND_SECRET=oui`, P2-T38a) monte dans `app` le secret `mailbox-send` d'un fournisseur d'envoi séparé.

## 5. Réception d'un email

Sources : `crates/jobs/src/reception.rs`, `crates/jobs/src/processing.rs`, `crates/store/src/ingest.rs`, `docs/EMAIL.md` §2.

![Vie d'un email en deux bandes, réception puis réponse, cinq étapes chacune, avec sous chaque étape ce qui se passe en cas de panne](schemas/vie-email.svg)

La réponse (bande du bas) est détaillée en §6. La relève et le traitement sont **deux tâches séparées** : le registre `inbound_emails` sert de file durable entre les deux.

```mermaid
sequenceDiagram
  autonumber
  participant B as Boîte mail (IMAP)
  participant R as jobs::reception
  participant F as Blobs (disque)
  participant P as PostgreSQL
  participant T as jobs::processing
  participant D as domain (pur)

  R->>B: relève d'un lot borné (réception et indésirables)
  B-->>R: brut des emails (lecture sans marquer lu)
  R->>R: bornes : 25 Mio au plus, en-têtes 1 Mio au plus
  R->>F: écrire le brut, rangé par son SHA-256
  R->>P: une transaction : registre inbound_emails (stored ou rejected) + curseur UID
  P-->>R: COMMIT
  R->>B: marquer lus les emails stockés (jamais avant le COMMIT)

  T->>P: lire la file des emails sans issue (inbound_queue)
  T->>P: inscrire le début de traitement (inbound_starts)
  T->>F: relire le brut (empreinte revérifiée)
  T->>T: analyse MIME, authentification lue, langue lue, HTML nettoyé (et texte tiré de lui, sans partie texte)
  T->>P: avis de non-remise : cherche la réponse citée (outbound_emails)
  T->>D: classer, rattacher, décider (capacité CanIngest)
  D-->>T: événements à écrire
  T->>F: ranger les pièces jointes admises
  T->>P: une transaction : contact, conversation, message, email_meta,<br/>attachments, événement, issue (inbound_outcomes), NOTIFY,<br/>accusé en file si allumé et mérité (outbox ack_email)
  P-->>T: COMMIT
```

Une panne entre deux étapes fait relire le lot : l'empreinte du brut et l'UID écartent les doublons. Un email rejeté reste non lu sur
le serveur, sans réponse automatique. Deux cas particuliers : un email pendant lequel le processus est mort trois fois
(`PROCESS_MAX_STARTS`) passe en échec sans être relu ; un email dont le sujet porte le jeton d'une sonde du canari est noté « revenu »
(`canary_probes`) et ne crée aucune demande. La langue lue à l'analyse (`domain::language`, EMAIL §5bis) est gardée avec chaque
message ; celle de la demande est fixée une fois, par le premier message concluant de son contact, par `decide`
(`SetLanguageFromEmail`, événement `LanguageChanged` au nom du système) ; une langue déjà connue, ou corrigée par un agent, ne change plus.
Une demande ouverte par un email d'une personne (ou par le formulaire) est ensuite donnée, dans la même transaction, à un agent présent : pour la suite d'une demande fermée, qui la suivait (P1-T24, réglable) ; sinon choisi par la première règle qui convient (P1-T13e), sinon au hasard
(`store::routing::give`, commande `Route`, événement `Assigned` au nom du système, P1-T13d) ; personne de présent ou répartition coupée : elle reste sans assigné.
Juste avant, la première règle qui convient et dit une priorité la fixe, même répartition coupée (`store::routing::prioritize`, P2-T23), sauf si le bot l'a déjà dite.
Un avis de non-remise qui cite exactement une de nos réponses entre dans sa demande ; s'il annonce un échec définitif, la même transaction
met la réponse en échec et rouvre la demande (`PublicReplyFailed`, P2-T4c2, EMAIL §4.4). L'avis d'un accusé de réception entre de même dans
sa demande, sans la rouvrir (P1-T16c, EMAIL §4.2).

### Images jointes : copie reconstruite

Sources : `crates/jobs/src/render.rs`, `crates/render/src/exchange.rs`, `crates/render/src/lib.rs`.

```mermaid
sequenceDiagram
  autonumber
  participant J as app (jobs::render)
  participant X as Dossier d'échange (mémoire)
  participant S as render (sans réseau)
  participant P as PostgreSQL

  J->>P: pièces jointes image en scan = pending
  J->>X: déposer id.req (octets de l'image)
  S->>X: prendre la requête (id.processing)
  S->>S: décoder l'image ou dessiner la première page du PDF, réencoder en PNG, sans métadonnées, et en tirer une vignette JPEG
  S->>X: écrire id.thumb puis id.png, ou id.err (un code, jamais du contenu)
  J->>X: lire la réponse : fichier ordinaire, taille bornée, signature PNG (JPEG pour la vignette)
  J->>P: copie rangée dans les blobs, vignette dans la ligne, scan = clean (sinon error, sans relance)
```

Une requête jamais prise (service arrêté), un dossier d'échange plein ou un stockage en panne ne comptent aucun essai : le passage est en
erreur et l'image attend. Une requête prise sans réponse, ou un contenu absent, compte un essai ; au troisième, `error`, que seule la commande
`app images-retry` (rôle `migrator`) remet en attente.

La file est servie **à tour de rôle entre les messages** (une image de chaque message, puis la deuxième de chacun), et relue au plus tard après 45 s de copie : un email chargé d'images ne retarde pas les aperçus des autres.
### Fichier d'origine : avis de l'antivirus (option)

Sources : `crates/jobs/src/antivirus.rs`, `crates/domain/src/antivirus.rs`, `crates/store/src/antivirus.rs`.

`app` envoie chaque pièce jointe d'un format permis à `clamd` (`VERSION`, puis `INSTREAM`), au plus tard 30 s après son arrivée, et garde l'avis
dans `attachments.antivirus`. `clamd` absent, ou signatures de plus de 7 jours : rien n'est compté, tout attend. Fichier envoyé
sans réponse, ou contenu absent : un essai ; au troisième, `error`. Seul `clean` ouvre le téléchargement, écrit au journal d'audit avant l'envoi.

### Ce que l'écran montre

L'écran ne montre jamais l'image d'origine : l'aperçu sous le message est la vignette (320 × 240 au plus, `GET …/a/{id}/thumb`, ou la copie s'il n'y en a pas), le lien ouvre la copie. Le service `render` est tenu pour hostile : sa réponse est revérifiée par `app`.

Les **images du centre d'aide et du bot** (P4-T1e, P5-T15f, `jobs::article_images`) suivent chaque lot dans la même tâche et le même dossier d'échange, même si ce lot
a échoué. L'original vient de la base et la copie y retourne (`article_images`) : `ready`, ou `refused` (illisible, copie de plus de 8 Mio, trois
requêtes prises sans réponse ou trois copies refusées par la base). L'original est alors effacé ; une image refusée se renvoie, `images-retry` ne la concerne pas.

## 6. Réponse d'un agent

Sources : `crates/web/src/reply.rs`, `crates/store/src/reply.rs`, `crates/store/src/send.rs`, `crates/jobs/src/outbox.rs`,
`crates/store/src/recipient.rs`, `crates/domain/src/limits.rs`, `docs/EMAIL.md` §4.

```mermaid
sequenceDiagram
  autonumber
  actor A as Agent
  participant W as web
  participant D as domain (pur)
  participant P as PostgreSQL
  participant O as jobs::outbox
  participant M as Boîte mail (SMTP, IMAP)

  A->>W: POST /c/{numéro}/reply (CSRF, version lue)
  W->>D: capacité CanReply, puis decide
  opt la demande a changé depuis l'ouverture de la page (version périmée, vue par decide ou sous le verrou en base)
    W-->>A: 409, rien n'est écrit ; la réponse reste dans le champ<br/>et revient après « Recharger en gardant ma réponse »
  end
  opt une autre demande en cours de la même personne est assignée à un autre agent ou a une réponse en file
    W-->>A: 409, confirmation demandée ; « Envoyer quand même » renvoie avec confirm, les raisons montrées
  end
  D-->>W: PublicReplyQueued
  W->>P: une transaction : verrou, version, événement, message en file,<br/>outbox send_email (pas avant la fin du délai réglé, 10 s par défaut), destinataire figé,<br/>fichiers joints de l'auteur rattachés au message
  W-->>A: page relue sans rechargement (HX-Location, fusion de #main), annulation possible
  opt pendant le délai d'annulation, par son auteur
    A->>W: POST …/cancel
    W->>P: outbox annulée, message cancelled
    W-->>A: page relue sans rechargement, texte annulé remis dans le champ
  end
  loop toutes les 5 secondes
    O->>P: une fois par passage : classer en résultat inconnu les lignes au bail échu (travailleur disparu),<br/>avec PublicReplyFailed
    O->>P: boîtes en partage (FOR KEY SHARE) : un changement de mode en cours se termine d'abord
    O->>P: retenir (held, 50 au plus, audit reply.held) les réponses des boîtes en marche parallèle<br/>arrivées à leur heure : arrêtées sans envoi, jamais reprises
    O->>P: réserver une ligne d'une boîte en envoi (FOR UPDATE SKIP LOCKED, bail de 5 min)
    O->>P: lire le destinataire figé à la mise en file :<br/>un email du contact, jamais le From reçu
    O->>P: fichiers joints : contenus relus du stockage, empreinte et type vérifiés<br/>(absent ou différent : rien ne part, attachment_missing)
    O->>P: trace de la remise (outbound_emails) : empreinte, taille, tentative
    O->>M: SMTP chiffré, Message-ID fixé avant l'envoi, adresse de réponse signée
    alt accepté par le serveur
      O->>P: une transaction : message sent + PublicReplySent (CanRecordSend) ;<br/>« en attente », sauf si le client a écrit depuis la mise en file ;<br/>copie à déposer en file (outbox sent_copy) si la boîte est en append
      O->>M: une minute après : Message-ID absent d'« Envoyés » ? y déposer la copie exacte (IMAP APPEND)
    else échec temporaire du message
      O->>P: nouvelle tentative après 1, 5, 15 puis 60 min (5 essais au plus)
    else boîte inutilisable (identifiants ou chiffrement refusés, serveur en panne)
      O->>P: même barème, puis un essai par heure pendant 24 h au plus ; /tasksz rend envoi_bloque
    else échec définitif
      O->>P: une transaction : message failed + PublicReplyFailed, la demande revient à « ouverte »
    else résultat inconnu
      O->>P: une transaction : message failed + PublicReplyFailed, la demande revient à « ouverte »
      O->>M: chercher le Message-ID dans « Envoyés » (IMAP)
      O->>P: sent si trouvé (même règle que « accepté »), sinon l'échec reste
    end
  end
```

L'outbox porte des identifiants et l'adresse du destinataire, figée au moment où l'agent écrit (celle qu'il a vue à l'écran) ; jamais
le corps. Genre, message et destinataire d'une ligne ne se modifient plus (déclencheur SQL). La conversation ne passe « en attente »
qu'à l'envoi effectif, et jamais par-dessus un message du client arrivé depuis la mise en file (ordre d'écriture, pas les dates). La boucle `envoi` tourne toutes les 5 secondes ; `controle_envoyes` traite à part les résultats inconnus et les copies à déposer (§4) ; un dépôt raté ne change rien à la réponse (EMAIL §4.4).
Marche parallèle (P2-T10a, EMAIL §4.6) : une boîte en `send_mode = 'parallel'` retient ses réponses au lieu de les envoyer (« retenue, non
envoyée » sur la page, l'agent est prévenu près du bouton d'envoi, le renvoi est refusé) ; la commande du serveur `app mailbox-send-mode`
prend la boîte `FOR UPDATE`, change le mode, retient ce qui attendait et écrit l'audit dans une transaction (couper l'envoi avec des réponses
en attente exige `--force`). Une réponse retenue ne part jamais, même au rallumage (déclencheurs en base), et ne fait pas avancer la demande.

Une réponse type insérée peut porter des actions (étiquettes, assignation, statut ; table `reply_actions`). Elles ne s'appliquent
qu'une fois la réponse notée « envoyée », donc après le délai d'annulation, par `jobs::macro_actions` : au nom de l'auteur, avec ses
droits à cet instant, par les mêmes commandes qu'à l'écran (`decide`). Une action devenue impossible est sautée sans bloquer
l'email ; le statut est sauté aussi si un message est entré (même rangé en indésirable), ou si un agent a choisi un statut, depuis la mise en file, l'assignation si la demande a été assignée depuis,
et une étiquette si elle a été retirée depuis.
Si l'envoi est confirmé plus tard par « Envoyés », ou si le travailleur s'est arrêté juste après « envoyée », la tâche `controle_envoyes`
les reprend chaque minute, jusqu'à un jour après l'envoi. Avant l'envoi, l'onglet garde les actions avec le texte : elles reviennent
après un rechargement et après « Annuler l'envoi ». Pendant l'écriture, le brouillon est
enregistré toutes les 5 secondes (`/c/{numéro}/draft`, table `drafts`).
L'onglet dit quel brouillon il connaît (`seen`, l'instant de `updated_at`) : s'il y en a un plus récent, 409 avec ce texte,
et rien n'est écrasé ni effacé. Cet instant avance toujours, même si l'horloge recule.
L'agent peut aussi joindre des fichiers (P1-T7d1, `web::reply_files`, table `reply_files`) : le script envoie chaque fichier
en corps brut (`POST /c/{numéro}/files/new`), le contenu est rangé sous son empreinte et la liste se relit sous le champ. Une page relue (temps réel, geste accepté) demandée
avant la dernière mise à jour de cette liste ne la remplace pas : la liste est relue seule.
Trois envois au plus en même temps ; un envoi sans un octet reçu pendant 30 s, ou de plus de 15 min, est coupé (408) et rend sa
place. « Envoyer » pendant un envoi de fichier : la réponse attend dans la page, puis part avec ses fichiers.
À la mise en file, ces fichiers sont rattachés au message dans la même transaction (P1-T7d2), si le lot est celui que le
formulaire a montré (sinon 409 et la liste se relit) ; « Annuler l'envoi » et un échec définitif (sauf résultat inconnu et fichier manquant) les rendent au
brouillon ; au-delà de 5 fichiers, la liste en montre 5 et demande d'en retirer ; `jobs::outbox` relit chaque
contenu au moment de l'envoi (empreinte et type vérifiés) et compose un `multipart/mixed`. Sous la réponse envoyée, la page montre ses fichiers en pastilles (nom, taille, sans lien ni aperçu ; P1-T7d3), lus avec les pièces reçues par `store::attachments::for_messages`. Un contenu absent ou différent :
rien ne part, échec `attachment_missing` ; stockage illisible : nouvel essai (`attachment_unavailable`). Les fichiers jamais
envoyés sont effacés après 7 jours, et un contenu sans ligne (retrait, cascade, rangement sans ligne) est supprimé par la purge
des pièces jointes (table `reply_file_cleanups`) s'il ne sert plus.

## 7. Machine à états d'une conversation

Source : `domain::conversation::transition` (`crates/domain/src/conversation.rs`), seule définition des transitions. Prouvée par Kani.

```mermaid
stateDiagram-v2
  direction LR
  [*] --> Open: email reçu
  Open --> Pending: PublicReplySent
  Pending --> Open: MessageReceived, PublicReplyFailed
  Open --> Snoozed: Snooze
  Pending --> Snoozed: Snooze
  Snoozed --> Open: Timer, Unsnooze, MessageReceived, PublicReplyFailed
  Snoozed --> Pending: PublicReplySent
  Open --> Resolved: Resolve
  Pending --> Resolved: Resolve, AutoResolve (168 h)
  Snoozed --> Resolved: Resolve
  Resolved --> Open: Reopen, MessageReceived, PublicReplyFailed
  Resolved --> Pending: PublicReplySent
  Resolved --> Closed: AutoClose (720 h)
  Open --> Spam: MarkSpam
  Spam --> Open: NotSpam
  Closed --> [*]
```

Précisions que le dessin ne porte pas, pour rester lisible :

- `MarkSpam` vaut aussi depuis `Pending`, `Snoozed` et `Resolved` ; `Snooze` depuis `Snoozed` change seulement l'échéance ; `PublicReplySent` depuis `Pending` y reste.
- `PublicReplySent` ne change pas le statut si un message du client, ou l'échec d'une autre réponse, est entré depuis la mise en file (audit du 22 déc. 2026).
- Un message du client sur une demande déjà ouverte n'en change pas le statut, mais s'écrit (`MessageReceived`) et fait avancer la version.
- `Snooze` exige une échéance dans le futur ; `Timer` est refusé avant l'échéance.
- `Closed` est définitif : un nouveau message ouvre une conversation liée. Dans `Spam`, un message reçu ne change rien.

Toute autre transition est refusée (`InvalidTransition`). État réel : `Timer` est déclenché par la tâche `reveil` (§4), `AutoResolve`
et `AutoClose` (si la clôture est allumée : `service_settings`, sinon `auto_close = true`) par la tâche `echeances` (§4), chaque minute, au nom du système, jamais avant l'échéance (réglable ; sans réglage à l'écran, 168 h, et 720 h pour la clôture allumée au fichier, écoulées depuis le début du statut) ni si un message du contact est entré depuis. Il n'y a plus de traitement
particulier des demandes « sensibles » : une étiquette ordinaire suffit (migration `0028`).

## 8. Écriture d'une décision

Source : `crates/store/src/conversation.rs` (`PgRepo::commit`), `crates/store/migrations/0003_audit_log.sql`.

```mermaid
flowchart TB
  load["Lire la conversation<br/>et sa version"] --> decide["capacité typée, puis domain::decide<br/>pur : ni horloge, ni I/O<br/>hors transaction"]
  decide --> lock["BEGIN<br/>verrou de la ligne<br/>version revérifiée"]
  lock --> state["conversations<br/>version + 1"]
  state --> events["conversation_events<br/>ajout seul, aucune donnée personnelle"]
  events --> outbox["outbox<br/>si effet externe, clé d'idempotence unique"]
  outbox --> notify["NOTIFY conv_changed"]
  notify --> audit["audit_append()<br/>si l'action est auditée : chaîne de hachage"]
  audit --> commit["COMMIT"]
  load -. "version différente de celle du formulaire" .-> conflict["409, rien n'est écrit"]
  lock -. "version changée depuis la lecture" .-> conflict
```

La décision se prend **avant** la transaction, sur l'état lu (`crates/web/src/triage.rs` pour un agent, `crates/jobs/src/timers.rs` pour le réveil). La transaction ne refait pas le calcul : elle
verrouille la ligne, vérifie que la version est toujours celle sur laquelle la décision a été prise, puis écrit. Le store n'accepte
qu'un `Decided`, que seul `decide` fabrique. État, événement, outbox et, quand l'action est auditée, audit sont dans **la même
transaction** : tout est écrit, ou rien.

## 9. Modèle de données

Source : `crates/store/migrations/` (contrôlé par le test : toute table doit figurer ici, et réciproquement). Seules les clés et les
colonnes utiles à la lecture sont montrées ; le détail est dans `DATA_MODEL.md`. Les tables sont dessinées par groupes ; une
table d'un autre groupe y apparaît sans ses colonnes.

<!-- schema: tables -->
**Demandes** : qui écrit, à quel sujet, avec quelles étiquettes, quel agent la consulte ou y répond en ce moment, et qui une note mentionne.

```mermaid
erDiagram
  contacts ||--o{ contact_emails : "a pour adresses"
  contacts ||--o{ conversations : "ouvre"
  contacts ||--o| contact_erasures : "effacé"
  conversations ||--o{ messages : "contient"
  conversations ||--o{ conversation_events : "journal"
  conversations ||--o{ conversation_tags : "porte"
  tags ||--o{ conversation_tags : "étiquette"
  agents ||--o{ tag_proposals : "propose"
  agents ||--o{ conversations : "assigné"
  agents ||--o{ messages : "auteur"
  agents ||--o{ presence : "consulte ou écrit"
  conversations ||--o{ presence : "présence"
  conversations ||--o{ contact_form_replies : "créée par le formulaire"
  conversations ||--o{ tracking_tokens : "suivie par lien"
  messages ||--o{ note_mentions : "mentionne"
  agents ||--o{ note_mentions : "mentionné"

  contacts {
    uuid id PK
    timestamptz erased_at
  }
  contact_erasures {
    uuid contact_id PK
    timestamptz erased_at
    timestamptz listed_at
  }
  erasure_blobs {
    bytea blob_sha256 PK
    timestamptz queued_at
  }
  erased_raws {
    bytea raw_sha256 PK
    timestamptz listed_at
  }
  erasure_followups {
    uuid contact_id PK
    timestamptz queued_at
  }
  contact_emails {
    citext email PK
    uuid contact_id FK
    email_status status
    timestamptz bounced_at
    bool bounced_was_verified
  }
  conversations {
    uuid id PK
    bigint number UK
    uuid contact_id FK
    uuid mailbox_id FK
    conv_status status
    uuid assignee_id FK
    citext confirmed_email FK
    citext reply_email FK
    bigint version
  }
  messages {
    uuid id PK
    uuid conversation_id FK
    message_kind kind
    message_delivery delivery
    bytea raw_blob_sha256
  }
  conversation_events {
    uuid id PK
    uuid conversation_id FK
    int schema_version
    timestamptz at
  }
  tags {
    uuid id PK
    jsonb label
    text description
    bigint version
    uuid merged_into FK
    timestamptz archived_at
  }
  conversation_tags {
    uuid conversation_id PK
    uuid tag_id PK
  }
  catalogue_items {
    uuid id PK
    text kind "product, platform ou theme"
    text slug "le code, unique par sorte, figé"
    boolean retired "jamais supprimée"
  }
  tag_proposals {
    uuid id PK
    uuid proposed_by FK
    timestamptz created_at
  }
  note_mentions {
    uuid message_id PK
    uuid agent_id PK
    uuid conversation_id FK
    timestamptz seen_at
  }
  presence {
    uuid conversation_id PK
    uuid agent_id PK
    presence_kind kind
    timestamptz expires_at
  }
  contact_form_challenges {
    bytea nonce PK
    timestamptz expires_at
  }
  contact_form_replies {
    bytea key_sha256 PK
    uuid conversation_id FK
    timestamptz expires_at
  }
  tracking_tokens {
    bytea token_hash PK
    uuid conversation_id FK
    timestamptz expires_at
    timestamptz revoked_at
  }
  agents {
    uuid id PK
    citext email UK
    agent_role role
    boolean available
    text[] muted_notices
    time quiet_from
    time quiet_until
    text quiet_zone
    time digest_at
    text digest_zone
    timestamptz security_changed_at
    timestamptz bot_stopped_at
  }
```

**Courrier reçu** : de la boîte mail au message d'une demande.

```mermaid
erDiagram
  mailboxes ||--o{ conversations : "reçoit"
  mailbox_servers ||--o{ mailboxes : "tient les serveurs de son secret"
  mailboxes ||--o| mailbox_last_sent : "dernière réponse partie"
  mailboxes ||--o{ inbound_emails : "relève"
  inbound_emails ||--o| inbound_outcomes : "issue"
  inbound_emails ||--o| inbound_queue : "attend son traitement"
  mailboxes ||--o{ inbound_queue : "attend"
  inbound_emails ||--o| inbound_starts : "débuts de traitement"
  inbound_emails ||--o| inbound_purges : "brut purgé"
  messages ||--o{ inbound_outcomes : "devient"
  messages ||--o| email_meta : "en-têtes"
  messages ||--o{ attachments : "pièces jointes"
  mailboxes ||--o{ canary_probes : "sondes"
  inbound_emails ||--o| canary_probes : "sonde revenue"
  mailboxes ||--o{ reconcile_reports : "rapprochements"
  reconcile_reports ||--o{ reconcile_gaps : "écarts"
  reconcile_reports ||--o{ reconcile_pending : "pas encore relevés"
  inbound_emails ||--o{ reconcile_gaps : "écart du registre"
  inbound_emails ||--o{ inbound_copies : "copies sous un autre UID"

  mailboxes {
    uuid id PK
    citext address UK
    boolean enabled
    text send_mode
    bigint last_uid
    bigint setup_version
  }
  mailbox_servers {
    text name PK
    text imap_host
    text smtp_host
  }
  mailbox_last_sent {
    uuid mailbox_id PK
    timestamptz sent_at
  }
  inbound_emails {
    uuid id PK
    uuid mailbox_id FK
    bytea raw_sha256 UK
  }
  inbound_outcomes {
    uuid inbound_id PK
    uuid message_id FK
  }
  inbound_queue {
    uuid inbound_id PK
    timestamptz received_at
  }
  inbound_starts {
    uuid inbound_id PK
    smallint starts
  }
  inbound_purges {
    uuid inbound_id PK
    text reason
  }
  email_meta {
    uuid message_id_pk PK
    jsonb auth_results
    boolean sender_mismatch
  }
  attachments {
    uuid id PK
    uuid message_id FK
    scan_status scan
    timestamptz expires_at
  }
  canary_probes {
    uuid id PK
    uuid mailbox_id FK
    bytea token_hash UK
    uuid inbound_id FK
    timestamptz seen_at
  }
  reconcile_reports {
    uuid id PK
    uuid mailbox_id FK
    timestamptz ran_at
    text outcome
    integer missing
  }
  reconcile_gaps {
    uuid id PK
    uuid report_id FK
    text kind
    bigint uid
    uuid inbound_id FK
  }
  reconcile_pending {
    uuid report_id PK
    text folder PK
    bigint uid_validity
    bigint uid
    timestamptz arrived
  }
  inbound_copies {
    uuid mailbox_id PK
    bigint uid PK
    uuid inbound_id FK
  }
```

**Courrier envoyé** : la file d'envoi et la trace de chaque remise.

```mermaid
erDiagram
  messages ||--o{ outbox : "à envoyer"
  outbox ||--o{ outbound_emails : "remises"
  messages ||--o{ outbound_emails : "trace d'envoi"
  messages ||--o| reply_actions : "actions de macro"
  agents ||--o{ reply_actions : "auteur"

  outbox {
    uuid id PK
    outbox_kind kind
    text idempotency_key UK
    uuid message_id FK
    text recipient
    text_array signatures
    text tool_name
    text language
    timestamptz not_before
    timestamptz lease_until
    timestamptz held_at
  }
  outbound_emails {
    uuid id PK
    uuid outbox_id FK
    uuid message_id FK
    bytea raw_sha256
    int attempt
  }
  reply_actions {
    uuid message_id PK
    uuid agent_id FK
    text status
    timestamptz applied_at
  }
```

**Comptes et sessions.**

```mermaid
erDiagram
  agents ||--o{ agent_passkeys : "possède"
  agents ||--o{ agent_recovery_codes : "possède"
  agents ||--o{ sessions : "ouvre"
  agents ||--o{ agent_invitations : "invite"
  agents ||--o{ agent_grants : "reçoit"
  agents ||--o{ agent_sponsors : "invité ou promu par"
  agents ||--o{ team_members : "membre"
  teams ||--o{ team_members : "compose"
  agents ||--o{ settings : "modifie"

  agent_passkeys {
    bytea credential_id PK
    uuid agent_id FK
  }
  agent_recovery_codes {
    uuid agent_id PK
    bytea code_hash PK
    timestamptz used_at
  }
  sessions {
    bytea id_hash PK
    uuid agent_id FK
    text kind
    timestamptz expires_at
    timestamptz revoked_at
  }
  agent_sponsors {
    uuid agent_id PK
    uuid sponsor_id PK
  }
  agent_grants {
    uuid agent_id PK
    agent_grant grant_name PK
    uuid granted_by FK
    timestamptz granted_at
    timestamptz ends_at
  }
  agent_invitations {
    bytea token_hash PK
    citext email
    uuid created_by FK
    timestamptz expires_at
    timestamptz used_at
  }
  teams {
    uuid id PK
    text name "unique en service, sans la casse"
    bigint version
    timestamptz retired_at
  }
  team_members {
    uuid team_id PK
    uuid agent_id PK
  }
  settings {
    text key PK
    jsonb value
  }
```

**Bibliothèque de réponses et brouillons** (P1-T12) : une réponse, ses révisions immuables par langue ; une traduction pointe la
révision du français qu'elle traduit. Un brouillon de réponse par agent et par demande.

```mermaid
erDiagram
  agents ||--o{ responses : "responsable"
  responses ||--o{ response_revisions : "révisions"
  response_revisions |o--o{ response_revisions : "traduit"
  responses ||--o{ response_images : "captures"
  agents ||--o{ response_revisions : "auteur"
  agents ||--o{ drafts : "écrit"
  routing_rules ||--o{ routing_shares : "parts"
  tags ||--o{ routing_rules : "filtre"
  catalogue_items ||--o{ routing_rules : "filtre"
  agents ||--o{ routing_shares : "destination"
  teams ||--o{ routing_shares : "destination"
  conversations ||--o{ drafts : "brouillon"
  agents ||--o{ reply_files : "joint"
  conversations ||--o{ reply_files : "fichiers de la réponse"
  messages |o--o{ reply_files : "envoyés avec"
  reply_files ||..o{ reply_file_cleanups : "contenu à vérifier"
  team_settings ||..o{ responses : "langue d'origine proposée"

  responses {
    uuid id PK
    text scope
    boolean official
    boolean after_action
    uuid owner_id FK
    text source_lang
    timestamptz archived_at
    text import_key
    boolean to_review
    text action_assign
    text action_status
  }
  response_revisions {
    uuid response_id PK
    text lang PK
    int revision PK
    jsonb body_links
    int source_fr_revision FK
    text origin_lang FK
    int origin_revision FK
    text_array body_sources
    text_array email_sources
    text title
  }
  response_images {
    uuid response_id PK
    uuid image_id PK
    text filename
  }
  team_settings {
    boolean singleton PK
    text responses_source_lang
    text responses_unknown_lang
  }
  role_rights {
    boolean singleton PK
    bigint version
    text[] agent_rights
    text[] admin_rights
    int wait_hours
    text[] next_agent_rights
    text[] next_admin_rights
    int next_wait_hours
    timestamptz next_at
  }
  service_settings {
    boolean singleton PK
    bigint everyday_version
    int auto_resolve_hours
    int reply_cancel_secs
    bigint lasting_version
    int auto_close_hours
    int raw_days
    int sent_file_days
    int received_file_days
    int bot_list_email_months
    int bot_list_settled_months
    int bot_report_days
    int article_feedback_days
    int mailbox_archive_months
    int anonymise_months
    int bot_review_days
    bigint images_version
    int library_images
    int person_images
    bigint reminders_version
    int sla_soon_hours
    int article_review_days
    int answer_review_days
    int translation_late_days
    int notice_keep_hours
    bigint zone_version
    text time_zone
    bigint hours_version
    text[] team_hours
    bigint languages_version
    text[] languages
    text default_language
    text[] setup_passed
    boolean setup_ended
    boolean setup_profile
    bigint pauses_version
    int pause_usual_hours
    int pause_2_hours
    int pause_3_hours
    int pause_4_hours
    int pause_5_hours
    bigint ai_version
    boolean ai_on
    int ai_calls_a_day
    int ai_fresh_days
    text[] ai_uses
    bigint ai_topics_version
    text[] ai_topics
    bigint signed_in_version
    int signed_in_idle_hours
    int signed_in_max_days
    bigint updates_version
    text updates_mode
    int updates_hour
    timestamptz updates_checked_at
    text updates_found
    boolean updates_security
    boolean updates_by_hand
    bigint signature_version
    signature_text signature_fr
    signature_text signature_ar
    signature_text signature_en
    bigint org_version
    organisation_line org_name
    signature_text org_address
    text org_contact
    organisation_line org_host
    organisation_line org_mail_host
    int org_backup_days
    boolean org_outside_eu
    timestamptz privacy_updated_at
    boolean routing_on
    boolean follow_up_same_person
    bigint bot_version
    boolean bot_lockout_on
    int bot_lockout_hours
    text bot_second_person
    boolean bot_next_lockout_on
    int bot_next_lockout_hours
    text bot_next_second_person
    timestamptz bot_next_at
    bigint tool_version
    organisation_line tool_name
    bigint accent_version
    text accent
    bigint logo_version
    bytea logo
    bigint help_version
    text help_center
    bigint public_bot_version
    text public_bot
    bigint form_version
    boolean form_on
    text_array form_sites
    text_array form_disposable
    uuid form_mailbox FK
    bigint mail_version
    text mail_sending
    boolean mail_canary
    text mail_origin
    bigint links_version
    text[] allowed_links
  }
  routing_rules {
    uuid id PK
    text name
    int position
    boolean enabled
    bigint version
    text language
    conv_channel channel
    uuid tag_id FK
    conv_priority priority
    uuid product_id FK
  }
  routing_shares {
    uuid id PK
    uuid rule_id FK
    uuid agent_id FK
    uuid team_id FK
    smallint percent
  }
  drafts {
    uuid conversation_id PK
    uuid agent_id PK
    bigint base_version
    timestamptz updated_at
  }
  reply_files {
    uuid id PK
    uuid conversation_id FK
    uuid agent_id FK
    uuid message_id FK
    bytea blob_sha256
    text sniffed_mime
    bigint size_bytes
    timestamptz purged_at
  }
  reply_file_cleanups {
    uuid id PK
    bytea blob_sha256
    timestamptz not_before
  }
```

**Bot** (P5-T3a, format 2 depuis P5-T3e, format 3 depuis P5-T15b) : versions en ajout seul, un pointeur (une ligne, créée arrêtée et sans version), les changements en attente
(une ligne, graphe au format du fichier d'échange, prochains identifiants de bloc `next_id` et de parcours `next_flow`) et les gestes faits depuis la version en ligne (sorte de geste et cible, jamais de texte) ;
les écarts marqués par le dernier retour arrière (P5-T3b4b), qui bloquent la mise en ligne tant qu'il en reste ;
les réponses données au bot avant d'écrire une demande (P5-T15d), déclarées par le visiteur ;
les listes sans demande et leurs entrées (P5-T16a, `store::bot_lists`), que remplit l'envoi public d'un bloc « Ajouter à une liste » (P5-T16b, `web::bot_entry`).

```mermaid
erDiagram
  bot_versions ||--o| bot_live : "désignée"
  bot_versions ||--o| bot_draft : "version de départ"
  agents ||--o{ bot_versions : "auteur, accord"
  agents ||--o{ bot_draft_ops : "auteur"
  bot_versions ||--o{ bot_discarded : "retour qui les marque"
  bot_versions ||--o{ conversations : "parcours suivi"
  conversations ||--o{ bot_answers : "réponses au bot"
  bot_versions |o--o{ bot_answers : "questions posées"
  bot_versions ||--o{ bot_version_images : "montre"
  article_images ||--o{ bot_version_images : "montrée par"
  agents ||--o| bot_approvals : "accord en attente"
  agents ||--o{ bot_reports : "auteur, suite"
  agents ||--o{ bot_reviews : "revue faite"
  agents ||--o| bot_presence : "dans l'éditeur"
  agents ||--o{ ai_runs : "demande un brouillon"
  conversations ||--o{ ai_runs : "brouillons de l'IA"
  messages ||--o{ ai_runs : "message lu"
  ai_runs ||--o| ai_drafts : "texte proposé"
  ai_runs ||--o{ ai_run_sources : "fiches citées"
  agents |o--o| ai_service : "déclare contrat et registre"
  agents ||--o{ ai_sandbox : "essaie l'IA"
  conversations ||--o{ ai_texts : "textes de l'IA"
  messages ||--o{ ai_texts : "message traduit"
  agents ||--o{ ai_texts : "demande une traduction"
  conversations ||--o| ai_tags : "étiquette proposée par l'IA"
  messages ||--o{ ai_tags : "message lu"
  tags |o--o{ ai_tags : "proposée"
  agents |o--o{ ai_tags : "écarte"
  bot_versions |o--o{ bot_reports : "version lue"
  bot_versions ||--o{ bot_stats_daily : "écrans vus"
  bot_lists ||--o{ bot_list_entries : "range"
  bot_versions ||--o{ bot_list_entries : "parcours suivi"
  bot_list_entries |o--o{ bot_list_entries : "doublons"
  bot_list_entries |o--o| conversations : "demande"
  bot_list_entries ||--o{ bot_list_answers : "réponses au bot"

  bot_versions {
    bigint number PK
    text origin
    text texts
    bytea content_digest
    uuid author_id FK
    uuid approver_id FK
    uuid op_id UK
    timestamptz redacted_at
  }
  bot_live {
    smallint id PK
    bigint version FK
    text state
    text stop_reason
    text instance
    bigint stopped_version FK
    uuid stopped_by FK
    timestamptz stopped_at
  }
  bot_draft {
    smallint id PK
    bigint revision
    bigint next_id
    bigint next_flow
    text plan
    bigint base_version FK
  }
  bot_draft_ops {
    bigint id PK
    uuid op_id UK
    text gesture
    bigint target
    uuid author_id FK
    text previous
    bytea file_digest
  }
  bot_layout {
    bigint block PK
    integer x
    integer y
  }
  bot_notes {
    bigint block PK
    text text
  }
  bot_presence {
    uuid agent_id PK, FK
    bigint flow
    bigint block
    presence_kind kind
    timestamptz expires_at
  }
  bot_approvals {
    uuid approver_id PK
    bytea content_digest
    timestamptz approved_at
  }
  bot_version_images {
    bigint version PK
    uuid image_id PK
  }
  bot_answers {
    uuid conversation_id PK
    smallint rank PK
    bigint version FK
    bigint question
    boolean verified
    text value
  }
  bot_reports {
    uuid id PK
    bigint block
    bigint version FK
    text reason
    text lang
    text comment
    uuid author_id FK
    text outcome
    uuid settled_by FK
    timestamptz settled_at
  }
  ai_runs {
    uuid id PK
    uuid conversation_id FK
    uuid message_id FK
    uuid requested_by FK
    text proposal
    text reason
  }
  ai_drafts {
    uuid run_id PK
    text body
  }
  ai_texts {
    uuid id PK
    uuid conversation_id FK
    uuid message_id FK
    uuid requested_by FK
    text kind
    text lang
    text body
    text reason
  }
  ai_tags {
    uuid conversation_id PK
    uuid message_id FK
    uuid tag_id FK
    uuid dismissed_by FK
    timestamptz started_at
    timestamptz dismissed_at
  }
  ai_orders {
    uuid id PK
    timestamptz started_at
    text model
    integer calls
    bigint input_used
    bigint output_used
  }
  ai_sandbox {
    uuid id PK
    uuid requested_by FK
    text question
    text proposal
    text reason
    smallint failed_check
    text sent
    jsonb cards
  }
  ai_service {
    boolean singleton PK
    uuid id
    uuid revision
    text address
    text model
    bytea key_sealed
    timestamptz tested_at
    uuid contract_by FK
    uuid register_by FK
  }
  ai_run_sources {
    uuid run_id PK
    smallint place PK
    text kind
    uuid source_id
  }
  bot_reviews {
    uuid id PK
    uuid reviewer_id FK
    timestamptz reviewed_at
  }
  bot_stats_daily {
    date day PK
    bigint version PK, FK
    text lang PK
    text channel PK
    bigint block PK
    text event PK
    integer count
  }
  bot_lists {
    uuid id PK
    text name
    timestamptz archived_at
  }
  bot_list_entries {
    uuid id PK
    uuid list_id FK
    bigint bot_version FK
    text bot_at
    text locale
    text status
    timestamptz status_since
    text note
    bigint revision
    uuid merged_into FK
    uuid conversation_id FK
  }
  bot_list_answers {
    uuid entry_id PK
    smallint rank PK
    bigint question
    boolean is_email
    text value
  }
  bot_discarded {
    bigint id PK
    bigint version FK
    text change
    bigint flow
    bigint block
    text place
    smallint button
    uuid response_id
    text lang
  }
```

**Bulletins** (P4-T4a, `store::bulletins`, page `/kb/bulletins`) : brouillon, puis en ligne avec son avancement, puis clos. En ligne, il est aussi au-dessus de la liste des demandes de l'équipe (P4-T4d). Il se corrige tant qu'il est un brouillon ou en ligne (P4-T4e, page `/kb/bulletins/{id}`). Les produits concernés se cochent dans le catalogue (P4-T4f) ; seule l'équipe les voit. Une demande se lie à un bulletin (P4-T4c) ; une fois clos, chaque demande liée reçoit au plus une réponse groupée, son propre message et son propre email (`store::bulletin_reply`, page `/kb/bulletins/{id}/reply`).

```mermaid
erDiagram
  agents ||--o{ bulletins : "crée"
  bulletins ||--o{ bulletin_texts : "une par langue"
  bulletins ||--o{ bulletin_products : "concerne"
  catalogue_items ||--o{ bulletin_products : "produit"
  bulletins |o--o{ conversations : "liées"
  bulletins |o--o{ messages : "réponse groupée"

  bulletins {
    uuid id PK
    smallint severity
    bulletin_status status
    timestamptz published_at
    timestamptz ends_at
    bigint revision
  }
  bulletin_texts {
    uuid bulletin_id PK
    text locale PK
    text title
    text message
  }
  bulletin_products {
    uuid bulletin_id PK
    uuid item_id PK
  }
```

**Centre d'aide** (P4-T1b) : une page par langue avec sa copie de travail ; versions publiées en ajout seul ; une traduction pointe son
original et la version de l'original qu'elle traduit. Une version garde le lien vers ses images (P4-T1e). L'éditeur (`/kb`, P4-T1f) écrit la copie de travail et ses métadonnées, la fait relire et la publie ; il range aussi les collections, crée les traductions d'un original publié (P4-T1f3a) et envoie des images (P4-T1f3b).

```mermaid
erDiagram
  kb_collections ||--o{ articles : "range"
  articles ||--o{ articles : "traduit"
  articles ||--o{ article_versions : "publications"
  article_versions |o--o{ articles : "visible, ou traduite"
  agents ||--o{ articles : "dernier auteur"
  agents ||--o{ article_versions : "auteur, relecteur"
  agents ||--o{ article_images : "envoie"
  article_versions ||--o{ article_version_images : "cite"
  article_images ||--o{ article_version_images : "citée par"
  article_versions ||--o{ article_feedback : "avis des visiteurs"
  articles ||--o{ redirects : "anciennes adresses"

  kb_collections {
    uuid id PK
    text slug UK
    jsonb titles
  }
  articles {
    uuid id PK
    uuid collection_id FK
    uuid translation_group FK
    text locale
    text slug
    text import_key
    kb_status status
    integer live_version FK
    integer source_version FK
    bigint revision
    kb_authority authority
    timestamptz last_reviewed_at
  }
  article_versions {
    uuid article_id PK
    integer number PK
    text title
    text body_md
    integer source_version
    uuid author_id FK
    uuid reviewed_by FK
  }
  article_images {
    uuid id PK
    article_image_state state
    bytea source
    bytea png
    uuid author_id FK
  }
  article_version_images {
    uuid article_id PK
    integer number PK
    uuid image_id PK
  }
  article_feedback {
    bigint id PK
    uuid article_id FK
    integer version_number FK
    text locale
    boolean useful
    text comment
    timestamptz created_at
  }
  redirects {
    text from_path PK
    uuid article_id FK
  }
```

**Audit** : tables sans clé étrangère.

```mermaid
erDiagram
  audit_log {
    bigint seq PK
    text action
    bytea prev_hash UK
    bytea hash
  }
  chain_lock {
    boolean id PK
  }
  audit_anchors {
    uuid id PK
    bigint seq
    bytea hash
    timestamptz sent_at
  }
```

**Copies complètes** (0159) : l'état de chaque copie demandée ; la copie est un dossier du serveur.

```mermaid
erDiagram
  agents ||--o{ full_exports : "demande"
  full_exports {
    uuid id PK
    text status
    uuid requested_by FK
    timestamptz requested_at
    timestamptz finished_at
    text failure
    bigint erasures
    text removal
  }
```

`audit_log` et `chain_lock` vivent dans le schéma `audit`. `audit_anchors` est le relevé des empreintes d'audit parties par email : il
recopie un numéro et une empreinte de `audit_log`, sans clé étrangère. `inbound_purges` est écrite par l'effacement d'un contact
(P2-T8b) ; la raison `retention` attend la durée de conservation du brut (§12). `erasure_blobs` (empreintes de contenus effacés à supprimer
du stockage) et `erased_raws` (empreintes des bruts effacés, même purgés avant pour rétention, copiées dans la liste hors base ; un email de même empreinte est purgé dès
son enregistrement, 0094) n'ont pas de clé étrangère : un contenu est partagé par empreinte. `erasure_followups` (0094) : fiches
liées à une personne effacée, notées dans sa transaction et effacées à la suite par la tâche `effacement`.

## 10. Rôles SQL : qui peut écrire quoi

Sources : `deploy/stack/initdb/`, `crates/store/src/setup.rs`, droits `GRANT` des migrations, `0003_audit_log.sql`.

```mermaid
flowchart LR
  bootstrap["bootstrap<br/>(superutilisateur, premier déploiement)"] -->|"crée les rôles"| roles(("rôles"))
  migrate["migrate<br/>(rôle migrator)"] -->|"possède et modifie le schéma"| tables[("tables public")]
  app["app<br/>(rôle app_rw)"] -->|"droits par colonne,<br/>jamais le schéma"| tables
  app -->|"EXECUTE seulement"| append["audit.audit_append()<br/>SECURITY DEFINER, à audit_writer"]
  append -->|"INSERT"| auditlog[("audit.audit_log<br/>à audit_owner<br/>ni UPDATE, ni DELETE, ni TRUNCATE")]
  ro["lecture seule (rôle app_ro)<br/>tâche empreinte_audit, commande audit-check"] -->|"SELECT restreint"| tables
  ro -->|"SELECT, verify_chain()"| auditlog
```

L'application ne peut ni modifier le schéma, ni écrire directement dans le journal d'audit, ni le réécrire. Pour l'effacement d'un contact
(P2-T8b, migration 0091), elle reçoit quelques droits de plus (vider les métadonnées email, supprimer les pièces jointes, marquer un brut
purgé, remplacer un destinataire par `erased@invalid`) que des déclencheurs limitent aux lignes d'un contact déjà effacé, et aux seules
valeurs vides, pour tout rôle sauf `migrator` et un superutilisateur ; `erase_contact` tourne avec ses droits (pas de `SECURITY DEFINER`). Un effacement ne se défait pas, ne se pose qu'avec sa ligne
du registre `contact_erasures` (déclencheur vérifié à la validation), et rien ne se rattache ni ne se réécrit ensuite chez un contact effacé. Pour
la rétention (P2-T8b4, 0095), elle peut marquer purgés un brut traité et reçu depuis 44 jours, et un fichier envoyé d'une demande fermée depuis 89 jours : d'autres déclencheurs refusent le reste. La fin de garde d'une pièce reçue suit la durée réglée (déclencheur `realign_attachments`, 0171) : un autre déclencheur refuse toute autre valeur, et toute valeur sur une pièce déjà purgée. D'une boîte mail, elle n'écrit que
les curseurs de relève et le mode d'envoi (`send_mode`, P2-T10a, changé par la seule commande du serveur `mailbox-send-mode`). Avec son rôle d'écriture
elle ne peut pas non plus le lire : la tâche `empreinte_audit` ouvre pour cela une seconde connexion, en `app_ro`.
Fonctions qu'elle peut exécuter (`EXECUTE`, retiré à `PUBLIC`) : `audit.audit_append` (0003), `agent_invitation_acceptable` (0006), `session_usable` (0007) et `session_usable_under` (0172, durées réglées), `search_normalize` (0062), `request_notice_useful`, `digest_requests` et `notice_still_useful` (0170, un avis de demande sert-il encore), `conversation_sla` (0090, échéances SLA de l'inbox, P2-T4c1) et `conversation_due` (0212, échéance d'une demande, P2-T56a).

## 11. De la PR au serveur

Sources : `.github/workflows/ci.yml`, `deploy/version.sh`, `deploy/stack/deploy.sh` (appelé par `deploy/stack/release.sh`, P2-T22k).

![Du code au serveur : contrôles de la CI sur la pull request, publication de l'image signée et page de la version, puis mise en service avec sauvegarde, test et retour arrière](schemas/livraison.svg)

`check` et `e2e` tournent chacun sur deux runners qui se partagent les tests (P2-T22o). `scope` décide d'abord si `kani` (code de `domain` ou outillage changé, toujours sur main) et `mutants` (code Rust changé) réservent des runners ; `mutants` (test de mutation sur le code modifié) ne tourne que sur les PR ; `publish` attend `check`, `gitleaks`, `kani`, `e2e` et
`image` ; `release` (P2-T51) attend `publish` et n'écrit la page GitHub d'une version que si le commit pose un nouveau numéro en tête de `docs/VERSIONS.md` (`deploy/version.sh`). Le retour arrière remet l'ancienne image, jamais l'ancien schéma : d'où la sauvegarde juste avant la migration.

## 12. Écart avec la cible, et tenue à jour

Prévu par `ARCHITECTURE.md` et `PLAN.md`, **pas encore dans le code** : stockage objet, alerte extérieure dans un cluster (suite de P2-T7c), ajout d'une boîte mail à l'écran (P2-T38c), réponse de l'IA au public (P7).

Présent, avec ses limites :

- **Notes internes** : écrites depuis la page d'une demande (`web::note`, `store::note`, P1-T10a), jamais envoyées (aucune ligne d'outbox ; la base refuse `delivery` autre que `none`) ; les mentions `@` (P1-T10b) et la vue « Mentions » avec ses mentions non lues (P1-T10c1, `store::note::mark_seen` à l'ouverture de la demande) existent ; l'annonce par email d'une mention ou d'une assignation (`notify_agent`, P1-T10c2) aussi.
- **Recherche** : la page « Demandes » (`store::search`, P1-T21e1) cherche des mots normalisés (arabe sans tashkil ni tatweel, formes d'alif, de ya et de ta marbuta réunies, latin sans accents : `domain::search::normalize` et la fonction SQL `search_normalize`, P2-T5a) comme une suite dans la forme stockée à l'écriture (colonnes générées `*_search`), avec les filtres `tag:`, `lang:` et `from:`, bornée par la période et 200 résultats ; la liste se filtre par vue, étiquette, priorité, agent, ancienneté, réponse attendue, langue, canal, produit et thème. Depuis P2-T5b, la suite est cherchée par `LIKE '%…%'` (motif échappé, même sens) que servent les index GIN de `pg_trgm` (migration 0065, ADR 0023) ; il n'y a ni lemmatisation par langue ni tolérance aux fautes de frappe. Ses gestes en lot (`/search/bulk`, P1-T21e2) passent par le même chemin que le tri d'une demande (`decide`, `PgRepo::commit`), une demande à la fois.
- **Effacement d'un contact (RGPD)** : `store::erasure::erase` (capacité `CanErasePerson`, D3, et ré-authentification « clé » consommée dans la transaction) traite toute la liste d'effacement de DATA_MODEL dans une transaction (fonction SQL `erase_contact`, migration 0091), avec la ligne d'audit `contact.erased` ; la tâche `effacement` tient la liste hors base, la rejoue après une restauration et supprime les fichiers. La page `/c/{numéro}/erase` (`web::erase_person`, P2-T8b2) l'appelle depuis une demande.
- **Durées de conservation** (P2-T8b4) : le brut des emails et les fichiers envoyés ont leur réglage, éteint par défaut : `service_settings` (P2-T8a, `store::service_settings`), sinon `[retention]` ; l'anonymisation des vieilles demandes (P2-T8b5, tâche `anonymisation`) est une option décochée au départ.
- **Lecture du journal d'audit** (P2-T24) : `/admin/audit` (capacité `CanReadAudit`, D18), `store::audit_read` au rôle `app_ro`. Lecture seule. **Export à la demande** : `/admin/audit/export` (`web::admin_audit_export`, D21 et ré-authentification « clé » pour ce geste), `store::audit_export` : clé vérifiée, fichier signé lu en `app_ro`, puis clé consommée et audit `audit.exported` (lignes de départ et de fin, nombre, complet ou non) dans une transaction ; le fichier part ensuite au navigateur, un à la fois. Un fichier se vérifie avec la commande `audit-file` de `app` (entrée standard, secret `ip_hash_key`, sans la base).
- **Export d'un contact (RGPD)** : `store::contact_export` (capacité `CanExportPerson`), `export.json` et fichiers numérotés, audit `contact.exported` (format : DATA_MODEL). Deux voies : la commande du serveur `app contact-export`, dans un dossier neuf ; la page `/c/{numéro}/export` (D3 et ré-authentification « clé » pour cette personne, consommée avec l'audit), dans une archive `.zip` faite en mémoire (`store::zip`), bornée plus bas, une à la fois.
- **Export complet de portabilité** (P2-T13a, b, d) : `/admin/export` (`web::admin_export`, D21 et ré-authentification « clé » pour ce geste) note la demande (`store::full_copies`, table `full_exports`), prévient les administrateurs et propriétaires, et la passe par la mémoire à la tâche `copie_complete` (`jobs::full_export`). `store::full_export` écrit les tables, les contenus gardés, le journal d'audit signé et le manifeste dans `<blob_dir>/exports/<id>`, avec l'audit `data.exported` ; place libre et taille bornées. Rien ne passe par le navigateur.
- **Reprise des réponses types d'un ancien outil** (P4-T3c) : `store::response_import` (capacité `CanImportContent`, D5 relu en base), par la commande `app responses-import` ; `ResponseState::ToReview` jusqu'à « Mettre en service » (audit `response.imported`, puis `response.reviewed`).
- **Reprise des articles d'un ancien outil** (P4-T3a) : `store::help_import` (capacité `CanImportContent`, au nom d'un compte actif qui a D13 et D14, relus en base), par la commande `app articles-import` ; tout en brouillon, audit `article.created` et `help_center.imported`.
- **Import complet** (P2-T13c) : `store::full_import` (capacité `CanImportEverything`), par la commande `app import-all` en `migrator`, dans une base neuve de la même version ; aucun envoi en attente ne repart, boîtes en marche parallèle, audit `data.imported`.
- **Fichier des réglages** (P2-T42b) : `/admin/settings-file` (`web::admin_settings_file`) ; lu et écrit par `kb::settings_file`, repris en une transaction par `store::service_settings::copy` (D20 et ré-authentification « clé »), une ligne `settings.changed` par réglage changé. Une liste fermée : ni secret, ni site public, ni envoi, ni boîte, ni IA, ni protections du bot, ni mises à jour.
- **Centre d'aide** : règles (`domain::article`), tables (`store::articles`), images (`store::article_images`), rendu (`kb::article_html`), éditeur `/kb` et bulletins existent ; les pages publiques (`web::help_public`), leur recherche (`web::help_search`) et l'avis des visiteurs (`web::help_feedback`) sont éteints par défaut. Une ancienne adresse d'article (table `redirects`, écrite par l'import) mène par une 301 à sa page en ligne (`web::help_moved`).
- **IA** : `ai` et la tâche `brouillons_ia` proposent un brouillon que l'agent demande, relit et insère (`web::ai_draft`) ; un propriétaire l'allume à `/admin/ai`. Le modèle local lit toujours le message ; chaque fonction a son choix (`domain::ai_use`), et un service extérieur, enregistré et testé par le relais (`web::admin_ai_service`, `store::ai_service`, `ai::trial`), peut écrire les réponses à partir d'une fiche (`ai::outside`) ; une phrase de « Demander » que les tables ne reconnaissent pas choisit une ligne d'un menu fermé, lue par le modèle local (`jobs::ai_orders`, `ai::order`), à valider ; une étiquette est proposée à l'arrivée, qu'un agent ajoute ou écarte (`jobs::ai_tags`, `ai::tagging`, `web::ai_tag`) ; un administrateur essaie les réponses sur une question inventée (`web::admin_ai_sandbox`, `store::ai_sandbox`) ; pas encore d'évaluation (P6-T6).
- **Bot** : son graphe et ses règles (`domain::bot_flow`), son fichier d'échange (`kb`), sa mise en ligne, son retour arrière et son arrêt (`store`) existent ; `/bot` montre ses changements en attente et sa version en ligne (`web::bot_editor`) et modifie leurs textes, leurs réglages et leur forme : ajouter, relier, retirer un bloc (`web::bot_gesture`, `web::bot_new`), `/bot/review` les fait relire, reçoit l'accord d'une deuxième personne puis les met en ligne (`web::bot_publish`), `/bot/history` ses versions et ce que chacune a changé (`web::bot_history`), d'où l'on revient à l'une d'elles (`web::bot_back`), `/bot/import` remplace ses changements en attente par un fichier (`web::bot_import`), `/bot/export` les rend dans un fichier, comme une version depuis sa page (`web::bot_export`), où ses textes s'effacent aussi (`web::bot_redact`), `/bot/figures` dit combien de visites chaque écran a reçues et comment elles l'ont quitté (`web::bot_figures`), `/bot/uncovered` les demandes qu'il aurait pu éviter (`web::bot_uncovered`), et sa page publique (`web::bot_page`, `/w/v1/bot`), éteinte par défaut, montre le bot d'exemple ou la version en marche, avec ses questions et le formulaire en dernier écran ; elle compte les écrans vus de la version en marche (`web::bot_events`, `store::bot_stats`).
- **Formulaire de contact** : ses règles (`domain::contact_form`), sa preuve de travail (`domain::proof_of_work`, clé `web::contact_challenge`) et l'usage unique d'un défi (`store::contact_form`, table `contact_form_challenges`, sans lien avec les autres) existent (P3-T1a), ainsi que la création de la demande en une transaction (`store::contact_form::create`, relances dans `contact_form_replies`, P3-T1b ; ses fichiers joints dans `attachments`, `domain::contact_files`, P3-T3d) ; l'accusé de réception et son lien de suivi (`tracking_tokens`, P3-T1c) partent par la tâche `accuses` si `form_ack_from` est réglé ; deux adresses publiques les appellent (`web::contact_form`, P3-T1d1), éteintes sauf `widget_enabled = true`, comme la page du formulaire qui les appelle (`web::contact_page`, P3-T2a ; elle lit les produits de `catalogue_items`, et le produit choisi va dans `conversations.product`, P3-T3c2), que le bouton posé sur un site ouvre dans un cadre (`waqf-bouton.js`, P3-T2b) et la page de suivi (`web::tracking_page`, `store::tracking`, P3-T3) : confirmer, « ce n'est pas moi » (indésirable au nom du système), répondre.
- **Mise à jour en direct** : la file (volet) est relue dès qu'une demande change, par le flux SSE `/events` (P1-T8c), et la demande ouverte quand le flux la nomme (P1-T8c2). La présence d'un collègue (« consulte » ou « écrit ») et la pastille d'une réponse en file sont relues par le navigateur à intervalle fixe (10 s pour la présence, `PRESENCE_BEAT_SECS`). Si l'agent a activé les notifications de son navigateur (P2-T12g), un seul de ses onglets ouvre un flux `/events` de plus et lit `/arrivals` à chaque changement (`waqf-nouvelles.js`) ; son choix et les numéros déjà annoncés restent dans le navigateur (`localStorage`).
- **Pièces jointes** : la page d'une demande liste celles de chaque message (nom, taille, état) et montre la copie reconstruite d'une image saine (`GET /c/{number}/a/{id}`, `web::attachment`, P1-T7c1), jamais à un observateur. Avec l'antivirus installé, l'original dit sain se télécharge (`GET …/a/{id}/original`, P1-T7c2) ; d'un PDF, la copie est sa première page, et l'écran le dit (`CopyExtent`, P1-T7b3). Un agent peut joindre des fichiers à sa réponse (liste sous le champ, retrait ; P1-T7d1) et ils partent avec l'email (P1-T7d2) ; « Annuler l'envoi » les rend au brouillon ; la réponse envoyée les montre (P1-T7d3).
- **Marche parallèle** (P2-T10) : l'envoi coupé par boîte (P2-T10a : `mailboxes.send_mode`, réponses retenues, commande `app mailbox-send-mode`) et le rapprochement quotidien de chaque boîte avec le registre (P2-T10b : tâche `rapprochement`, tables `reconcile_reports`, `reconcile_gaps`, `reconcile_pending` et `inbound_copies`, alertes dans `/tasksz`) existent ; le tableau d'écarts pour l'administration (P2-T10c, page `/admin/gaps`) existe aussi.
- **Chiffres de l'équipe** (F-REPORT) : le calcul de priorité 1 existe (`domain::report`, lecture `store::report` au rôle `app_ro`, P2-T6a), avec les chiffres par agent, le masquage des petits nombres (`domain::report_mask`) et l'export CSV (`GET /reports/csv`, `web::reports`, P2-T6b1), servi seulement si `app` a le secret `db_ro_password` ; l'écran `/reports` montre les mêmes tableaux, ouvert depuis la navigation (P2-T6b2), avec les chiffres de priorité 2 (P2-T6c) ; les jours et les heures y sont en UTC (fuseau réglable : P2-T40a3).
- **Empreinte d'audit** : la tâche, la commande `audit-check` et l'option de la pile existent (§4) ; elle n'est pas encore activée sur le staging (adresse de destination à choisir par le propriétaire).

Quand mettre ce fichier à jour, dans la même PR que le changement :

| Le changement touche | Schéma à revoir | Contrôle |
|---|---|---|
| un `Cargo.toml` de crate (dépendance interne, nouvelle crate) | §3 | test |
| une tâche de fond lancée par `crates/app/src/main.rs` (ajout, retrait, nom) | §4 | test (noms), relecture |
| `deploy/stack/compose.yaml` (service, réseau, volume, secret), `Caddyfile`, `waqf-egress.sh` | §1, §2, `vue-ensemble.svg`, `deploiement-vm.svg` | test (services, réseaux), relecture |
| `deploy/install.sh`, `setup-server.sh`, `first-deploy.sh` | `installation.svg`, `INSTALLER.md` | relecture |
| une migration (table, clé étrangère, rôle, droit) | §9, §10 | test (tables), relecture |
| `jobs::reception`, `jobs::processing`, `store::ingest`, `jobs::render`, crate `render` | §5, `vie-email.svg` | relecture |
| `web::reply`, `store::reply`, `store::send`, `jobs::outbox`, limites d'envoi | §6, `vie-email.svg` | relecture |
| `domain::conversation::transition`, `jobs::timers` | §7 et la table d'`ARCHITECTURE.md` §5 | relecture |
| `PgRepo::commit` | §8 | relecture |
| `.github/workflows/ci.yml`, `deploy.sh`, `backup.sh` | §11, `livraison.svg` | test (tâches de la CI), relecture |
| `domain::role`, `domain::rights`, `domain::authz`, `authn` (rôle, droit, droit en plus, capacité) | §13 | relecture |
| une brique de la liste « pas encore dans le code » est livrée | « En bref », §1, §12 | relecture |

Règles de dessin : un schéma par question ; les noms sont ceux du code ; aucun nom de serveur, d'adresse ni de secret réel ; lisible en clair et
en sombre.
- **Mermaid** pour le détail (séquences, états, tables, crates), aucune couleur imposée.
- **SVG** pour les cinq planches, là où la place de chaque élément porte le sens (dedans, dehors, derrière quelle barrière). Fichier texte,
  sans script ni police ni image externe, avec titre et description pour les lecteurs d'écran ; se modifie dans un éditeur de texte et se
  regarde dans un navigateur, en clair et en sombre, avant la PR. `data-service`, `data-networks` et `data-job` sont lus par le test.

## 13. Droits des personnes : rôles, droits en plus, capacités

Sources : `crates/domain/src/role.rs`, `crates/domain/src/rights.rs`, `crates/domain/src/authz.rs`, `crates/authn/`, ADR 0020, `SPEC.md` §0.

Un droit n'est **jamais stocké** : il se recalcule à chaque requête, depuis le rôle du compte et ses droits en plus encore valides.
Une action sensible exige ensuite une capacité (`CanReply`, `CanManageTeam`…) que seul `domain::authz` sait fabriquer.

```mermaid
flowchart TB
  session["Session vérifiée<br/>(authn)"] --> read["Lire en base : rôle, compte actif ou non,<br/>droits en plus non échus"]
  read --> principal["Principal::new<br/>seul constructeur, réservé à authn"]
  principal --> rights{"Droit D1 à D24 ?<br/>rôle suffisant, ou droit en plus coché"}
  rights -->|non| refused["Refus, rien n'est écrit"]
  rights -->|oui| key{"Droit marqué « clé » ?"}
  key -->|oui| reauth["Passkey redemandée<br/>(/reauth)"]
  key -->|non| cap["Capacité typée<br/>CanReply, CanAssign, CanManageTeam…"]
  reauth --> cap
  cap --> decide["Commande : domain::decide<br/>ou écriture du store"]
```

Les rôles sont **emboîtés** : chacun peut tout ce que peut le précédent.

| Rôle | Ce qu'il ajoute (droits d'office) | Qui le donne |
|---|---|---|
| Lecteur (`viewer`) | voir les demandes (D1), voir le bot (D7), voir les chiffres de l'équipe (D15) | un administrateur |
| Agent (`agent`) | traiter les demandes (D2), ses propres chiffres (`CanSeeAgentFigures`, P2-T6b1), ses réponses types personnelles (D4), suivre et arrêter le bot (D8, D9) ; au départ aussi, réglable : réponses types partagées et étiquettes (D5, D6), modifier le bot (D10), écrire dans le centre d'aide (D13), réception (D23) | un administrateur |
| Administrateur (`admin`) | au départ, réglable : données d'une personne (D3), mettre en ligne et relancer le bot (D11, D12), publier le centre d'aide (D14), équipe et chiffres de chaque agent (D16), réglages (D17), journal d'audit (D18), administration du bot (D22), réception (D23), réponse en lot (D24) | un propriétaire |
| Propriétaire (`owner`) | gérer les administrateurs (D19), réglages sensibles (D20), export des données (D21) | une commande sur le serveur (`owner-add`), jamais l'interface |

Le propriétaire règle les 14 droits « réglables » de l'agent et de l'administrateur dans un tableau (`domain::role_rights`, table `role_rights`, P2-T39), relu
à chaque requête (`authn`) et dans la transaction des gestes qui relisent un droit (`store::role_rights::in_force`).

Huit **droits en plus** se cochent sur un agent seulement, pour 1 à 90 jours ou sans fin : modifier, mettre en ligne et relancer le
bot, modifier et publier le centre d'aide, réponses types partagées, étiquettes, réponse en lot. Mettre en ligne exige de pouvoir
modifier (D11 sans D10 refusé), de même pour publier (D14 sans D13). L'ancien rôle `kb_editor` est converti (migration `0050`).

Huit droits sont marqués « clé » (D3, D11, D12, D16, D19 à D22) : la passkey doit être redemandée au moment du geste. C'est le cas
aujourd'hui pour l'équipe, l'effacement et l'export d'une personne, les gestes à risque du bot, les réglages sensibles et la copie de toutes les données (`ReauthPurpose`), comme
pour l'ajout ou le retrait d'une passkey et le renouvellement des codes de secours. Un compte désactivé n'a aucun droit ; le réactiver ne ranime aucune session. Fermer les sessions d'un compte (P2-T21b) garde ses droits. Changer un rôle ou un droit en plus est audité et annoncé par email au membre concerné (§1, §4).
