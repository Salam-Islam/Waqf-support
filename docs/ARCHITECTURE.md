# ARCHITECTURE

## 1. Vue d'ensemble

Ce schéma montre la **cible**. Ce qui est construit aujourd'hui, brique par brique, est dessiné dans `SCHEMAS.md` (tenu à jour avec le code).

```mermaid
flowchart LR
  subgraph Utilisateurs
    U1[Email du fidèle / de la mosquée]
    U2[Widget sur les sites de l'association]
    U3[Centre d'aide public]
  end
  subgraph VPS[VPS Linux — Docker Compose]
    CADDY[Caddy : TLS, en-têtes, limites]
    subgraph APP[Binaire unique waqf-support]
      WEB[web : inbox htmx, API widget, centre d'aide]
      DOM[domain : décisions pures]
      MAIL[mail : IMAP/SMTP, MIME, threading, nettoyage HTML]
      KB[kb : articles, bulletins, arbre du bot, recherche]
      AI[ai : contexte, LLM, vérifications, évaluation]
      JOBS[jobs : outbox, SLA, rétention, sauvegarde d'audit]
    end
    PG[(PostgreSQL 18)]
    CLAM[clamd]
  end
  OBJ[(Stockage objet S3 UE)]
  MBOX[(Boîte mail IMAP/SMTP)]
  LLM[API LLM : Bedrock EU / Anthropic / Mistral]
  U1 --> MBOX
  MBOX <-->|IMAP IDLE / SMTP| MAIL
  U2 --> CADDY
  U3 --> CADDY
  AG[Agents bénévoles - passkeys] --> CADDY
  CADDY --> WEB
  WEB --> DOM
  MAIL --> DOM
  KB --> DOM
  APP --> PG
  APP --> OBJ
  MAIL --> CLAM
  AI -->|HTTPS, contenu masqué| LLM
```

**Un seul binaire, une seule base.** Il n'y a ni microservice, ni Redis, ni file externe : la file est une table (`outbox`),
le temps réel passe par `LISTEN/NOTIFY` de PostgreSQL relayé en SSE.

## 2. Principes appliqués (et où)

| Principe | Source | Application concrète |
|---|---|---|
| Masquage d'information, modules profonds | Parnas (1972), Ousterhout, *A Philosophy of Software Design* | `mail::ingest(raw) -> IngestOutcome` cache MIME, encodages, threading et filtres derrière une seule fonction |
| Functional core / imperative shell | Gary Bernhardt, *Boundaries* | `domain` est pur ; `app` orchestre I/O → `decide` → persistance |
| États illégaux non représentables | Yaron Minsky ; Scott Wlaschin, *Domain Modeling Made Functional* | `enum ConversationStatus` avec données ; `PublicReply` et `InternalNote` sont des types distincts |
| Parse, don't validate | Alexis King | `EmailAddress::parse`, `ConversationNumber::parse`, `LlmAnswer::parse` |
| Autorisation par capacités | Modèle objet-capacité (Mark Miller) | `CanReply` n'est constructible que par `authz` (§4) |
| Outbox transactionnelle, idempotence | Kleppmann, *Designing Data-Intensive Applications* | §7 |
| Limites partout, assertions | TigerStyle (TigerBeetle) | `domain::limits`, `debug_assert!` d'invariants en debug ; en production, une violation renvoie une erreur et journalise une alerte, sans jamais paniquer |
| Simulation déterministe | FoundationDB, TigerBeetle | Crate `sim` (VERIFICATION.md §4) |
| Ports et adaptateurs | Alistair Cockburn | §3 |

## 3. Crates et sens des dépendances

Les dépendances en service sont aussi dessinées dans `SCHEMAS.md` §3, où un test les compare aux `Cargo.toml`.

```
En service (Cargo.toml) :
app ──► (web, jobs, mail, store, domain)
          web ──► (authn, mail, store, domain)
          authn ──► (domain, store)   seule à créer un `Principal`, depuis une session utilisable (P0-T8b)
          jobs ──► (domain, store, mail)
          mail ──► domain          store ──► domain          render ──► domain          testkit ──► domain
Cible, pas encore dans le code (crates `kb`, `ai` et `sim` vides) :
          web ──► (kb, ai)         jobs ──► ai
          kb ──► domain            ai ──► (domain, kb)
          sim ──► (domain, mail, kb, ai, testkit)   [dev uniquement]
domain ──► (rien d'externe sauf std, thiserror, serde, uuid, time)
```

- `domain` ne dépend **d'aucune** crate d'I/O (pas de tokio, sqlx, reqwest). Une règle `cargo-deny`/`xtask` le vérifie en CI.
- Ports (traits) définis dans `domain::ports` et implémentés ailleurs :

| Port | Rôle | Adaptateurs prod | Adaptateurs test |
|---|---|---|---|
| `Clock` | Heure courante | `SystemClock` | `FakeClock` (contrôlable) |
| `Rng` | Aléa **non secret** (simulation, jitter) | `OsRng` | `SeededRng` |
| `SecretRng` | Octets secrets (jetons, sessions, codes de récupération) ; jamais déterministe | adossé à `getrandom` (P0-T8a) | aucun : pas de version à graine, par construction |
| `InboundMailSource` | Lire les emails entrants (lots bornés, `\Seen` après COMMIT seulement) | `ImapIdleSource` | `MemorySource` (crate `mail`, pour les tests et `sim`, jamais construite par `app`), Dovecot (intégration, `just mail-test`) |
| `MailSender` | Envoyer | `SmtpSender` | `MemorySender` (avec pannes injectables), Mailpit |
| `BlobStore` | Brut des emails, rangé par son SHA-256 (`put` calcule la clé, `get` la revérifie, 25 Mio au plus) ; bloquant | `FsBlobStore` (`store::blobs`, disque local) ; S3 en P2, même port | `FsBlobStore` sur un dossier jetable |
| `VirusScanner` | Analyse | `ClamdScanner` | `FakeScanner` |
| `LlmClient` | Appels LLM | `AnthropicClient`, `BedrockClient`, `MistralClient` | `ScriptedLlm` (réponses enregistrées) |
| `Retriever` | Sélection des sources | `ScopedFtsRetriever` (v1), `HybridRetriever` (v2) | idem sur données de test |
| `Repo` | Persistance | `PgRepo` | `PgRepo` sur base de test (on teste le vrai SQL) ; **exception** : `MemoryRepo` pour la seule simulation (voir ci-dessous) |

**Exception pour la simulation** : la crate `sim` PEUT utiliser un `MemoryRepo`, à condition qu'il passe **exactement la même batterie de tests de contrat**
que `PgRepo` (un seul jeu de tests, exécuté sur les deux implémentations). Chaque nuit, un sous-ensemble de graines tourne aussi sur un vrai PostgreSQL.
Partout ailleurs (tests d'intégration, `app`), seul `PgRepo` est utilisé.

## 4. Autorisation par capacités typées

```rust
// domain::authz — les constructeurs sont privés au module.
pub struct CanReply { agent: AgentId, _p: Private }
pub struct CanResolveSensitive { agent: AgentId, second: AgentId, _p: Private }

pub fn can_reply(actor: &Actor, conv: &ConversationView) -> Result<CanReply, Denied> { /* rôle + statut + flags */ }

// La commande exige la capacité : impossible d'appeler sans vérification préalable.
pub enum Command {
    SendPublicReply { cap: CanReply, draft: ReplyDraft, expected_version: Version },
    AddInternalNote { cap: CanNote, body: NoteBody },
    // ...
}
```

Ce que cela garantit : **le compilateur refuse** tout chemin de code qui enverrait une réponse sans être passé par `authz`.
Un test exhaustif « rôle × commande » vérifie la table de permissions de SPEC §0.

Capacité **système** `CanIngest` (P1-T1a) : le job de réception ouvre une conversation (`Command::Open`) et classe en spam un email des
indésirables (`Command::MarkSpamBySystem`, jamais sur une demande sensible). Elle n'a pas d'agent (auteur `System`) ; son seul constructeur,
`CanIngest::for_reception_job`, est interdit hors de `domain` par `disallowed-methods` (`clippy.toml`), comme `Principal::new`.
Même principe pour `CanRecordSend::for_send_worker` (P1-T9c, travailleur d'envoi : seul `crates/jobs/src/outbox.rs`, exception de `crates/jobs/clippy.toml`).

Secrets des boîtes mail (`mail::SecretRef`) : lus dans `$CREDENTIALS_DIRECTORY` par leur nom seul (`SecretName`, toujours `mailbox-…`, jamais un secret du serveur), sans repli sur une variable
d'environnement ; fichier ordinaire revérifié sur le fichier ouvert (même `dev`/`ino`), droits « autres » nuls. Le `Secret` lu n'a ni `Clone`,
ni `Display`, ni `Serialize`. Limite connue : il n'est pas effacé de la mémoire après usage (`zeroize`, à décider avec l'ADR 0015).

## 5. Machine à états d'une conversation

```rust
pub enum ConversationStatus {
    Open,
    Pending { since: Timestamp },        // en attente du client
    Snoozed { until: Timestamp },
    Resolved { at: Timestamp, by: Actor },
    Closed { at: Timestamp },
    Spam { at: Timestamp, by: Actor },   // Actor : un agent, ou le système (classification à la réception)
}
```

| Depuis \ Événement | MessageReceived (client) | PublicReplySent | Snooze(t) | Timer(t) | Unsnooze | Resolve | AutoResolve (168 h) | AutoClose (720 h) | Reopen | MarkSpam | NotSpam |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Open | Open | Pending | Snoozed | — | — | Resolved* | — | — | — | Spam | — |
| Pending | Open | Pending | Snoozed | — | — | Resolved* | Resolved** | — | — | Spam | — |
| Snoozed | Open | Pending | Snoozed | Open si t ≥ until | Open | Resolved* | — | — | — | Spam | — |
| Resolved | Open | Pending | — | — | — | — | — | Closed | Open | Spam | — |
| Closed | **nouvelle conversation liée** | — | — | — | — | — | — | — | — | — | — |
| Spam | Spam (silencieux) | — | — | — | — | — | — | — | — | — | Open |

- `*` : si la conversation est `sensible`, il faut `CanResolveSensitive` (checklist complète + 2ᵉ agent distinct).
- `**` : **jamais pour une conversation `sensible`** : la transition est refusée, la conversation reste `Pending` et apparaît dans la vue « En retard (SLA) ». Une demande sensible ne se résout qu'à la main (INV-5, K5).
- « — » : transition refusée (`DomainError::InvalidTransition`).
- `PublicReplySent` est émis à l'**envoi effectif** (fin du délai d'annulation de 10 s et acceptation par le serveur SMTP), pas à la mise en file.
  Il naît de la seule commande `RecordPublicReplySent`, qui exige la capacité système `CanRecordSend` (P1-T9c) : seul le travailleur d'envoi
  (`jobs::outbox`) la crée (`for_send_worker`, `disallowed-methods` + garde textuelle, comme `CanIngest`). Elle s'applique dans la même transaction que
  `delivery = 'sent'` (envoi réussi, ou copie trouvée dans « Envoyés » après un résultat inconnu) et ne rejoue rien si le message est déjà `sent`.
  Conversation devenue spam ou fermée entre-temps : le fait `PublicReplySent` s'écrit (le message est parti) et le statut ne change pas.
  `PublicReplyQueued` et `PublicReplyCancelled` ne changent pas le statut.
- `Reopen` (agent) ne vaut que depuis `Resolved`. `Closed` est définitif : un nouveau message crée une conversation liée (F-MAIL-IN-9).
- `Unsnooze` (agent) réveille une conversation avant son échéance.
- `MarkSpam` et `Assign` d'un agent sont refusés sur une demande sensible (`SensitiveRequiresAdmin`). L'admin passe par `MarkSpamByAdmin`, `NotSpam` (Spam vers Ouverte, seule porte de sortie du spam) et `AssignByAdmin`, tous portant `CanAdmin` ; la couche web audite ces actions sur une demande sensible.
- Les délais sont des **durées écoulées en UTC** (168 h = « J+7 », 720 h = « J+30 »), sans calendrier ni fuseau horaire.

La table est codée **une seule fois** dans `domain::conversation::transition()`. Elle est prouvée par Kani et testée par propriétés (VERIFICATION.md).

## 6. Événements de domaine

Tous les événements sont écrits dans `conversation_events` (en ajout seulement) dans la même transaction que l'état.

`ConversationOpened`, `MessageReceived`, `PublicReplyQueued`, `PublicReplySent`, `PublicReplyFailed`,
`PublicReplyCancelled`, `InternalNoteAdded`, `Assigned`, `Unassigned`, `Tagged`, `Untagged`, `StatusChanged`,
`PriorityChanged`, `Merged`, `SensitiveChecklistUpdated`, `SensitiveSecondApproval`, `SlaBreached`, `BotPathRecorded`,
`AiDraftGenerated`, `AiDraftUsed`, `AiAnswerShown`, `AiAbstained`, `HandedOffToHuman`, `LinkedToBulletin`, `ContactErased`.

Un email rejeté avant d'être lu (trop gros, en-têtes trop gros) n'appartient à aucune conversation : il devient une ligne `rejected` du registre
`inbound_emails` (P1-T2), pas un événement.

Chaque événement porte `id (uuidv7)`, `conversation_id`, `actor` (`Agent{id}` | `Contact{id}` | `System{job}` | `Bot`), `at`, `payload` (JSON typé, version de schéma).

**Règle : aucune donnée personnelle dans un événement.** Un `payload` ne contient que des identifiants internes, des énumérations et des nombres :
jamais un email, un nom, un sujet, un extrait de message, une IP ou un `Message-ID`. Le contenu vit dans `messages`, `email_meta` et les blobs, qui sont
effaçables (SPEC F-CONTACT-4). C'est ce qui rend l'effacement RGPD compatible avec le journal en ajout seul. Vérifié par un test
(`ac_p0_t5_events_have_no_personal_data`) qui sérialise chaque type d'événement et refuse tout champ textuel libre. La même règle s'applique à `audit_log.details`.

## 7. Transactions, outbox, idempotence, concurrence

**Écriture standard (dans `app`) :**
```
BEGIN
  SELECT … FROM conversations WHERE id=$1 FOR UPDATE        -- verrou de ligne
  vérifier version == expected_version   sinon → Conflict(StaleVersion)
  events = domain::decide(state, command, clock.now())?     -- pur
  appliquer events → UPDATE conversations SET …, version = version + 1
  INSERT conversation_events …
  INSERT outbox (idempotency_key UNIQUE, …) si effet externe
  NOTIFY conv_changed, '<id>'
COMMIT
```

**Worker outbox (dans `jobs`) :** `SELECT … FOR UPDATE SKIP LOCKED LIMIT 10 WHERE next_attempt_at <= now()`, exécution,
puis `sent_at` ou `attempts+1` avec backoff exponentiel plafonné (1 min, 5 min, 15 min, 1 h : `limits::OUTBOX_BACKOFF_SECS`), puis `dead` et alerte au bout de
`limits::OUTBOX_MAX_ATTEMPTS = 5` essais (1 essai initial + 4 relances). Cette constante est la seule source : SPEC, contrainte SQL et tests s'y réfèrent.
Pour SMTP, la sémantique « au plus une fois » est approchée en générant le `Message-ID` **avant** l'envoi et en ne relançant pas
une tentative dont le résultat est inconnu sans vérifier d'abord le dossier « Envoyés » via IMAP (EMAIL.md §4.4).

**Ingestion :** `INSERT … ON CONFLICT (message_id_hash) DO NOTHING` ; le SHA-256 du brut sert de clé secondaire.

**Audit dans la même transaction :** `app_rw` n'a aucun droit sur `audit_log`. Il appelle la fonction `audit_append(...)`, déclarée
`SECURITY DEFINER` et possédée par `audit_writer`. Elle prend un verrou consultatif transactionnel (`pg_advisory_xact_lock`) pour sérialiser la chaîne de
hachage, lit le dernier `hash`, calcule le suivant et insère la ligne. L'audit est ainsi écrit dans la même transaction que l'état, sans donner à l'application
le droit d'écrire directement dans la table.

**Soft-locks :** table `presence` (TTL de 30 s), mise à jour par battement htmx, purgée par un job. Purement informative ;
la sécurité contre les doubles réponses vient du **verrou optimiste** (`version`).

## 8. Recherche multilingue

- Colonnes `tsvector` générées par langue : `french`, `english`, `simple` pour l'arabe, après **normalisation arabe dans le code** :
  suppression des diacritiques (tashkeel) et du tatweel ; `أ إ آ ٱ → ا` ; `ى → ي` ; `ة → ه` ; `ؤ → و` ; `ئ → ي` ;
  chiffres arabes-indiens `٠-٩` → `0-9`. Même normalisation à l'indexation et à la requête (une fonction, testée par propriétés : idempotente).
- `unaccent` pour le français, `pg_trgm` pour les fautes de frappe et les noms.
- Classement : `ts_rank_cd` + bonus titre + bonus produit courant.
- **Plus tard** (si besoin, ADR) : `pgvector` pour une recherche sémantique.

## 9. Interface web

- Rendu serveur avec **askama** (templates vérifiés à la compilation, échappement automatique) + **htmx 4** (`hx-*`, héritage explicite) + extension SSE.
- Un seul fichier CSS écrit à la main (propriétés logiques `margin-inline-start`… pour le RTL), pas de framework CSS.
- Petits scripts maison seulement si indispensable (raccourcis clavier), servis en `'self'`, compatibles avec la CSP stricte (SECURITY.md §5).
- i18n : **Fluent** (`.ftl`) pour FR, AR, EN ; la langue de l'agent est choisie dans son profil.
  En attendant le profil (P0-T8), la langue vient d'`Accept-Language` (première langue livrée citée, sinon le français) ; `dir="rtl"` suit `Locale::is_rtl`.
- La feuille de style `waqf.css` est servie de la même façon (`/static/waqf.css`, empreinte SRI figée dans `web::assets`, aucun style en ligne).
- htmx 4.0.2 est servi par l'application (`/static/`, jamais un CDN) avec une empreinte SRI figée dans `web::assets`. L'extension maison `waqf-htmx.js`
  l'adapte à la CSP stricte : politique Trusted Types `htmx`, aucune évaluation de code (htmx 4 n'a plus `allowEval`), scripts des réponses jamais exécutés,
  en-tête `HX-CSRF` ajouté à chaque requête (P0-T7c). Les styles d'indicateur de htmx sont désactivés (`includeIndicatorCSS: false`).

### Routes principales
| Méthode | Route | Rôle min | Effet |
|---|---|---|---|
| GET | `/login?next=` | public | Page de connexion (`next` : chemin relatif seulement, sinon `/`) |
| POST | `/login/options` · `/login/finish` | public (limité par IP) | Connexion par passkey (P0-T8b2b) : défi factice pour une adresse inconnue, nouvelle session et ancienne révoquée |
| POST | `/logout` | public | Déconnexion |
| GET | `/inbox?view=&filters` | viewer | Liste |
| GET | `/c/{number}` | viewer | Conversation (une demande sensible : admin et personne assignée seulement, sinon 404 ; `domain::authz::ReadScope`) |
| POST | `/c/{number}/reply` | agent | Réponse publique (version attendue obligatoire) |
| POST | `/c/{number}/reply/{id}/cancel` | agent | Annuler dans les 10 s |
| POST | `/c/{number}/note` | agent | Note interne |
| POST | `/c/{number}/assign` · `/tags` · `/status` · `/priority` | agent | |
| POST | `/c/{number}/presence` | viewer | Battement (viewing/composing) |
| GET | `/events` | viewer | SSE filtré selon les droits |
| GET/POST | `/kb/…` | kb_editor | Articles, bulletins, arbre |
| GET/POST | `/admin/…` | admin | Administration |
| GET | `/{lang}/…` | public | Centre d'aide |
| GET | `/w/v1/bulletins?lang&product` | public | Widget |
| GET | `/w/v1/search?q&lang` | public | Widget |
| POST | `/w/v1/bot/step` | public | Widget (arbre et IA) |
| POST | `/w/v1/conversations` | public | Création (preuve de travail + limites) |
| GET/POST | `/w/v1/track/{token}` | public (jeton) | Suivi |

## 10. Configuration

- Fichier `config.toml` (non secret) + variables d'environnement ou fichiers systemd `LoadCredential` pour les secrets.
  Clés de `config.toml` : `listen` (adresse et port), `public_origin` (origine seule, comparée à l'en-tête `Origin` ; `https`, sauf `localhost`, `127.0.0.1` et `[::1]`), `client_ip` (sans valeur par défaut : `proxy`, l'en-tête `X-Waqf-Client-Ip` que Caddy écrase toujours, aucun autre en-tête n'étant lu ; ou `peer`, l'adresse de la socket, admis seulement pour une origine locale), `log_level` (`error`, `warn`, `info`, `debug`), `database_url` (sans mot de passe ; secret facultatif `db_password`, lu comme `csrf_key` ; socket Unix `postgres:///base?host=/chemin&user=app_rw` ou boucle locale seulement, jamais en clair sur un réseau ; `app migrate` y prend l'hôte et la base, se connecte en `migrator` avec le secret facultatif `migrator_password`, et `app migrate --bootstrap <rôle>` avec `superuser_password`),
  `conversation_prefix` (préfixe des numéros de conversation, 1 à 5 lettres majuscules ASCII, `WS` pour Waqf Support, ADR 0014 ; à fixer avant la mise en service et à ne plus changer ensuite, sinon les numéros déjà
  communiqués aux contacts et les réponses par email qui les citent ne seraient plus reconnus), `blob_dir` (seule clé facultative : dossier du brut des
  emails, exigé dès qu'une boîte est activée ; au démarrage, chaque boîte activée doit avoir un secret `mailbox-…` valide dans `$CREDENTIALS_DIRECTORY`
  et `blob_dir` ne rien ouvrir aux « autres », sinon le démarrage est refusé, P1-T2) et `send_replies` (facultative, `false` par défaut : envoi des réponses des agents ; à `true`, le démarrage exige `$CREDENTIALS_DIRECTORY` et le secret `reply_key`, P1-T9b3) ; toute autre clé absente, inconnue ou invalide est une erreur. Exemple : `deploy/dev/config.toml`. Secret `csrf_key` (au moins 32 octets en hexadécimal) : fichier
  `$CREDENTIALS_DIRECTORY/csrf_key` (exigé dès que `$CREDENTIALS_DIRECTORY` est défini, 4 Kio au plus), sinon, en développement, variable `WAQF_CSRF_KEY`. Secret `ip_hash_key`, lu de la même façon : clé de l'empreinte HMAC-SHA-256 des IP (IPv6 comptée par /64), seule forme sous laquelle une IP est gardée (limitation des tentatives, audit).
- Paramètres métier modifiables à chaud **en base** (`settings`) : modèles IA par tâche, budgets, SLA, rétention, listes de domaines jetables.
- Drapeaux de fonctionnalité : `ai.assist.enabled`, `ai.answer.enabled`, `ai.answer.shadow_only`, `widget.enabled`, `imap.<boîte>.enabled` (réception), `imap.<boîte>.send_enabled` (envoi ; `false` pendant la marche parallèle).

## 11. Observabilité

- `tracing` en JSON (stdout), avec identifiants de corrélation (`request_id`, `conversation_id`), **sans contenu de message**.
- `/metrics` (réseau interne) : messages reçus et envoyés, outbox (en attente, morts), latence, erreurs IMAP, coût LLM du jour, taux d'abstention.
- Contrôle de santé `/healthz` (processus) et `/readyz` (base et rôle connecté depuis P0-T9b ; IMAP et espace disque à venir).
