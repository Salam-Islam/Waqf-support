# OPERATIONS — déployer, sauvegarder, surveiller, réparer

## 1. Environnements

| Environnement | Machine | Données | Email |
|---|---|---|---|
| dev | VPS de développement ou VM locale | Synthétiques | Dovecot (IMAP de test, `just mail-up`) |
| staging | VPS (peut être le même que dev au début) | Synthétiques + boîte de test du propriétaire | Boîte de test |
| production | VPS dédié (ex. OVHcloud VPS-2 : 4 vCores, 8 Go, 75 Go NVMe) | Réelles | Boîte support de l'association |

## 2. Déploiement (Docker Compose)

**État (29 déc. 2026).** La pile, une par organisation, est dessinée dans `SCHEMAS.md` §2 ; première installation : `INSTALLER.md`. Seule la pile de staging existe : `deploy/staging/compose.yaml` (services `caddy`, `app`, `render`, `postgres`, plus `migrate` et `bootstrap` lancés à la demande). Le fichier de production décrit ci-dessous est **prévu** : `deploy/compose.yaml` n'existe pas encore, et ni `clamd`, ni `pgbackrest`, ni `restic` ne tournent nulle part (la sauvegarde actuelle du staging est décrite en §3).

`deploy/compose.yaml` (production, prévu) contiendra :
- `caddy` : TLS automatique, en-têtes de sécurité (SECURITY §5), limites de débit, compression, logs sans IP en clair.
- `app` : image signée, référencée **par digest**, utilisateur non-root, `read_only`, `cap_drop: [ALL]`, mémoire limitée à 1 Go.
- `postgres` : `postgres:18` épinglé par digest, volume dédié, `shared_buffers=1GB`, `wal_level=replica`, archivage WAL via pgBackRest.
- `clamd` : mémoire limitée à 2 Go, mises à jour des signatures par `freshclam`.
- `pgbackrest` (tâche planifiée) et `restic` (copie hors fournisseur).

Procédure (automatisée par la CI, approuvée à la main pour la production) :
```
1. CI, job `publish` sur main : tests → build en archive locale → Trivy et SBOM (sans identifiant) → push GHCR privé (étiquette = SHA) → signature cosign par digest
   Après le premier push : vérifier dans les réglages du paquet GHCR qu'il est bien privé.
2. Sur le serveur (via WireGuard/Tailscale + SSH, utilisateur deploy) : `deploy/staging/deploy.sh sha256:<digest>` (P0-T9b3 ; une seule livraison à la fois, verrou `$WAQF_STATE/deploy.lock`), qui enchaîne
   cosign verify ghcr.io/salam-islam/waqf-support@sha256:<digest> \
     --certificate-identity https://github.com/Salam-Islam/Waqf-support/.github/workflows/ci.yml@refs/heads/main \
     --certificate-oidc-issuer https://token.actions.githubusercontent.com   (refus si la signature est invalide)
   cosign verify-attestation --type cyclonedx …                           (même identité ; refus sans SBOM signé)
   docker compose pull app
   backup.sh --before-migration          # dès qu'une base existe : démarrée puis sauvegardée juste avant la migration (échec = livraison refusée, rien n'est migré)
   docker compose run --rm migrate       # en `migrator` ; migrations « expand » uniquement, compatibles avec l'ancienne version
   docker compose up --detach --wait app caddy render
   tests de fumée (30 essais) : /readyz lu dans le conteneur Caddy sur le réseau interne (jamais public : Caddy répond 404),
   puis /healthz par le Caddy local en TLS ; digest noté ensuite dans $WAQF_STATE/current-digest
   Une étiquette (`latest`, `:<sha>`) est refusée : seul un digest sha256 est accepté.
3. En cas d'échec des tests de fumée : retour automatique au digest noté ; le script sort en erreur dans tous les cas.
```
Livraison du staging en une commande (P2-T22k), qui appelle `deploy.sh` :
1. Dans le dépôt : `deploy/release-info.sh <commit en service>`. Refus si la CI de main n'est pas verte, si une migration nouvelle demande le superutilisateur ou si une PR ouverte apporte une migration plus petite que la dernière de main ; sinon, il affiche ce qui change et la commande du serveur.
2. Accord du propriétaire, avec le digest.
3. Sur le serveur, la commande affichée (`release.sh`, lancé par sudo depuis l'archive du commit). Avant d'écrire : filtre de sortie, place libre, signature de l'image liée à ce commit. Puis copie de la pile d'avant (`staging.avant-<date>`, à supprimer à la main), sortie gardée dans `/srv/waqf/staging.log` (une connexion coupée n'arrête rien), fichiers du dépôt, raccord des sites voisins s'il existe (`/srv/extra-sites/reapply.sh`), `deploy.sh`, 60 s de surveillance et preuves. Code 0 : livré et contrôlé ; 1 : pas livré ; 2 : livré, mais un contrôle a échoué.
   Il ne touche ni à `config.local.toml`, ni aux secrets, ni aux unités systemd ; il signale celles qui ne sont plus à jour (à installer par `setup-server.sh`). Sites voisins contrôlés : une adresse par ligne dans `/srv/extra-sites/urls`. Une précaution propre à une migration (§3) reste à faire avant.
Une migration qui n'obtient pas ses verrous en 2 s (0093, traitement en cours) échoue sans rien changer : relancer `deploy.sh`.
Toute autre migration abandonne de même après 10 s d'attente d'un verrou (`DB_MIGRATE_LOCK_TIMEOUT`) : chercher une session `psql` ou une sauvegarde en
cours, puis relancer `deploy.sh`. Les migrations d'avant le verrou refusé restent appliquées ; relancer reprend à celle qui a échoué.
Migrations « contract » (suppression de colonnes) : **une version plus tard**, jamais dans la même livraison.
Le retour arrière remet l'ancienne image, jamais l'ancien schéma : c'est pourquoi `deploy.sh` fait une sauvegarde (`backup.sh`, dossier `WAQF_BACKUPS`,
`/srv/waqf/backups` par défaut) juste avant toute migration dès qu'une base existe (décidé sur le conteneur PostgreSQL, pas sur le digest noté). Une livraison sans sauvegarde réussie est refusée, version en service
inchangée. Ces sauvegardes s'appellent `avant-migration-*.dump` et ont leur propre rotation (les 5 dernières) : elles n'effacent jamais les nocturnes. En plus de ces nombres, chaque sauvegarde réussie (nocturne ou avant migration) efface celles des deux sortes qui dépasseraient, avant la nuit suivante, l'âge maximal annoncé par la politique de confidentialité (`/admin/organisation`, P2-T34) ; âge non renseigné ou illisible : rien ne part par âge. Sous 15 jours annoncés, 14 jours sont tout de même gardés (avertissement au journal) : annoncer au moins 15 jours. Une sauvegarde en échec n'efface rien : la surveiller (`backup.sh --check`). Cette copie est sur le même disque que la base (§3). Le test
`ac_p0_t5b_migrations_never_destroy_data` refuse en plus toute migration destructive (`DROP` hors index, contrainte, déclencheur ; changement de type ou de nom ; `DELETE`, `UPDATE`, `TRUNCATE` ; SQL dynamique) qui ne figure pas
dans sa liste approuvée, ajoutée par une PR qui montre que la version précédente n'utilise plus la colonne.
Revenir à une version antérieure à la main (`deploy.sh <ancien digest>`, P2-T22d) : l'ancienne image accepte une base qui a des migrations plus récentes que les siennes (elles ne font qu'ajouter) et ne joue rien de plus ; une migration inconnue plus ancienne que sa dernière (trou, base d'une autre branche) reste refusée. Si une migration de la liste approuvée (destructive) est entre les deux versions, l'ancienne version ne fonctionne plus sur ce schéma : restaurer alors la sauvegarde `avant-migration-*` de la livraison concernée. Une image d'avant la migration 0144 n'écrit pas `bot_live.stopped_version`, `stopped_by` et `stopped_at` : si le bot a été relancé ou arrêté pendant ce retour, l'écran de relance peut comparer à une version trop ancienne ; les vider (`UPDATE bot_live SET stopped_version = NULL, stopped_by = NULL, stopped_at = NULL;`) avant de remettre la nouvelle image, il montrera alors tout le contenu.
Retour à une version d'avant la migration 0153 (P5-T17) : elle ignore les protections du bot réglées à l'écran et reprend `bot_second_person` de `config.toml` et 24 heures, tout de suite. Avant le retour, lire `SELECT bot_lockout_hours, bot_second_person FROM service_settings;` et écrire dans `config.toml` la même valeur ou une plus stricte (`risky_agents` devient `risky`, que l'ancienne version connaît ; ne pas retirer la ligne si la règle est `always`). Si le délai réglé dépasse 24 heures à cause d'un doute sur un compte, arrêter le bot.
Retour à une version d'avant la migration 0168 (P2-T40a) : elle ne connaît que cinq durées de pause (1, 4, 24, 72 et 168 heures). Une réponse type qui en porte une autre devient illisible pour elle, avec les écrans et les échanges du bot qui la citent, et les actions d'une réponse déjà en file ne s'appliquent pas. Avant le retour, ramener ces réponses types à l'une des cinq dans l'outil ; les trouver par `SELECT id, title, action_status FROM responses WHERE action_status LIKE 'snooze:%' AND action_status NOT IN ('snooze:3600','snooze:14400','snooze:86400','snooze:259200','snooze:604800');`, et attendre que la même requête sur `reply_actions` (colonne `status`, lignes sans `applied_at`) ne rende rien. Au retour, les durées réglées à l'écran sont ignorées, pas perdues.
Retour à une version d'avant la migration 0170 (P2-T40a) : elle abandonne au premier passage tout avis de demande resté en file plus de 24 heures (48 pour une mention ou une assignation) et toute alerte de sécurité de plus de 24 heures, et ne sait pas écrire un résumé qui ne cite que des réponses en échec ou des délais proches. Si des avis attendent après une panne, rétablir l'envoi et les laisser partir avant le retour. Le délai réglé à l'écran est ignoré, pas perdu.
Retour à une version d'avant la migration 0106 (P1-T9b3) : elle ne dépose pas les copies en attente et **refuse d'effacer un contact** tant qu'il en reste une. Après le retour, sous le rôle `migrator` : `UPDATE outbox SET cancelled_at = now(), lease_until = NULL WHERE kind = 'sent_copy' AND sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL;`. `deploy.sh` joue les migrations avant de démarrer la nouvelle version : celle-ci ne tourne jamais sans la 0106.

Retour à une version d'avant la migration 0143 (P5-T15f) : elle ne connaît pas les images du bot. Son nettoyage des images inutilisées échoue tant qu'une version du bot en montre une de plus de 30 jours (rien n'est perdu, il reprend après la remise à jour), et il peut effacer celle que seuls des changements en attente montrent : elle est alors « à remettre ».

Retour à une version d'avant P5-T15g (article) ou P5-T16b (liste sans demande) : elle ne sait pas lire un bot qui porte ce bloc. Si la version en ligne en contient un, le bot s'arrête (motif `broken`, alerte aux administrateurs) et le formulaire le remplace. Il ne repart pas seul : après la remise à jour, ou la mise en ligne d'une version sans ce bloc, une personne qui en a le droit le relance. Rien n'est perdu.

Base (P0-T9b) :
- Délais (audit du 9 déc. 2026) : chaque connexion de l'application annule une requête de plus de 30 s, abandonne une attente de verrou après 5 s et ferme une transaction restée ouverte sans rien faire pendant 1 min (`domain::limits::DB_*`). Le web et les tâches de fond ont chacun 10 connexions au plus ; s'y ajoute une connexion par boîte relevée (verrou de relève, hors de ces groupes), plus le migrateur et la sauvegarde : le réglage par défaut de PostgreSQL (`max_connections` = 100) suffit, ne pas le baisser sous 20 + nombre de boîtes + 5. Ces délais sont posés par l'application sur ses propres connexions : le migrateur n'a que l'attente de verrou (10 s), `bootstrap-admin` et une session `psql` d'exploitation n'ont rien (une transaction oubliée dans `psql` gêne donc l'application : les éléments touchés attendent, sans échec définitif).
- Créée une fois `OWNER migrator`, en collation intégrée `PG_UNICODE_FAST` (ADR 0013) ; `app migrate` refuse toute autre base.
- Premier déploiement seulement : `app migrate --bootstrap <superutilisateur>` (mot de passe dans le secret `superuser_password`) joue les migrations
  qui créent des rôles (0001, 0003) et donne la table de suivi à `migrator`. Ensuite, toujours `app migrate` (secret `migrator_password`).
- Exception : une migration qui touche les objets d'`audit_owner` exige elle aussi le superutilisateur (`SUPERUSER_MIGRATIONS` : 0001, 0003,
  0041). `app migrate` s'arrête alors sur « amorçage nécessaire (41) » ; lancer une fois `app migrate --bootstrap <superutilisateur>` (il ne joue que
  cette migration, les précédentes restent celles de `migrator`), puis `app migrate`. À prévoir à la première livraison qui contient 0041. Avant d'y écrire, l'amorçage vérifie que la table de suivi (à `migrator`) ne porte aucun code ajouté (déclencheur, règle,
  politique, valeur par défaut autre que `now()`, contrainte, index à expression, type maison) et refuse sinon (« table de suivi modifiée »).
  Sur une base neuve, les objets de 0002 appartiennent désormais à `migrator` ; sur le staging, ils restent au superutilisateur (sans effet).
- Migration 0062 (P2-T5a, recherche) : elle ajoute quatre colonnes générées stockées (`conversations.subject_search`, `contacts.name_search`,
  `contact_emails.email_search`, `messages.body_search`). Chaque ajout **réécrit la table** sous verrou exclusif et calcule la forme
  normalisée de chaque ligne (en dev, environ 3 Mo de texte par seconde en français accentué, plus de 10 Mo/s en arabe) : l'application
  attend ou échoue sur ces tables pendant ce temps. Sur le staging (peu de messages), quelques secondes ; sur une grosse base, prévoir une
  fenêtre annoncée et regarder `SELECT pg_size_pretty(sum(octet_length(body_text))) FROM messages` avant. Ensuite, chaque écriture d'un
  message paie ce calcul (environ 1 ms pour 4 Kio, de l'ordre d'un dixième de seconde pour le plus long message admis).
  Place : `body_search` occupe à peu près autant que le texte des messages, en permanence, et la réécriture demande une copie
  entière de chaque table le temps de la migration. Restauration : `pg_dump` ne sauvegarde pas les colonnes générées, `pg_restore` les
  recalcule ligne par ligne au même débit ; l'exercice de restauration le compte dans sa durée.
- Migration 0065 (P2-T5b, recherche, ADR 0023) : **rien à faire de plus que `app migrate`** à la livraison. Elle crée
  l'extension `pg_trgm` : extension « de confiance » de contrib (présente dans l'image `postgres:18.7-trixie` du dev et du
  staging, même empreinte, vérifié par `pg_available_extension_versions`), que `migrator` crée lui-même parce qu'il possède la
  base (`app migrate` le vérifie déjà) ; ni amorçage ni superutilisateur. Elle coupe aussi le JIT pour la base
  (`ALTER DATABASE … SET jit = off`, pour les connexions suivantes : redémarrer l'application après la migration pour que ses
  connexions le prennent ; sans cela, chaque recherche peut payer 0,6 s de compilation).
  Puis elle construit quatre index GIN (`conversations`, `contacts`, `contact_emails`, `messages`) dans la transaction de la
  migration : `CREATE INDEX CONCURRENTLY` ne peut pas tourner dans une transaction, et PostgreSQL exécute en une transaction un
  fichier de plusieurs commandes même marqué `-- no-transaction` (vérifié) ; il faudrait un fichier par index, et un échec
  laisserait un index invalide à retirer à la main : écarté au volume actuel. Pendant la construction, les **écritures** de la
  table (réception, réponses, changements de demande) attendent (verrou `SHARE`) ; les lectures continuent. Durée mesurée en
  dev : de l'ordre de 3 à 4 Mo de texte normalisé par seconde (100 000 messages de 200 caractères : 7 s ; de 720 caractères, mesure de la relecture :
  19 s). Sur le staging (peu de messages), quelques secondes ; sur une grosse base, regarder d'abord
  `SELECT pg_size_pretty(sum(octet_length(body_search))) FROM messages` et prévoir une fenêtre annoncée. Place : l'index des
  messages occupe de 1,6 fois (vocabulaire répétitif) à environ 3,6 fois (vocabulaire varié, mesure de la relecture) la taille du texte normalisé. Ensuite,
  chaque message écrit met l'index à jour (environ 1 ms pour un message de 750 caractères variés, 0,8 s pour le plus long admis, 200 000 caractères, mesuré en dev). Si `pg_trgm` existe déjà dans un autre schéma que `public`, la migration 0065 s'arrête proprement (`gin_trgm_ops` introuvable) : déplacer l'extension (`ALTER EXTENSION pg_trgm SET SCHEMA public`) puis relancer `app migrate`.
  Restauration : le réglage `jit = off` de la base n'est rendu que par `pg_dump --create` ; dans une base créée à la main, le
  refaire (`ALTER DATABASE <base> SET jit = off`, en `migrator`).
  **Recherche lente** (plusieurs centaines de ms) : vérifier que les index sont valides,
  `SELECT indexrelid::regclass, indisvalid FROM pg_index WHERE indexrelid::regclass::text LIKE '%trgm_idx'` (quatre lignes à
  `t`), et que `SHOW jit` répond `off` sur une connexion de l'application ; un index invalide se reconstruit par
  `REINDEX INDEX CONCURRENTLY <nom>`.
- L'application se connecte en `app_rw` ; elle refuse de démarrer en superutilisateur, en propriétaire d'un objet de la base, en membre d'un autre rôle (`GRANT migrator TO app_rw` oublié après un dépannage : `REVOKE migrator FROM app_rw`) ou avec un attribut de trop (`CREATEROLE`, `CREATEDB`, `REPLICATION`, `BYPASSRLS`) ; `app_ro` suit la même règle ; chaque nouvelle connexion revérifie le rôle, et `/readyz` répond 503 dans ce cas.
- Ligne `WARN` « migrations jouées après de plus récentes » pendant une livraison : deux branches ont été fusionnées dans le désordre des numéros. Rien n'est bloqué, la migration est appliquée ; vérifier qu'elle ne réécrit pas une fonction ou une contrainte qu'une migration plus récente a déjà remplacée (une base neuve les joue dans l'autre ordre). Si oui, une nouvelle migration remet la bonne version.
- Aucune connexion en clair sur un réseau : socket Unix (`database_url = "postgres:///waqf?host=/run/waqf-pg&user=app_rw"` en staging), jamais une adresse TCP distante. En développement et en tests bout en bout seulement, la base locale en TCP est acceptée avec `?sslmode=disable` explicite ; sans lui, l'application refuse de démarrer.

Staging (`deploy/staging/compose.yaml`, P0-T9b2) :
- Variables : `WAQF_APP_DIGEST` (digest `sha256:…` de l'image signée), `WAQF_DOMAIN`, `WAQF_SECRETS` (dossier des fichiers `csrf_key`,
  `db_password`, `ip_hash_key`, `migrator_password`, `reply_key` (adresses de réponse signées, P1-T5 ; créée par Bello à la mise en service,
  `openssl rand -hex 32` ; sans elle, le rattachement par jeton est sauté ; voir plus bas), `superuser_password`, en `root:waqf-secrets` 0440 ; le groupe `waqf-secrets`, au GID fixe 10999,
  est ajouté par `compose.yaml` aux seuls conteneurs qui lisent un secret), `WAQF_CONFIG` (facultatif).
  Le mot de passe d'une boîte mail est un fichier `mailbox-…` du même dossier (`mailbox-support`, par exemple), mêmes droits : une boîte ne peut
  désigner que ces fichiers, jamais un secret du serveur (P1-T1a). Une boîte dont le secret est refusé n'est pas relevée ; il est réessayé
  toutes les 5 minutes, sans redémarrer app, et les autres boîtes continuent. Une boîte ajoutée ou activée est relevée elle aussi au redémarrage d'app.
  La configuration d'une boîte (serveurs, secret, `authserv_id`, dossiers, activation) se règle avec le rôle `migrator` (propriétaire du schéma), jamais avec celui de l'application (migration 0020) :
  un web compromis ne peut ni créer une boîte ni rediriger sa connexion. L'interface d'administration (P2-T8a) accordera de nouveau ces droits, colonne par colonne.
  Mise en service d'une boîte : régler `authserv_id` (l'identifiant en tête de l'`Authentication-Results` écrit par le fournisseur), puis envoyer un email
  qui contient un `Authentication-Results` forgé portant cet identifiant et `dmarc=pass` : le fournisseur doit le supprimer, ou le laisser sous le sien.
  Sinon, ne pas régler `authserv_id` (tout reste « inconnu »). Attention : sans `authserv_id`, toute réponse rattachée par ses en-têtes ou son sujet affiche le bandeau
  « expéditeur non authentifié » (EMAIL §3), et toute demande « adresse non confirmée » (les demandes déjà commencées la gardent après le réglage : leurs anciens emails restent sans preuve) ; le régler dès que le contrôle ci-dessus passe, sinon les agents s'habituent au bandeau et ne le lisent plus. Noter le résultat ici, avec la date (P1-T3, décision D3).
- **Sortie vers le courrier** (P0-T9c4) : l'application n'a aucune sortie vers Internet, sauf par le réseau `mail` de `compose.yaml` (pont `waqf-mail`, IPv4, rejoint par `app` seul),
  filtré sur l'hôte par `waqf-egress.sh` : ports 465 et 587 (SMTP chiffré), 993 (IMAP chiffré) et 53 (DNS), tout le reste est jeté (ni web, ni port 25), y compris ce qui vise l'hôte lui-même (SSH, passerelle du pont : chaîne `INPUT`) et tout IPv6 venu de ce pont.
  Le script est installé par `setup-server.sh` dans `/usr/local/sbin` (à root, hors du dossier de la pile) avec `waqf-egress.service`, lancé avant Docker et exigé par lui :
  si le filtre ne se pose pas, Docker ne démarre pas, et `deploy.sh` refuse de livrer tant que l'unité n'est pas active. Contrôle : `sudo iptables -S WAQF-MAIL` (4 règles, la dernière `DROP`),
  `sudo iptables -S DOCKER-USER` (saut `-i waqf-mail -j WAQF-MAIL`) et `sudo iptables -S INPUT` (`-i waqf-mail -j DROP`). Limites connues : le port 53 est ouvert vers toute adresse (canal de sortie possible) ; le filtre porte sur les ports, pas sur les adresses
  (un serveur qui écoute sur 465, 587 ou 993 est joignable) ; il suppose le pare-feu `iptables` de Docker (défaut), pas son mode `nftables` ; une règle retirée à la main après le démarrage n'est pas détectée.
  Les secrets `reply_key` (aléatoire, créé par `setup-server.sh`) et `mailbox-support` (fichier **vide** créé par le script ; le propriétaire y écrit lui-même le mot de passe de la boîte :
  `sudo bash -c 'umask 077; read -rs p && printf %s "$p" > /srv/waqf/secrets/mailbox-support'` puis `chown root:waqf-secrets` et `chmod 0440`, jamais par un chat ni un fichier intermédiaire) sont déclarés pour `app` seul.
  Sur un serveur installé avant cette tâche : copier `deploy/staging/`, relancer `sudo bash setup-server.sh`, puis livrer.
- Premier déploiement : `docker compose up -d --wait postgres`, puis `docker compose run --rm bootstrap`, puis `docker compose run --rm migrate`
  et `docker compose up -d`. Livraisons suivantes : `run --rm migrate` puis `up -d` (automatisé par `deploy.sh`, P0-T9b3).
- Le script d'initialisation de PostgreSQL ne tourne qu'à la création du volume `pgdata` : changer un mot de passe ensuite se fait par `ALTER ROLE`.
- Rotation de la clé CSRF (semestrielle, ou tout de suite en cas de fuite), sans casser les formulaires déjà ouverts :
  copier `csrf_key` dans un nouveau fichier `csrf_key_previous` (le serveur refuse de démarrer si les deux sont égales), écrire une nouvelle `csrf_key` (`openssl rand -hex 32`), déclarer le secret
  `csrf_key_previous` pour le service `app` dans `compose.yaml`, puis `./waqf-compose up -d`. Après 24 h (au-delà des 12 h d'inactivité d'une
  session), retirer le secret et le fichier et relancer : l'ancienne clé ne vaut plus rien. Noter ce retrait (date et heure) dans le calendrier de l'équipe au moment de la rotation : une clé ancienne oubliée reste valable. En cas de fuite, sauter l'étape `csrf_key_previous`.

- Clé des adresses de réponse (P1-T5c2) : facultative tant qu'aucune boîte n'a `plus_addressing` ; une boîte activée à `plus_addressing` sans
  `reply_key`, ou un fichier `reply_key` qui ne contient pas exactement 64 caractères hexadécimaux (fin de ligne tolérée), refuse le démarrage.
  Lue comme le mot de passe d'une boîte : fichier ordinaire dans `$CREDENTIALS_DIRECTORY`, sans droit pour les « autres », jamais une variable d'environnement.
  Création : `setup-server.sh` la crée (aléatoire, `root:waqf-secrets`, 0440) et `compose.yaml` la déclare déjà pour `app` ; rien à faire à la main.
  Pour en créer une à la main (rotation) : `openssl rand -hex 32 > reply_key` dans le dossier `WAQF_SECRETS`, puis `chown root:waqf-secrets reply_key` et `chmod 0440 reply_key`.
  Rotation (annuelle, ou tout de suite en cas de fuite) : renommer `reply_key` en `reply_key_previous`, créer une nouvelle `reply_key` comme ci-dessus,
  déclarer les deux secrets, relancer. La précédente ne fait que vérifier les réponses aux emails déjà envoyés ; la retirer après 90 jours (date à
  noter dans le calendrier de l'équipe au moment de la rotation). En cas de fuite, ne pas garder de `reply_key_previous` : les réponses aux anciens
  emails se rattacheront alors par leurs `Message-ID`.

- **Allumer l'auto-clôture** (`auto_close = true`, P2-T4b) : éteinte par défaut, car une demande fermée ne se rouvre jamais (un nouveau message ouvre une autre demande, liée). L'auto-résolution à 168 h tourne toujours, elle (réversible : un message du contact rouvre). Au premier passage après l'allumage, **toutes** les demandes résolues depuis plus de 720 h sont fermées d'un coup. Avant d'allumer, les compter sur le serveur (en lecture seule) :
  `SELECT count(*) FROM conversations WHERE status = 'resolved' AND status_since <= now() - interval '720 hours';`
  puis allumer, relancer `app`, et lire la ligne « passage » de `echeances` (`items` = demandes résolues ou fermées, plus avis « délai proche » mis en file). Éteindre : `auto_close = false` et relancer, **sauf si le propriétaire a enregistré ces durées dans l'application** : elles l'emportent, les y remettre à « jamais » (les demandes déjà fermées le restent).
- **Arrêter en urgence clôtures et suppressions** réglées dans l'application (propriétaire injoignable ou sans clé, durées illisibles) : `psql`, rôle `migrator` (`./waqf-compose exec postgres psql -h /run/waqf-pg -U migrator -d waqf`), puis
  `UPDATE service_settings SET auto_close_hours = 0, raw_days = 0, sent_file_days = 0, lasting_version = lasting_version + 1;`
  Pris en compte à la page ou au lot suivant, sans redémarrer ; les fichiers déjà marqués finissent d'être supprimés (pour tout figer, arrêter `app` d'abord).
  Ne pas remettre ces colonnes à NULL. Si c'est le quotidien qui est illisible, y écrire de même dix valeurs valides et `everyday_version + 1`. Ce changement ne passe pas par le journal d'audit : le noter.
- **Envoi des emails réglé à l'écran** (P2-T37b, « Réglages », « Envoi des emails ») : réponses, accusés de réception et email canari s'allument et s'éteignent sans redémarrer. Envoyer plus : propriétaire ; envoyer moins : administrateur aussi. Les lignes `send_replies`, `auto_ack` et `canary` de la configuration, décrites plus bas, ne sont plus qu'un point de départ : le premier enregistrement à l'écran les remplace, pour toujours. Exception : **`send_replies = false` est un verrou**, l'écran ne peut alors rien allumer (réponses, accusés, annonces), et `auto_ack`, `form_ack_from` et `widget_enabled` peuvent rester : elles sont sans effet ; sans la ligne, l'écran décide. « Rien » à l'écran n'éteint que ce qui part aux personnes : les annonces à l'équipe (alertes de sécurité) et le contrôle des envois au résultat inconnu continuent. **Avant de revenir à une image plus ancienne**, qui ne lit que le fichier, y remettre l'état voulu (`send_replies`, `auto_ack`, `canary`) : sinon un envoi éteint à l'écran repart. **Adresse publique changée** (`public_origin`) : tout s'arrête, annonces comprises, une ligne `WARN` le dit au démarrage et « Réglages » affiche « À confirmer » ; un propriétaire enregistre à nouveau la page. Le secret `reply_key` reste exigé.
  - Le choix vaut pour l'adresse publique (`public_origin`) où il a été fait. Base restaurée ou copiée sur une autre installation, ou adresse changée : **rien ne part** tant qu'un propriétaire n'enregistre pas de nouveau. Après un changement d'adresse voulu, le faire tout de suite. Une base jamais réglée à l'écran n'a pas cette protection : c'est la configuration de l'installation qui décide.
  - Éteint, les réponses attendent et partent toutes au rallumage (la page en donne le nombre) ; les accusés en attente sont annulés. Avant de rallumer après plus de 24 h, vérifier que la boîte accepte le mot de passe : une réponse en file depuis plus d'un jour passe en échec si la boîte la refuse, au lieu d'attendre. Sous le verrou, tout s'arrête aussi pour l'équipe : les annonces attendent et partent au rallumage, une par une (P2-T40a ; sauf un délai réglé pour les avis de demande), un envoi au résultat inconnu n'est plus cherché après 24 h, ni sa copie déposée dans « Envoyés » après 72 h.
  - **En urgence, sans l'écran** : la ligne `send_replies = false`, puis recréer `app` ; ou, sans redémarrer (`psql`, rôle `migrator`), `UPDATE service_settings SET mail_sending = 'off', mail_canary = false, mail_origin = coalesce(mail_origin, 'urgence'), mail_version = mail_version + 1;`, pris en compte en une minute environ, sans ligne au journal d'audit : le noter.
- **Protections du bot trop strictes après un vol** (P5-T17 : un voleur a mis « toujours » et 168 heures, ou une personne seule s'est bloquée) : une fois le compte repris (R1), `psql`, rôle `migrator` comme ci-dessus, puis
  `UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'risky', bot_next_lockout_hours = NULL, bot_next_second_person = NULL, bot_next_at = NULL, bot_version = bot_version + 1;`
  Une personne seule remplace `'risky'` par `'risky_agents'`. Pris en compte au geste suivant. Ce changement ne passe pas par le journal d'audit : le noter.
- **Allumer l'accusé de réception automatique** (à l'écran ; `auto_ack = true` n'est que la valeur de départ, P1-T16a) : éteint par défaut, car il écrit à de vraies personnes. Vérifier d'abord :
  l'envoi des réponses allumé et, pour chaque boîte, `authserv_id` réglé (sinon elle n'envoie aucun accusé : l'expéditeur ne
  peut pas être vérifié). Choisir « …et un accusé de réception » à l'écran « Envoi des emails », puis écrire à la boîte depuis une adresse extérieure à
  l'équipe : une seule réponse avec le numéro WS. Les demandes déjà là ne reçoivent rien. Une boîte en marche parallèle n'envoie rien (accusés retenus).
  Ligne `ERROR` « trop d'accusés de réception en une heure » (une par heure au plus) : plus de 60 nouvelles demandes en une heure, sans doute un afflux
  anormal ; les demandes sont là, seuls les accusés manquent. Compter les accusés (lecture seule) :
  `SELECT count(*) FILTER (WHERE sent_at IS NOT NULL) AS partis, count(*) FILTER (WHERE held_at IS NOT NULL) AS retenus, count(*) FILTER (WHERE dead_at IS NOT NULL) AS en_echec FROM outbox WHERE kind = 'ack_email';`
  **Éteindre** : à l'écran ; ce qui attendait est annulé au premier passage de `traitement`. Avant de revenir à une image plus
  ancienne, retirer la ligne `auto_ack` (clé inconnue : elle refuserait de démarrer).
  Formulaire de contact (P3-T1c, sans effet tant que `widget_enabled` est absent) : `form_ack_from = "<adresse d'une boîte activée>"` en plus de
  `auto_ack` ; `app` refuse de démarrer si la boîte n'existe pas ou est coupée. Même précaution avant de revenir à une image plus ancienne.
  **Avant d'allumer** : chaque accusé porte un lien de suivi. La copie des envois (`sent_copy`, dossier « Envoyés ») le garderait en clair : choisir une
  boîte sans copie des envois, ou dont l'accès est réservé aux personnes qui peuvent déjà lire toutes les demandes.
- **À l'écran d'abord** (P2-T37a) : « Réglages », « Site public » (`/admin/public`) allume et éteint le centre d'aide et le formulaire de contact, sans
  redémarrer. Les réglages `help_center`, `widget_enabled`, `form_ack_from`, `widget_origins` et `widget_disposable_domains` décrits ci-dessous ne sont
  qu'un point de départ : le premier enregistrement à l'écran les remplace, pour toujours. Il faut aussi les accusés de réception, réglés à la page « Envoi des emails » : sans eux, le
  formulaire ne s'ouvre pas, et un formulaire déjà ouvert se ferme. Restent au serveur : `widget_privacy`, `widget_pow_bits` et `bot_source`. **Retour
  à une image plus ancienne** : elle ne lit pas ces réglages et reprend ceux du fichier ; y remettre d'abord l'état voulu.
- **Montrer le centre d'aide public** (`help_center`, P4-T2a) : `"off"` sans réglage, et ses adresses répondent 404. `"preview"` dans
  `config.local.toml`, puis recréer `app` : les articles en ligne se lisent à `/{langue}/{collection}/{adresse}`, sans moteur de recherche, mais
  toute personne qui connaît le nom du site les voit (`/fr` les liste toutes). `"public"` : décision du propriétaire seul. Au démarrage, le journal
  dit le mode (`help_center`), en avertissement pour `public`. En `public` seulement, `/sitemap.xml` existe et `/robots.txt` laisse entrer les
  moteurs de recherche ; sinon `robots.txt` interdit tout. Limite connue : deux réseaux très lents
  peuvent tenir ensemble les 8 places d'envoi d'images du public (503 pour les autres, le temps qu'ils durent) ; l'équipe garde les siennes. **Éteindre** : à l'écran « Site public » (sans l'écran : voir le formulaire, plus bas) ; un navigateur
  peut garder une page 5 min. Avant de revenir à une image plus ancienne, retirer la ligne (clé inconnue : elle refuserait de démarrer).
- **Modèle local des brouillons de l'IA** (`[ai]`, P6-T5b2b) : absent par défaut, **à ne pas ajouter sans l'accord du propriétaire**. À la fin de `config.local.toml` :
  `[ai]`, `url = "http://<service>:<port>/v1"` (un service de la pile, sur le réseau `internal` ; tout autre hôte est refusé au démarrage, et un modèle posé sur la machine elle-même est injoignable depuis `app`), `model = "<nom>"`. Le serveur du
  modèle doit **refuser** une requête plus longue que son contexte (24 000 jetons au moins), jamais la couper : le début porte les consignes. Même alors, rien n'est lu tant qu'un
  propriétaire n'allume pas l'IA (« Réglages », « Brouillons de l'IA », avec sa clé). **Avant d'ajouter la section** : montrer par un essai que ce serveur refuse une requête trop longue ; s'il la coupe, rien
  ne l'alerterait. **En urgence** (`psql`, rôle `migrator`) : `UPDATE service_settings SET ai_on = false, ai_version = ai_version + 1, privacy_updated_at = now();` (geste absent du journal d'audit : le noter ailleurs) : l'appel en cours est abandonné en quelques secondes (`AI_DRAFT_POLL_INTERVAL`), plus rien ne part au modèle.
  **Avant de retirer la section**, éteindre l'IA à l'écran : sinon la politique de confidentialité la dit encore, et la remettre la rallume sans rien demander.
  Avant de revenir à une image plus ancienne, éteindre puis retirer la section (clé inconnue : elle refuserait de démarrer).
- **Formulaire de contact public** (P3-T1d) : éteint par défaut, **à ne pas allumer sans l'accord du propriétaire**, ni avant d'avoir mesuré la preuve de travail sur un vrai téléphone et essayé le bouton dans Safari et Firefox. Réglages, dans
  `config.local.toml` : `widget_enabled = true` (exige `form_ack_from` ; boîte coupée ou en marche parallèle : le formulaire répond « indisponible » et une ligne `ERROR` le dit), `widget_privacy = { fr = "https://<site>/<page>", ar = "…", en = "…" }` (facultatif : une politique de confidentialité déjà publiée ailleurs ; `ar` et `en` facultatives, sinon la page en français. Sans ce réglage, le lien mène à `/privacy/{lang}` : remplir **avant** la page « Association et confidentialité » des réglages, sinon le démarrage est refusé ; base injoignable à cet instant : avertissement seulement, et le contrôle ne se refait qu'au démarrage suivant. L'âge maximal d'une sauvegarde à y saisir compte aussi les sauvegardes `avant-migration`, gardées sans limite d'âge), `widget_origins = ["https://<site>"]` (sites qui peuvent montrer la page `/w/v1/form` dans un cadre, 20 au plus ; notre adresse est toujours
  admise), `widget_disposable_domains = ["<domaine>"]` (sous-domaines compris) et `widget_pow_bits` (de 8 à 24 ; absent : 16). `bot_source = "example"` (P5-T4a, site d'essai seulement ; absent ou `"off"` : éteint) montre le bot d'exemple à `/w/v1/bot` et la page de démonstration `/demo` ; `"live"` (P5-T4b, exige le secret `db_ro_password`) montre la version en marche, **à ne pas allumer avant la commande serveur de P5-T3c4 et l'accord du propriétaire** ; retirer la ligne avant de revenir à une image plus ancienne. `bot_second_person` (P5-T6e) dit quand mettre le bot en ligne demande l'accord d'une deuxième personne : `"risky"` (absent : pareil, changements à risque), `"always"`, `"risky_agents"` (P5-T17 : sauf si un administrateur ou un propriétaire publie), ou `"never"`, **décision du propriétaire seul**, rappelée au journal à chaque démarrage. Ce n'est qu'une valeur de départ : dès qu'un propriétaire enregistre « Mise en ligne du bot » dans « Délais et conservation », la base l'emporte. Retirer aussi cette ligne avant de revenir à une image plus ancienne, qui ne démarrerait pas. Éteindre : à l'écran
  « Site public » (administrateur ou propriétaire) ; après un premier enregistrement à l'écran, `widget_enabled` ne compte plus. **En urgence, sans l'écran** (`psql`, rôle `migrator`) : `UPDATE service_settings SET form_on = false, form_version = form_version + 1;`, et pour le centre d'aide `UPDATE service_settings SET help_center = 'off', help_version = help_version + 1;` ; pris en compte en une minute environ, sans ligne au journal d'audit : le noter. Ses adresses répondent alors 404. Avant de revenir à une image plus ancienne, retirer toutes les lignes `widget_*`.
  **Poser le bouton sur un site** de `widget_origins` : `<script src="https://<outil>/w/v1/button.js" defer></script>`, sans `type="module"` ni attribut
  `integrity` (le script peut être corrigé ; gardé 5 min). Langue : `data-lang="ar"` sur la balise, sinon `<html lang>`, sinon le navigateur. Si le site a une
  CSP : ajouter `https://<outil>` à `script-src` et `frame-src`. Formulaire éteint : aucun bouton n'apparaît.
  Limites : si le réseau coupe pendant le retour du formulaire à l'accueil, l'erreur reste dans le cadre jusqu'au rechargement du site ; un message commencé puis caché fait encore demander « quitter la page ? » par le navigateur, et se perd sans question sur iPhone ; sur un site
  dont la CSP refuse les styles en ligne, un navigateur d'avant 2023 (Safari 16.3, Firefox 100) montre le bouton sans mise en forme.
  Ligne `WARN` « limite globale atteinte » : plus de 120 demandes admises en une heure, sans doute un afflux anormal ; les visiteurs lisent « réessayez
  plus tard » et l'adresse où écrire. Les compteurs sont en mémoire : un redémarrage les remet à zéro.
- **Régler les délais et les objectifs SLA** (P2-T4c1), dans `config.local.toml`, puis recréer `app` :
  `auto_resolve_hours` (de 24 à 8 760 ; absent : 168) et `auto_close_hours` (de 168 à 8 760 ; absent : 720, et seulement si `auto_close = true`) ;
  objectifs par priorité dans des tables `[sla.low]`, `[sla.normal]`, `[sla.high]`, `[sla.urgent]`, chacune avec `first_response_hours` et
  `resolution_hours` (de 1 à 8 760, la première au plus égale à la seconde ; une priorité absente garde 24 h et 72 h). Une valeur hors bornes,
  une clé inconnue ou une table incomplète empêche `app` de démarrer (message qui nomme le réglage). Raccourcir `auto_resolve_hours` ou
  `auto_close_hours` agit au passage suivant sur **toutes** les demandes déjà au-delà du nouveau délai : les compter d'abord comme ci-dessus. Un
  objectif SLA changé vaut tout de suite pour toutes les demandes ouvertes (calcul à la lecture). **Un groupe enregistré depuis l'application
  l'emporte sur ces clés** (table `service_settings`, P2-T8a) : elles ne sont plus que des valeurs de départ. Deux groupes : le quotidien (résolution
  automatique, délai d'annulation, objectifs SLA) et le durable (clôture automatique, durées de conservation) ; deux autres, les rappels et seuils et les durées de pause (P2-T40a), n'ont pas de clé ici. Relu par les tâches à chaque passage, sans redémarrer. Ces clés sont refusées par une image plus
  ancienne : les ajouter après la livraison réussie, jamais avant (retour arrière).
- **Activer l'email canari** (`canary = true`, P2-T17) : une fois l'envoi d'une boîte vérifié (étapes ci-dessous). Chaque boîte activée s'envoie alors un email par heure, de la boîte à la boîte, avec les mêmes réglages d'envoi (serveur, identifiant, secret) que les réponses.
  1. Cocher « Email canari » à l'écran « Envoi des emails » (`canary = true` n'est que la valeur de départ). Dans l'heure, le journal ne doit porter aucune ligne « sonde du canari non envoyée ».
  2. Vingt minutes après, lire `/tasksz` (§4) : `ok`. Dans la boîte, l'email de sujet `waqf-canari …` est arrivé ; aucune demande n'apparaît dans l'outil.
  3. Si le fournisseur ne remet pas dans la boîte de réception un email qu'une boîte s'envoie à elle-même, le canari reste perdu : décocher la case et le noter (le canari ne convient pas à ce fournisseur tel quel).
  4. Éteindre : décocher la case. Les sondes déjà parties et revenues après l'extinction sont reconnues pendant 24 h, puis deviendraient des demandes ordinaires.

- **Chiffres de l'équipe** (`/reports` et `/reports/csv`, P2-T6b) : lus avec le rôle de lecture seule `app_ro`, donc servis seulement si `app` a le secret `db_ro_password`. Sur le staging, ce secret n'est monté qu'avec l'empreinte de l'audit (point suivant, étapes 2 et 3) ; sans lui, la page et l'export disent « Les chiffres ne sont pas disponibles » et le démarrage écrit une ligne `WARN`, le reste marche.
- **Activer l'empreinte quotidienne de l'audit** (`audit_anchor_to`, P2-T18) : une fois l'envoi d'une boîte vérifié. Chaque jour, la boîte du support envoie à l'adresse réglée un email « Empreinte d'audit, ligne N » qui porte le numéro et l'empreinte de la dernière ligne du journal d'audit, rien d'autre.
  1. Livrer d'abord une image qui connaît ce réglage (P2-T18b ou plus récente) : une image plus ancienne refuse de démarrer avec une ligne qu'elle ne connaît pas, et le retour arrière y reviendrait.
  2. Copier `deploy/staging/` du dépôt sur le serveur (`/srv/waqf/staging/`), puis, en root : `bash setup-server.sh` (il crée le secret `db_ro_password` s'il manque et ne touche pas aux autres secrets ; comme à chaque fois, il remet aussi le pare-feu et la clé SSH de `deploy` dans l'état décrit plus haut), puis `bash set-ro-password.sh` (il donne ce mot de passe au rôle de lecture seule `app_ro` ; le mot de passe n'est ni affiché ni passé en argument ; ne jamais le lancer avec `bash -x`).
  3. Régler `audit_anchor_to = "adresse"` dans `config.local.toml` : une boîte que le serveur ne peut pas modifier (la vôtre, chez un autre fournisseur que celui du support si possible). Puis livrer comme d'habitude, avec le digest en service : `deploy.sh` voit l'adresse dans la configuration, ajoute de lui-même l'option `compose.audit.yaml` (secret monté dans `app`, commande de vérification) et recrée `app`. Il n'y a pas d'autre réglage : l'adresse et le secret vont toujours ensemble. Si l'étape 2 a été oubliée, la livraison échoue au démarrage de `app` (secret introuvable) et l'ancienne version reste en service : faire l'étape 2, livrer à nouveau.
  4. Dans l'heure, le premier email arrive. Le garder, ainsi que les suivants : ce sont eux la preuve.
  5. Éteindre : retirer la ligne `audit_anchor_to` et livrer à nouveau (`deploy.sh` retire l'option et recrée `app`).
  6. Tant que l'adresse est réglée, toute commande compose tapée à la main sur cette pile (rotation d'une clé, redémarrage) doit porter les deux fichiers : `./waqf-compose` les ajoute de lui-même (P2-T22e). Un `docker compose` seul recréerait `app` sans son secret : il refuserait de démarrer. Après un changement du secret `db_ro_password` : relancer `set-ro-password.sh`, puis redémarrer `app` de cette façon (`… restart app`). Relancer `first-deploy.sh` réécrit `config.local.toml` : l'adresse serait à régler de nouveau.

- **Liens permis dans les réponses** (`allowed_links`, P1-T12c1) : liste `["hôte/début-de-chemin", …]` dans `config.local.toml` (50 entrées au plus, `https` seulement, hôte exact, chemin limité à `A-Z a-z 0-9 / _ . -`). Absente, aucune réponse de la bibliothèque ne peut contenir de lien. Une entrée invalide empêche `app` de démarrer (message `allowed_links`). Ajouter un site, puis livrer comme d'habitude.

- **Délai d'annulation d'une réponse** (`reply_cancel_secs`, P1-T9c5) : nombre de secondes pendant lesquelles l'agent peut annuler une réponse envoyée, de 0 (aucune annulation, départ au prochain passage du travailleur d'envoi) à 30 ; absent, 10. Une valeur au-delà de 30 empêche `app` de démarrer (message `reply_cancel_secs`) ; une valeur négative aussi (message « configuration invalide »). Changer la valeur dans `config.local.toml`, puis recréer `app`. Les réponses déjà en file gardent leur délai.
- **Activer l'envoi des réponses** (à l'écran ; `send_replies = true` n'est que la valeur de départ, P1-T9c4b) : étape à faire une fois par boîte, par Bello, avant tout vrai client.
  1. Créer les secrets `mailbox-…` et `reply_key` (voir ci-dessus), régler `smtp_host`/`smtp_port` et, si le serveur dépose lui-même la copie, `sent_copy = server` et `sent_folder`
     (nom IMAP exact, p. ex. `Sent` ou `INBOX.Sent` ; laissé vide, le contrôle de « Envoyés » est simplement désactivé pour cette boîte).
     Sinon (`append`, le défaut), l'application dépose la copie une à deux minutes après l'envoi : `sent_folder` peut rester vide si le serveur marque son dossier `\Sent`.
     Au premier passage à cette version, seules les réponses envoyées ensuite ont leur copie.
  2. Allumer « Les réponses de l'équipe » à l'écran « Envoi des emails », puis envoyer **un message de test vers une adresse de Bello** depuis une conversation de test.
  3. Vérifier dans sa boîte : le message arrive (pas dans les indésirables), TLS dans les en-têtes `Received`, `Message-ID` `<uuid@domaine-de-réponse>`, `Reply-To` en
     `support+r.…@`, et la copie dans « Envoyés » de la boîte (le `Message-ID` y est le même). Répondre à ce message : la réponse doit se rattacher à la conversation de test.
  4. En cas de doute, éteindre l'envoi à l'écran : rien ne part, les lignes restent en file. Attention : au rallumage, ces lignes partent. Pour couper l'envoi d'une boîte sans rien laisser partir plus tard, utiliser la marche parallèle (ci-dessous).
- **Envoyer par un autre fournisseur que la boîte** (P2-T38a ; exemple : Brevo, valable pour tout service SMTP en 465 ou 587 avec chiffrement). La réception ne change pas.
  1. Livrer d'abord une image qui connaît ce réglage (migration 0156). **Une image plus ancienne l'ignore et présenterait au nouveau serveur le mot de passe de la réception** : avant un retour arrière au-delà, remettre l'ancien `smtp_host` (étape 7).
  2. Chez le fournisseur : authentifier le domaine de la boîte (enregistrements DKIM et DMARC qu'il donne ; SPF s'il le demande), **éteindre le suivi des ouvertures et des clics**, créer un accès SMTP. Chez Brevo : serveur `smtp-relay.brevo.com`, identifiant affiché dans « SMTP et API » (souvent `…@smtp-brevo.com`), mot de passe = une clé **SMTP**, pas une clé d'API ; si la liste des adresses IP permises est allumée, y mettre celle du serveur.
  3. Sur le serveur, écrire la clé dans son fichier, jamais par un chat : `sudo bash -c 'umask 077; read -rs p && printf %s "$p" > /srv/waqf/secrets/mailbox-send'`, puis `chown root:waqf-secrets` et `chmod 0440`.
  4. Ajouter `WAQF_SEND_SECRET=oui` à `staging.env`, puis livrer avec le digest en service : l'option `compose.send.yaml` donne ce fichier à `app`. Contrôler d'abord que le fichier existe (`sudo ls -l /srv/waqf/secrets/mailbox-send`) : `deploy.sh` n'a pas le droit de lire ce dossier, et sans le fichier ni la livraison ni son retour arrière ne peuvent recréer `app`. `first-deploy.sh` réécrit `staging.env` : relancé, il faut y remettre la ligne.
  5. Avec le rôle `migrator`, en une seule commande : `UPDATE mailboxes SET smtp_host = 'smtp-relay.brevo.com', smtp_port = 587, smtp_user = '<identifiant>', smtp_secret_ref = 'mailbox-send', sent_copy = 'append' WHERE address = '<boîte>';`. Relu à chaque envoi, sans redémarrer ; si un mot de passe venait d'être refusé, l'envoi reprend au prochain essai prévu, une heure plus tard au plus. `sent_copy = append` : un fournisseur séparé ne range rien dans « Envoyés », et avec `server` le contrôle d'un résultat inconnu dirait « absent » à tort.
  6. Essayer comme pour l'activation de l'envoi (ci-dessus), et regarder en plus, dans l'email reçu : `dkim=pass` et `dmarc=pass`, un `Message-ID` resté `<uuid@domaine-de-réponse>` (s'il a changé, régler `plus_addressing`, sinon les réponses ne se rattachent que par le numéro du sujet), aucun lien ni image ajouté. Écrire aussi à une adresse inexistante : si l'avis de non-remise n'arrive pas dans la boîte, l'outil ne saura pas qu'une réponse n'est pas arrivée ; le regarder chez le fournisseur.
  7. Revenir en arrière : `UPDATE mailboxes SET smtp_host = '<ancien serveur>', smtp_port = <ancien port>, smtp_user = NULL, smtp_secret_ref = NULL WHERE address = '<boîte>';` (et `sent_copy` d'avant). Retirer `WAQF_SEND_SECRET` seulement **après** : `app` refuse de démarrer si une boîte désigne un secret qu'il n'a pas.
  Mot de passe refusé, serveur injoignable : mêmes alertes que pour la boîte (§4, « Réponses bloquées par leur boîte »). Limite : les essais se comptent par boîte ; deux boîtes sur le même compte d'envoi font chacune le leur.
- **Marche parallèle d'une boîte** (envoi coupé, P2-T10a, EMAIL §4.6) : la boîte est relevée et traitée, l'équipe répond, mais aucune réponse ne part au public ; chaque réponse est retenue (« retenue, non envoyée » sur la page de la demande) et **ne part jamais**, même après le rallumage.
  1. Couper, sur le serveur : `./waqf-compose run --rm app mailbox-send-mode --address <adresse de la boîte> parallel /etc/waqf/config.toml`. Le faire **avant** d'activer une boîte qui doit tourner en parallèle d'un autre outil (une boîte ajoutée est en `live`). Si des réponses écrites en mode normal attendent encore (délai d'annulation de 10 s, relance après une panne du serveur de courrier), la commande refuse et dit combien : les laisser partir (attendre que la file se vide, une minute suffit d'ordinaire hors panne), puis relancer. Ajouter `--force` après `parallel` les retient pour toujours : à réserver au cas où elles ne doivent pas partir. La commande répond `boîte <identifiant> : marche parallèle …` avec le nombre de réponses retenues.
  2. Garder l'envoi allumé : c'est le travailleur d'envoi qui retient les réponses (et le canari, l'empreinte d'audit et les annonces à l'équipe continuent de partir : EMAIL §4.6). Éteint (à l'écran ou par `send_replies = false`), les réponses restent « en file d'envoi » ; elles sont retenues au premier passage du travailleur ou au prochain changement de mode, jamais envoyées.
  3. Rallumer : même commande avec `live`. Ce qui attendait encore est retenu, seules les réponses écrites ensuite partent.
  4. Plus de 1 000 réponses en attente pour la boîte (`SEND_MODE_HOLD_MAX`) : la commande refuse sans rien changer. Boîte en service : laisser partir la file (envoi allumé), puis relancer. Boîte en marche parallèle à rallumer : c'est le travailleur d'envoi qui les retient, 50 par passage ; envoi allumé, attendre quelques minutes, puis relancer. **Envoi éteint, rien ne bouge et le rallumage reste bloqué** : l'allumer retient les réponses de cette boîte, mais fait aussi partir ce qui attend dans les boîtes en service ; vérifier d'abord, pour chaque autre boîte, `SELECT b.address, count(*) FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id WHERE o.kind = 'send_email' AND m.delivery = 'queued' GROUP BY 1;`, et passer ces boîtes en marche parallèle d'abord si rien ne doit en partir.
  5. Chaque geste est au journal d'audit (`mailbox.send_mode.changed`, avec les modes avant et après et le nombre de réponses retenues, précédé d'un `reply.held` par réponse retenue). Le mode déjà en place ou une adresse inconnue sont refusés sans rien changer. Pour voir le mode : `SELECT address, send_mode FROM mailboxes;`.

Mise en place du serveur (une fois) :
- **Nouvelle organisation, en une commande** (P2-T50b) : `sudo bash deploy/install.sh`, guide `docs/INSTALLER.md`. Il contrôle la machine, demande un « oui », puis enchaîne les étapes ci-dessous et le lien du premier compte. Il n'est pas fait pour le staging ni pour une mise à jour : sur une application en service, il ne change rien.
- Compte d'administration : `debian` par défaut ; sur une machine où il s'appelle autrement, `sudo WAQF_ADMIN_USER=<compte> bash setup-server.sh` (compte existant, avec une clé SSH, ni `root` ni `deploy`) ; une relance sans la variable garde le compte déjà admis. Lui et `deploy` sont les seuls admis en SSH. `install.sh` donne la variable lui-même.
- **Script** (P0-T9c2) : `deploy/staging/setup-server.sh`, lancé une fois en root sur Debian 13 (`sudo bash setup-server.sh`, depuis le dossier qui contient aussi
  `waqf-backup.service` et `waqf-backup.timer`), fait ce qui suit sauf le jeton GHCR, l'installation de WireGuard et le premier déploiement ; il est relançable sans danger et n'affiche aucun secret.
  Pare-feu (`waqf-firewall.sh`, P2-T22a) : si `/etc/wireguard/wg0.conf` existe, son `ListenPort` (UDP) est ouvert et SSH n'est joignable que par `wg0` ; sinon 22/tcp est ouvert. Une relance garde donc WireGuard ; un `wg0.conf` sans port lisible arrête le script avant toute règle.
  Il corrige aussi le 403 de Sigstore en IPv6 (journal ci-dessous) quand il le constate.
  Ensuite, copier le contenu de `deploy/staging/` dans `/srv/waqf/staging` (propriétaire `deploy`), puis, en `deploy` : `docker login ghcr.io` (jeton `read:packages`), et
  `WAQF_DOMAIN=<sous-domaine> ./first-deploy.sh sha256:<digest>` (vérifie la signature, écrit `staging.env` et `config.local.toml`, amorce PostgreSQL, passe la main à `deploy.sh`).
  Livraisons suivantes : `set -a; . ./staging.env; set +a; ./deploy.sh sha256:<digest>`.
  **Commande compose à la main** (P2-T22e) : toujours `./waqf-compose <arguments>` depuis ce dossier, jamais `docker compose` seul. Le script lit `staging.env`, prend le digest en service (`$WAQF_STATE/current-digest`), pose les empreintes de `config.toml` et du `Caddyfile` (étiquettes des services qui les lisent : un fichier changé recrée le service, à la livraison comme à la main) et ajoute `compose.audit.yaml` si la configuration règle `audit_anchor_to` et `compose.send.yaml` si `staging.env` contient `WAQF_SEND_SECRET=oui`, comme `deploy.sh`. Sans version en service, il refuse.
- cosign, à la version de la CI (`COSIGN_VERSION` de `setup-server.sh`, tenu égal à `ci.yml` par le test `ac_p0_t9c_server_cosign_matches_ci`), installé depuis la release GitHub et vérifié par une somme SHA-256 **épinglée dans le script** (une somme téléchargée à la même source que le paquet ne prouverait rien).
  Pour changer de version : relever les sommes SHA-256 des paquets `amd64` et `arm64` sur la page de la release, changer `COSIGN_VERSION`, `COSIGN_SUMS_FOR` et les deux sommes dans `setup-server.sh`
  (et `cosign-release` dans `ci.yml`), et faire relire les sommes dans la PR ; le test `ac_p0_t9c_server_cosign_matches_ci` et le script refusent une version dont les sommes n'ont pas suivi.
  Puis relancer `setup-server.sh` sur le serveur : il réinstalle cosign si la version diffère.
- `docker login ghcr.io` de l'utilisateur deploy avec un jeton `read:packages` à durée limitée (paquet privé) ; aucune clé ni jeton dans la CI.
- **Rendre l'image publique un jour** (décision du propriétaire du 28 déc. 2026 : privée pour le moment, tout doit être prêt). Le geste est à lui et **ne se défait pas** (GitHub ne remet pas un paquet public en privé) ; toutes les images déjà publiées le deviennent d'un coup. Avant :
  1. L'image ne contient que les deux programmes, bâtis depuis le dépôt public (`.dockerignore` est une liste blanche, aucun secret). Relire ces deux fichiers (`Dockerfile`, `.dockerignore`) s'ils ont changé.
  2. La veille est verte sur l'image en service. Effacer du paquet les anciennes images, sauf celles du retour arrière du staging : elles gardent des failles corrigées depuis.
  3. GitHub, page du paquet, « Package settings », « Change visibility », « Public ».
  4. Vérifier depuis une machine sans compte : `docker pull ghcr.io/salam-islam/waqf-support:<commit>`.
  5. Retirer « Accès à l'image » et l'encadré de `docs/INSTALLER.md`, corriger ce chapitre, `deploy/install.sh` (message d'accès) et `docs/PLAN.md` ; retirer le jeton du compte `deploy` (`docker logout ghcr.io`) et le révoquer.
- Paquet GHCR privé : après le premier push, réglages du paquet sur GitHub, visibilité « Private » ; sans jeton,
  `curl -sI https://ghcr.io/v2/salam-islam/waqf-support/manifests/<digest>` doit répondre 401.
- Dossier `WAQF_BLOBS` (`/srv/waqf/blobs`, brut des emails reçus) : à l'utilisateur 65532 de l'image, en 0700, créé par `setup-server.sh` et monté dans `app` seulement
  (`blob_dir = "/var/lib/waqf/blobs"`). `compose.yaml` l'exige : sans lui, les emails iraient dans une couche jetable du conteneur. Sur un serveur installé avant le
  7 déc. 2026 : `install -d -m 700 -o 65532 -g 65532 /srv/waqf/blobs` et ajouter `WAQF_BLOBS=/srv/waqf/blobs` à `staging.env`.
- Dossiers `WAQF_STATE` (digest en service, à l'utilisateur deploy) et `WAQF_SECRETS` (fichiers générés par
  `openssl rand -hex 32`, sans espace final). Dossier `root:waqf-secrets` en 0750, fichiers en 0440 ; le groupe est créé avec un GID fixe
  (`groupadd --gid 10999 waqf-secrets`, refusé si ce GID est déjà pris) plutôt que de dépendre du GID 999, dont le nom sur l'hôte
  dépend de l'ordre d'installation des paquets (relecture de sécurité de P0, B7).
- L'utilisateur `deploy` est membre du groupe `docker`, ce qui **équivaut à root** sur le serveur (il peut monter `/` dans un conteneur).
  Sa clé SSH est dédiée et protégée comme celle de root (B7).
- **Interdit sur un serveur** : `deploy/dev/compose.yaml` (authentification sans mot de passe, port publié). Seul `deploy/staging/` y sert.

Fournisseurs retenus par le propriétaire (3 déc. 2026) : serveur **VPS 2 d'OVHcloud**, domaine chez **Infomaniak**. Aucune de ces étapes n'est faite par Claude :
accès, mots de passe et clés restent entre les mains du propriétaire (ARCHITECTE §1). Liste de contrôle, dans l'ordre :
1. OVHcloud : datacenter dans l'Union européenne (Gravelines, Roubaix ou Strasbourg), image Debian 13, connexion par clé SSH seulement.
   Toute option payante (sauvegarde automatique, IP supplémentaire) se décide à part.
2. Système : `PasswordAuthentication no` et `PermitRootLogin no` dans sshd, utilisateur `deploy` sans sudo (membre du groupe `docker`),
   un compte d'administration distinct, `unattended-upgrades` pour les correctifs de sécurité, Docker Engine et le plugin compose depuis le dépôt Debian ou Docker.
3. Pare-feu (nftables ou ufw), tout refusé en entrée sauf 80/tcp et 443/tcp (Caddy ; 80 sert au défi ACME et à la redirection) et le port UDP de WireGuard.
   SSH n'écoute que sur l'interface WireGuard (§2, étape 2). Le pare-feu réseau d'OVHcloud peut doubler cette règle.
4. Infomaniak, zone DNS du domaine : enregistrement `A` du sous-domaine de staging vers le VPS, et `AAAA` seulement après la vérification IPv6
   ci-dessous ; enregistrement
   `CAA 0 issue "letsencrypt.org"` (seule autorité admise à émettre un certificat) ; DNSSEC activé. Pas de proxy ni de CDN devant Caddy.
5. `WAQF_DOMAIN` et `public_origin` (config.toml) prennent ce sous-domaine ; puis premier déploiement comme ci-dessus.
6. Vérification IPv6 (relecture de sécurité de P0, M2), avant de publier l'`AAAA` : le réseau `edge` a IPv6 (`enable_ipv6`, ip6tables actif
   dans le démon Docker, réglage par défaut). Depuis un navigateur extérieur, une connexion réussie en IPv6 puis une
   en IPv4 : dans l'audit, les deux lignes `agent.login` doivent porter des empreintes d'IP différentes, et aucune celle de la passerelle
   Docker. Sinon, pas d'`AAAA`.

Journal de la première mise en service du staging (4 déc. 2026 ; VPS sous Debian 13) :
- DNS : `A` (TTL 5 min) et `CAA 0 issue "letsencrypt.org"` sur le sous-domaine seulement ; **pas d'`AAAA`** tant que la vérification IPv6 (étape 6) n'est pas faite ;
  DNSSEC pas encore activé (il touche tout le domaine : décision du propriétaire).
- OVHcloud livre le compte `debian` avec un mot de passe temporaire déjà expiré : première connexion en `ssh -t`, changement du mot de passe, puis clé seule
  (le serveur ne l'accepte plus ensuite). `sudo` n'y demande pas de mot de passe.
- Dans une commande `sudo`, le `*` est développé par le shell de l'utilisateur, pas par root : écrire `sudo sh -c '… /dossier/* …'`.
- **cosign et IPv6** : depuis ce VPS, le CDN de la racine de confiance de Sigstore (`tuf-repo-cdn.sigstore.dev`) répond 403 en IPv6 et 200 en IPv4, donc
  `cosign verify` échoue et le déploiement s'arrête (comportement voulu). Contournement en place : une ligne `<IPv4>  tuf-repo-cdn.sigstore.dev` dans `/etc/hosts`
  (adresse donnée par `getent ahostsv4 tuf-repo-cdn.sigstore.dev`). L'adresse peut changer : si cosign échoue de nouveau avec un 403 sur ce nom, vérifier cette ligne
  en premier. Ne jamais contourner en sautant la vérification.
- Le digest à passer à `deploy.sh` est celui de l'index de l'image : `docker buildx imagetools inspect ghcr.io/salam-islam/waqf-support:<sha du commit> --format '{{.Manifest.Digest}}'`.
  Les lignes `vnd.docker.reference.digest` de la sortie complète sont celles des attestations, pas de l'image.
- Compte du premier propriétaire : `bootstrap-admin` ne demande **aucun mot de passe** (connexion par passkey). Le lien d'invitation, valable 48 h, est affiché une seule fois ;
  le propriétaire le lance et l'ouvre lui-même, et il ne le colle jamais dans un chat ni dans un fichier.
- **Rebascule sur ce dépôt** : ce premier déploiement a été fait avec une image de l'ancien dépôt (archivé), donc avec les anciens noms de dossiers, de base et de variables.
  Il se refait avec `setup-server.sh` et `first-deploy.sh` de ce dépôt (noms `WAQF_*`, base `waqf`, groupe `waqf-secrets`, `/srv/waqf`) : nouveau volume de base, nouveaux secrets ; les données de test sont perdues.

Lien de `bootstrap-admin` perdu avant usage : l'invitation reste valable 48 h, il faut donc la supprimer avant d'en créer une autre.
1. `./waqf-compose exec postgres psql -h /run/waqf-pg -U migrator -d waqf` (mot de passe : secret `migrator_password`), puis
   `DELETE FROM agent_invitations WHERE created_by IS NULL AND used_at IS NULL;`
2. `./waqf-compose run --rm app bootstrap-admin --email <adresse> /etc/waqf/config.toml` : nouveau lien, affiché une seule fois
   (refusé dès qu'un agent existe ; dans ce cas, un admin invite depuis l'interface).

Propriétaires (G9, ADR 0020, P5-T14b2) : le premier compte, créé par `bootstrap-admin`, est **propriétaire** depuis P5-T14b2
(un compte créé avant reste administrateur). Un propriétaire se nomme ou se retire **seulement sur le serveur**, jamais dans
l'interface : `./waqf-compose run --rm app owner-add --email <adresse> /etc/waqf/config.toml` (compte actif existant, ses
droits en plus sont retirés : un propriétaire les a tous) et `app owner-remove --email <adresse> …` (le compte redevient
administrateur ; refusé pour le dernier propriétaire actif). Chaque geste écrit `agent.owner.named` ou `agent.owner.removed`
au journal d'audit (sans l'adresse) et une annonce à la personne, à chaque administrateur et à chaque propriétaire actifs
(rangée dans l'outbox ; l'email part par la première boîte activée quand l'envoi a été réglé à l'écran ou que `send_replies = true`, à partir du lot e1b de P5-T14, et une annonce qui avait plus de 24 heures avant la toute première partie est abandonnée). Garder au moins deux propriétaires. Un compte de
propriétaire volé : `owner-remove` (accepté aussi sur un compte déjà désactivé, qui ne compte pas parmi les propriétaires
actifs), puis désactivation par un autre propriétaire depuis l'écran Équipe (le compte, devenu administrateur, y est désactivable). Limite connue : le rôle SQL `app_rw` peut modifier la table `agents` ; G9 tient au code (aucune route n'écrit
`owner`). Revenir à un binaire antérieur à P5-T14b1 alors qu'un propriétaire existe ferme sa session (rôle inconnu) :
`owner-remove` d'abord.

Vrai bot sur le site d'essai (P5-T3f) : `allowed_links` rempli d'abord dans `config.local.toml`, puis `/bot/import` depuis le poste qui détient le fichier, jamais une copie sur le serveur. Réimporter l'exemple remplace le bot affiché, mais l'ancien contenu reste dans les 50 derniers gestes, la bibliothèque et les sauvegardes : pour l'effacer vraiment, recréer la base d'essai et supprimer ses sauvegardes, avec l'accord du propriétaire.

Réponses à plus de trois liens (P5-T9a, migration 0150) : une image d'avant ce lot dit illisible une réponse de 4 liens ou plus. Un retour à cette image garde tout en base, mais ces réponses et le bot qui les cite ne se montrent plus avant le retour de la nouvelle.

Nom de l'outil (P2-T35a, migration 0154) : une image d'avant ce lot garde le nom en base sans le lire. Les réponses en file partent alors sous « Waqf Support », et une réponse envoyée sous un nom choisi mais pas encore copiée n'est pas rangée dans « Envoyés » (son contenu ne se recompose plus à l'identique) ; l'envoi, lui, a bien eu lieu.

Langue de l'email (P1-T22n, migration 0167) : une image d'avant ce lot ne lit pas la langue figée. Une réponse en file pour une demande sans langue connue part alors en français, et une réponse déjà partie dans une autre langue mais pas encore copiée n'est pas rangée dans « Envoyés » ; l'envoi, lui, a bien eu lieu.

Première version du bot (BOT §6, P5-T3b3b) : une fois le contenu importé dans les changements en attente et relu, `app bot-first-version --languages fr,ar,en --digest <empreinte> [config.toml]` crée la version 1 (l'empreinte est celle que montre la relecture : un contenu changé depuis est refusé), sans auteur, une seule fois (la base refuse toute autre version d'origine « première »). Elle passe les mêmes vérifications qu'une mise en ligne (bot prêt, liens de `allowed_links`). Le bot reste arrêté : un administrateur le relance quand l'équipe a relu (il faut deux administrateurs actifs). Aucune mise en ligne n'est possible avant cette commande.

Au démarrage, le service contrôle la version désignée du bot (BOT §8, X38) : empreintes recalculées, comparées au journal d'audit de sa mise en ligne si le secret `db_ro_password` est présent (sinon empreintes seules, ce qui ne voit pas une réécriture complète : le donner en production), liens relus avec `allowed_links`. Un écart arrête le bot (motif « broken »), écrit `bot.load.refused` (version, cause : `tampered`, `link_refused`, `unreadable`) et alerte les administrateurs (un bot déjà arrêté le reste tel quel, sans nouvelle alerte) ; le service démarre quand même, et une base injoignable ne donne qu'un avertissement. Retirer un site de `allowed_links` arrête donc le bot au redémarrage suivant si sa version en ligne y renvoie. Une base d'essai où une mise en ligne a créé une version 1 d'origine `publish` (avant la migration 0045) fait échouer `migrate` : la remettre à zéro (`just db-reset`), il n'y a aucune version réelle à garder.

## 3. Sauvegardes et restauration
- **Prévu, à décider** (P2-T7d) — **pgBackRest** : sauvegarde complète hebdomadaire, différentielle quotidienne, WAL en continu ⇒ restauration à n'importe quel instant (PITR). Cible : stockage objet S3 de l'hébergeur, **chiffré côté client**. Sans lui, une panne du disque peut perdre jusqu'à un jour.
- **Prévu** (P2-T7b ; décision du propriétaire, stockage payant) — **restic** : copie quotidienne chiffrée vers un **second fournisseur** (règle 3-2-1). Rétention de 35 jours.
- **Existe** — **Staging, en attendant** (P0-T9c1) : `deploy/staging/backup.sh` fait chaque nuit à 03 h 17 UTC un export `pg_dump` (format personnalisé) dans `/srv/waqf/backups`
  (dossier 0700, fichiers 0600), vérifié avec `pg_restore --list`, et garde les 14 dernières. Les images du centre d'aide sont en base (P4-T1e, 2 Gio au plus) : prévoir
  jusqu'à 14 fois leur poids dans ce dossier. Leur plafond (1 000 images, 2 Gio) vaut pour tout ce qui a été publié un jour : l'image d'une version,
  même ancienne ou dépubliée, ne s'efface jamais. Au plafond, tout nouvel envoi est refusé (`TooMany`). Où on en est, en lecture (`psql`, rôle `migrator`) :
  `SELECT count(*), pg_size_pretty(sum(CASE state WHEN 'pending' THEN greatest(octet_length(source), 8388608) ELSE coalesce(octet_length(png), 0) END)) FROM article_images;`
  (une image en attente compte au plafond de sa copie). Le relever est un changement de code : `ARTICLE_IMAGES_STORED_MAX` et
  `ARTICLE_IMAGES_STORED_MAX_BYTES` dans `domain::limits`, sans migration, après avoir vérifié la place des sauvegardes. Mise en route :
  `setup-server.sh` installe les unités `waqf-backup*` et `waqf-restore-check*` (service durci : `NoNewPrivileges`, `ProtectSystem=strict`, `PrivateTmp`) et active les trois minuteries.
  `waqf-backup-check.timer` lance chaque jour à 08 h UTC `backup.sh --check`, qui échoue si la dernière sauvegarde a plus de 36 h : l'échec se voit dans `systemctl --failed`
  (et, quand l'alerte externe sera en place, §4, par une alerte). Essai à la main : `sudo -u deploy WAQF_BACKUPS=/srv/waqf/backups /srv/waqf/staging/backup.sh`.
  `deploy.sh` lance aussi cette sauvegarde juste avant chaque migration (§2) et refuse de livrer si elle échoue.
  **Limite** : cette copie est sur le même disque que la base ; elle protège d'une erreur, pas de la perte du serveur. La copie hors serveur chiffrée
  (restic, ci-dessus) demande un stockage payant : décision du propriétaire. Restauration d'essai dans une base jetable :
  `docker exec -i <conteneur postgres> sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec createdb -h /run/waqf-pg -U postgres essai'`, puis le même `exec` avec
  `pg_restore -h /run/waqf-pg -U postgres -d essai --no-owner < waqf-<date>.dump`, et `dropdb essai` ensuite. Le brut des emails (`blob_dir`, `/srv/waqf/blobs`) n'est pas dans cet export, et il n'a **pas de copie locale** : une copie sur le même disque ne protégerait de rien,
  et la boîte mail garde les originaux (voir « Reprise des emails après sinistre » : curseur remis à zéro, tout est relu). La vraie protection est la copie hors serveur chiffrée
  (restic, ci-dessus), à mettre en place **avant la première vraie boîte de production** : stockage payant, décision du propriétaire.
- Stockage objet des blobs : versioning activé, réplication quotidienne vers le second fournisseur.
- **Brut des emails en staging** (P1-T2) : dossier local `blob_dir` (`<blob_dir>/sha256/ab/cd/<empreinte>` ; à chaque démarrage, l'application y efface les restes `.tmp-*` de plus d'une heure, laissés par une écriture coupée), dossiers en 0700 et fichiers en 0600, rien pour les
  « autres » (sinon démarrage refusé). Il contient des données personnelles. Durée de conservation : **sans limite par défaut** (décision du
  propriétaire du 8 déc. 2026, réglage : « Durées de conservation », ci-dessous ; SECURITY §7 prévoit 90 jours). Un brut purgé garde sa ligne dans `inbound_emails`, marquée dans
  `inbound_purges`, pour qu'une relecture de la boîte ne le ressuscite jamais. Côté boîte IMAP, les emails relevés y restent : leur rétention est P2-T16.
- **Durées de conservation** (P2-T8b4, migration 0095) : éteintes tant que la table `[retention]` n'est pas dans `config.local.toml` et qu'aucune durée n'est enregistrée
  dans l'application (`service_settings`, P2-T8a, qui l'emporte alors sur cette table). **Une suppression ne se défait
  pas** : toujours passer par l'essai. Deux durées, chacune absente = jamais supprimé : `raw_days` (copie brute des emails, jours depuis la réception,
  de 45 à 3 650) et `sent_file_days` (contenu des fichiers envoyés avec nos réponses, jours depuis la **clôture** de la demande, de 90 à 3 650).
  Une durée hors bornes, une table vide, une faute de frappe ou la table sans `blob_dir` empêche `app` de démarrer.
  1. **Essai** : ajouter à la fin du fichier `[retention]`, `mode = "count"`, `raw_days = 90`, `sent_file_days = 365`, puis recréer `app`. Dans la minute, puis
     chaque heure, le journal dit « rétention à l'essai » avec `raws`, `raw_bytes`, `sent_files`, `sent_bytes` : ce qui serait supprimé. Rien ne l'est.
     **Avant `delete`, savoir ce qu'on perd** : le brut est la **seule copie** des pièces jointes refusées (type interdit), hors limites (taille, nombre)
     ou dont l'enregistrement a échoué. Elles ne sont nulle part ailleurs, et leur email compte comme traité : passé `raw_days`, elles sont perdues.
  2. **Allumer** : vérifier que ces nombres sont attendus et que la sauvegarde du jour est faite, puis `mode = "delete"` et recréer `app`. Les éléments partent par
     lots de 40 de chaque sorte par minute (57 600 par jour), puis un passage par heure. Ligne « passage » de `retention` : `items` = éléments marqués ; les fichiers
     sont supprimés dans les minutes qui suivent par la tâche `effacement`.
  3. **Arrêter** : retirer la table (ou remettre `mode = "count"`) et recréer `app` ; si les durées viennent de l'application, les y remettre à « jamais ». Ce qui est déjà marqué finit d'être supprimé ; le reste est gardé.
  Restent toujours : le brut d'un email refusé, en échec, pas encore traité ou remis en file (il se rejoue depuis lui), les fichiers d'une demande pas fermée ou d'une réponse au
  résultat d'envoi inconnu, et tout contenu qui sert encore ailleurs. **Sans auto-clôture (`auto_close`), une demande résolue n'est jamais fermée : ses fichiers
  restent.** Les pièces jointes **reçues** ont leur propre règle, inchangée et toujours active : 90 jours après la réception. Une image plus ancienne refuse cette
  table : l'ajouter après une livraison réussie, et la retirer avant un retour arrière. Une image d'avant la migration 0110 ignore les durées de l'application et reprend celles du fichier :
  avant ce retour arrière, retirer aussi `auto_close` et `[retention]` du fichier si le propriétaire a enregistré les siennes. Rejouer l'essai après tout raccourcissement d'une durée.
- **Exporter les données d'un contact** (droit d'accès) : depuis une demande de la personne, « Exporter ses données » (page `/c/{numéro}/export`, P2-T8b6, droit D3 et
  clé), qui télécharge un `.zip`. Si la page dit que c'est trop gros (plus de 64 Mio de fichiers, 5 000 messages ou 1 000 fichiers), la commande sur le serveur (P2-T8b3) :
  1. **Vérifier d'abord que la demande vient bien de la personne** (réponse depuis son adresse connue) : l'export contient toute sa correspondance.
  2. Préparer un dossier fermé à tous les autres (0700 exigé), à l'utilisateur de l'image : `install -d -m 700 -o 65532 -g 65532 /srv/waqf/exports`.
  3. `./waqf-compose run --rm -v /srv/waqf/exports:/exports app contact-export --email - --out /exports/<numéro> /etc/waqf/config.toml`,
     puis taper l'adresse et Entrée (ou `--contact <identifiant>`). `--email <adresse>` marche aussi, mais l'adresse reste alors visible dans `ps` et
     dans l'historique du shell. Le dossier `<numéro>` ne doit pas exister ; ne pas y mettre de nom de personne. La commande répond par des nombres :
     messages, fichiers, contenus expirés ou absents, **notes internes laissées de côté**,
     et réponses de ses demandes dont rien ne prouve qu'elles sont parties chez lui seul, et réponses
     **revenues ou refusées** (tentées vers son adresse, en échec). Celles en file, retenues ou annulées ne sont pas parties : elles ne sont pas
     comptées. `export.json` porte les mêmes nombres et l'état de chaque contenu.
  4. Remettre le dossier à la personne par un moyen sûr, puis le **supprimer** du serveur : il n'est ni chiffré ni effacé tout seul, et un effacement
     du contact ne le touche pas. Les pièces jointes sont celles reçues, non vérifiées : ne pas les ouvrir sur le serveur ni sur un poste de travail.
  - **À décider par le propriétaire** : les notes internes sur la personne sont des données qui la concernent, et le droit d'accès du RGPD peut les
    couvrir. L'export les exclut (elles citent aussi des agents et des tiers) et en donne le nombre ; si la personne les demande, les relire et les
    remettre à la main, ou prendre un avis juridique.
  - Les `.eml` sont les emails bruts : ils portent les en-têtes ajoutés par notre fournisseur (serveurs traversés, verdicts anti-spam). Les relire
    si cela gêne.
  - Pas dans l'export, et la commande ne le dit pas : les réponses qu'il a reçues dans la demande de quelqu'un d'autre, et ses emails pas encore
    traités. Si la personne les demande, les chercher à la main.
  - Refus : contact effacé (plus rien à exporter), contact fusionné (la commande dit lequel exporter), contact inconnu. Trace : audit `contact.exported`
    (identifiant et nombres). Coupée net (panne, arrêt du serveur), la commande laisse `<numéro>.partiel` : il peut contenir
    **toutes** les données, même s'il n'a pas paru. Le supprimer et recommencer.
- **Effacer un contact** (P2-T8b1, migration 0091) : l'effacement complet (fiche, adresses, textes, métadonnées, pièces jointes, outbox, bruts)
  se lance depuis la demande de la personne : « Effacer cette personne » (page `/c/{numéro}/erase`, P2-T8b2, droit D3 et clé ; `store::erasure::erase`). La tâche `effacement` (lancée avec
  `traitement`, donc seulement avec `blob_dir`) copie chaque contact effacé dans `<blob_dir>/erasures.list` (identifiants seuls, 0600),
  supprime les fichiers effacés qui ne servent plus, et **rejoue la liste à chaque passage** : après une restauration de la base, tout contact
  de la liste revenu non effacé est effacé de nouveau (audit `contact.erasure.replayed`). Ce fichier n'est pas dans l'export de la base :
  **ne jamais le supprimer**, et le garder avec le dossier des bruts dans toute copie ou migration de serveur. Une ligne illisible est ignorée
  avec une erreur au journal (« lignes illisibles ignorées ») et le passage en échec, jusqu'à ce qu'elle soit retirée ou réécrite.
  La liste tient dans 4 Mio (environ 31 000 empreintes ou 38 000 contacts) : au-delà, l'ajout est refusé (« liste des effacements
  pleine »), ce qui y est déjà se rejoue toujours, et les effacements suivants ne survivraient pas à une restauration : faire relever
  `ERASURE_LIST_MAX_BYTES`. Ces cas se lisent dans `/tasksz` : `effacement_en_panne` (§4).
  Un contact à rejouer refusé une heure de suite (réponse en file, email en cours dans sa boîte) lève l'erreur « effacement à rejouer
  bloqué » : laisser partir ou annuler la réponse (un conflit de verrou, lui, passe tout seul). Un contact en échec durable est sauté avec l'erreur
  « effacement à rejouer en échec », et la ligne « passage » de la tâche est en `failed` tant que cela dure : lire la cause juste avant.
  Les autres fiches de la personne partent à la suite, au plus 500 par minute (table `erasure_followups`, vide quand c'est fini) ; en
  échec, elles lèvent « fiches liées à un effacé en échec » et passent derrière les autres.
  **Avant d'effacer une fiche sans adresse vérifiée, confirmer l'identité** : cela emporte toutes les autres fiches sans adresse vérifiée qui
  annoncent la même adresse, et n'importe qui peut annoncer l'adresse d'un autre. Obtenir d'abord une réponse depuis cette adresse, ou une
  autre preuve qu'elle est bien à la personne qui demande.
  Un effacement fait ne se défait pas, même sous `migrator`.
  **Avant de livrer 0091** : `SELECT DISTINCT locale FROM contacts;` ne doit rendre que du vide ou des codes de 2 ou 3 lettres minuscules
  (`fr`, `ar`, `ckb`). Sinon la migration s'arrête sans rien changer (contrainte `contacts_locale_code`) : corriger ces valeurs d'abord.
  **Liste signée et copiée hors serveur (P2-T8b1-suite)** : chaque ligne (`contact <uuid>` ou `raw <empreinte>`) est signée par une
  sous-clé de `ip_hash_key` ; une ligne modifiée, ajoutée à la main ou d'une autre clé est ignorée (« lignes illisibles ignorées »).
  **Changer `ip_hash_key` rend toute la liste illisible** (`effacement_en_panne`) : à la rotation, application arrêtée, mettre l'ancienne
  liste de côté (la retirer de `blob_dir`), remettre `listed_at` à NULL dans `contact_erasures` et `erased_raws` (sous `migrator`), puis
  redémarrer : la tâche réécrit la liste, 100 contacts et 100 empreintes par minute. Même geste pour `contact_erasures` si une
  version d'avant la signature (0094) a déjà écrit des lignes. Copier `erasures.list` **hors du serveur,
  à part de `blob_dir`** (après chaque effacement, ou au moins avec chaque sauvegarde) : un serveur perdu avec son disque la perdrait.
  **Après une restauration** : la base reprend l'état d'envoi et la file du jour de la sauvegarde, dont des réponses déjà parties depuis ; mettre `send_replies = false` avant de démarrer, trier la file, puis retirer la ligne. Avant de démarrer aussi, remettre `erasures.list` dans `blob_dir` (absente, elle passe pour vide : rien ne serait
  rejoué, sans alerte) et vérifier que `ip_hash_key` est le même. La relève et le traitement attendent d'eux-mêmes le premier passage de la
  tâche `effacement`. **Exceptions** : une liste inutilisable (illisible, trop grande, sans clé), ou une base qui refuse 5 passages sans être coupée, ne les retient pas, sinon plus aucun email ne
  deviendrait une demande ; `/tasksz` rend alors `effacement_en_panne`. Pour ne courir aucun risque, désactiver les boîtes avant de démarrer
  (sous `migrator`, `UPDATE mailboxes SET enabled = false`, en notant lesquelles l'étaient) et les réactiver quand `/tasksz` rend `ok`.
  **Boîte IMAP** : l'application ne supprime rien dans la boîte ; à chaque effacement, supprimer
  à la main les emails de la personne dans la boîte : réception, indésirables et « Envoyés » (copies de nos réponses, P1-T9b3), puis la corbeille du fournisseur.
  La procédure ci-dessous, d'avant l'écran, ne sert plus que si l'application est arrêtée ou ne peut pas effacer.
- **Effacer les traces email d'un contact** (demande d'effacement ; procédure de l'exploitation d'avant P2-T8b1) :
  1. Annuler ou laisser partir toute réponse en file pour ce contact, laisser l'application traiter les emails reçus, puis **arrêter
     l'application** (un email reçu ou une réponse mise en file pendant l'appel lui échapperait). La procédure refuse, sans rien changer,
     s'il reste une réponse en file pour ce contact ou un email stocké pas encore traité. Une copie pas encore déposée dans « Envoyés »
     (`outbox.kind = 'sent_copy'`) la bloque aussi : laisser finir le dépôt, ou l'annuler (`cancelled_at = now()` sur cette ligne).
  2. Sous le rôle `migrator`, en une transaction : `SELECT encode(h, 'hex') FROM erase_mail_traces('<identifiant du contact>') AS h;`.
     Les bruts trouvés sont marqués purgés et les adresses de destinataire remplacées par `erased@invalid` (DATA_MODEL, liste d'effacement).
  3. Supprimer chaque fichier `<blob_dir>/sha256/<2 premiers>/<2 suivants>/<empreinte>` de la liste renvoyée, puis redémarrer l'application.
     Liste perdue : `SELECT encode(i.raw_sha256, 'hex') FROM inbound_emails i JOIN inbound_purges p ON p.inbound_id = i.id WHERE p.reason = 'erasure';`
     redonne tous les bruts purgés (supprimer un fichier déjà absent ne fait rien). Les sauvegardes s'effacent au fil de leur rotation.
  4. Dans la boîte mail, supprimer à la main les emails de la personne : boîte de réception, indésirables **et « Envoyés »** (copies de nos réponses), puis la corbeille. L'application n'y supprime rien.
  Ce que la procédure ne fait pas encore (P2-T8b) : fiche du contact, textes des messages, métadonnées, **pièces jointes et copies PNG** (fichiers
  à part, partagés par contenu entre messages). Elle ne retrouve pas un brut refusé, doublon ou en échec dont l'expéditeur était illisible ou dont
  le fichier était déjà illisible au traitement, ni ceux d'une adresse retirée de la fiche. Elle purge aussi le brut d'un tiers écrit dans une
  conversation du contact (il le cite ou s'adresse à lui). Un brut déjà purgé par la rétention n'est pas repris par elle : son empreinte ne rejoint
  la liste des effacements qu'avec l'effacement complet (`erase_contact`).
- **Reprise des emails après sinistre** : si des blobs manquent (copie restic plus ancienne que la base restaurée), remettre à zéro le curseur de la boîte
  (`last_uid`, `uid_validity` et ceux des indésirables à NULL) : tout est relu, et l'idempotence (empreinte du brut, UID) écarte ce qui est déjà inscrit.
- **Rejouer un email en échec** : la page `/admin/emails` (droit D23, administrateur et propriétaire) liste les emails rejetés, refusés ou en échec, avec les 8 derniers caractères de leur
  identifiant. Avant de rejouer : lire la cause dans le journal (`inbound = <identifiant>`) ; un brut absent du disque échouera de nouveau. La ligne
  « processus mort plusieurs fois pendant le traitement de cet email » dit que le processus est mort trois fois pendant son traitement : l'email en est
  peut-être la cause (mémoire), ou seulement le témoin d'une boucle de redémarrages due à autre chose. Après une telle boucle, chercher ces lignes au
  journal : plusieurs emails sains peuvent être en échec ainsi. Ne rejouer qu'une fois la cause corrigée. Vérifier que
  la boîte est activée et que l'application tourne (seules les boîtes activées sont traitées ; un email remis en attente bloque aussi
  `erase_mail_traces` tant qu'il n'est pas traité). Puis, sous le rôle `migrator`, en une transaction :
  `BEGIN; SELECT e.id FROM inbound_emails e JOIN inbound_outcomes o ON o.inbound_id = e.id WHERE o.outcome = 'failed' AND e.id::text LIKE '%<8 caractères>' FOR UPDATE OF e;`
  (une seule ligne attendue, sinon `ROLLBACK` ; `FOR UPDATE` attend la fin d'une purge en cours de cet email), `DELETE FROM inbound_outcomes WHERE inbound_id = '<identifiant>' AND outcome = 'failed';` (doit
  répondre `DELETE 1`), `DELETE FROM inbound_starts WHERE inbound_id = '<identifiant>';` (remet à zéro les débuts de traitement ; sans cela un email
  mis en échec après trois morts du processus le serait de nouveau aussitôt, sans être relu), `COMMIT;`. L'application retraite l'email au passage suivant. Noter le geste (date, 8 caractères) : il n'entre pas dans le
  journal d'audit. Un email refusé (limites MIME) ou rejeté (taille) serait refusé de nouveau : inutile de le rejouer.
- **File de traitement incomplète** (audit du 22 déc. 2026, B9) : l'application ne traite que ce qui est dans `inbound_queue`. Au démarrage puis une
  fois par jour, la tâche `controle_file` y remet les emails stockés depuis plus d'une heure qu'elle aurait perdus, avec une ligne `ERROR` « emails
  stockés absents de la file de traitement : remis en file » (`lost` = leur nombre) : rien n'est perdu, mais c'est un défaut à signaler. Pour
  reconstruire la file sans attendre, sous le rôle `migrator` (sans risque à répéter) :
  `INSERT INTO inbound_queue (inbound_id, mailbox_id, received_at) SELECT i.id, i.mailbox_id, i.received_at FROM inbound_emails i WHERE i.status = 'stored' AND NOT EXISTS (SELECT 1 FROM inbound_outcomes o WHERE o.inbound_id = i.id) AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id) ON CONFLICT DO NOTHING;`
- **Email déplacé des indésirables vers la réception** par un humain dans le webmail : le brut est identique, donc il n'est pas inscrit une seconde fois et
  reste classé en spam. Un agent le restaure depuis la vue spam (P1-T8).
- **Contrôle hebdomadaire automatique (staging)** : `deploy/staging/restore-check.sh`, lancé chaque dimanche à 04 h 17 UTC par
  `waqf-restore-check.timer`. Il restaure la dernière sauvegarde nocturne dans une base jetable du même serveur PostgreSQL (jamais dans la base en
  service ; refusé s'il reste moins de trois fois la taille de la base en place libre), y vérifie que le schéma est là et que la chaîne d'audit est
  intacte, vérifie la chaîne d'audit de la base en service, puis exige que la dernière ligne d'audit de la sauvegarde et celles relevées par les
  contrôles précédents (`audit-heads.log`, les 60 dernières) existent encore à l'identique en service. La base jetable est supprimée (un contrôle qui
  n'y arrive pas échoue).
  Il vérifie aussi (P2-T7a) que chaque compte et chaque clé d'accès en service, créés avant la sauvegarde, sont dans la base restaurée et lisibles par
  le rôle de l'application ; puis que chaque fichier attendu par elle (brut des emails, pièces jointes et leur copie, fichiers des réponses) est sur le
  disque. Jusqu'à 2 000 d'entre eux, tirés au hasard, sont relus en entier (15 min au plus) et comparés à leur empreinte ; un fichier trouvé abîmé
  (`files-damaged.log`) est relu en premier la fois suivante. Les fichiers sont lus en lecture seule par un conteneur
  jetable sans réseau (image de PostgreSQL déjà présente). Un fichier que la base en service ne garde plus (purge, effacement) n'est pas une perte.
  Le résultat est écrit dans `/srv/waqf/backups/restore-check.last` (`OK …` ou `ECHEC …`) et un échec se voit dans
  `systemctl --failed`. Essai à la main : `sudo -u deploy WAQF_BACKUPS=/srv/waqf/backups /srv/waqf/staging/restore-check.sh`.
  **Mise en service sur un serveur déjà installé** : recopier `deploy/staging/` puis relancer `setup-server.sh` (il installe et active la minuterie) ;
  vérifier par `systemctl list-timers 'waqf-*'`. Tant que ce n'est pas fait, le contrôle ne tourne pas.
  Ligne du résultat : `comptes`, `clés`, `fichiers` (attendus), `lus` (relus en entier), `partis` (purgés ou effacés depuis la sauvegarde).
  **« compte(s) ou clé(s) d'accès en service absent(s) »** : la sauvegarde est incomplète ; lancer `backup.sh`, puis de nouveau le contrôle. S'il échoue encore, ne pas
  se fier aux sauvegardes et chercher la cause.
  **« fichier(s) encore attendu(s) par la base »** : un fichier du serveur est perdu ou abîmé (les 12 premiers caractères de l'empreinte sont donnés). La base
  n'est pas en cause, et aucune sauvegarde ne contient ce fichier (P2-T7b) : vérifier le disque, puis retrouver l'original dans la boîte mail. Le contrôle reste
  en échec tant que le fichier manque ou reste abîmé. Très rare fausse alerte : une purge interrompue juste avant d'être validée ; relancer une heure plus tard ; le suivi de la chaîne d'audit continue.
  Ce que ce contrôle ne prouve pas : la reprise après la perte du serveur (tout est sur le même disque, et les fichiers n'ont pas de copie) ; des lignes d'audit ajoutées puis supprimées
  entre deux relevés ; une falsification par quelqu'un qui peut aussi écrire dans le dossier des sauvegardes (`deploy` ou root).
- **Rôles SQL** : l'export d'une base ne contient pas les rôles (`migrator`, `app_rw`, `app_ro`, `audit_owner`…). `backup.sh` les écrit à côté de chaque
  export, dans `<nom>.roles.sql`, sans leurs mots de passe. Sur un serveur neuf (procédure écrite, pas encore jouée) : jouer ce fichier sans
  `ON_ERROR_STOP` (les rôles déjà créés par l'initialisation, dont `postgres`, donnent des erreurs « existe déjà » attendues), créer la base comme
  `deploy/staging/initdb/10-waqf.sql` (`OWNER migrator`, collation intégrée), y compris ses deux réglages (`REVOKE TEMPORARY ON DATABASE … FROM PUBLIC` et `ALTER DATABASE … SET jit = off`, que l'export ne contient pas), restaurer l'export avec `pg_restore --exit-on-error`, puis remettre les
  mots de passe des rôles depuis les secrets.
- **Bot après une restauration** (X39) : au premier démarrage sur une base restaurée (export rejoué ou reprise à un instant passé),
  l'application voit que l'instance PostgreSQL a changé et arrête le bot s'il tournait (alerte aux administrateurs, audit
  `bot.restore.detected`). Relire la version désignée, puis un administrateur relance. Une mise à niveau majeure de PostgreSQL
  et la bascule sur un serveur secondaire (nouvelle ligne de temps, vue au plus tard au démarrage suivant) produisent le même
  arrêt. Un assouplissement des protections du bot qui attendait dans la sauvegarde est retiré : relire « Mise en ligne du bot » dans « Délais et conservation ». Non détecté : un instantané du disque ou de la machine remis en place (même instance, même ligne de temps) et une
  copie faite avant le premier démarrage avec la migration 0047 ; dans ces cas, arrêter le bot à la main avant d'ouvrir le
  service.
- **Exercice complet sur une machine jetable (cible, pas encore joué)** : à faire avant la production, puis chaque mois, avec les mêmes vérifications
  (nombre de conversations, dernier message reçu, chaîne d'audit). Le résultat est consigné.
- Objectifs : RPO 15 min, RTO 4 h.

### Déménager sur un autre serveur (P2-T13c)

Un propriétaire fait préparer la copie dans les réglages, « Copie de toutes les données » (`/admin/export`, P2-T13d), avec sa clé d'accès. Elle contient **toute** la correspondance, en clair : la transporter chiffrée, la supprimer des deux serveurs à la fin.
- **Où elle est** : `<blob_dir>/exports/<numéro>`, à l'utilisateur 65532 ; la page montre le numéro. Elle ne se télécharge pas par le navigateur : un compte volé ne peut pas l'emporter.
- **Combien de temps** : 7 jours, moins si une personne ou un texte du bot est effacé, ou si un propriétaire la supprime. Chaque minute (sauf pendant qu'une copie s'écrit), la tâche `copie_complete` supprime de `exports/` tout ce qui n'est pas la copie prête : **ne rien y ranger**, et ne pas le remplacer par un lien vers un autre disque (la tâche le refuse).
- **Place** : elle double à peu près la place des emails et des fichiers. L'export s'arrête de lui-même quand il reste 2 Gio libres, pour que la base continue d'écrire.
- **Journal d'audit** : joint si le secret `db_ro_password` est monté pour `app` (`audit_anchor_to` réglé) ; sinon la page dit qu'il manque.
- Une sauvegarde de `blob_dir` (à venir, P2-T7b) devra laisser `exports/` de côté : elle garderait en clair des personnes effacées.
1. **Nouveau serveur** : l'installer avec la **même version** que l'ancien, sans `bootstrap-admin` (une base qui a déjà une invitation est refusée), puis `./waqf-compose stop app`.
   Y recopier, sous les mêmes noms : `reply_key` (et `reply_key_previous` s'il existe), sinon les réponses aux anciens emails ouvrent de nouvelles demandes ; `ip_hash_key`, qui
   signe la liste des effacements ; les secrets des boîtes.
2. **Ancien serveur** : à une heure calme, prévenir l'équipe de ne plus rien écrire ni effacer, préparer la copie, attendre « La copie est prête », puis aussitôt `./waqf-compose stop app`. Une réponse écrite entre les deux
   n'est pas dans le nouveau serveur. Les emails reçus, si : ils sont encore dans la boîte, et le nouveau reprend la relève où l'export l'a laissée.
3. **Ne jamais sauter** : l'ancien serveur arrêté, copier `<blob_dir>/erasures.list` dans le dossier des emails du nouveau, à l'utilisateur 65532, en 0600. Une personne effacée après
   l'export y est écrite : elle est effacée de nouveau au démarrage. Sans ce fichier, elle reviendrait. S'il manque sur l'ancien serveur, personne n'y a jamais été effacé.
4. Déposer le dossier de la copie dans `/srv/waqf/imports/<nom>`, à l'utilisateur 65532, en 0700 (fichiers 0600), puis, `WAQF_SECRETS` étant le dossier des secrets de `staging.env` :
   `./waqf-compose run --rm -v /srv/waqf/imports:/imports:ro -v <WAQF_SECRETS>/migrator_password:/run/secrets/migrator_password:ro app import-all --from /imports/<nom> /etc/waqf/config.toml`.
   La réponse donne des nombres : lignes, fichiers, fichiers déjà absents, envois arrêtés. En cas de refus, rien n'est entré en base : corriger, relancer.
5. Le propriétaire retrouve son accès : `./waqf-compose run --rm app agent-reset --email <adresse> /etc/waqf/config.toml` (les clés d'accès sont liées à l'adresse du site, elles ne voyagent pas). De même pour chaque compte de l'équipe.
6. `./waqf-compose up -d app`. Les emails arrivent, **aucune réponse ni accusé de réception ne part** : les boîtes sont en marche parallèle (les annonces à l'équipe, elles, peuvent partir).
   Les réponses arrêtées sont listées sur la page des écarts, et une réponse qui partait au moment de l'export est en échec dans sa demande, « résultat inconnu » : les relire, et renvoyer à la main celles que l'ancien serveur n'a pas envoyées.
7. Tout est vérifié, l'ancien serveur reste arrêté : `./waqf-compose run --rm app mailbox-send-mode --address <boîte> live /etc/waqf/config.toml` pour chaque boîte. Le bot, arrêté par le changement
   de serveur, se relance depuis son écran. Relire les réglages qui citent l'ancien serveur (hébergeur de la page de confidentialité).

### Reprendre les articles d'un ancien outil (P4-T3a)

L'export et la conversion se font ailleurs, sur le poste qui détient le contenu ; rien n'en va dans ce dépôt. Le dossier à importer contient `articles.json` (64 Mio au plus) et `images/` (JPEG, PNG, GIF ou WebP, 10 Mio au plus chacune, des fichiers et jamais des liens). Exemple complet, inventé : `crates/kb/tests/fixtures/articles-import/`.
- **Collections** : `slug` (l'adresse), `titles` (`lang`, `title`). Celle qui existe déjà à cette adresse est gardée telle quelle.
- **Articles** : `id` (l'identifiant de l'ancien outil : lettres sans accent, chiffres, `-`, `_`, `.`), `collection` (son `slug`), `origin` (la langue d'origine), `texts` (`lang`, `slug`, `title`, `body` en Markdown).
- **Dans un texte** : `![description](images/<fichier>)` pour une image du dossier, `[texte](article:<id>)` pour un autre article du fichier. Une adresse `http://` ou une image d'un autre site ne s'affiche pas : le rapport le dit.
1. Déposer le dossier dans `/srv/waqf/imports/<nom>`, lisible par l'utilisateur 65532.
2. `./waqf-compose run --rm -v /srv/waqf/imports:/imports:ro app articles-import --email <adresse du compte> --from /imports/<nom> /etc/waqf/config.toml`. Les articles sont écrits au nom de ce compte, qui doit pouvoir modifier et publier le centre d'aide.
3. Lire le rapport : `refusé` (rien n'est gardé de cette langue de l'article ; corriger le fichier), `à revoir` (repris, mais un lien ou une image ne s'affichera pas, ou un lien vise un article refusé ou déplacé : à refaire dans l'éditeur, car ce texte ne sera plus réécrit), puis les totaux. La commande finit en échec s'il reste un refus. Relancer ne reprend que ce qui manque : un article déjà repris n'est jamais réécrit. Garder ce rapport : le suivant ne redira rien de ces articles, même si l'import s'est arrêté en route. Au-delà d'environ 250 images d'un coup, la place réservée aux copies manque : le rapport le dit, relancer quelques minutes plus tard.
4. Dans l'outil, tout est en brouillon. Relire et publier l'original d'abord ; sur chaque traduction, comparer, puis « Traduction à jour », puis publier. Les images se copient en quelques minutes. Une image que plus aucun texte ne cite s'efface après 30 jours.

## 4. Surveillance
- **Prévu** (P2-T7c) — une sonde sur une **autre machine** (Uptime Kuma, ou un service gratuit) : `/healthz` (`/readyz` n'est pas public), centre d'aide, widget ; alerte par
  email et Telegram/Signal. L'état de la base est suivi par le healthcheck de compose et par les tests de fumée de `deploy.sh`.
- **Tâches de fond** (relève, traitement, envoi, contrôle d'« Envoyés », réveil des demandes reportées) : si l'une meurt, le journal porte une ligne `ERROR` « tâche de fond … : relance » avec son nom (`task` = `releve`, `traitement`, `envoi`, `controle_envoyes`, `reveil`, `temps_reel`…, la liste complète est celle de `/tasksz` plus bas),
  et elle est relancée 30 s plus tard, sans redémarrer le service. Relancée ne veut pas dire réparée : une ligne isolée est sans gravité, mais la même ligne toutes les 30 s signale une panne qui dure (dossier illisible, secret refusé pour toutes les boîtes,
  défaut du code) et demande une intervention ; la ligne `panique` qui la précède donne le fichier et la ligne du code, jamais le contenu. Un email dont le traitement panique ne bloque pas les autres : après 3 essais il passe en échec
  (page `/admin/emails`, rejeu : §3). Pas encore vu : un email qui ferait tuer le processus par le système (P1-T18c).
- **Empreinte de l'audit** (P2-T18) : avec `audit_anchor_to` réglé, la tâche `empreinte_audit` fait un passage par heure et envoie l'empreinte une fois par jour.
  - **Vérifier le journal** (à faire de temps en temps, et après tout incident) : prendre un email d'empreinte reçu, ancien de préférence, dont l'expéditeur est bien la boîte du support (un faux email est facile à fabriquer : en cas de doute, en prendre un autre), puis lancer, depuis le dossier de déploiement, `./waqf-compose run --rm audit-check <ligne> <empreinte> /etc/waqf/config.toml` (service à part, qui ne reçoit que le secret du rôle de lecture). La commande cherche la ligne avec cette empreinte, puis fait recalculer par la base toutes les empreintes du journal (`audit.verify_chain`). Trois réponses : « conforme » (code 0) : la ligne est là et la chaîne est intacte jusqu'à elle, donc rien n'a changé avant ; « ÉCART » (code 2) : la ligne manque, porte une autre empreinte, ou un contenu a été modifié à cette ligne ou avant ; « NON VÉRIFIÉ » (code 1, sur la sortie d'erreur) : la base n'a pas répondu, rien n'est prouvé dans un sens ni dans l'autre (sur un très gros journal, le recalcul peut dépasser le délai de 30 s : P2-T14 prévoit une vérification par morceaux). La commande tourne sur le serveur même : si c'est le serveur dont on doute, refaire la vérification sur une sauvegarde restaurée ailleurs. Le traiter comme un incident de sécurité : ne rien supprimer, garder les sauvegardes et les emails d'empreinte, chercher depuis quand en vérifiant les emails plus anciens un par un.
  - `/tasksz` rend `empreinte_en_panne` : l'envoi dû n'est pas parti (ligne `WARN` « empreinte d'audit non envoyée » avec un code : `no_mailbox`, `compose_failed`, `tls`, `network`, `smtp_…`) ou la base ne répond pas (ligne `ERROR` « passage impossible » : le plus souvent le mot de passe de `app_ro` ou le secret `db_ro_password`). La tâche réessaie chaque heure, et la ligne revient chaque heure tant que la cause dure.
  - `/tasksz` rend `audit_ecart` : une ligne du relevé des envois (`audit_anchors`) ne correspond à aucune ligne du journal. Soit le journal a été retouché, soit le relevé a reçu une ligne fausse. Trancher par `audit-check` sur les emails reçus. Si le journal est conforme, la ligne fausse du relevé se retire en `migrator` (`DELETE FROM audit_anchors WHERE id = '…'`), à consigner.
  - Limites : `/tasksz` ne dit jamais que le journal est intact, seule la vérification ci-dessus le dit. Ce qui est ajouté puis retiré entre deux envois ne se voit pas. Si les emails cessent d'arriver alors que `/tasksz` est muet, traiter cela comme une alerte (le serveur ou la boîte d'envoi peuvent être aux mains d'un tiers). L'alerte automatique sur ces deux noms viendra avec P2-T7.
- **Ligne « requete »** (P2-T19) : chaque requête web écrit une ligne « requete » au journal de `app`, avec `method`, `route` (le gabarit, par exemple `/c/{number}`, jamais l'adresse réelle), `status`, `outcome` (`ok`, `redirect`, `client_error`, `server_error`, ou `abandoned` avec le statut 0 quand le client est parti avant la réponse ou que le traitement a paniqué), `duration_ms` (jusqu'aux en-têtes de la réponse), `role` (le rôle de l'agent connecté : `owner`, `admin`, `agent`, `kb_editor`, `viewer`, ou `aucun` quand aucune session complète n'a été lue : pas de cookie, session refusée, session de secours, ou route qui ne regarde pas la session comme les sondes ; jamais qui il est), `queries` (nombre de requêtes SQL faites pour cette requête, à quelques unités près) et `db_ms` (temps passé en base, sans l'attente d'une connexion libre). Le texte des requêtes SQL n'est jamais écrit au journal, même pour une requête lente : une lenteur de la base se lit dans `db_ms`. Un écran lent avec un `db_ms` proche de `duration_ms` est lent à cause de la base ; avec un `queries` élevé, il fait trop d'allers-retours. La ligne est `ERROR` pour une issue `server_error`, `INFO` sinon : avec `log_level = "warn"` ou plus strict, seules les pannes restent. Pour voir les écrans lents ou en erreur : filtrer le journal sur `"message":"requete"` puis sur `outcome` ou `duration_ms`. Les sondes de `deploy.sh` et de Caddy y figurent aussi (`/readyz`, `/healthz`). Repère : la liste et la page d'une demande ont un budget de 200 ms, tenu par un test sur une année d'activité inventée (P2-T20, `docs/TESTING.md` §2) ; un `duration_ms` au-dessus de 200 sur `/inbox` ou `/c/{number}` en service est donc une anomalie à regarder.
- **Ligne « passage »** (P2-T19b) : chaque passage d'une tâche de fond qui a traité quelque chose écrit une ligne « passage » au journal de `app`, avec `task` (le nom de la tâche, le même que dans `/tasksz`), `outcome` (`ok`), `items`, `duration_ms`, `queries` (nombre de requêtes SQL du passage) et `db_ms` (temps passé en base). `items` compte : pour `traitement`, les emails sortis de la file (demande créée, doublon, refus, échec, sonde du canari) ; pour `envoi`, les réponses prises en main (parties, reportées ou en échec) ; pour `annonces` (elles partent dans la tâche `envoi` et battent avec elle dans `/tasksz`), les annonces d'équipe prises en main ; pour `controle_envoyes`, les contrôles menés au bout ; pour `copie_envoyes` (dans la tâche `controle_envoyes`, elle bat avec elle), les copies prises en main ; `accuses` n'écrit pas cette ligne, seulement ses échecs ; pour `reveil`, les demandes réveillées ou rendues à « Non assignées » ; pour `echeances`, les demandes résolues ou fermées à leur échéance ; pour `purge_pieces_jointes`, les fichiers purgés ; pour `purge_brouillons`, les brouillons oubliés ; pour `purge_acces`, les sessions et invitations oubliées ; pour `controle_file`, les emails remis en file ; pour `copie_images`, les images traitées ; pour `canari` et `empreinte_audit`, les emails envoyés ; pour `rapprochement`, les rapports écrits ; pour `effacement`, les identifiants copiés dans la liste, les contacts effacés de nouveau et les fichiers vérifiés ; pour `copie_complete`, les dossiers supprimés (une copie faite écrit sa propre ligne « copie complète prête »). Un passage qui n'avait rien à faire n'écrit rien : c'est `/tasksz` qui dit qu'une tâche tourne encore. Un passage interrompu (base, boîtes ou stockage illisibles) écrit la ligne en `WARN` avec `outcome` à `failed` (et dans `items` ce qu'il avait déjà traité), à côté de la ligne qui en donne la cause ; il est refait tout seul. Pour voir ce que l'outil a fait dans l'heure : filtrer sur `"message":"passage"`. Beaucoup de `failed` de suite pour la même tâche : regarder la ligne de cause juste avant. La relève n'écrit pas cette ligne.
- **Lire ces lignes** (P2-T19d) : elles sont en JSON, une par ligne, sur la sortie de `app`. Avec `jq` (sa présence sur le serveur n'est pas vérifiée ; sans lui, `grep '"message":"passage"'` montre les lignes brutes). Requêtes web de plus de 200 ms dans la dernière heure : `./waqf-compose logs --no-log-prefix --since 1h app | jq -Rc 'fromjson? | .fields | select(.message == "requete" and .duration_ms > 200)'`. Passages interrompus : même commande avec `select(.message == "passage" and .outcome == "failed")`. Travail en base par tâche : `… | jq -Rr 'fromjson? | .fields | select(.message == "passage") | [.task, .items, .queries, .db_ms] | @tsv'`. Un flux `/events` (temps réel) écrit sa ligne à son ouverture seulement : ce qu'il lit en base ensuite n'est pas compté. `db_ms` additionne les requêtes ; il peut dépasser `duration_ms` si elles tournent de front. C'est la durée vue par l'application (réseau et lecture des lignes compris) ; une requête coupée en route n'est pas comptée.
- **Copie absente d'« Envoyés »** (P1-T9b3) : la réponse, elle, est partie. Ligne `ERROR` « dossier « Envoyés » introuvable » avec l'identifiant de la boîte : vérifier d'abord que le dossier existe (chez Infomaniak, les dossiers ordinaires sont créés à la première ouverture de la boîte dans la messagerie web, selon son aide en ligne lue le 27 déc. 2026), puis, si l'erreur reste, régler `mailboxes.sent_folder` au nom IMAP exact ; les copies de moins de 72 h sont déposées à l'essai suivant (une heure au plus). Les autres causes se lisent sans donnée personnelle : `SELECT send_error, count(*) FROM outbox WHERE kind = 'sent_copy' AND sent_at IS NULL GROUP BY 1;` (`network` serveur injoignable, `imap_auth` identifiants refusés, `copy_failed` dépôt refusé, boîte pleine par exemple, `compose_failed` email recomposé différent de celui qui est parti). Autres lignes `ERROR` : « copie dans « Envoyés » perdue » (avec son code), « dépôt dans « Envoyés » refusé par le serveur » (une fois par boîte, souvent une boîte pleine), « copies dans « Envoyés » abandonnées » (72 h). Doublons dans « Envoyés » : le fournisseur range lui-même les emails, passer la boîte en `sent_copy = 'server'`.
- **Images non copiées** (audit du 22 déc. 2026 ; les images du centre d'aide, P4-T1e, suivent la même tâche et ont leur propre ligne « passage », mais `images-retry` ne les reprend pas : l'auteur renvoie l'image) : `render` arrêté, dossier d'échange plein ou stockage en panne : la tâche `copie_images` écrit sa ligne « passage » en `failed` et la cause juste avant ; aucune image n'est condamnée, elles sont copiées au retour du service (`./waqf-compose ps render`, puis `logs render`). Une image dont `render` a pris la requête trois fois sans répondre, ou dont le contenu manque, finit en `error` (« Ne peut pas être affichée »). Une fois la cause réparée : `./waqf-compose run --rm migrate images-retry /etc/waqf/config.toml` remet en attente ces images-là, encore gardées, au plus 1 000 par commande, et affiche leur nombre ; pas celles que `render` a refusées comme illisibles. Deux limites : une image condamnée avant ce correctif parce que son contenu n'était pas encore rangé a 0 essai compté, rien ne la distingue d'une image illisible, elle n'est donc pas reprise ; un contenu jamais rangé (disque plein à la réception) n'est pas récupérable ainsi : l'image remise en attente refait ses trois essais et repasse en `error` (seul le brut de l'email la contient encore).
- **Arrêt de `app`** : à la demande d'arrêt, chaque lot finit l'élément en cours sans commencer le suivant ; les délais courent ensemble : 250 s pour la tâche `envoi` (la plus longue session SMTP et l'écriture de son issue), 10 s pour les autres, 30 s pour les requêtes web, puis 5 s au plus pour les travaux bloquants. Au pire 255 s, si le serveur de messagerie ne répond plus pendant un envoi ; sinon quelques secondes. Docker coupe au bout de `stop_grace_period`, qui doit dépasser 255 s pour ne jamais couper un envoi (la réponse finirait « résultat inconnu »).
- **Boucle bloquée** (P1-T18b) : chaque boucle de fond bat quand elle se met en attente. La sonde `/tasksz` répond `ok`, ou 503 avec les noms des boucles muettes depuis plus que leur attente annoncée plus 60 min (`releve`, `traitement`, `purge_pieces_jointes`, `effacement`, `controle_file`, `purge_brouillons`, `purge_acces`, `copie_images`, `envoi`, `controle_envoyes`, `accuses`, `reveil`, `echeances`, `temps_reel`, `canari`, `rapprochement`, `empreinte_audit`, `copie_complete`). `temps_reel` ne bat que si la base répond sur sa connexion d'écoute. Comme `/readyz`, elle n'est pas publique ; la lire sur le serveur : `./waqf-compose exec -T caddy wget -q -T 2 -O- http://app:8080/tasksz`, depuis le dossier de déploiement (un 503 fait échouer `wget` ; les noms sont alors dans le journal de `app`, ligne `WARN` « tâches de fond muettes »). Une boucle nommée ici est bloquée, ou meurt à chaque relance avant d'avoir fait un tour : lire le journal de cette tâche, puis redémarrer le service `app`. Limites : une boucle qui tourne mais échoue à chaque tour (mot de passe de boîte refusé), ou une tâche qui fait un tour puis meurt à chaque relance, n'est pas muette : ses échecs sont au journal ; avec plusieurs boîtes, une seule boîte bloquée ne se voit pas (un battement pour toute la relève) ; un serveur de messagerie très lent mais qui répond peut faire dépasser l'heure à un tour (alerte juste : cette lenteur est à voir) ; un saut de l'horloge du serveur de plus d'une heure donne une fausse alerte jusqu'au battement suivant. Aucune alerte automatique ne lit encore cette sonde (P2-T7).
- **Effacement** (P2-T8b1-suite) : `/tasksz` répond 503 avec `effacement_en_panne` quand le dernier passage de la tâche `effacement` a échoué : liste illisible, pleine ou sans clé, lignes ignorées, contact en échec, ou base qui refuse. Dans ce dernier cas, au démarrage, la relève et le traitement attendent aussi : jusqu'au retour de la base si elle est coupée ; sinon (ligne corrompue, requête trop longue) ils démarrent après 5 passages refusés, environ 5 minutes, et l'alarme reste. Lire la ligne `ERROR` juste avant dans le journal de `app`, puis §3 « Effacer un contact ». `efface_revenu` : un message d'un contact en service vient d'un email effacé (traité avant que son empreinte arrive ; ou contact à effacer de nouveau encore refusé ; ou traces email purgées par `erase_mail_traces` sans que la fiche soit effacée). Trouver les demandes, sous `migrator` : `SELECT DISTINCT m.conversation_id FROM messages m JOIN erased_raws r ON r.raw_sha256 = m.raw_blob_sha256 JOIN conversations v ON v.id = m.conversation_id JOIN contacts c ON c.id = v.contact_id WHERE c.erased_at IS NULL;` (si rien ne sort, l'empreinte n'est que dans la liste : comparer ses lignes `raw` à `messages.raw_blob_sha256`), puis effacer le contact. Les deux noms s'effacent au premier passage sain.
- **Email canari perdu** (P2-T17) : canari allumé, chaque boîte activée s'envoie une sonde par heure et la tâche `canari` vérifie chaque minute que la dernière sonde qui a eu 15 min pour revenir est revenue. Sinon `/tasksz` répond 503 avec `canari_perdu` (à côté des boucles muettes) et le journal de `app` porte une ligne `ERROR` « canari perdu », à la première perte, à chaque changement du nombre de boîtes touchées, puis à chaque sonde envoyée tant que la perte dure (une par heure et par boîte). Cela veut dire qu'un email envoyé au support ne devient plus une demande : envoi, boîte, relève ou traitement. Chercher dans cet ordre : ligne `WARN` « sonde du canari non envoyée » (code `tls` : secret illisible ou connexion chiffrée refusée ; `network` : serveur injoignable ; `smtp_…` : refus du serveur ; `password_refused` : sonde retenue parce que le mot de passe d'envoi est refusé, la réception n'est pas en cause) ; boîte mail (la sonde y est-elle, dans quel dossier) ; journal de la relève puis du traitement. Le canari redevient sain seul quand une sonde neuve est revenue et a eu ses 15 min : jusqu'à 1 h 15 après la réparation (ligne `INFO` « canari revenu »). `canari_en_panne` veut dire autre chose : le canari lui-même ne peut plus travailler (base qui refuse, ligne `ERROR` « canari en panne » ou « sonde du canari non inscrite ») ; il se rétablit au premier passage réussi, une minute après. Limites : la tâche `canari` elle-même bloquée se voit par son battement (`canari` muet) ; le verdict est en mémoire, donc après un redémarrage il est recalculé au premier passage ; une sonde revenue par les indésirables compte comme revenue ; seules les sondes de moins de 2 h sont jugées, donc après un arrêt de plus de 2 h le verdict repart de la sonde neuve, et après un arrêt plus court une sonde restée en vol peut donner une alerte de quelques minutes, le temps que la relève rattrape ; avec plusieurs boîtes, une perte qui passe d'une boîte à une autre sans changer le nombre n'écrit pas de ligne avant le rappel suivant ; avec `canary = false`, rien n'est vérifié.
- **Réponses bloquées par leur boîte** (audit du 22 déc. 2026, E4) : `/tasksz` répond 503 avec `envoi_bloque` quand une réponse attend après au moins deux refus de sa boîte, ou quatre essais devant un serveur en panne (code `network` ou `smtp_transient:421` : une vingtaine de minutes ; ensuite un essai par heure, comme pour les autres refus de la boîte ; voir l'état de l'hébergeur de la boîte, puis le réseau du serveur). Ligne `ERROR` « mot de passe d'envoi refusé » (code `smtp_transient:535`) : le mot de passe de la boîte a expiré ou changé ; remettre le bon dans le secret `mailbox-…`. Une seule réponse, ou une seule annonce à l'équipe, essaie pour toute la boîte, puis les autres suivent ; l'empreinte d'audit et la sonde du canari attendent aussi (code `password_refused` sur leur ligne `WARN`). `envoi_bloque` ne dit rien quand seules l'empreinte ou la sonde sont refusées : lire `empreinte_en_panne` et `canari_perdu`. Code `tls` sur la ligne « envoi d'une réponse échoué » : secret illisible ou certificat refusé. Rien à relancer : les réponses partent seules dans l'heure, une fois chacune, et l'alerte cesse. Passé 24 heures sans correction, elles passent en échec et leurs demandes reviennent « ouvertes ». Une réponse en échec définitif (cet abandon, un résultat inconnu ou une non-remise) prévient aussi son auteur par email, sinon l'agent assigné (P2-T31) ; personne n'est prévenu si ni l'un ni l'autre ne peut répondre, et `/tasksz` ne la signale pas. Savoir lesquelles attendent : `SELECT message_id, attempts, send_error, next_attempt_at FROM outbox WHERE kind = 'send_email' AND sent_at IS NULL AND dead_at IS NULL AND cancelled_at IS NULL AND next_attempt_at <= now() + interval '1 hour';` (une ligne sans `send_error` attend l'essai d'une autre réponse de sa boîte).
- **Dossier des indésirables introuvable** (audit du 22 déc. 2026, E7) : `/tasksz` répond 503 avec `indesirables_introuvables` et le journal a une ligne `ERROR` « dossier non relevé : vérifier son nom chez l'hébergeur » (identifiant de la boîte), au début puis une fois par jour. La réception marche, mais plus aucun email classé indésirable n'est lu. Lire le nom actuel du dossier dans la messagerie, corriger `mailboxes.junk_folder`, redémarrer `app`. L'alerte cesse seule quand le dossier répond (un refus passager du serveur se lève au cycle suivant).
- **Rapprochement des boîtes** (P2-T10b, EMAIL §4.7) : une fois par jour et par boîte activée, la tâche `rapprochement` liste la boîte (réception et indésirables, lecture seule) et la compare au registre des emails reçus. `/tasksz` répond 503 avec `rapprochement_ecart` quand le dernier rapport d'une boîte porte un écart, et le journal de `app` a une ligne `ERROR` « rapprochement : écart entre la boîte et le registre » (identifiant de la boîte, nombres `missing`, `unprocessed`, `refused`). La page `/admin/gaps` montre ces écarts ; le détail complet se lit en base : `SELECT r.ran_at, b.address, r.missing, r.unprocessed, r.refused FROM reconcile_reports r JOIN mailboxes b ON b.id = r.mailbox_id ORDER BY r.ran_at DESC LIMIT 10;` puis `SELECT kind, folder, uid, inbound_id FROM reconcile_gaps WHERE report_id = '…';`. Que faire : `missing` = un email est dans la boîte (dossier et UID donnés) mais n'est jamais devenu une demande : le chercher dans la boîte, le transférer au support s'il le faut, et signaler le cas (c'est un défaut de la relève, sauf si le journal a une ligne `ERROR` « email présent dans la boîte mais jamais rendu par le serveur » avec le même UID : le serveur de messagerie n'a pas su le rendre pendant 30 min, voir EMAIL §2 ; une ligne « relève bloquée » dit que plus aucun email n'est rendu ; prévenir alors l'hébergeur de la boîte) ; `unprocessed` = un email stocké attend son traitement depuis plus d'une heure : regarder la tâche `traitement` et son journal ; `refused` = rejeté (trop gros) ou refusé ou en échec au traitement : lire l'email dans la boîte et répondre à la main au besoin. `rapprochement_incomplet` : le dernier rapport n'a pas couvert toute sa période (`SELECT ran_at, covered_from, partial FROM reconcile_reports WHERE partial ORDER BY ran_at DESC LIMIT 5;`) : soit la boîte était en panne depuis plus de 72 h (les emails plus anciens ne sont pas comparés : les chercher à la main dans la boîte si la panne a duré), soit un dossier avait plus de 2 000 emails sur la période et a été sauté (souvent une inondation d'indésirables : la nettoyer) ; l'alerte s'efface au rapport complet suivant. `rapprochement_en_attente` : un email pas encore relevé au rapport précédent ne l'est toujours pas : regarder la tâche `releve` et son journal (boîte qui répond au rapprochement mais pas à la relève), ou une renumérotation récente du dossier (`SELECT r.ran_at, p.folder, p.arrived FROM reconcile_pending p JOIN reconcile_reports r ON r.id = p.report_id ORDER BY r.ran_at DESC LIMIT 5;`) ; l'alerte reste même quand l'email est sorti de la recherche du rapport, et s'efface au rapport suivant quand la relève l'a inscrit. `rapprochement_en_retard` : une boîte activée n'a aucun rapport abouti depuis 26 h : voir les rapports impossibles de la boîte (`SELECT ran_at, failure FROM reconcile_reports WHERE mailbox_id = '…' ORDER BY ran_at DESC LIMIT 5;`) ou, s'il n'y en a aucun, le journal de la tâche (passage trop long). `rapprochement_en_panne` : le rapport est impossible (ligne `ERROR` « rapprochement impossible », avec un code : `unavailable` serveur injoignable, `auth_failed` mot de passe refusé, `secret_unavailable` secret illisible, `folder_missing` dossier des indésirables introuvable, `protocol` réponse non conforme ou recherche refusée par le serveur) ou la base refuse ; il est retenté chaque heure. L'alerte s'efface d'elle-même au rapport propre suivant de la boîte (le lendemain pour un écart). Limites : un email supprimé de la boîte avant la relève n'est vu par personne ; rapports gardés 90 jours ; aucune alerte automatique ne lit encore `/tasksz` (P2-T7).
- **Prometheus + Grafana** (facultatif au début) : outbox, IMAP, latence, coût IA, disque.
- Alertes de SECURITY §11 + espace disque > 80 % + certificat qui expire dans moins de 14 jours.
- Limitation des tentatives de connexion (P0-T8b2) : compteurs en mémoire, donc **une seule instance de l'application** en P0
  (deux instances doubleraient les tentatives permises). Au-delà de 4 096 entrées suivies, la plus ancienne est évincée
  (journal `table de limitation pleine`, sans IP) : refuser toute nouvelle IP bloquait la connexion de tous. Un attaquant aux
  très nombreuses adresses peut ainsi remettre à zéro des compteurs (sans danger pour des codes de 128 bits et des passkeys).
  Si cette alerte se répète, bloquer les plages en cause chez l'hébergeur.
  Codes de récupération (P0-T8b3b2) : en plus, 5 essais par heure pour chaque couple (IP, adresse) (empreinte HMAC, table
  bornée, la plus ancienne entrée évincée quand elle est pleine). Jamais par adresse seule : quelqu'un qui connaît l'adresse
  d'un agent ne bloque pas sa récupération depuis une autre connexion (audit du 9 déc., M5). Un agent bloqué depuis sa
  propre connexion attend une heure, change de réseau, ou un admin l'aide.

## 5. Mises à jour régulières (sans souci)
- **Hebdomadaire** : Renovate ouvre une PR par dépendance à mettre à jour (après 3 jours de quarantaine ; les correctifs de sécurité arrivent tout de suite). La CI complète tourne. Fusion par un humain si tout est vert.
- **À la main** : Cargo applique le même délai de 3 jours (`.cargo/config.toml`, Cargo 1.100 ou plus). Un `cargo update` ne prend donc jamais une version publiée depuis moins de 3 jours. Dans les 3 jours qui suivent un correctif de sécurité, un `cargo update` général échoue (dépendance directe trop récente) ou redescend une dépendance indirecte : ne pas en lancer, ou vérifier ensuite que `cargo deny` reste vert. Pour un correctif de sécurité vérifié (SECURITY §9), l'exception vaut pour une seule commande : `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow cargo update -p <crate> --precise <version>`. Cette commande peut aussi faire entrer des dépendances indirectes trop récentes : relire ensuite le diff de `Cargo.lock`, qui ne doit changer que cette crate ; toute autre crate ajoutée ou montée suit SECURITY §9, sinon on annule. Ne pas compter sur ce délai pour `cargo install` : les outils de `tools.toml` restent vérifiés à la main.
- **Actions de la CI** : on change le SHA et la version en commentaire sur la même ligne. `just actions-origin` (lancé aussi par la CI) refuse un SHA qui n'est pas le commit de cette version dans le dépôt officiel de l'action. À lancer avant de pousser.
- **Chaque jour** (05 h 17 UTC, workflow `veille.yml`, lecture seule) : alertes RustSec sur `Cargo.lock` (`cargo deny check advisories`), Trivy sur l'image publiée par la dernière CI de main terminée (pas celle du commit de tête, que la veille pouvait chercher avant la fin de sa publication ; une CI de main terminée en échec rend la veille rouge), Trivy sur les images tierces de `deploy/staging/compose.yaml` et sur `e2e/package-lock.json`. Un job rouge = une faille connue et corrigeable (CRITICAL ou HIGH pour les images) : la correction passe par une PR normale. Exceptions : seulement pour les images tierces, dans `.github/veille-exceptions.yaml`, chacune justifiée et datée (14 jours au plus, accord du propriétaire) ; à l'échéance la veille redevient rouge et il faut corriger ou redemander. GitHub n'envoie le courriel d'échec qu'au dernier auteur de la ligne `cron` et suspend un workflow planifié après 60 jours sans activité du dépôt : regarder l'onglet Actions lors de la revue mensuelle. Lancement à la main : onglet Actions, « veille », « Run workflow ».
- **Mensuelle** : images de base, Postgres mineur, Caddy, ClamAV (quand il sera installé). Restauration de test. Relire l'inventaire en fin de chapitre, surtout les lignes « à la main ».

- **Annuelle** : Postgres majeur (`pg_upgrade` testé d'abord sur une copie restaurée, puis `REINDEX` des index sur `lower()`, `casefold()` ou `citext` : ADR 0013), revue des ADR, rotation DKIM.
- **« collation "und-x-icu" has version mismatch » au journal de PostgreSQL** (vu en staging le 27 déc. 2026) : l'image apporte une autre version d'ICU que
  celle qui a créé la base (Debian 12 vers 13 : 153.120 vers 153.128). La base utilise la collation intégrée (ADR 0013) et `und-x-icu` ne sert que dans des
  `ORDER BY` : rien à réindexer. Le vérifier quand même, en superutilisateur (`postgres`, pas `migrator`), sur la base `waqf` ; attendu : aucune ligne :
  `SELECT DISTINCT pg_describe_object(classid, objid, 0) FROM pg_depend WHERE refclassid = 'pg_collation'::regclass AND refobjid = 'pg_catalog."und-x-icu"'::regcollation;`
  Aucune ligne : `ALTER COLLATION pg_catalog."und-x-icu" REFRESH VERSION;` fait taire l'avertissement, sans coupure. Une ligne ou plus : ne rien rafraîchir
  et demander de l'aide (des index sont peut-être à contrôler puis à reconstruire). Le réglage ne vaut que pour cette base : l'avertissement peut revenir
  dans une base créée ensuite, comme la base jetable du contrôle hebdomadaire, sans conséquence.
- **Recherche après une montée de PostgreSQL ou de Rust** : `search_normalize` est déclarée `IMMUTABLE`, mais son `lower` suit la version
  d'Unicode de PostgreSQL, et `domain::search::normalize` celle de Rust. Après une montée de l'un ou l'autre : lancer
  `cargo test -p testkit --test search_normalize` (il dit quels caractères ont changé) ; si PostgreSQL a changé, recalculer les formes
  stockées (`ALTER TABLE messages ALTER COLUMN body_search SET EXPRESSION AS (public.search_normalize(body_text))`, de même pour
  `conversations.subject_search`, `contacts.name_search`, `contact_emails.email_search` ; chaque commande réécrit la table) puis
  réindexer les index de recherche (`REINDEX INDEX CONCURRENTLY` sur `messages_body_trgm_idx`,
  `conversations_subject_trgm_idx`, `contacts_name_trgm_idx`, `contact_emails_email_trgm_idx`, P2-T5b).
- Toujours : un changement = une PR = un déploiement réversible.

### Inventaire des actifs et moyen de savoir s'ils sont vulnérables
Tout ce qui est installé, compilé ou exécuté figure ici. Un actif ajouté sans ligne dans ce tableau est un défaut de relecture.

| Actif | Où est fixée la version | Nouvelles versions | Failles connues |
|---|---|---|---|
| Crates Rust (directes et indirectes) | `Cargo.lock` | Renovate | cargo-deny à chaque PR et poussée, veille quotidienne (job `crates`), alertes OSV de Renovate |
| Compilateur Rust | `rust-toolchain.toml`, `Dockerfile` | Renovate (image `rust` du `Dockerfile`) ; `rust-toolchain.toml` suit à la main | à la main (annonces de sécurité de Rust) |
| Image de l'application (base distroless, bibliothèques système) | `Dockerfile` (digest) | Renovate | Trivy bloquant à la publication, veille quotidienne (job `image`) |
| Caddy, PostgreSQL (images du déploiement) | `deploy/staging/compose.yaml` (digest) | Renovate | veille quotidienne (job `tiers`) |
| PostgreSQL et Dovecot de test | `deploy/dev/*.yaml` (digest) | Renovate | non scannés : jamais exposés, données de test seulement |
| Paquets npm des tests de navigateur, et le Chromium que Playwright télécharge | `e2e/package-lock.json` | Renovate | veille quotidienne (job `tiers`), alertes OSV de Renovate |
| htmx (fichier embarqué) | `crates/web/static/htmx-*.min.js` (empreinte SRI) | à la main | à la main (avis de sécurité du dépôt htmx) |
| Actions GitHub | `.github/workflows/*.yml` (SHA) | Renovate | `just actions-origin` ; avis de sécurité : à la main |
| Fuzzing : `libfuzzer-sys`, `cargo-fuzz`, Rust nightly | `fuzz/Cargo.toml`, `fuzz/Cargo.lock`, `tools.toml`, `fuzz/rust-toolchain.toml` | Renovate, sauf le nightly (à la main) | alertes OSV de Renovate ; jamais dans l'image |
| Outils de la CI (just, nextest, cargo-deny, Kani, gitleaks, cosign, BuildKit, Trivy, Node) | `tools.toml`, `ci.yml` | à la main, sauf ce que le tableau de bord de Renovate propose | à la main ; ils ne tournent qu'en CI, sans secret de production |
| Serveur (Debian, noyau, Docker Engine et plugin Compose, SSH, cosign) | sur le serveur | mises à jour de sécurité automatiques de Debian, à contrôler chaque mois | à la main : `apt list --upgradable`, version de Docker |
| Comptes et services (GitHub, hébergeur, DNS, boîtes mail) | hors dépôt | sans objet | aucun scanner : double authentification, à la main |

Limites connues : la veille scanne l'image du dernier commit de main, pas celle qui tourne sur le serveur (garder le serveur à jour de main, ou relire le `Cargo.lock` et relancer Trivy sur son digest). Les crates Rust ne figurent pas dans le SBOM de l'image (Trivy n'y voit que les paquets système). L'inventaire des crates d'une version publiée est le `Cargo.lock` de son commit, dont le SHA est l'étiquette de l'image.

## 6. Runbooks (procédures d'urgence)

**R1 — Compte agent compromis** : fermer le compte (ci-dessous, selon son état), lire l'audit des 30 derniers jours (envois, exports, changements de rôle, articles publiés), annuler les modifications, annuler dans « Délais et conservation » un assouplissement des protections du bot qui attendrait, prévenir les contacts touchés si des réponses frauduleuses sont parties. Post-mortem.

L'agent qui garde l'accès retire lui-même une passkey perdue ou volée depuis « Mon compte et sécurité » (`/passkeys`, après confirmation par une autre passkey), ou les retire toutes sauf la nouvelle après un code de récupération. Aucun écran ne retire les passkeys ni les codes d'une autre personne.

**Compte volé encore actif, quel que soit son rôle : `agent-reset` seul** (« Accès perdu », plus bas). La commande ferme tout d'un coup, avec trace au journal et annonce par email. Ne transmettre le lien à personne tant que l'identité n'est pas vérifiée : il meurt au bout d'une heure, et personne n'entre plus. Une fois l'identité vérifiée, relancer la commande pour un lien neuf. Un écran déjà ouvert garde au plus 300 secondes son flux d'annonces en direct, qui ne porte que des identifiants de demandes ; toute autre requête est refusée aussitôt.

**Compte volé désactivé, ou à désactiver.** Depuis l'écran Équipe, un administrateur désactive un agent ou un observateur, un propriétaire désactive aussi un administrateur, et aucun écran ne touche un propriétaire. L'écran ferme les sessions, mais laisse les passkeys, les codes et les invitations envoyées, qui revaudraient à la réactivation. Les effacer avant, en base, en superutilisateur (`<adresse>` est celle du compte ; le même bloc désactive le compte s'il ne l'est pas encore) :

```sql
BEGIN;
SELECT id, role, disabled_at FROM agents WHERE email = '<adresse>'; -- une ligne, sinon l'adresse est fausse : ROLLBACK
WITH ferme AS (
  UPDATE agents SET disabled_at = now() WHERE email = '<adresse>' AND disabled_at IS NULL RETURNING id)
SELECT audit.audit_append('system', NULL, 'team.account.disabled', 'agent:' || id, NULL, '{}') FROM ferme;
SELECT encode(credential_id, 'base64'), label, created_at, last_used_at FROM agent_passkeys
  WHERE agent_id = (SELECT id FROM agents WHERE email = '<adresse>');
DELETE FROM agent_passkeys WHERE agent_id = (SELECT id FROM agents WHERE email = '<adresse>');
DELETE FROM agent_recovery_codes WHERE agent_id = (SELECT id FROM agents WHERE email = '<adresse>');
DELETE FROM agent_invitations WHERE used_at IS NULL AND created_by = (SELECT id FROM agents WHERE email = '<adresse>');
DELETE FROM agent_grants WHERE agent_id = (SELECT id FROM agents WHERE email = '<adresse>');
COMMIT;
```

Le journal garde la désactivation, au nom du système ; l'effacement des accès est à consigner dans le post-mortem. Ne réactiver le compte qu'après avoir vérifié l'identité de la personne par un autre canal : depuis l'écran Équipe, sauf pour un propriétaire, qu'aucun écran ne réactive. Pour lui, en base, en superutilisateur (la ligne `team.account.enabled` est écrite au journal, au nom du système ; aucun email ne part, prévenir les autres propriétaires) :

```sql
WITH reactive AS (
  UPDATE agents SET disabled_at = NULL
  WHERE email = '<adresse>' AND role = 'owner' AND disabled_at IS NOT NULL RETURNING id)
SELECT audit.audit_append('system', NULL, 'team.account.enabled', 'agent:' || id, NULL, '{}') FROM reactive;
```

Réactivé, le compte n'a plus aucun moyen d'entrer : lui en rendre un avec `agent-reset`. Ses droits en plus sont à redonner depuis l'écran Équipe.

**Accès perdu (passkeys et codes), ou à fermer et à rendre après un vol** : sur le serveur, `./waqf-compose run --rm app agent-reset --email <adresse> /etc/waqf/config.toml`. Vaut pour tout rôle, propriétaire compris s'il est resté actif : la commande refuse un compte désactivé et ne réactive rien (voir plus haut).
1. Dans une seule transaction, elle ferme tout ce qui ouvrait le compte (passkeys, codes de récupération, sessions) et retire les invitations qu'il a envoyées et que personne n'a acceptées, puis écrit `agent.access.reset` au journal d'audit (sans l'adresse) et prévient par email la personne, chaque administrateur et chaque propriétaire actifs. Les droits en plus restent.
2. Elle affiche un lien, une seule fois. Il vaut 1 heure et ne sert qu'une fois ; désactiver le compte l'efface. Vérifier l'identité de la personne par un autre canal, puis le lui donner par un canal sûr, jamais dans un chat d'équipe ni un fichier. Lien perdu ou expiré : relancer la commande, le précédent ne vaut plus.
3. `--rm` est obligatoire : sans lui, le conteneur arrêté garde le lien dans ses journaux Docker. Vider ensuite le terminal et son défilement (`clear && printf '\033[3J'`).
4. La personne ouvre le lien sur son appareil, saisit l'adresse de son compte, puis crée sa passkey dans les 15 minutes. Elle crée ensuite de nouveaux codes (« Nouveaux codes de récupération ») et une 2ᵉ passkey : il ne lui reste aucun ancien code. Le lien reste dans l'historique de son navigateur ; utilisé ou expiré, il n'ouvre plus rien.

**R2 — Le domaine sert à envoyer du spam** : couper l'envoi (à l'écran « Envoi des emails » ; si un compte peut être volé, `send_replies = false` dans `config.toml` puis livraison, que l'écran ne peut pas lever, ou tout de suite `./waqf-compose run --rm app mailbox-send-mode --address <boîte> parallel --force /etc/waqf/config.toml`, qui retient aussi les réponses en attente), révoquer les identifiants SMTP, analyser l'origine, remettre en service progressivement.

**R3 — Article ou bulletin falsifié** : dépublier l'article dans `/kb` (ses versions restent dans l'historique) ou clore le bulletin dans `/kb/bulletins`, identifier l'auteur dans l'audit, appliquer R1 si besoin.

**R4 — L'IA dérape** (éteinte au départ ; elle propose un brouillon, une personne l'envoie) : un propriétaire l'éteint à `/admin/ai`, avec sa clé ; sans clé, la commande d'urgence de la §2. L'appel en cours est abandonné en quelques secondes. Chaque passage laisse une trace sans texte 12 mois (`ai_runs`) et son texte 30 jours (`ai_drafts`). Le jeu doré est prévu (P6-T6).

**R5 — Perte du serveur** : **aujourd'hui, aucune copie n'existe hors du serveur** (sauvegardes et brut des emails sont sur son disque, §3) : la base est perdue. Ce qui se refait : nouveau VPS, `setup-server.sh`, `first-deploy.sh`, mise à jour du DNS (TTL de 300 s) ; les comptes et les réglages sont à recréer. Prévu (pgBackRest et copie chiffrée hors serveur, §3, décision du propriétaire) : restauration au dernier point et des blobs. La boîte mail conserve les emails non lus : l'IMAP rattrape automatiquement (idempotence).

**R6 — Clé DKIM ou HMAC compromise** : générer une nouvelle clé, publier le DNS (DKIM : nouveau sélecteur), **révoquer immédiatement** l'ancienne clé HMAC (pas de période de vérification seule : les réponses signées avec elle tombent en `sender_mismatch` ou en nouvelle conversation). La rotation normale, elle, garde l'ancienne clé en vérification seule pendant 6 mois (SECURITY §8).

**R7 — Fuite de données personnelles** : contenir (couper l'accès), évaluer l'ampleur sous 24 h, décider de la notification à la CNIL sous 72 h, informer les personnes si le risque est élevé, post-mortem.

## 7. Mode dégradé
- LLM indisponible ⇒ l'IA se masque, tout le reste fonctionne.
- clamd indisponible ⇒ pièces jointes en `pending`, non téléchargeables ; la réception continue.
- Purge des pièces jointes (P1-T7a) : tâche de fond de `app`, un passage par heure. Chaque contenu est purgé sous un verrou PostgreSQL par empreinte, le même que celui de l'insertion des lignes : une réception du même fichier ne peut pas se faire supprimer son contenu. Le contenu est rangé après le COMMIT du message ; s'il échoue, une erreur est journalisée et la pièce reste sans contenu : le brut de l'email est gardé, mais rien ne la refait encore à partir de lui. Une pièce en erreur n'arrête pas la purge des autres. Limite connue : un fichier dont le contenu serait identique à celui d'une copie brute d'email (impossible à fabriquer en pratique) est protégé par la garde de la purge, pas par le verrou de la relève.
- IMAP indisponible ⇒ alerte ; reprise automatique à `last_uid` ; aucune perte, les emails restent sur le serveur mail.
- Base indisponible ⇒ l'application refuse les écritures proprement (`/readyz` rouge) ; les emails restent sur le serveur mail.
- Copie reconstruite des images (P1-T7b) : la mémoire réelle d'un décodage dépasse les limites logicielles (les décodeurs ne les appliquent pas tous à leur sortie ; mesuré 770 Mo pour un PNG 16 bits de 49 Mpx). Le service `render` (T7b2a) a donc un plafond mémoire de 1,5 Gio, et toute mort du processus compte comme « image illisible », jamais comme une panne de l'application. Il tourne avec la même image signée que `app` (autre programme, lancé par `entrypoint` dans `deploy/staging/compose.yaml`) : aucun réseau (`network_mode: none`), aucun secret, aucune variable, système de fichiers en lecture seule, aucune capacité. Son seul volume est le dossier d'échange `render_exchange` (en mémoire, 96 Mio, droits 0700 à l'utilisateur 65532, `noexec,nosuid,nodev`), partagé avec `app`. Protocole : `app` écrit `<id>.req` (les octets de la pièce jointe, 25 Mio au plus), le service répond `<id>.thumb` (la vignette de l'aperçu, JPEG) puis `<id>.png` (la copie), ou `<id>.err` (`unsupported`, `too_large`, `corrupt`) ; `app` lit puis supprime la réponse (T7b2b). Un traitement de plus de 30 s arrête le processus ; au redémarrage (`restart: unless-stopped`), toute requête restée `<id>.processing` reçoit `corrupt` et n'est jamais rejouée. Un identifiant déjà utilisé (réponse ou traitement en cours) voit sa nouvelle demande jetée : `app` (`jobs::render`, T7b2b, réglage `render_dir` de `config.toml` ; sans lui aucune copie n'est demandée) donne un identifiant unique par tentative, supprime chaque réponse après lecture, traite 20 images par passage, une à la fois, avec 45 s d'attente au plus, marque `error` toute image dont la réponse est invalide, et retente trois fois une image dont la requête a été prise sans réponse avant `error` ; une requête jamais prise (service arrêté, déploiement) ne compte pas et arrête le passage. Il lit les réponses sans suivre les liens (fichier ordinaire, taille bornée, signature PNG, ou JPEG pour la vignette, ignorée si elle est suspecte) : le service `render` compromis est l'attaquant à prévoir. Limite connue : un `render` compromis peut répondre à une image à la place d'une autre jusqu'à son redémarrage (un processus par image la fermerait ; à décider). Les réponses arrivées après l'attente sont balayées au passage suivant. Seul un délai dépassé arrête le processus ; toute autre erreur d'une requête (dossier plein, fichier retiré) la supprime sans rejeu. `deploy.sh` démarre `render` avec `app` et `caddy`, et le rétablit avec eux au retour arrière : il suit toujours le digest en service. Après une livraison, le service `render` apparaît dans `docker compose ps` ; la première livraison qui le contient crée le volume.
