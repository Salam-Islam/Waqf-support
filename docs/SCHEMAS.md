# SCHÉMAS — l'application telle qu'elle est construite

Ces schémas décrivent **ce qui existe dans le code de `main`**, pas la cible. La cible reste dans `ARCHITECTURE.md` §1 et `PLAN.md` ;
la section 10 liste l'écart. Chaque schéma cite ses **sources de vérité** : en cas de divergence, le code a raison et le schéma se corrige.

Trois schémas sont **contrôlés par un test** (`crates/testkit/tests/schemas.rs`, lancé par `just check`) : les crates (§3), les services
de staging (§2) et les tables (§8). Un changement de `Cargo.toml`, de `compose.yaml` ou d'une migration qui n'est pas reporté ici fait
échouer le test. Les autres schémas se relisent à la main, avec la liste de la section 11.

Légende commune : trait plein = en service ; trait pointillé = prévu, pas encore construit.

## 1. Contexte : qui parle à quoi

Sources : `deploy/staging/compose.yaml`, `crates/web/src/lib.rs` (routes), `crates/mail/src/imap/mod.rs`, `crates/mail/src/smtp.rs`.

```mermaid
flowchart LR
  contact["Fidèle ou mosquée<br/>(écrit un email)"]
  agent["Agent bénévole ou admin<br/>(navigateur, passkey)"]
  owner["Propriétaire du serveur<br/>(SSH, livraison)"]
  mailbox[("Boîte mail du support<br/>chez un fournisseur IMAP + SMTP")]
  ws["Waqf Support<br/>(un serveur, un binaire, une base)"]
  ghcr[("Registre d'images<br/>GHCR + journal Sigstore")]
  widget["Widget et centre d'aide"]
  llm["Modèle de langue (API)"]

  contact -->|email| mailbox
  mailbox -->|réponse par email| contact
  ws -->|"relève : IMAP sur TLS, port 993"| mailbox
  ws -->|"envoi : SMTP chiffré, port 465 ou 587"| mailbox
  agent -->|"HTTPS, TLS 1.3"| ws
  owner -->|"deploy.sh : image signée, par digest"| ws
  ghcr -->|"image vérifiée par cosign"| ws
  widget -.->|prévu| ws
  ws -.->|"prévu : contenu masqué"| llm
```

Le serveur n'accepte aucune connexion entrante autre que HTTPS (et SSH pour le propriétaire). Il ne sort vers Internet que pour le
courrier et le DNS (§2).

## 2. Déploiement : la pile de staging

Sources : `deploy/staging/compose.yaml`, `Caddyfile`, `waqf-egress.sh`, `backup.sh`, `Dockerfile`.

<!-- schema: services -->
```mermaid
flowchart TB
  browser["Navigateur de l'agent"]
  provider[("Fournisseur de la boîte mail")]

  subgraph host["Serveur (Debian, Docker Compose)"]
    egress["waqf-egress : filtre de l'hôte<br/>TCP 465, 587, 993 et DNS ; le reste est jeté"]
    secrets[/"Dossier des secrets<br/>root:waqf-secrets, 0440"/]
    blobs[/"Dossier blobs<br/>brut des emails et pièces jointes, 0700"/]
    backups[/"Sauvegardes : pg_dump chaque nuit,<br/>contrôle d'ancienneté (36 h)"/]

    subgraph stack["Pile waqf-staging : conteneurs en lecture seule, sans capacité"]
      caddy["caddy<br/>ports 80 et 443, TLS 1.3, en-têtes de sécurité"]
      app["app<br/>web + tâches de fond, utilisateur 65532"]
      render["render<br/>copie des images, aucun réseau, aucun secret"]
      postgres[("postgres 18<br/>aucun réseau, aucun port TCP")]
      migrate["migrate<br/>ponctuel, rôle migrator"]
      bootstrap["bootstrap<br/>ponctuel, premier déploiement"]
      pgsocket[/"pgsocket : socket Unix en mémoire, 0770"/]
      exchange[/"render_exchange : dossier en mémoire, 0700"/]
    end
  end

  browser -->|"HTTPS (réseau edge)"| caddy
  caddy -->|"HTTP app:8080 (réseau internal, sans sortie)<br/>/readyz refusé, X-Waqf-Client-Ip écrasé"| app
  app --- pgsocket
  migrate --- pgsocket
  bootstrap --- pgsocket
  pgsocket -->|"scram-sha-256"| postgres
  app ---|"dépose .req, lit .png ou .err"| exchange
  render --- exchange
  app -->|"réseau mail"| egress
  egress -->|"IMAP 993, SMTP 465 ou 587"| provider
  secrets -.->|"montés fichier par fichier"| app
  secrets -.-> postgres
  app --- blobs
  postgres -.->|"docker exec pg_dump"| backups
```

Points à retenir :

- **Un seul point d'entrée** : `caddy`. `app` n'a pas de port publié, `postgres` et `render` n'ont aucun réseau.
- **Même image** pour `app`, `render`, `migrate` et `bootstrap` (distroless, utilisateur 65532), désignée par son digest, jamais par une étiquette.
- **Un secret par service** : `app` lit `csrf_key`, `db_password`, `ip_hash_key`, `reply_key`, `mailbox-support` ; `migrate` lit
  `migrator_password` ; `bootstrap` lit `superuser_password` ; `render` n'en lit aucun.

## 3. Crates et sens des dépendances

Source : section `[dependencies]` de chaque `crates/*/Cargo.toml` (contrôlé par le test).

<!-- schema: crates -->
```mermaid
flowchart TD
  app --> web
  app --> jobs
  app --> mail
  app --> store
  app --> domain
  web --> authn
  web --> mail
  web --> store
  web --> domain
  authn --> store
  authn --> domain
  jobs --> mail
  jobs --> store
  jobs --> domain
  mail --> domain
  store --> domain
  render --> domain
  testkit --> domain
  ai
  kb
  sim
```

| Crate | Rôle | Effets externes |
|---|---|---|
| `domain` | Règles pures : `decide`, machine à états, capacités, limites, classement, rattachement | aucun |
| `store` | PostgreSQL (`PgRepo`, sessions, registre des emails, outbox, audit) et blobs sur disque | base, disque |
| `mail` | IMAP, SMTP, analyse MIME, nettoyage HTML, composition, lecture des secrets des boîtes | réseau |
| `authn` | Seule à créer un `Principal`, depuis une session utilisable | via `store` |
| `web` | Pages htmx, formulaires, CSRF, sessions, passkeys | HTTP |
| `jobs` | Relève, traitement, envoi, copie des images, purge | via `mail` et `store` |
| `render` | Décoder puis réencoder une image en PNG ; second binaire de l'image | fichiers du dossier d'échange |
| `app` | Binaire : configuration, démarrage, tâches, arrêt propre | tout |
| `testkit` | Horloge et aléa de test, règles du dépôt vérifiées par des tests | aucun |
| `ai`, `kb`, `sim` | Réservées (vides aujourd'hui) | aucun |

`domain` ne dépend d'aucune crate du dépôt : c'est le cœur fonctionnel, tout le reste est l'enveloppe.

## 4. Réception d'un email

Sources : `crates/jobs/src/reception.rs`, `crates/jobs/src/processing.rs`, `crates/store/src/ingest.rs`, `docs/EMAIL.md` §2.

La relève et le traitement sont **deux tâches séparées** : le registre `inbound_emails` sert de file durable entre les deux.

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

  T->>P: lire les emails du registre sans issue
  T->>F: relire le brut (empreinte revérifiée)
  T->>T: analyse MIME, authentification lue, HTML nettoyé
  T->>D: classer, rattacher, décider (capacité CanIngest)
  D-->>T: événements à écrire
  T->>F: ranger les pièces jointes admises
  T->>P: une transaction : contact, conversation, message, email_meta,<br/>attachments, événement, issue (inbound_outcomes), NOTIFY
  P-->>T: COMMIT
```

Une panne entre deux étapes fait relire le lot : l'empreinte du brut et l'UID écartent les doublons. Un email rejeté reste non lu sur
le serveur, sans réponse automatique.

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
  S->>S: décoder, réencoder en PNG, sans métadonnées
  S->>X: écrire id.png, ou id.err (un code, jamais du contenu)
  J->>X: lire la réponse : fichier ordinaire, taille bornée, signature PNG
  J->>P: copie rangée dans les blobs, scan = clean (sinon error, sans relance)
```

L'écran ne montre jamais l'image d'origine. Le service `render` est tenu pour hostile : sa réponse est revérifiée par `app`.

## 5. Réponse d'un agent

Sources : `crates/web/src/reply.rs`, `crates/store/src/reply.rs`, `crates/store/src/send.rs`, `crates/jobs/src/outbox.rs`,
`crates/domain/src/limits.rs`, `docs/EMAIL.md` §4.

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
  D-->>W: PublicReplyQueued
  W->>P: une transaction : verrou, version, événement, message en file,<br/>outbox send_email (pas avant 10 s)
  W-->>A: page mise à jour, annulation possible
  opt dans les 10 secondes, par son auteur
    A->>W: POST …/cancel
    W->>P: outbox annulée, message cancelled
  end
  loop toutes les 5 secondes
    O->>P: réserver une ligne (FOR UPDATE SKIP LOCKED, bail de 5 min)
    O->>P: relire le destinataire : un email du contact, jamais le From reçu
    O->>M: SMTP chiffré, Message-ID fixé avant l'envoi, adresse de réponse signée
    alt accepté par le serveur
      O->>P: une transaction : message sent + PublicReplySent (CanRecordSend)
    else échec temporaire
      O->>P: nouvelle tentative après 1, 5, 15 puis 60 min (5 essais au plus)
    else résultat inconnu
      O->>M: chercher le Message-ID dans « Envoyés » (IMAP)
      O->>P: sent si trouvé, sinon échec visible de l'agent
    end
  end
```

L'outbox ne porte que des identifiants : ni adresse, ni corps. La conversation ne passe « en attente » qu'à l'envoi effectif.

## 6. Machine à états d'une conversation

Source : `domain::conversation::transition` (`crates/domain/src/conversation.rs`), seule définition des transitions. Prouvée par Kani.

```mermaid
stateDiagram-v2
  direction LR
  [*] --> Open: email reçu
  Open --> Pending: PublicReplySent
  Pending --> Open: MessageReceived
  Open --> Snoozed: Snooze
  Pending --> Snoozed: Snooze
  Snoozed --> Open: Timer, Unsnooze, MessageReceived
  Snoozed --> Pending: PublicReplySent
  Open --> Resolved: Resolve
  Pending --> Resolved: Resolve, AutoResolve (168 h)
  Snoozed --> Resolved: Resolve
  Resolved --> Open: Reopen, MessageReceived
  Resolved --> Pending: PublicReplySent
  Resolved --> Closed: AutoClose (720 h)
  Open --> Spam: MarkSpam
  Spam --> Open: NotSpam
  Closed --> [*]
```

Précisions que le dessin ne porte pas, pour rester lisible :

- `MarkSpam` vaut aussi depuis `Pending`, `Snoozed` et `Resolved` ; `Snooze` depuis `Snoozed` change seulement l'échéance ; `PublicReplySent` depuis `Pending` y reste.
- Conversation **sensible** : `Resolve` est refusé tant que la double validation n'existe pas, et `AutoResolve` l'est toujours.
- `Closed` est définitif : un nouveau message ouvre une conversation liée. Dans `Spam`, un message reçu ne change rien.

Toute autre transition est refusée (`InvalidTransition`). État réel : `Timer`, `AutoResolve` et `AutoClose` sont codés et prouvés dans
`domain`, mais aucune tâche de fond ne les déclenche encore.

## 7. Écriture d'une décision

Source : `crates/store/src/conversation.rs` (`PgRepo::commit`), `crates/store/migrations/0003_audit_log.sql`.

```mermaid
flowchart LR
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

La décision se prend **avant** la transaction, sur l'état lu (`crates/web/src/triage.rs`). La transaction ne refait pas le calcul : elle
verrouille la ligne, vérifie que la version est toujours celle sur laquelle la décision a été prise, puis écrit. Le store n'accepte
qu'un `Decided`, que seul `decide` fabrique. État, événement, outbox et, quand l'action est auditée, audit sont dans **la même
transaction** : tout est écrit, ou rien.

## 8. Modèle de données

Source : `crates/store/migrations/` (contrôlé par le test : toute table doit figurer ici, et réciproquement). Seules les clés et les
colonnes utiles à la lecture sont montrées ; le détail est dans `DATA_MODEL.md`.

<!-- schema: tables -->
```mermaid
erDiagram
  contacts ||--o{ contact_emails : "a pour adresses"
  contacts ||--o{ conversations : "ouvre"
  mailboxes ||--o{ conversations : "reçoit"
  mailboxes ||--o{ inbound_emails : "relève"
  conversations ||--o{ messages : "contient"
  conversations ||--o{ conversation_events : "journal"
  conversations ||--o{ conversation_tags : "porte"
  tags ||--o{ conversation_tags : "étiquette"
  messages ||--o| email_meta : "en-têtes"
  messages ||--o{ attachments : "pièces jointes"
  inbound_emails ||--o| inbound_outcomes : "issue"
  messages ||--o{ inbound_outcomes : "devient"
  agents ||--o{ conversations : "assigné"
  agents ||--o{ messages : "auteur"

  conversations {
    uuid id PK
    bigint number UK
    uuid contact_id FK
    uuid mailbox_id FK
    conv_status status
    boolean sensitive
    uuid assignee_id FK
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
  contacts {
    uuid id PK
    timestamptz erased_at
  }
  contact_emails {
    citext email PK
    uuid contact_id FK
    email_status status
  }
  mailboxes {
    uuid id PK
    citext address UK
    boolean enabled
    bigint last_uid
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
  tags {
    uuid id PK
    jsonb label
    timestamptz archived_at
  }
  conversation_tags {
    uuid conversation_id PK
    uuid tag_id PK
  }
  agents {
    uuid id PK
    citext email UK
    agent_role role
  }
```

Comptes, sessions et tables sans lien de clé étrangère :

```mermaid
erDiagram
  agents ||--o{ agent_passkeys : "possède"
  agents ||--o{ agent_recovery_codes : "possède"
  agents ||--o{ sessions : "ouvre"
  agents ||--o{ agent_invitations : "invite"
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
  agent_invitations {
    bytea token_hash PK
    citext email
    uuid created_by FK
    timestamptz expires_at
    timestamptz used_at
  }
  teams {
    uuid id PK
    text name UK
  }
  team_members {
    uuid team_id PK
    uuid agent_id PK
  }
  settings {
    text key PK
    jsonb value
  }
  outbox {
    uuid id PK
    outbox_kind kind
    text idempotency_key UK
    timestamptz not_before
  }
  audit_log {
    bigint seq PK
    text action
    bytea prev_hash UK
    bytea hash
  }
  chain_lock {
    boolean id PK
  }
```

`audit_log` et `chain_lock` vivent dans le schéma `audit`. `outbox` ne référence rien par clé étrangère : sa charge ne contient que
des identifiants.

## 9. Rôles SQL : qui peut écrire quoi

Sources : `deploy/staging/initdb/`, `crates/store/src/setup.rs`, droits `GRANT` des migrations, `0003_audit_log.sql`.

```mermaid
flowchart LR
  bootstrap["bootstrap<br/>(superutilisateur, premier déploiement)"] -->|"crée les rôles"| roles(("rôles"))
  migrate["migrate<br/>(rôle migrator)"] -->|"possède et modifie le schéma"| tables[("tables public")]
  app["app<br/>(rôle app_rw)"] -->|"droits par colonne,<br/>jamais le schéma"| tables
  app -->|"EXECUTE seulement"| append["audit.audit_append()<br/>SECURITY DEFINER, à audit_writer"]
  append -->|"INSERT"| auditlog[("audit.audit_log<br/>à audit_owner<br/>ni UPDATE, ni DELETE, ni TRUNCATE")]
  ro["lecture seule<br/>(rôle app_ro)"] -->|"SELECT restreint"| tables
  ro -->|"verify_chain()"| auditlog
```

L'application ne peut ni modifier le schéma, ni écrire directement dans le journal d'audit, ni le réécrire.

## 10. De la PR au serveur

Sources : `.github/workflows/ci.yml`, `deploy/staging/deploy.sh`.

```mermaid
flowchart LR
  pr["Pull request"] --> ci["CI : check, gitleaks, kani, image"]
  ci -->|"fusion dans main"| publish["publish : image construite,<br/>Trivy bloquant sur une archive"]
  publish --> push["GHCR, par digest"]
  push --> sign["cosign sans clé<br/>SBOM CycloneDX et provenance attestés"]
  sign --> deploy["deploy.sh sha256:…"]
  deploy --> verify["signature et SBOM vérifiés<br/>filtre de sortie actif"]
  verify --> mig["migrate"]
  mig --> up["app, caddy, render"]
  up --> smoke{"/readyz et /healthz"}
  smoke -->|ok| done["digest en service enregistré"]
  smoke -->|échec| rollback["retour au digest précédent"]
```

## 11. Écart avec la cible, et tenue à jour

Prévu par `ARCHITECTURE.md` et `PLAN.md`, **pas encore dans le code** : widget et centre d'aide, base de connaissances (`kb`), IA (`ai`),
simulation (`sim`), antivirus (`clamd`), stockage objet, flux SSE vers le navigateur (le `NOTIFY` est émis, rien ne l'écoute encore),
tâches `Timer`, `AutoResolve` et `AutoClose`.

Présent en partie seulement :

- **Notes internes** : `domain` sait décider `AddNote` (événement `InternalNoteAdded`) et la base a le type `internal_note`, mais aucune route ni aucun écran n'en écrit.
- **Double validation des demandes sensibles** : la capacité `CanResolveSensitive` existe dans `domain::authz`, mais rien ne la demande ; `Resolve` est refusé pour une conversation sensible.
- **Recherche** : aucune colonne ni requête de recherche plein texte ; la liste se filtre par vue et par étiquette.
- **Effacement d'un contact (RGPD)** : la colonne `contacts.erased_at` existe, aucun code ne la renseigne.

Quand mettre ce fichier à jour, dans la même PR que le changement :

| Le changement touche | Schéma à revoir | Contrôle |
|---|---|---|
| un `Cargo.toml` de crate (dépendance interne, nouvelle crate) | §3 | test |
| `deploy/staging/compose.yaml` (service, réseau, volume, secret), `Caddyfile`, `waqf-egress.sh` | §1, §2 | test (services), relecture |
| une migration (table, clé étrangère, rôle, droit) | §8, §9 | test (tables), relecture |
| `jobs::reception`, `jobs::processing`, `store::ingest`, `jobs::render`, crate `render` | §4 | relecture |
| `web::reply`, `store::reply`, `store::send`, `jobs::outbox`, limites d'envoi | §5 | relecture |
| `domain::conversation::transition` | §6 et la table d'`ARCHITECTURE.md` §5 | relecture |
| `PgRepo::commit` | §7 | relecture |
| `.github/workflows/ci.yml`, `deploy.sh` | §10 | relecture |
| une brique de la liste « pas encore dans le code » est livrée | §1, §11 | relecture |

Règles de dessin : Mermaid seulement (rendu par GitHub, relu comme du texte dans une PR) ; un schéma par question ; les noms sont ceux
du code ; aucune couleur imposée (lisible en clair et en sombre) ; aucun nom de serveur, d'adresse ni de secret réel.
