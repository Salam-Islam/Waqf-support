# ARCHITECTURE

> **Comment lire ce document.** Il décrit la cible (le plan) et l'état réel du code, avec deux marques.
> - **Existe** : présent dans le code (vérifié dans `crates/` ; dernière relecture des constats de l'audit : 23 déc. 2026).
> - **Prévu** : pas encore dans le code. Quand elle existe, la tâche de `docs/PLAN.md` est indiquée, par ex. « Prévu (P2-T5) ».
>
> Dans les tableaux, la colonne « État » porte la marque ; dans les listes, elle ouvre la ligne. Un titre ou un paragraphe sans marque décrit une règle
> ou une méthode, pas un élément à construire. En cas de doute, le code et `crates/store/migrations/` font foi.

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
      KB[kb : articles, bulletins, fichier du bot, recherche]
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

**État du schéma ci-dessus (29 déc. 2026).**
- **Existe** — Caddy (déploiement), `web` (inbox, conversation, connexion, tags, réponses ; voir §9), `domain`, `mail` (IMAP, SMTP, MIME, threading, nettoyage HTML),
  `jobs` (envoi par l'outbox, réception, traitement, purge des pièces jointes), PostgreSQL, la boîte mail IMAP/SMTP, les agents par passkey.
  Existe aussi, absent du schéma : la crate `render` (processus isolé qui reconstruit une image reçue, P1-T7b).
- **Existe** — `pg_notify('conv_changed', …)` est émis au COMMIT (`store/src/conversation.rs`, `store/src/ingest.rs`, `store/src/send.rs` pour un envoi en échec ou au résultat inconnu ; `store/src/bulletins.rs` pour un bulletin, sans identifiant : tout est relu) ; la tâche `temps_reel` l'écoute (`store::realtime::relay`) et le diffuse aux flux SSE `GET /events` (P1-T8c, identifiant seul) ; la file (volet) se relit à chaque changement, et la demande ouverte quand le flux la nomme (`data-conversation` de la page, P1-T8c2) ; la pastille d'une réponse en file se relit seule, 2 minutes au plus (P1-T20h).
- **Existe** — fichier d'échange du bot (`kb::bot_format`, P5-T2 ; lecteur du graphe, formats 1 à 3, `read_graph` ; écrit le format 3). **Existe** aussi : les règles d'un article (`domain::article`, P4-T1a) et leur stockage (`store::articles`, P4-T1b ; métadonnées et rangement, `store::article_shelf`, P4-T1c), leur rendu en HTML sûr (`kb::article_html`, P4-T1d), leurs images (`domain::article_image`, `store::article_images`, copie par `jobs::article_images`, P4-T1e), leur éditeur (`web::help_center`, `web::help_article`, `web::help_preview`, `web::help_steps`, `web::help_info`, `web::help_collections`, `web::help_translate`, `web::help_images`, P4-T1f1 à P4-T1f3b : liste, écriture, aperçu, relecture et publication, métadonnées et adresse, collections, traductions, images), et leur page publique, éteinte par défaut (`store::help_public`, `web::help_public`, `web::help_media`, `web::help_shelf`, P4-T2a ; recherche, plan du site et `robots.txt`, `web::help_search`, `web::help_sitemap`, P4-T2b). L'historique existe avec son écran (`web::help_history`, P4-T1g2) : `domain::text_diff` (différences par lignes) et `store::articles::versions` (P4-T1g1). Les bulletins (`store::bulletins`, `/kb/bulletins`, P4-T4) et l'avis des visiteurs (`web::help_feedback`, P4-T2c) existent aussi. **Prévu** — la reprise du contenu d'un ancien outil (P4-T3).
- **Existe, éteint au départ** — la crate `ai` (P6-T1, P6-T2a) : port `ai::llm::LlmClient`, adaptateur compatible OpenAI (`ai::openai`), budget journalier (`ai::budget`), masquage (`ai::redact`), assemblage du contexte (`ai::context`, sources lues par `store::sources`), vérifications de la réponse (`ai::verify`, `ai::guard`), chemin complet d'un brouillon (`ai::draft`) et modèle à réponses enregistrées (`ai::scripted`). Seule la tâche `brouillons_ia` (`jobs::ai_drafts`, P6-T5b2b) appelle un modèle, local, si `[ai]` est configurée et l'IA allumée. L'agent le demande dans la page d'une demande (`web::ai_draft`, P6-T5b2c). Un propriétaire l'allume à `/admin/ai` (`web::admin_ai`, P6-T5b2d). **Prévu** — évaluation (P6-T6).
- **Existe, éteint par défaut** — l'API publique du formulaire (`web::contact_form`, P3-T1d1) : un défi, puis la demande, envoyée par notre page seulement. Page du formulaire (`web::contact_page`, P3-T2a, ADR 0024) : rendue par Rust, montrée dans un cadre par les sites de `widget_origins`, avec un seul script (`waqf-formulaire.js` : preuve de travail et envoi) ; gardée 10 s, avec les produits du catalogue (P3-T3c2). Page de suivi (`web::tracking_page`, P3-T3b) : HTML sans script ni cookie, ouverte par le lien reçu par email. Bouton à poser sur un site (`/w/v1/button.js`, `waqf-bouton.js`, P3-T2b) : ouvre l'accueil (`/w/v1/home`, P3-T5 : bulletins, recherche, lien vers le formulaire) dans un cadre, créé au premier clic ; la page ne lui dit que quatre mots sans donnée (accueil, prête, envoyée, Échap). Page de démonstration : `docs/demo/formulaire.html` (P3-T4). L'API s'appuie sur (P3-T1a et b) : l'admission d'une demande (`domain::contact_form::Submission::admit`), la preuve de travail (`domain::proof_of_work`), l'usage unique d'un défi (`store::contact_form::spend`) et la création de la demande (`store::contact_form::create`).
- **Existe, éteint par défaut** — `clamd` (ClamAV, P1-T7c2) : conteneur à part, sans réseau, option de la pile ; `jobs::antivirus` lui envoie chaque pièce jointe reçue par un socket Unix (clé `clamd_socket`), l'original ne se télécharge que s'il est dit sain. Sans la clé, il reste fermé.
- **Prévu** — le stockage objet S3 (les bruts sont sur disque local, `FsBlobStore` ; S3 en P2) et l'export d'audit en Object Lock (P2-T14).
- **Prévu** — `/metrics` et `/readyz` complet (IMAP, espace disque) : seuls `/healthz` et `/readyz` (base) existent.
- Les tâches de fond ne forment pas un module `jobs` autonome : `crates/app/src/main.rs` les lance (réception, traitement, envoi, vérification des envois inconnus, réveil des demandes reportées, email canari, rapprochement des boîtes, archivage de leurs vieux emails, empreinte d'audit), chacune sous la surveillance de `jobs::supervise` :
  morte (panique ou erreur), elle est journalisée en erreur puis relancée après 30 s (P1-T18a). Chaque boucle bat quand elle se met en attente (`jobs::heartbeat`) ; la sonde interne `/tasksz` nomme celles qui se taisent depuis plus d'une heure de trop, bloquées ou mortes à chaque relance avant d'avoir fait un tour (P1-T18b ; limites dans OPERATIONS §4). La même sonde nomme `canari_perdu` quand l'email canari d'une boîte n'est pas revenu et `canari_en_panne` quand le canari ne peut plus travailler (P2-T17 : `jobs::canary`), `rapprochement_ecart` et `rapprochement_incomplet`, `rapprochement_en_attente`, `rapprochement_en_retard`, `rapprochement_en_panne` pour le rapprochement quotidien de chaque boîte avec le registre des emails reçus (P2-T10b : `jobs::reconcile`, EMAIL §4.7), puis `audit_ecart` et `empreinte_en_panne` pour l'empreinte quotidienne de l'audit (P2-T18 : `jobs::audit_anchor`), enfin `effacement_en_panne` et `efface_revenu` pour les suites des effacements (P2-T8b1-suite : `jobs::erasure`). Ces verdicts sont en mémoire (`jobs::health`) : la sonde ne touche pas la base. **Prévu** (P2-T7) — l'alerte externe qui lit cette sonde.
  Autres tâches lancées là : `temps_reel`, purge des pièces jointes, des brouillons et des traces d'accès, effacements à rejouer (`jobs::erasure`, P2-T8b1). Les échéances SLA (P2-T4c1) n'ont pas de tâche : elles se calculent à la lecture (fonction SQL `conversation_sla`).
  **Existe** — rétention du brut et des fichiers envoyés (tâche `retention`, P2-T8b4), et anonymisation des vieilles demandes, si le propriétaire la coche (tâche `anonymisation`, P2-T8b5) ; la liste complète des tâches est dans `SCHEMAS.md` §4. **Prévu** — export de l'audit en Object Lock (P2-T14).

## 2. Principes appliqués (et où)

| Principe | Source | Application concrète |
|---|---|---|
| Masquage d'information, modules profonds | Parnas (1972), Ousterhout, *A Philosophy of Software Design* | `mail::parse::parse(raw, …) -> ParseOutcome` cache MIME, encodages et authentification derrière une seule fonction ; le rattachement (`domain::threading`) et le classement (`domain::classify`) sont des décisions pures à part |
| Functional core / imperative shell | Gary Bernhardt, *Boundaries* | `domain` est pur ; `app` orchestre I/O → `decide` → persistance |
| États illégaux non représentables | Yaron Minsky ; Scott Wlaschin, *Domain Modeling Made Functional* | `enum ConversationStatus` avec données ; `PublicReply` et `InternalNote` sont des types distincts |
| Parse, don't validate | Alexis King | `EmailAddress::parse`, `ConversationNumber::parse`, `LlmAnswer::parse` |
| Autorisation par capacités | Modèle objet-capacité (Mark Miller) | `CanReply` n'est constructible que par `authz` (§4) |
| Outbox transactionnelle, idempotence | Kleppmann, *Designing Data-Intensive Applications* | §7 |
| Limites partout, assertions | TigerStyle (TigerBeetle) | `domain::limits`, `debug_assert!` d'invariants en debug ; en production, une violation renvoie une erreur et journalise une alerte, sans jamais paniquer |
| Simulation déterministe | FoundationDB, TigerBeetle | Crate `sim` (VERIFICATION.md §4). **Existe** (P2-T1a, P2-T1b) : `sim::world` et `sim::memory` |
| Ports et adaptateurs | Alistair Cockburn | §3 (appliqué en partie seulement : voir le tableau des ports) |

## 3. Crates et sens des dépendances

Les dépendances en service sont aussi dessinées dans `SCHEMAS.md` §3, où un test les compare aux `Cargo.toml`.

```
En service (Cargo.toml) :
app ──► (web, jobs, ai, mail, store, domain)
          web ──► (authn, kb, mail, store, domain)
          authn ──► (domain, store)   seule à créer un `Principal`, depuis une session utilisable (P0-T8b)
          jobs ──► (ai, authn, domain, store, mail)
          mail ──► domain          store ──► (domain, kb)    render ──► domain          testkit ──► domain
          kb ──► domain            ai ──► domain
          sim ──► (domain, store ; testkit et d'autres en test)   [jamais dans le binaire]
domain ──► (rien d'externe sauf std, thiserror, unicode-normalization, uuid)
```

- `domain` ne dépend **d'aucune** crate d'I/O (pas de tokio, sqlx, reqwest). Le test `ac_p0_t1_domain_has_no_io_deps` le vérifie (`just check`).
- **Existe** — Crates : `domain`, `mail`, `store`, `authn`, `jobs`, `web`, `app`, `testkit`, `render`, `sim` (simulation déterministe, P2-T1), `kb` (fichier d'échange du bot, rendu d'un article), `ai`.
- **Existe** — `store` appelle `domain::decide` lui-même quand la décision se prend sous le verrou de la demande (`store/src/ingest.rs`, `send.rs`, `note.rs`, `bounce.rs`) ; `web` et `jobs` décident puis enregistrent par `store::conversation::PgRepo` (ou `store::reply` pour une réponse).
  `web` ne dépend ni de `ai` ni de `jobs`.
- Ports (traits) définis dans `domain::ports` et implémentés ailleurs. **Seuls `Clock`, `Rng`, `SecretRng`, `InboundMailSource`, `BlobStore`, et quatre ports absents de la cible
  ci-dessous (`OutboundMail`, `SentLookup`, `MailboxListing`, `TaskHealth`), y existent comme traits.** `LlmClient` existe, mais dans `ai::llm`. `MailSender`, `VirusScanner` et `Repo`
  n'existent pas : le code utilise directement `store::conversation::PgRepo` et `mail::smtp::SmtpSender` via `OutboundMail`. Exception : le trait `sim::repo::Repo`, connu de la seule crate `sim` (P2-T1a), implémenté par `PgRepo` et `MemoryRepo`.

| Port | Rôle | Adaptateurs prod | Adaptateurs test | État |
|---|---|---|---|---|
| `Clock` | Heure courante | `SystemClock` | `FakeClock` (contrôlable) | **Existe** (`web::clock::SystemClock`, `testkit::FakeClock`) |
| `Rng` | Aléa **non secret** (simulation, jitter) | `OsRng` | `SeededRng` | **Existe** : trait et `testkit::SeededRng` ; aucun adaptateur de prod `OsRng` n'est implémenté |
| `SecretRng` | Octets secrets (jetons, sessions, codes de récupération) ; jamais déterministe | adossé à `getrandom` (P0-T8a) | aucun : pas de version à graine, par construction | **Existe** (`web::os_rng::OsSecretRng`) |
| `ChallengeCrypto` (`domain::proof_of_work`) | HMAC et SHA-256 des défis du formulaire de contact ; la clé ne traverse pas le domaine | `web::contact_challenge::ChallengeKey` | hachage de remplacement dans les tests | **Existe** (P3-T1a ; appelé par `web::contact_form`) |
| `InboundMailSource` | Lire les emails entrants (lots bornés, `\Seen` après COMMIT seulement) | `ImapIdleSource` | `MemorySource` (crate `mail`, pour les tests et `sim`, jamais construite par `app`), Dovecot (intégration, `just mail-test`) | **Existe** (`mail::imap::ImapIdleSource`, `mail::memory::MemorySource`) |
| `MailSender` | Envoyer | `SmtpSender` | `MemorySender` (avec pannes injectables), Mailpit | **Existe** sous le nom `OutboundMail` (`mail::smtp::SmtpSender`) ; `MemorySender` : **Prévu** ; le trait `MailSender` n'existe pas |
| `BlobStore` | Brut des emails, rangé par son SHA-256 (`put` calcule la clé, `get` la revérifie, 25 Mio au plus) ; bloquant | `FsBlobStore` (`store::blobs`, disque local) ; S3 en P2, même port | `FsBlobStore` sur un dossier jetable | **Existe** (disque local) ; S3 **Prévu** (P2) |
| Antivirus | Avis sur un fichier reçu | `jobs::antivirus` (protocole `INSTREAM` de `clamd`), réponse lue par `domain::antivirus` | faux `clamd` sur un vrai socket ; le vrai dans le test d'image | **Existe** (P1-T7c2), sans trait |
| `LlmClient` | Appels LLM | `OpenAiCompatible` (un seul adaptateur, ADR 0018) | `ScriptedLlm` (réponses enregistrées) | **Existe** dans la crate `ai` (`ai::llm::LlmClient`, `ai::openai`, `ai::scripted`), appelé par `jobs::ai_drafts` (P6-T5b2b) |
| `Transcriber` | Voix de l'équipe en texte | un adaptateur au format `/audio/transcriptions` d'OpenAI (ADR 0021, 0030) | faux serveur au même format | **Existe** (P1-T25d ; service de la pile en option, P1-T25e), éteint au départ |
| Sommaire des fiches (ADR 0029) | Réponses, articles et bulletins que l'IA peut lire, puis texte de ceux qu'elle choisit | `store::sources` (`cards`, `chosen`), `kb::article_sections`, `ai::summary` : fonctions, sans trait | fiches inventées | **Existe** (P6-T2b1, P6-T2b2) |
| `Repo` | Persistance | `PgRepo` | `PgRepo` sur base de test (on teste le vrai SQL) ; **exception** : `MemoryRepo` pour la seule simulation (voir ci-dessous) | Pas de trait hors de `sim`. **Existe** : `store::conversation::PgRepo` (struct concrète, testée sur un vrai PostgreSQL) ; `sim::memory::MemoryRepo` et le trait `sim::repo::Repo` (P2-T1a) |

**Existe (P2-T1a)** — **Exception pour la simulation** : la crate `sim` utilise un `MemoryRepo`, qui passe **exactement la même batterie de tests de contrat**
que `PgRepo` (`crates/sim/tests/contract.rs` : un seul jeu de tests, exécuté sur les deux implémentations, une base neuve par test côté PostgreSQL).
`MemoryRepo` écrit sur une copie de ses tables et ne la garde que si tout a réussi (tout ou rien, comme la transaction) ; il reprend les refus de la base par leur SQLSTATE (clé d'outbox en double ou mal formée, destinataire mal formé, lien de message, auteur de statut inconnu) et relit les tags triés comme `load`. Ses limites (aucun message, donc tout lien refusé ; audit non écrit) sont écrites en tête de `sim/src/memory.rs` ; il refuse d'écrire au-delà de `MEMORY_MAX_ROWS` lignes.
**Existe (P2-T1b)** : le simulateur `sim::world` joue dessus 200 graines à chaque `just check`. **Existe (P2-T1c1)** : quelques graines jouées par le vrai code (`store`, `jobs`) sur PostgreSQL et comparées au modèle (`sim/tests/postgres`), et deux processus croisés à chaque ordre SQL (P2-T1c2). **Prévu** : 1 000 graines chaque nuit (P2-T1c4, CI à décider).
Partout ailleurs (tests d'intégration, `app`), seul `PgRepo` est utilisé.

## 4. Autorisation par capacités typées

**Existe** — `domain::authz` (capacités `CanReply`, `CanNote`, `CanAssign`, `CanOpenAttachment`, `CanIngest`, `CanRecordSend`, `CanManageTags`, `CanReception`, `CanEditSharedResponses`, `CanEditBot`, `CanPublishBot`, `CanResumeBot`, `CanEditHelpCenter` (D13) et `CanPublishHelpCenter` (D14 : publier et retirer un article, P4-T1f2, créer, renommer et ranger les collections, P4-T1f2c), `CanManageTeam`, `CanErasePerson` (D3, ou rejeu de la liste des effacements par `jobs::erasure`), `CanExportPerson` (D3, commande du serveur `app contact-export` seulement), `Principal`…). Précisions sur l'état réel :
`authn` crée le `Principal` depuis une session, avec le rôle et les droits en plus actifs lus par la même requête (P5-T14c1) ; chaque
capacité demande un droit de SPEC §0 (`domain::rights`) ; tout rôle lit toutes les conversations (pas de portée de lecture : décision du 9 déc. 2026, SPEC §9) ;
`Command::AddNote` est décidée par `store::note::add`, appelée par la route `/c/{number}/note` (P1-T10a). Le code ci-dessous est un schéma de la cible, pas une copie du code.

```rust
// domain::authz — les constructeurs sont privés au module.
pub struct CanReply { agent: AgentId, _p: Private }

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
indésirables (`Command::MarkSpamBySystem`). Elle n'a pas d'agent (auteur `System`) ; son constructeur public,
`CanIngest::for_reception_job` (les autres, dont `for_list_request`, restent internes à `domain`), est interdit hors de `domain` par `disallowed-methods` (`clippy.toml`), comme `Principal::new`.
Même principe pour `CanRecordSend::for_send_worker` (P1-T9c, travailleur d'envoi : seul `crates/jobs/src/outbox.rs`, exception de `crates/jobs/clippy.toml`).

Secrets des boîtes mail (`mail::SecretRef`) : lus dans `$CREDENTIALS_DIRECTORY` par leur nom seul (`SecretName`, toujours `mailbox-…`, jamais un secret du serveur), sans repli sur une variable
d'environnement ; fichier ordinaire revérifié sur le fichier ouvert (même `dev`/`ino`), droits « autres » nuls. Le `Secret` lu n'a ni `Clone`,
ni `Display`, ni `Serialize`. Limite connue : il n'est pas effacé de la mémoire après usage (`zeroize`, à décider avec l'ADR 0015).

**Existe** — tout ce paragraphe sur les secrets des boîtes (`mail::secret`).

## 5. Machine à états d'une conversation

**Existe** — `domain::conversation::transition()`, prouvée par Kani et testée par propriétés. Réserves sur ce qui l'**appelle** vraiment :
- **Existe** (P2-T4a) — `Timer` : la tâche de fond `reveil` (`jobs::timers`) cherche chaque minute les demandes reportées dont l'heure est passée et leur applique la commande
  `WakeSnoozed` (acteur système) ; en marche normale la demande revient à Ouverte dans la minute qui suit l'heure dite. Plus tard si la base est en panne, si la tâche vient d'être relancée, ou au-delà de 10 000 réveils dans le même passage. Une demande que la base refuse de lire ou d'écrire reste reportée et laisse une ligne `ERROR` à chaque passage. « Réveiller » (`Unsnooze`) à la main reste possible avant.
- **Existe** (audit du 22 déc. 2026, D-4) — libération : la même tâche `reveil` rend chaque minute à « Non assignées » les demandes ouvertes, en attente ou reportées dont l'assigné est désactivé ou
  observateur (`ReleaseAssignee`, acteur système, sans annonce). Le store la refuse, sous le verrou du compte, si l'assigné peut de nouveau traiter la demande. Une demande résolue garde son assigné et n'est libérée que si elle
  se rouvre. Un agent retire l'assigné à la main avec « Non assignée » (`Unassign`, `CanAssign`). Le statut ne change pas.
- **Existe** (P2-T4b) — `AutoResolve` et `AutoClose` : la tâche de fond `echeances` (`jobs::timers`, lancée avec `reveil`) cherche chaque minute les demandes en attente du client depuis 168 h
  (`AUTO_RESOLVE_AFTER`, depuis la dernière réponse envoyée) et les demandes résolues depuis 720 h (`AUTO_CLOSE_AFTER`, depuis la résolution), et leur applique les commandes `AutoResolve`
  et `AutoClose` (acteur système, sans capacité, refusées par `decide` avant l'échéance : `domain::sla`). Un message du client arrivé entre-temps l'emporte (version) ; un message du contact
  entré sans rouvrir depuis le début du statut (indésirable, avis de retard ; pas une auto-réponse reconnue à ses en-têtes) l'empêche aussi, contrôlé sous le verrou de la ligne (`PgRepo::commit_aged`).
  L'auto-clôture est éteinte par défaut ; l'allume `auto_close = true` (configuration) ou une durée enregistrée dans l'application, qui l'emporte (P2-T8a). Rien n'est envoyé. Les délais se règlent (`auto_resolve_hours`, `auto_close_hours` : `domain::sla::AutoDelays`, bornés, portés par les commandes ; P2-T4c1).
- **Existe** — les autres colonnes passent par une route (`/c/{number}/status`, `/reply`) ou par la réception (`MessageReceived`).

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

| Depuis \ Événement | MessageReceived (client) | PublicReplySent | Snooze(t) | Timer(t) | Unsnooze | Resolve | AutoResolve (168 h) | AutoClose (720 h) | Reopen | MarkSpam | NotSpam | PublicReplyFailed |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Open | Open | Pending | Snoozed | — | — | Resolved | — | — | — | Spam | — | Open |
| Pending | Open | Pending | Snoozed | — | — | Resolved | Resolved | — | — | Spam | — | Open |
| Snoozed | Open | Pending | Snoozed | Open si t ≥ until | Open | Resolved | — | — | — | Spam | — | Open |
| Resolved | Open | Pending | — | — | — | — | — | Closed | Open | Spam | — | Open |
| Closed | **nouvelle conversation liée** | — | — | — | — | — | — | — | — | — | — | — |
| Spam | Spam (silencieux) | — | — | — | — | — | — | — | — | — | Open | — |

- « — » : transition refusée (`DomainError::InvalidTransition`).
- `PublicReplySent` est émis à l'**envoi effectif** (fin du délai d'annulation, 10 s par défaut, et acceptation par le serveur SMTP), pas à la mise en file.
  Il naît de la seule commande `RecordPublicReplySent`, qui exige la capacité système `CanRecordSend` (P1-T9c) : seul le travailleur d'envoi
  (`jobs::outbox`) la crée (`for_send_worker`, `disallowed-methods` + garde textuelle, comme `CanIngest`). Elle s'applique dans la même transaction que
  `delivery = 'sent'` (envoi réussi, ou copie trouvée dans « Envoyés » après un résultat inconnu) et ne rejoue rien si le message est déjà `sent`.
  Conversation devenue spam ou fermée entre-temps : le fait `PublicReplySent` s'écrit (le message est parti) et le statut ne change pas.
  **Exception** (audit du 22 déc. 2026) : si un message du client (`MessageReceived`), ou l'échec d'une autre réponse toujours pas partie, est entré dans la
  demande depuis la mise en file de cette réponse, le fait s'écrit et **le statut ne change pas** (`SinceQueued::Superseded`) : la demande n'est jamais mise « en attente du client »
  par-dessus un message que personne n'a lu. C'est l'ordre d'écriture qui compte (`uuidv7()` de la base, sous le verrou de la demande : `store::conversation::since_queued`), pas les dates :
  tout un lot de réception porte l'heure de son début. Limite acceptée : `uuidv7()` lit l'horloge du serveur de base ; si elle recule entre la mise en file et l'arrivée du message,
  l'ordre peut s'inverser et ce message ne plus retenir la demande. **Même règle pour un statut choisi par un agent** (résolue, reportée, rouverte) après la réponse, ou après son renvoi, et que rien n'a changé
  ensuite : son dernier geste gagne, « Envoyer » puis « Résoudre » laisse la demande résolue. Le « résoudre » de la macro d'une autre réponse compte aussi, étant écrit au nom de son auteur. Un échec d'envoi la rouvre toujours. Le « résoudre » ou le « reporter » d'une macro suit la même règle, et s'arrête aussi devant un message entré sans rouvrir la demande (`PgRepo::commit_after_reply`).
  `PublicReplyQueued` et `PublicReplyCancelled` ne changent pas le statut.
- `PublicReplyFailed` (audit du 22 déc. 2026) : réponse définitivement refusée, ou au résultat inconnu (coupure, travailleur disparu). Commande `RecordPublicReplyFailed`, même capacité, dans la
  même transaction que `delivery = 'failed'`. Une demande en attente, reportée ou résolue revient à Ouverte ; elle n'est donc plus résolue toute seule. Un échec temporaire, repris plus tard, n'écrit rien.
  Même événement quand un avis de non-remise dit que la réponse, partie, n'est pas arrivée (P2-T4c2, EMAIL §4.4) : commande `RecordPublicReplyBounced`, capacité `CanIngest` de la réception.
- `MessageReceived` s'écrit pour **chaque** message du client qui rouvre (`classify::effects`), même sur une demande déjà ouverte : la version avance, et une page ouverte avant lui est
  refusée à l'envoi comme au changement de statut (F-COLLAB-4). La réception prend le verrou de la demande avant de la lire. En spam : rien ne s'écrit.
- `Reopen` (agent) ne vaut que depuis `Resolved`. `Closed` est définitif : un nouveau message crée une conversation liée (F-MAIL-IN-9).
- `Unsnooze` (agent) réveille une conversation avant son échéance.
- `MarkSpam` et `Assign` exigent `CanAssign` (tout rôle qui traite les conversations, admin compris). `NotSpam` (Spam vers Ouverte, seule porte de sortie du spam) exige `CanReception` (D23) ; la couche web l'inscrit au journal d'audit (`conversation.not_spam`).
- Les délais sont des **durées écoulées en UTC** (168 h = « J+7 », 720 h = « J+30 »), sans calendrier ni fuseau horaire.

La table est codée **une seule fois** dans `domain::conversation::transition()`. Elle est prouvée par Kani et testée par propriétés (VERIFICATION.md).

## 6. Événements de domaine

Tous les événements sont écrits dans `conversation_events` (en ajout seulement) dans la même transaction que l'état.

**Existe** — 16 événements (`domain::decide::Event`) : `ConversationOpened`, `MessageReceived`, `InternalNoteAdded`, `Assigned`, `GivenBack`, `Unassigned`, `Tagged`, `Untagged`, `PriorityChanged`,
`LanguageChanged`, `LinkedToBulletin`, `Classified`, `StatusChanged`, `PublicReplyQueued`, `PublicReplySent`, `PublicReplyFailed`. `Classified` (P2-T29b) s'écrit `ProductChanged` ou `ThemeChanged`, avec l'identifiant de l'entrée du catalogue, ou rien si le choix est retiré ; `GivenBack` (P1-T24, suite d'une demande fermée) s'écrit `Assigned` avec `follow_up` ; pas de ligne d'audit, comme la priorité.

**Prévu** — les autres événements de la cible, liste complète ci-dessous (ceux déjà livrés y figurent aussi) :

`ConversationOpened`, `MessageReceived`, `PublicReplyQueued`, `PublicReplySent`, `PublicReplyFailed`,
`PublicReplyCancelled`, `InternalNoteAdded`, `Assigned`, `Unassigned`, `Tagged`, `Untagged`, `StatusChanged`,
`PriorityChanged`, `LanguageChanged`, `Merged`, `SlaBreached`, `BotPathRecorded`,
`ResponseInserted`, `AiDraftGenerated`, `AiDraftUsed`, `AiAnswerShown`, `AiAbstained`, `HandedOffToHuman`, `LinkedToBulletin`, `ContactErased`.

Dans cette liste, **Prévu** désigne tout nom qui n'est pas l'un des 16 ci-dessus ni `ResponseInserted`, écrit par `store::responses::record_insert` (P2-T6c) : identifiant de la réponse et langue, sans changer la demande. Le premier message d'une demande n'écrit que
`ConversationOpened` ; un message qui ne rouvre pas (indésirable, rebond, auto-réponse reconnue à ses en-têtes) n'écrit aucun événement, sauf un avis d'échec de notre réponse (`PublicReplyFailed`).

Un email rejeté avant d'être lu (trop gros, en-têtes trop gros) n'appartient à aucune conversation : il devient une ligne `rejected` du registre
`inbound_emails` (P1-T2), pas un événement.

Chaque événement porte `id (uuidv7)`, `conversation_id`, `actor` (`Agent{id}` | `Contact{id}` | `System{job}` | `Bot`), `at`, `payload` (JSON typé, version de schéma).

**Règle : aucune donnée personnelle dans un événement.** Un `payload` ne contient que des identifiants internes, des énumérations et des nombres :
jamais un email, un nom, un sujet, un extrait de message, une IP ou un `Message-ID`. Le contenu vit dans `messages`, `email_meta` et les blobs, qui sont
effaçables (SPEC F-CONTACT-4). C'est ce qui rend l'effacement RGPD compatible avec le journal en ajout seul. Vérifié par un test
(`ac_p0_t5c_events_have_no_personal_data`) qui sérialise chaque type d'événement et refuse tout champ textuel libre. La même règle s'applique à `audit_log.details`.

## 7. Transactions, outbox, idempotence, concurrence

**Existe** — écriture standard (`store::conversation::PgRepo::commit`), worker d'envoi (`jobs::outbox`), ingestion idempotente, audit dans la transaction.
Le `NOTIFY conv_changed` est écouté par la tâche `temps_reel` et relayé aux flux `/events` (**Existe**, P1-T8c).
**Existe** — table `presence` et son battement (P1-T11c, `store::presence`).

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

**Worker outbox (dans `jobs`) :** `SELECT … WHERE next_attempt_at <= <heure du service> … LIMIT 1 FOR UPDATE SKIP LOCKED`, une ligne à la fois et
`limits::OUTBOX_BATCH_MAX = 20` par passage au plus, exécution, puis `sent_at` ou `attempts+1` avec backoff exponentiel plafonné (1 min, 5 min, 15 min, 1 h : `limits::OUTBOX_BACKOFF_SECS`), puis `dead` et alerte au bout de
`limits::OUTBOX_MAX_ATTEMPTS = 5` essais (1 essai initial + 4 relances). Cette constante est la seule source : SPEC, contrainte SQL et tests s'y réfèrent.
Exception : une réponse dont la boîte est inutilisable (identifiants ou chiffrement refusés, serveur en panne) garde un essai par heure jusqu'à `limits::OUTBOX_HOLD_MAX` (24 h, EMAIL §4.4).
Pour SMTP, la sémantique « au plus une fois » est approchée en générant le `Message-ID` **avant** l'envoi et en ne relançant pas
une tentative dont le résultat est inconnu sans vérifier d'abord le dossier « Envoyés » via IMAP (EMAIL.md §4.4).

**Marche parallèle (Existe, P2-T10a) :** une boîte en `send_mode = 'parallel'` ne fait partir aucune réponse : à la réservation, le worker
retient (`held`) au lieu de réserver chaque réponse arrivée à son heure de départ ; la ligne est arrêtée sans envoi et ne repart jamais, même au
rallumage (la commande `app mailbox-send-mode` retient aussi ce qui attendait, dans la transaction du changement, avec l'audit). Canari, empreinte
d'audit et annonces à l'équipe continuent de partir (EMAIL.md §4.6). **Existe** (P2-T10b) : rapprochement quotidien (`jobs::reconcile`). **Existe** (P2-T10c) : tableau d'écarts `/admin/gaps`.

**Ingestion :** `INSERT … ON CONFLICT (message_id_hash) DO NOTHING` ; le SHA-256 du brut sert de clé secondaire.

**Audit dans la même transaction :** `app_rw` n'a aucun droit sur `audit_log`. Il appelle la fonction `audit_append(...)`, déclarée
`SECURITY DEFINER` et possédée par `audit_writer`. Elle verrouille la ligne unique de `audit.chain_lock` (`FOR UPDATE`, attente bornée) pour sérialiser la chaîne de
hachage, lit le dernier `hash`, calcule le suivant et insère la ligne. L'audit est ainsi écrit dans la même transaction que l'état, sans donner à l'application
le droit d'écrire directement dans la table.

**Présence (Existe, P1-T11c) :** table `presence` (TTL de 30 s), mise à jour par un battement htmx toutes les 10 s (`viewing`, ou `composing`
quand le champ de réponse n'est pas vide ; rien depuis un onglet caché) ; chaque battement efface au plus 100 lignes expirées, sans tâche de fond. Un collègue qui écrit
(`composing`) fait confirmer l'envoi d'une réponse à la même demande. Purement informative ;
la sécurité contre les doubles réponses vient du **verrou optimiste** (`version`).
L'éditeur du bot a la sienne (**Existe**, P5-T12b) : table `bot_presence`, `POST /bot/presence`, mêmes délais ; sa réponse porte aussi l'empreinte de ce que montre la page, qui se relit quand elle change.

## 8. Recherche multilingue

**Existe** (P2-T5a) : la normalisation, dans le code (`domain::search::normalize`) et dans la base (fonction `IMMUTABLE`
`search_normalize`, migration 0062, sans extension) ; un test compare les deux sorties. Minuscules Unicode ; retrait des accents
combinants, des diacritiques arabes (tashkil) et du tatweel ; latin accentué → lettre de base ; `أ إ آ ٱ → ا` ; `ى → ي` ;
`ة → ه` ; `ؤ → و` ; `ئ → ي` ; chiffres arabes-indiens et persans → `0-9` (liste exacte : SPEC F-SEARCH-1). Idempotente
(propriété `prop_arabic_normalize_idempotent`), elle ne fait jamais grandir le texte. La forme normalisée de l'objet, du nom et des
adresses du contact et du texte des messages est **stockée** (colonnes générées `*_search`). La page « Demandes » cherche les mots
normalisés comme une suite de caractères (`LIKE`, voir P2-T5b) dans ces colonnes, avec les filtres
`tag:`, `lang:` et `from:` (`domain::search::Query`) ; bornée par la période et 200 résultats, les plus récentes d'abord.

**Existe** (P2-T5b, migration 0065, ADR 0023) : index GIN `gin_trgm_ops` de `pg_trgm` (extension de confiance, créée
par `migrator`) sur chaque forme stockée. La recherche est un `LIKE '%…%'` dont le motif échappe `\`, `%` et `_`
(`store::search`) : même sens que `strpos` (test d'équivalence sur 934 recherches), et `pg_trgm` sert l'index à partir de
3 caractères. Le planificateur choisit entre l'index et la lecture des seules demandes de la période (mot fréquent sur la
dernière heure : 5 ms). Requête préparée sans nom (pas de plan générique) et JIT coupé pour la base (`ALTER DATABASE … SET
jit = off`, sinon 0,6 s de compilation par recherche). Mesure : 100 000 messages, de 6 ms (mot rare) à 85 ms (mot
présent partout) en dev.

Écarté (ADR 0023) : `tsvector` par langue (la lemmatisation et le découpage en mots changeraient le sens « suite de
caractères » : « مسجد » ne trouverait plus « المسجد »). **Prévu, sans tâche** : tolérance aux fautes de frappe (opérateurs
de similarité de `pg_trgm`) et classement par pertinence, si l'usage le demande.

**Existe** (P6-T2a, sans appelant) : les sources de l'IA (`store::sources`) se cherchent autrement, mot par mot avec un classement, dans
la seule bibliothèque de réponses, normalisée à la lecture (AI §3).

- **Plus tard** (si besoin, ADR) : `pgvector` pour une recherche sémantique.

## 9. Interface web

**Existe** — rendu askama, htmx servi par l'application, Fluent FR/AR/EN, CSS unique, CSRF, en-têtes stricts. Langue choisie par l'agent dans le menu du profil (cookie, P1-T20d), sinon `Accept-Language`. **Existe** — le flux SSE de la file, lu par `waqf-htmx.js` avec `EventSource` (sans extension htmx, P1-T8c).
**Existe, avec une limite** — le limiteur de tentatives (`web::rate_limit`) et les défis WebAuthn et les aperçus d'email en attente (`web::pending`) vivent **en mémoire du processus** :
une seule instance est supportée, et tout est remis à zéro au redémarrage. **Prévu** — les mettre en base si une seconde instance devient nécessaire (aucune tâche).

Routes réellement construites par `web::router` (`crates/web/src/lib.rs`, 23 déc. 2026) : `/`, `/ping`, `/events` (P1-T8c), `/arrivals` (P2-T12g), `/parole`, `/invitation/{token}` (+ `/options`, `/passkey`), `/login` (+ `/options`, `/finish`, `/recovery`),
`/logout`, `/sessions/others`, `/preferences/language`, `/preferences/availability` (P1-T13a), `/preferences/notices` et `/preferences/schedule` (P2-T12f, d), `/passkeys` (+ `/new`, `/new/options`, `/new/passkey`, `/remove`), `/reauth` (+ `/options`), `/recovery-codes`, `/inbox`, `/search` (P1-T21e1), `/search/bulk` (P1-T21e2), `/c/{number}`,
`/c/{number}/{history,previous,reply,draft,preview,resend,cancel,note,assign,status,priority,language,product,theme,tag,untag,presence}`, `/c/{number}/files` (+ `/new`, `/{id}/remove`, P1-T7d1), `/c/{number}/ai-draft` (P6-T5b2c), `/c/{number}/m/{message}/{html,translate}`, `/c/{number}/a/{id}` (copie d'une pièce jointe, P1-T7c1), `/c/{number}/a/{id}/original` (P1-T7c2), `/c/{number}/responses` (+ `/{id}`, P1-T12d2), `/admin/tags` (+ `/{id}/archive`, `/{id}/restore`), `/reports` (P2-T6b2), `/reports/csv` (P2-T6b1), `/admin/emails`, `/admin/team` (P5-T14d2a) (+ `/{id}`, `/{id}/role`, `/{id}/access`, P5-T14d2b1, `/{id}/extras`, P5-T14d2b2 ; `/{id}/sessions`, P2-T21b ; `/admin/team/invite`, P5-T14d2b3, `/admin/team/invite/revoke`, P5-T14d2b4), `/responses` (P1-T12c1) (+ `/settings`, `/new`, P1-T22d ; `/{id}`, `/{id}/revise`, P1-T12c2 ; `/{id}/manage`, P1-T12c3 ; `/{id}/passage`, P1-T21f4a ; `/{id}/origin`, P1-T21f4b ; `?lang=` et `?view=late`, P1-T22d), `/static/{file}`, `/healthz`, `/readyz`, `/tasksz`.

**Existe** — session (P2-T21) : chaque route prend un extracteur de `web::session` (`Signed`, `Reread`, `Background`) ; les seules routes sans lui sont la liste publique de `crates/web/tests/session_required.rs`, comparée au routeur. Un refus CSRF porte `X-Waqf-Refused: csrf`, que la page traduit par « rechargez ».

- Rendu serveur avec **askama** (templates vérifiés à la compilation, échappement automatique) + **htmx 4** (`hx-*`, héritage explicite) ; flux SSE lu par `waqf-htmx.js`, sans extension htmx.
- Un seul fichier CSS écrit à la main (propriétés logiques `margin-inline-start`… pour le RTL), pas de framework CSS.
- Petits scripts maison seulement si indispensable (raccourcis clavier), servis en `'self'`, compatibles avec la CSP stricte (SECURITY.md §5).
- i18n : **Fluent** (`.ftl`) pour FR, AR, EN ; la langue de l'agent est choisie dans son profil.
  La langue est celle que l'agent a choisie dans le menu du profil (cookie `__Host-waqf-lang`, P1-T20d), sinon celle d'`Accept-Language` (première langue citée), sinon celle par défaut ; toujours parmi les langues que l'organisation propose (P2-T41) ; `dir="rtl"` suit `Locale::is_rtl`.
- La feuille de style `waqf.css` est servie de la même façon (`/static/waqf.css`, empreinte SRI figée dans `web::assets`, aucun style en ligne).
- htmx 4.0.2 est servi par l'application (`/static/`, jamais un CDN) avec une empreinte SRI figée dans `web::assets`. L'extension maison `waqf-htmx.js`
  l'adapte à la CSP stricte : politique Trusted Types `htmx`, aucune évaluation de code (htmx 4 n'a plus `allowEval`), scripts des réponses jamais exécutés, seule adresse de script admise `/sw.js`,
  en-tête `HX-CSRF` ajouté à chaque requête (P0-T7c). Les styles d'indicateur de htmx sont désactivés (`includeIndicatorCSS: false`).

### Routes principales (cible)
| Méthode | Route | Rôle min | Effet | État |
|---|---|---|---|---|
| GET | `/login?next=` | public | Page de connexion (`next` : chemin relatif seulement, sinon `/`) | **Existe** |
| POST | `/login/options` · `/login/finish` | public (limité par IP) | Connexion par passkey (P0-T8b2b) : défi factice pour une adresse inconnue, nouvelle session et ancienne révoquée | **Existe** |
| POST | `/logout` | public | Déconnexion (htmx : `HX-Redirect: /`) | **Existe** |
| POST | `/preferences/language` | public (garde CSRF) | Langue de l'interface (`fr`, `ar`, `en`) dans le cookie `__Host-waqf-lang` ; retour sur la page de l'application | **Existe** (P1-T20d) |
| POST | `/preferences/availability` | session, D2 (`CanAssign`) | Présent ou en absence (`here`, `away`) : l'agent ne change que sa propre présence ; audit ; retour sur la page de l'application | **Existe** (P1-T13a) |
| POST | `/preferences/notices` · `/preferences/schedule` | session, sauf `viewer` | Emails d'avis reçus, et quand : heures calmes (`quiet`, `from`, `until`), résumé quotidien (`digest`, `digest_at`), fuseau commun (`zone`) ; l'agent ne change que les siens ; phrase de résultat, 422 avec la raison | **Existe** (P2-T12f1, f2, d) |
| GET | `/inbox?view=&filters` | viewer | Liste | **Existe** (`view`, filtres et tri, P1-T14 ; filtre par canal, P3-T3) |
| GET | `/search?q=&by=&period=` | viewer | Page « Demandes » : recherche normalisée (index `pg_trgm`), filtres `tag:` `lang:` `from:` dans `q` (mal formé ou répété : message), regroupement unique, aperçu (valeur inconnue ou répétée : 400) | **Existe** (P1-T21e1, P2-T5a, P2-T5b) |
| POST | `/search/bulk` | agent (`can_assign`) | Gestes en lot « Étiqueter », « Passer à » et « Lier au bulletin » (P4-T4c) sur au plus 50 demandes cochées (`WS-n:version`), un commit par demande par `decide`, puis `HX-Redirect` vers la même recherche avec le compte rendu | **Existe** (P1-T21e2) |
| GET/POST | `/kb/bulletins/{id}` | D13 (`CanEditHelpCenter`), 404 sinon ; en ligne, D14 en plus ; droits relus sous verrou | Corriger un bulletin : depuis la révision lue ; conflit : 409, saisie gardée et version enregistrée montrée ; échu ou clos : refusé | **Existe** (P4-T4e) |
| GET/POST | `/kb/bulletins/{id}/reply` | D24 (`CanBulkReply`), 404 sinon ; droit relu sous verrou à chaque réponse, l'envoi s'arrête s'il est perdu | Réponse groupée aux demandes liées à un bulletin clos (F-BULLETIN-3) : un texte par langue, aperçu, confirmation ; 50 demandes au plus par envoi, une transaction, un message et un email par demande ; `do=preview\|edit\|send` | **Existe** (P4-T4c) |
| GET | `/c/{number}` | viewer | Conversation (numéro inconnu : 404) | **Existe** |
| GET | `/c/{number}/history` | viewer | Historique de la même adresse, par pages (`?before=` ; adresse non confirmée : nombre seul) | **Existe** (P1-T15b) |
| GET | `/c/{number}/previous` | viewer | La demande de la même personne juste avant (`?before=`), à lire dans le même fil ; 404 s'il n'y en a pas ou si l'adresse n'est pas confirmée | **Existe** (P1-T23b) |
| POST | `/c/{number}/reply` | agent | Réponse publique (version attendue obligatoire), puis `HX-Location` : la page est relue sans rechargement (P1-T20) | **Existe** |
| POST | `/c/{number}/ai-draft` | agent | Demander un brouillon à l'IA, puis `HX-Location` ; 409 : éteinte, demande fermée, rien à lire ou trop de demandes | **Existe** (P6-T5b2c) |
| POST | `/c/{number}/m/{message}/translate` | agent | Demander la traduction par l'IA d'un message reçu, puis `HX-Location` ; 409 : éteinte ou trop de demandes | **Existe** (P6-T3a) |
| POST | `/c/{number}/translate` | agent | Demander la traduction par l'IA de sa réponse en cours (`body`), puis `HX-Location` ; 409 : éteinte, langue inconnue, demande fermée ou trop de demandes ; 422 : vide ou trop longue | **Existe** (P6-T3b) |
| POST | `/c/{number}/summary` | agent | Demander le résumé par l'IA de l'échange, puis `HX-Location` ; 409 : éteinte, échange trop court ou trop de demandes | **Existe** (P6-T3c) |
| POST | `/c/{number}/draft` | agent | Brouillon de la réponse (version vue, texte ; vide : effacé), `204` | **Existe** (P1-T12f2) |
| POST | `/c/{number}/reply/{id}/cancel` | agent | Annuler pendant le délai réglé | **Existe** sous `/c/{number}/cancel` (et `/resend`, non décrit ici) ; les deux renvoient `HX-Location` (P1-T20) |
| POST | `/c/{number}/note` | agent (`can_note`) | Note interne, puis `HX-Location` : la page est relue sans rechargement (P1-T20c) | **Existe** (P1-T10a) |
| POST | `/c/{number}/assign` · `/tags` · `/status` · `/priority` | agent | Succès : `HX-Location` (même page relue sans rechargement, fusion de `#main`, P1-T20c) et `X-Waqf-Version` (versions trouvée et laissée, aussi pour réponse, note, annulation et renvoi), avec `fait`, `vers` et `suite` dans l'adresse après un geste qui clôt ou transmet (bandeau, P1-T22f) ; 409 et confirmation pour résoudre sans réponse (`confirm=1`) | **Existe** : `assign`, `status`, `priority`, `language`, `product` et `theme` (P2-T29b : identifiant d'une entrée du catalogue en service, relu en base, sinon 409 ; `none` le retire), et `tag` / `untag` (pas `/tags`) |
| POST | `/c/{number}/presence` | viewer | Battement (`kind=viewing`, ou `composing` réservé à qui peut répondre) ; renvoie les collègues présents | **Existe** (P1-T11c) |
| GET | `/events` | viewer | SSE : `conv` (identifiant d'une demande changée), `bot` (le bot en préparation ou qui le modifie a changé, sans rien d'autre) ou `resync` ; tout rôle (toute l'équipe voit toutes les demandes) ; 8 flux par agent, 200 en tout, 5 min puis réouverture | **Existe** (P1-T8c) |
| GET | `/arrivals` | session, sauf `viewer` | JSON pour les notifications du navigateur (P2-T12g, `web::arrivals`, `store::arrivals`) : numéros des demandes arrivées depuis moins de 10 min, libres ou à l'agent, 50 au plus, et les mots fixes à afficher ; aucun contenu ; vide pendant ses heures calmes ; ne repousse pas la fin de session | **Existe** |
| GET/POST | `/responses` (+ `/new`, `/{id}`) | agent (réservée aux agents) ; publique avec D5 ou D10 (`CanEditSharedResponses`, P5-T14c2a) ; la réponse réservée aux agents d'un collègue : administrateur ou propriétaire seulement | Bibliothèque de réponses : liste, création, lecture, modification, traduction, archivage, vérification, responsable, portée | **Existe** (P1-T12c1, T12c2, T12c3, T22d) |
| GET | `/c/{number}/responses` (+ `/{id}`) | agent, kb_editor, admin | Insertion d'une réponse dans une demande : liste des réponses actives, texte rendu dans la langue du contact et actions de la macro (JSON, rien n'est écrit) | **Existe** (P1-T12d2, palette T12d3, actions T12e4) |
| POST | `/c/{number}/responses/{id}/inserted` | comme la ligne précédente | Note qu'une réponse a été posée dans le champ (`lang=`) : événement `ResponseInserted` sans texte, 204 ; 404 si inconnue ou au-delà de 100 par demande | **Existe** (P2-T6c) |
| POST | `/c/{number}/responses/{id}/images/{image}` | qui peut répondre | Joint la capture d'une réponse type en service à la réponse que l'agent écrit (table `reply_files`) : 201 et l'identifiant du fichier, 204 si ce contenu y est déjà, 409 au-delà des bornes, 503 sans stockage | **Existe** (P1-T21f6) |
| POST/GET | `/responses/{id}/images/new` · `/responses/{id}/images/{image}` | qui peut modifier la réponse ; lecture d'une capture attachée : qui peut répondre | Envoi d'une capture en corps brut (10 Mio, mêmes places que les fichiers joints), puis son état (202, 200, 422) ou sa copie PNG enfermée, `no-store` ; l'attacher et la retirer passent par `/responses/{id}/manage` | **Existe** (P1-T21f6) |
| GET/POST | `/kb` (+ `/new`, `/{id}`, `/{id}/step/{geste}`, `/{id}/info`, `/{id}/place`, `/{id}/translate`, `/images`, `/images/{id}`, `/preview`, `/collections`, `/collections/{id}/titles`, `/collections/{id}/move/{sens}`) | D13 (`CanEditHelpCenter`), 404 sinon ; `/images` : D13 ou D10 (`CanAddImages`) ; publier, retirer un article, page des collections : D14, 403 sinon | Liste des articles, nouvel article, écriture avec révision lue (409 si dépassée), aperçu du texte saisi (4 à la fois, 429 au-delà), relecture et publication, métadonnées, adresse avant la première publication, collections ; traduction à côté de la dernière version publiée de l'original (409 si elle a changé), envoi d'une image en corps brut (10 Mio, 3 envois à la fois avec les fichiers des réponses ; 201 et son adresse) et état de sa copie (lecture de fond : ne repousse pas la fin de session) | **Existe** (P4-T1f1 à P4-T1f3b) ; bulletins **Prévu** (P4-T4) |
| GET | `/kb/{id}/history`, `/kb/{id}/history/{numéro}` | D13 (`CanEditHelpCenter`), 404 sinon | Versions publiées (50 par page, `?before=`) ; différences avec la précédente, ou `?with=` une version ou `draft` ; lecture seule, calcul dans les places des aperçus (429 au-delà) | **Existe** (P4-T1g2) |
| GET | `/bot?flow&version&layer&side` | viewer (D7, `CanSeeBot`) : la version en ligne ; agent (D8, `CanFollowBot`) : les changements en attente, la version en ligne avec `version=live`, le bot d'exemple avec `version=example`, une version de l'historique avec son numéro, ou le côté « Avant » d'une comparaison avec `side=before` ; 404 sinon | Éditeur du bot, en lecture : un parcours dessiné et en liste, panneau du bloc choisi, recherche ; aucun dessin tant que le bot est vide | **Existe** (P5-T11b, P5-T5a) |
| POST | `/bot` | D10 (`CanEditBot`), 403 sinon | Modifier un bloc des changements en attente : un geste (`op`, `block`, et `gesture=set` : `field`, `was`, `value` ; `link` : `exit`, `was`, `to` ; `add` : `exit`, `was`, `kind`, `address` (adresse, choix ou image) ; `remove` : `was` ; `choose` : `was`, `value` ; `buttons` : `change`, `rank`, `was` ; `undo` et `redo` : `was`, la révision du geste à défaire ; `place` : `places`, `bloc:x:y` séparés par une espace, sans rejeu ni révision ; `start` : commencer un bot vide, puis `HX-Redirect`), 64 Kio au plus ; rend la page `/bot` à jour ; 422 : refusé, avec sa phrase ; 409 : changé entre-temps | **Existe** (P5-T7a à P5-T7h) |
| GET, POST | `/bot/flows?from`, `/bot/flows?channel&language&page` (« Qui voit quoi ? », lecture seule), `/bot/flows/{geste}` | agent (D8, `CanFollowBot`), 404 sinon ; gestes `create`, `edit`, `up`, `down`, `remove`, `exit-add`, `exit-remove` : D10 (`CanEditBot`), 403 sinon | Parcours du bot, dans l'ordre où ils sont essayés : créer ou dupliquer (`op`, rejouable), renommer et choisir qui le voit, déplacer, supprimer (`was` : l'état lu) ; 16 Kio au plus ; 409 : changé entre-temps ; 422 : refusé, avec sa phrase | **Existe** (P5-T12a1 à a3) |
| GET | `/bot/choices` | D10 (`CanEditBot`), 403 sinon | Ce qu'un bloc peut aller chercher (`kind=` : `answer`, `article`, `list`, `mark` ; `call` et `end` avec `flow=`, le parcours du bloc) : code et nom de ce qui sert aujourd'hui ; 404 pour une autre sorte | **Existe** (P5-T7d) |
| POST | `/bot/presence` | D10 (`CanEditBot`), 403 sinon | Battement de l'éditeur (`flow`, `block`, `kind`, `moved` : cette page vient de bouger), sans prolonger la session ; renvoie les collègues présents et l'empreinte de la page | **Existe** (P5-T12b) |
| GET, POST | `/bot/lists?list&status&q&after`, `/bot/lists/export`, `/bot/lists/{id}/{geste}` | D2 (`CanHandleLists`), 404 sinon ; créer, renommer, archiver, remettre en service : D10 (`CanEditBot`), 403 sinon | Listes sans demande : entrées de toutes les listes ou d'une seule, 50 par page, par état ou par mots ; `export` : la même recherche pour un tableur, avec la clé d'accès signée pour ce geste, limitée par compte (429) et notée au journal | **Existe** (P5-T16c) |
| GET, POST | `/bot/lists/entries/{id}?q`, `/bot/lists/entries/{id}/{geste}` | D2 (`CanHandleLists`), 404 sinon | Une entrée : état, note, ranger comme doublon ou en sortir, supprimer, en faire une demande ; 409 si la page est périmée | **Existe** (P5-T16c) |
| GET | `/bot/preview?flow&lang&version&alone` | agent (D8, `CanFollowBot`), 404 sinon | Aperçu du bot : les écrans du visiteur pour les changements en attente (ou l'exemple, `version=example`), dans un cadre isolé (`sandbox`, aucun appel) | **Existe** (P5-T5b) |
| GET | `/bot/site?lang&version` | agent (D8, `CanFollowBot`), 404 sinon | Le bot sur un site inventé (P5-T5e) : bouton « Aide » et fenêtre, dont le cadre est `/bot/preview?flow=visitor` (le parcours d'un visiteur de l'accueil du site, dans sa langue) | **Existe** (P5-T5e) |
| GET, POST | `/bot/import?op&expected` | administrateur (D22, `CanAdministerBot`), 404 ou 403 sinon ; clé d'accès signée pour l'empreinte du fichier | Importer un fichier du bot (corps brut, 4 Mio au plus) dans les changements en attente ; rend les écarts à régler à la main | **Existe** (P5-T3f) |
| GET, POST | `/bot/export`, page aussi en `/bot/history/{numéro}/export` | administrateur (D22, `CanAdministerBot`), 404 ou 403 sinon ; clé d'accès signée pour cet export | Le fichier du bot : changements en attente ou une version ; jamais mis en cache | **Existe** (P5-T3g) |
| GET, POST | `/bot/history/{numéro}/redact`, `/bot/redact` | administrateur (D22, `CanAdministerBot`), 404 ou 403 sinon ; clé d'accès signée pour cette version | Effacer pour toujours les textes d'une version qui n'est plus en place | **Existe** (P5-T3g) |
| GET | `/bot/figures?weeks=4\|13` | viewer (D7, `CanSeeBot`), 404 sinon | Chiffres du bot : courbes des visites par semaine, schéma de leur chemin, et par écran de la version en ligne visites et façon de le quitter ; petits nombres masqués | **Existe** (P5-T8b1, b2) |
| GET | `/bot/figures/csv?table=screens\|weeks&weeks=4\|13` | agent (D8, `CanFollowBot`), 404 sinon | Export CSV de ces chiffres, mêmes cases masquées, audité (`bot.figures.exported`), dans la même limite par compte que `/reports/csv` | **Existe** (P5-T8b4) |
| GET | `/bot/uncovered?weeks=4\|13` | agent (D8, `CanFollowBot`), 404 sinon | Sujets que le bot ne couvre pas : demandes qu'il aurait pu éviter, par écran quitté, avec leurs derniers messages ; lecture seule | **Existe** (P6-T8) |
| GET | `/bot/history?before`, `/bot/history/{numéro}` | agent (D8, `CanFollowBot`), 404 sinon | Historique du bot : les versions, puis ce que l'une change par rapport à celle d'avant | **Existe** (P5-T5c1) |
| POST | `/bot/stop` | agent (D9, `CanStopBot`), 403 sinon ; clé d'accès au deuxième arrêt en 24 h | Arrêter le bot avec un motif ; signaler un compte peut-être volé sur un bot arrêté | **Existe** (P5-T5c2) |
| GET, POST | `/bot/resume` | D12 (`CanResumeBot`), 404 ou 403 sinon ; clé d'accès liée à la version montrée ; administrateur seul après un arrêt « compte à risque » | Relancer le bot après lecture de ce qui a changé depuis l'arrêt | **Existe** (P5-T5c2) |
| GET, POST | `/bot/report?block&version` | agent (D8, `CanFollowBot`), 404 sinon | Signaler un texte du bot, montré tel que le visiteur l'a lu | **Existe** (P5-T5d) |
| GET | `/bot/todo` | agent (D8, `CanFollowBot`), 404 sinon | « À faire » : signalements ouverts, réponses à ceux de la personne | **Existe** (P5-T5d, signalements) |
| POST | `/bot/todo/review` | admin, ou agent avec D10 (`CanEditBot`), 404 sinon | « Revue faite » : une par heure au plus, auditée (`bot.review.done`) ; son intervalle : `/admin/settings/bot-review` (D17) | **Existe** (P5-T8b3b) |
| GET | `/bot/review?lang` | agent (D8, `CanFollowBot`), 404 sinon | « Relire et mettre en ligne » : ce qui bloque, ce qui est à vérifier, ce que les visiteurs verront de différent | **Existe** (P5-T6c) |
| POST | `/bot/publish` | D11 (`CanPublishBot`), clé d'accès signée pour ce contenu, 403 sinon | Mettre en ligne le contenu relu ; 409 si un texte a changé depuis, 422 si la note est refusée | **Existe** (P5-T6c) |
| GET | `/bot/fix/{response-id, block-n ou withdraw-n}` | agent (D8, `CanFollowBot`), 404 sinon | Ce que mettre en ligne ce seul changement, ou retirer ce sujet, changerait, et le geste signé | **Existe** (P5-T6b) |
| POST | `/bot/fix` | D11 (`CanPublishBot`), clé d'accès signée pour ce contenu et ce geste, 403 sinon | Mettre en ligne ce seul changement, ou retirer ce sujet ; 409 si la page est périmée, 422 si la note est refusée | **Existe** (P5-T6b) |
| POST | `/bot/approve` | D11 (`CanPublishBot`), clé d'accès signée pour ce contenu, 403 sinon | Donner son accord au contenu relu, qu'une autre personne met en ligne | **Existe** (P5-T6e) |
| GET | `/bot/history/{numéro}/back` | agent (D8, `CanFollowBot`), 404 sinon | Ce que revenir à cette version changerait, et le geste signé | **Existe** (P5-T6d) |
| POST | `/bot/rollback` | D11 (`CanPublishBot`), clé d'accès signée pour ce contenu, 403 sinon | Remettre une ancienne version en ligne, sous un nouveau numéro | **Existe** (P5-T6d) |
| POST | `/bot/discarded/{écart}` | D10 (`CanEditBot`), 404 sinon | Reprendre la valeur en ligne d'un changement écarté par un retour | **Existe** (P5-T6d) |
| POST | `/bot/changes/{block-n ou flow-n}?revision&live&lang` | D10 (`CanEditBot`), 404 sinon | « Annuler ce changement » : ce bloc ou ce parcours reprend sa valeur en ligne | **Existe** (P5-T6) |
| GET | `/bot/discarded/{écart}?lang` | D11 (`CanPublishBot`), 404 sinon | Garder un changement écarté : ce qu'il remettrait en ligne, et le geste signé | **Existe** (P5-T6d) |
| POST | `/bot/confirm` | D11 (`CanPublishBot`), clé d'accès signée pour cet écart et cette révision, 403 sinon | Garder un changement écarté | **Existe** (P5-T6d) |
| POST | `/bot/reports/{id}` | D10 (`CanEditBot`), 404 sinon | Dire la suite donnée à un signalement, une seule fois | **Existe** (P5-T5d) |
| GET/POST | `/c/{number}/contact` | D2 (`CanEditContact`), 404 (GET) ou 403 (POST) sinon | Corriger la fiche de la personne : nom, langue, mosquée liée, notes ; 422 si un champ ne convient pas, 409 si la fiche a changé, saisie gardée | **Existe** (P1-T16d) |
| GET/POST | `/c/{number}/merge` | D2 (`CanMergeContacts`), 404 (GET) ou 403 (POST) sinon | Fusionner deux fiches : chercher l'autre (adresse ou numéro, toujours dans le corps), comparer, puis confirmer avec les deux fiches montrées ; 409 si l'une a changé | **Existe** (P1-T16b) |
| GET/POST | `/c/{number}/erase` | admin (D3, avec ré-authentification) | Effacer la personne d'une demande : ce qui part et ce qui reste, puis `store::erasure::erase` | **Existe** (P2-T8b2) |
| GET/POST | `/c/{number}/export` | admin (D3, avec ré-authentification pour cette personne) | Exporter les données de la personne d'une demande : ce que le fichier contient et ce qui reste, puis une archive `.zip` faite en mémoire (`store::contact_export`) | **Existe** (P2-T8b6) |
| GET/POST | `/admin/export` | owner (D21, avec ré-authentification pour ce geste), 404 sinon | Copie de toutes les données : où en est la dernière, puis la demande d'une neuve, que la tâche `copie_complete` écrit sur le serveur ; rien ne se télécharge ; 423 si une copie est en préparation ou prête, 503 sans `blob_dir` | **Existe** (P2-T13d) |
| GET/POST | `/admin/audit/export` | owner (D21, avec ré-authentification pour ce geste), 404 sinon | Exporter le journal d'audit : tout, ou ce qui suit le dernier fichier. Un fichier JSONL signé, fait en mémoire (32 Mio au plus, `X-Waqf-Complete` dit s'il va jusqu'au bout) ; 409 si la ligne de départ n'est plus au journal, 423 si un autre export est en cours, 10 par heure et par compte puis 429, 503 sans le secret `db_ro_password` | **Existe** (P2-T24) |
| POST | `/admin/export/remove` | owner (D21), 404 sinon | Supprimer la copie prête | **Existe** (P2-T13d) |
| GET | `/reports?weeks` | viewer (D15) ; tableau par agent : agent (les siens), admin (chacun) | Écran « Chiffres », 4 ou 13 semaines : les mêmes tableaux masqués que l'export, la dernière semaine d'abord, et un lien d'export par tableau ; 503 avec l'explication sans le secret `db_ro_password` | **Existe** (P2-T6b2) |
| GET | `/reports/csv?table&weeks&agent` | viewer (D15) ; tableau par agent : agent (les siens), admin (chacun) | Export CSV des chiffres de l'équipe, petits nombres masqués, lu au rôle `app_ro`, audité (`reports.exported`), 30 par heure et par compte puis 429 ; 503 sans le secret `db_ro_password` | **Existe** (P2-T6b1) |
| GET, POST | `/admin/routing` · `/admin/routing/teams` · `/{id}` · `/{id}/retire` | D17 | Page « Répartition » : équipes (nom, membres) ; `HX-Redirect` après un succès, 409 si la page est périmée ou le nom pris, 422 si le nom est refusé | **Existe** (P2-T25a) |
| GET, POST | `/admin/routing/rules` · `/new` · `/{id}` · `/{id}/up`, `down`, `on`, `off` | D17 | Règles des nouvelles demandes : destinations, priorité, ordre, couper ; mêmes réponses. `GET /admin/routing?channel=…&language=…&tag=…&product=…` dit quelle règle déciderait, et quelle priorité, sans rien écrire | **Existe** (P1-T13f, P2-T23) |
| GET | `/admin` | un droit de réglage au moins, sinon 404 | Page unique « Réglages » (P2-T36a) : chaque réglage par sujet, avec son état ; `?q=` filtre. **Existe** |
| GET, POST | `/admin/profiles`, `/admin/profiles/confirm` | D17 pour lire, D20 et clé pour appliquer | Profils de réglages (P2-T36b) : avant et après, puis répartition et accord d'une deuxième personne en une transaction. **Existe** |
| GET, POST | `/admin/role-rights`, `/admin/role-rights/confirm` | D20 (404 sinon), clé pour enregistrer | Droits de chaque rôle (P2-T39) : tableau, qui gagne et perd quoi, puis enregistrement et « Remettre comme avant » ; 409 si le tableau a changé depuis la saisie. **Existe** |
| GET, POST | `/admin/start` | D20 | Première mise en route (P2-T42a) : cinq étapes, passer, reprendre, fermer le guide ; aucun réglage écrit ici. **Existe** |
| GET, POST | `/admin/settings-file` · `/download` · `/review` · `/confirm` | D17 pour télécharger, D20 et clé pour reprendre | Fichier des réglages (P2-T42b, `kb::settings_file`, `store::service_settings::copy`) : `review` montre avant et après sans rien enregistrer ; `confirm` reprend tout en une transaction, 409 si un réglage a changé, 422 si le fichier est refusé. **Existe** |
| GET, POST | `/admin/updates`, `/admin/updates/confirm` | D17 pour lire, D20 et clé pour changer | Mises à jour (P2-T52b) : version en service, version qui attend, choix et heure ; rien ne s'installe depuis la page. **Existe** |
| GET/POST | `/admin/…` | un droit par page (SPEC §0) | Administration | **Existe** pour `/admin/tags` (D6), `/admin/emails` (D23), `/admin/gaps` (D23, P2-T10c), `/admin/settings` (D17 ; répartition des demandes : `/admin/settings/routing`, suite d'une demande fermée : `/admin/settings/follow-ups` ; rappels et seuils : `/admin/settings/reminders` ; durées de pause : `/admin/settings/pauses` ; clôture et conservation : D20 avec ré-authentification, `/admin/settings/lasting` ; protections du bot : D20 avec ré-authentification, `/admin/settings/bot`, annulation D17, `/admin/settings/bot/cancel`), `/admin/organisation` (D17, P2-T34 ; nom : `/admin/organisation/tool-name` ; fuseau : `/admin/organisation/time-zone` ; horaires de l'équipe : `/admin/organisation/team-hours`, P2-T32c), boîtes mail (`/admin/mailboxes`, `/edit`, `/confirm`, `/test`), durée des connexions (`/admin/sessions`), signature (`/admin/settings/signature`), logo, couleur et langues (`/admin/organisation/logo`, `/accent`, `/languages`), IA (`/admin/ai/topics`, `/admin/ai/sandbox`, `/admin/ai/service/confirm`, `/admin/ai/service/test`), `/admin/sending` (D17 ; envoyer plus d'emails : D20, P2-T37b), `/admin/links` (sites autorisés dans les réponses et le bot ; D17 pour lire, D20 avec ré-authentification pour changer, `/admin/links/confirm`, P2-T37c), `/admin/public` (centre d'aide, bot et formulaire de contact ; D17, ouvrir au public : propriétaire, D20 ; P2-T37a), `/admin/catalogue` (produits, plateformes et thèmes ; D17, P2-T33), `/admin/ai` (brouillons de l'IA ; D17 pour lire, D20 avec ré-authentification pour changer, `/admin/ai/confirm`, P6-T5b2d) et `/admin/team` (D16 ; gestes avec ré-authentification) ; le reste **Prévu** (P2-T8a) |
| GET | `/{lang}` · `/{lang}/{collection}` · `/{lang}/{collection}/{slug}` | public, 404 si le centre d'aide est éteint (défaut) | Centre d'aide : accueil, collection, article en ligne ; ni cookie ni script, 120 pages par minute et par IP (1 200 par réseau), 4 lectures publiques de la base à la fois (503 au-delà), `ETag`, 5 min de cache ; accueil et collection gardés 10 s en mémoire | **Existe** (P4-T2a, P4-T2b) |
| GET | `/{lang}/search?q=` | public, 404 si le centre d'aide est éteint ou sans article en ligne dans la langue | Recherche : tous les mots (100 caractères au plus), 20 réponses au plus, titres d'abord ; même limite que les pages, 2 recherches à la fois ; `no-store`, jamais référencée, mots jamais au journal | **Existe** (P4-T2b) |
| GET/POST | `/{lang}/{collection}/{slug}/avis` | public, 404 si le centre d'aide est éteint ; envoi : même origine exigée (403), article en ligne (404) ; hors CSRF (ni cookie ni session) | Avis « Cette page vous a-t-elle aidé ? » : corps de 8 Kio au plus, 10 par heure et par IP (100 par réseau, 429), puis 303 vers un remerciement `no-store` et `noindex` | **Existe** (P4-T2c) |
| GET | `/sitemap.xml` | public, 404 sauf si le centre d'aide est public | Accueils, collections et articles en ligne, avec leurs langues ; 8 Mio au plus, gardé 10 s en mémoire | **Existe** (P4-T2b) |
| GET | `/manifest.webmanifest` · `/offline` · `/sw.js` | public | L'outil installé sur un téléphone (P2-T12c, `web::installable`) : manifeste, page « pas de connexion », service worker qui ne garde que cette page et ses deux feuilles de style ; sans base, sans cookie posé, `no-cache` | **Existe** |
| GET | `/robots.txt` | public | Tout interdit sauf si le centre d'aide est public ; ne nomme aucune adresse de l'outil | **Existe** (P4-T2b) |
| GET | `/privacy/{lang}` | public, 404 tant que `/admin/organisation` n'est pas remplie | Politique de confidentialité (FR, AR, EN), même centre d'aide éteint ; ni cookie ni script, mêmes limites que ses pages, `no-store`, `noindex` | **Existe** (P2-T34) |
| GET | `/media/{id}` | public si une page en ligne la montre et si le centre d'aide est allumé, ou si la version en marche du bot la montre ; sinon D13 ou D10 ; sinon 404 | Copie PNG d'une image d'article ou du bot ; 600 par minute et par IP (6 000 par réseau), 8 envois à la fois pour le public dont 4 par réseau, 4 de plus pour l'aperçu de l'équipe, coupés après 30 s (503 au-delà) | **Existe** (P4-T2a1) |
| GET | `/logo/{version}` | public, 404 sauf pour le logo en service | Logo de l'organisation (P2-T35b, `web::logo`) : copie PNG enfermée, gardée 5 min, mêmes limites par IP que `/media` | **Existe** (P2-T35b) |
| GET | `/w/v1/home?lang&page&channel` | public ; cadre permis aux sites réglés seulement | Accueil du cadre (P3-T5), ouvert par le bouton : bulletins servis, recherche (centre d'aide allumé et un article en ligne dans la langue), « Poser une question » (bot en marche, P5-T4c1 ; la page et le canal déclarés lui sont passés), lien vers le formulaire, « Suivre ma demande ». Lecture gardée `HELP_LISTS_KEPT` ; base muette : page sans recherche, ni bulletin, ni bot. 404 sans formulaire ouvert | **Existe**, éteinte (P3-T5) |
| GET | `/w/v1/form?lang` | public ; cadre permis aux sites réglés seulement | Page du formulaire (FR, AR, EN), gardée 10 s, avec les produits du catalogue lus en base (P3-T3c2 ; base muette : sans ce champ), `no-store`, `noindex`, CSP propre ; 404 sans formulaire ouvert | **Existe**, éteinte (P3-T2a) |
| GET | `/w/v1/challenge` | public, notre page seulement (`Origin`, `Sec-Fetch-Site`), sans cookie ni session | Nouveau défi de preuve de travail (`challenge`, `bits`) ; 404 sans formulaire ouvert | **Existe**, éteint (P3-T1d1) |
| POST | `/w/v1/conversations` | pareil ; en-tête `Idempotency-Key` | Crée une demande du formulaire (JSON ; avec des fichiers, `files` les annonce, nom et taille, et leurs contenus suivent un retour à la ligne, bout à bout ; P3-T3d ; `from` : parcours du bot suivi, écarté en silence s'il est forgé ou périmé, P5-T4c2 ; `path` et `answers` : sorties prises et réponses au bot, gardées avec la demande après contrôle, jamais un motif de refus, P5-T15d) : 202 et un texte, jamais un identifiant ni un jeton ; sinon un code (`error`) et un texte dans la langue d'`Accept-Language` | **Existe**, éteint (P3-T1d1) |
| POST | `/w/v1/entries` | pareil ; en-tête `Idempotency-Key` | Range les réponses au bot dans une liste sans demande (P5-T16b, `web::bot_entry`) : JSON, `from` (version et bloc), `path`, `answers`, sans email ni fichier ; compteurs à part ; 202, 409 `unlisted` si la version suivie n'explique pas l'envoi ou si la liste est archivée depuis plus de 24 h, 409 `list_full` si elle est pleine. 404 sans formulaire ouvert | **Existe**, éteint |
| GET | `/w/v1/bulletins?lang&product` | public | Widget | **Prévu** (P3-T1, P4-T4) |
| GET | `/w/v1/search?q&lang` | public | Widget | **Prévu** (P3-T1) |
| GET | `/w/v1/bot?lang&page&channel` | public ; cadre permis aux sites réglés seulement | Parcours du bot (BOT §3 et §9) : tous ses écrans dans une page, un seul visible, le formulaire en dernier (P5-T15c) ; ni session, ni paramètre de version ; `no-store`, CSP du formulaire. Les cartes d'articles se relisent à part (`web::bot_cards`, P5-T15g) : sans elles, le reste se montre. Sans bot à montrer (arrêt, erreur, version refusée, trop de visites) : vers `/w/v1/form` ; 404 sans formulaire ouvert | **Existe**, éteint : bot d'exemple (P5-T4a) ou version en marche (P5-T4b) |
| GET | `/demo?lang` | public | Démonstration du site d'essai (P5-T4d, BOT §9) : un site fictif et le bouton d'aide ; aucun autre site ne la montre dans un cadre. Ouvert depuis elle, `/w/v1/form` rend une page sans champ ni envoi. 404 sans formulaire ouvert et `bot_source = "example"` | **Existe**, éteint |
| POST | `/w/v1/bot/events` | public, notre page seulement (`Origin`), sans cookie ni session | Chiffres anonymes du bot (P5-T8a, `web::bot_events`, BOT §11) : JSON, `version`, `lang`, `channel`, `events` (20 au plus, 4 Kio) ; 60 envois par IP et 600 par réseau en 10 min ; toujours 204 sans corps, que l'envoi compte ou non. 404 sans `widget_enabled` | **Existe**, éteint : ne compte que la version en marche |
| POST | `/w/v1/bot/step` | public | Pas suivant calculé par le serveur, pour l'IA seulement (le bot à boutons suit la table) | **Prévu** (P7-T1) |
| GET/POST | `/w/v1/track/{token}` | public, le jeton du lien pour seul secret ; `POST` depuis notre origine seulement | Suivi : lire ne change rien ; `do=confirm`, `do=disown`, `do=reply` ; lien inconnu, échu ou révoqué : même 404 | **Existe**, éteint (P3-T3b) |

Existent en plus de ce tableau : `/parole`, `/c/{number}/files…`, `/c/{number}/preview`, `/invitation/…`, `/login/recovery`, `/passkeys…`, `/reauth…`, `/recovery-codes`, `/sessions/others`, `/c/{number}/m/{message}/html`, `/c/{number}/a/{id}` (+ `/original`), `/static/…`, `/healthz`, `/readyz`, `/tasksz`.

## 10. Configuration

- **Existe** — Fichier `config.toml` (non secret) + variables d'environnement ou fichiers systemd `LoadCredential` pour les secrets.
  Clés de `config.toml` : `listen` (adresse et port), `public_origin` (origine seule, comparée à l'en-tête `Origin` ; `https`, sauf `localhost`, `127.0.0.1` et `[::1]`), `client_ip` (sans valeur par défaut : `proxy`, l'en-tête `X-Waqf-Client-Ip` que Caddy écrase toujours, aucun autre en-tête n'étant lu ; ou `peer`, l'adresse de la socket, admis seulement pour une origine locale), `log_level` (`error`, `warn`, `info`, `debug`), `database_url` (sans mot de passe ; secret facultatif `db_password`, lu comme `csrf_key` ; socket Unix `postgres:///base?host=/chemin&user=app_rw` ou boucle locale seulement, jamais en clair sur un réseau ; `app migrate` y prend l'hôte et la base, se connecte en `migrator` avec le secret facultatif `migrator_password`, et `app migrate --bootstrap <rôle>` avec `superuser_password`),
  `conversation_prefix` (préfixe des numéros de conversation, 1 à 5 lettres majuscules ASCII, `WS` pour Waqf Support, ADR 0014 ; à fixer avant la mise en service et à ne plus changer ensuite, sinon les numéros déjà
  communiqués aux contacts et les réponses par email qui les citent ne seraient plus reconnus), `blob_dir` (facultative : dossier du brut des
  emails, exigé dès qu'une boîte est activée ; au démarrage, chaque boîte activée doit avoir un secret `mailbox-…` valide dans `$CREDENTIALS_DIRECTORY`
  et `blob_dir` ne rien ouvrir aux « autres », sinon le démarrage est refusé, P1-T2) et `send_replies` (facultative ; absente, l'écran décide, `false` est un verrou qu'il ne lève pas, `true` la valeur de départ, P2-T37b ; à `true`, le démarrage exige `$CREDENTIALS_DIRECTORY` et le secret `reply_key`, sans attendre la base : absente, le service démarre, `/readyz` répond 503 et l'envoi reprend avec elle, P1-T9b3) et `canary` (facultative, `false` par défaut : email canari horaire de chaque boîte activée ; à `true`, le démarrage exige `$CREDENTIALS_DIRECTORY`, P2-T17) et `audit_anchor_to` (facultative : adresse qui reçoit l'empreinte quotidienne du journal d'audit ; présente, le démarrage exige `$CREDENTIALS_DIRECTORY`, et la tâche lit le journal avec le rôle `app_ro`, secret `db_ro_password`, P2-T18). Autres clés facultatives, décrites dans `crates/app/src/main.rs` et OPERATIONS : `render_dir`, `auto_close`, `auto_resolve_hours`, `auto_close_hours`, `[sla.…]`, `allowed_links` (valeur de départ : l'écran décide ensuite, P2-T37c), `reply_cancel_secs`, et, écrites par le chart seul, `cluster` (espace de noms et Secret, pour les commandes montrées à l'écran, P2-T53d) et `updates_file` (liste des versions à relire, P2-T53e). Toute autre clé absente, inconnue ou invalide est une erreur. Exemple : `deploy/dev/config.toml`. Secret `csrf_key` (au moins 32 octets en hexadécimal) : fichier
  `$CREDENTIALS_DIRECTORY/csrf_key` (exigé dès que `$CREDENTIALS_DIRECTORY` est défini, 4 Kio au plus), sinon, en développement, variable `WAQF_CSRF_KEY`. Secret `ip_hash_key`, lu de la même façon : clé de l'empreinte HMAC-SHA-256 des IP (IPv6 comptée par /64), seule forme sous laquelle une IP est gardée (limitation des tentatives, audit).
- **Existe** — Réglages de l'organisation **en base**, lus à chaud (`service_settings`, migrations 0110 à 0122, `store::service_settings::Live`) : délais, objectifs, conservation, signatures, répartition, fiche de l'association ; `team_settings` pour la langue d'origine des réponses. La table `settings` (migration 0001) ne sert à rien d'autre qu'à l'export complet, vide.
- **Prévu** — Le reste des règles de l'organisation, aujourd'hui dans le fichier ou dans le code (ADR 0028, P2-T35 à P2-T42) : le fichier ne garde que ce qu'il faut pour démarrer.
- **Prévu** — Drapeaux de fonctionnalité (le centre d'aide et le formulaire s'allument à l'écran depuis P2-T37a, les réponses, les accusés et le canari depuis P2-T37b) : `ai.assist.enabled`, `ai.answer.enabled`, `ai.answer.shadow_only`, `imap.<boîte>.enabled` (réception), `imap.<boîte>.send_enabled` (envoi ; `false` pendant la marche parallèle).

## 11. Observabilité

- **Existe** — `tracing` en JSON (stdout), avec identifiants de corrélation (`request_id`, `conversation_id`), **sans contenu de message**.
- **Prévu** — `/metrics` (réseau interne ; aucune tâche du PLAN ne le nomme) : messages reçus et envoyés, outbox (en attente, morts), latence, erreurs IMAP, coût LLM du jour, taux d'abstention.
- **Existe** — Contrôle de santé `/healthz` (processus), `/readyz` (base et rôle connecté depuis P0-T9b) et `/tasksz` (boucles de fond, P1-T18b ; ces deux derniers fermés au public par Caddy). **Prévu** — IMAP et espace disque dans `/readyz`.
