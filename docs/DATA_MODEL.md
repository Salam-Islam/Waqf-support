# DATA_MODEL — schéma PostgreSQL 18

> **Comment lire ce document.** Il décrit le schéma cible, mais toutes les tables n'existent pas. Chaque table porte une ligne « État » :
> - **Existe** : créée par une migration de `crates/store/migrations/` au 9 déc. 2026 (numéro indiqué). Les migrations font foi sur les colonnes : en cas d'écart, c'est la migration qui a raison.
> - **Prévu** : aucune migration ne la crée ; la tâche de `docs/PLAN.md` qui la livre est indiquée, par ex. « Prévu (P4-T1) ».
>
> Tables **Prévues** (1) : `ai_feedback`. L'avis des visiteurs sur un article, un temps prévu sous le nom `kb_feedback`, **Existe** : `article_feedback`. Table **existante mais jamais lue ni écrite par le code** : `settings`
> (créée par 0001 en avance).
> L'extension `pg_trgm` **Existe** (migration 0065, P2-T5b, créée par `migrator`, extension de confiance) ; `unaccent` n'est plus prévue (la fonction `search_normalize`, migration 0062, **Existe** et retire les accents ; ADR 0023). Extensions créées : `citext` et `pg_trgm`. Le type `kb_status` **Existe** (0096). Le type `kb_authority` **Existe** (0099). Le type `bulletin_status` **Existe** (0127). Dans la liste d'effacement RGPD, les lignes sur des tables **Prévues** sont donc aussi **Prévues**.

Règles :
- Les migrations sont gérées par `sqlx migrate`, numérotées, **jamais modifiées après fusion**. Une évolution suit le schéma *expand → migrate → contract* : 3 migrations, aucune interruption de service.
- Identifiants `uuid` en `uuidv7()` (natif PG 18). Horodatages `timestamptz`. Textes `text`, emails `citext`.
- Les invariants marqués **[DB]** sont garantis par une contrainte SQL. Ceux marqués **[DOM]** sont garantis par `domain` et testés.
- Rôles PostgreSQL : `app_rw` (application), `app_ro` (rapports), `audit_writer` (exécute `audit_append` : SELECT et INSERT sur `audit_log`), `audit_owner` (possède le schéma `audit`, personne n'en est membre), `migrator`.
  Créés par les migrations (0001, et 0003 pour `audit_owner`) s'ils manquent, sans mot de passe (posé hors dépôt) ; `audit_writer` et `audit_owner` ne peuvent pas se connecter.
  `migrator` possède les tables : lui seul peut les modifier ou les supprimer. `app_rw` n'a que des droits sur les données
  (ni `CREATE` sur le schéma, ni `TRUNCATE`, `REFERENCES`, `TRIGGER`, `MAINTAIN`) ; il ne supprime que ce qui doit l'être
  (sessions, invitations, passkeys, codes, équipes, paramètres, `contact_emails` pour l'effacement RGPD), jamais un agent, un contact,
  une conversation, un message ni un événement ; `conversation_events` est en ajout seul ; dans `conversations`, `id`, `number`
  (toujours tiré de la séquence), `channel` et `created_at` ne changent jamais ; dans `messages`, seuls `delivery`, `language` et le corps changent.
  `app_ro` (rapports) : **liste blanche explicite, jamais de donnée personnelle ni d'empreinte de secret** (`agents`, `teams`,
  `team_members`, `settings`, `conversation_events`, et les colonnes de `conversations` sauf `subject` et `attributes`).
  Chaque droit est accordé explicitement (aucun droit par défaut) ; la matrice exacte est vérifiée par `ac_p0_t5b_grants_match_matrix`.
  Sur `agent_invitations`, `app_rw` ne peut modifier que `used_at` (migration 0004, P0-T8a).
- Migrations dans `crates/store/migrations/`. Base de dev et de test : `deploy/dev/compose.yaml` (`just db-up`, `just db-reset`).
- Collation : fournisseur intégré `PG_UNICODE_FAST`, encodage UTF-8, pour toutes les bases (ADR 0013). Le tri par défaut suit les points de code ;
  un tri montré à une personne utilise une collation ICU explicite. Index sur `lower()`, `casefold()` ou `citext` à reconstruire après une montée majeure.

```sql
-- ===== Extensions =====
-- État : `citext` Existe (0001) ; `pg_trgm` Existe (0065) ; `unaccent` remplacé par search_normalize (0062, Existe).
CREATE EXTENSION IF NOT EXISTS citext;
CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- Forme de recherche (P2-T5a, SPEC F-SEARCH-1). État : Existe (migration 0062). Même sortie que domain::search::normalize
-- (test de comparaison) ; IMMUTABLE pour les colonnes générées et l'index de P2-T5b ; EXECUTE pour app_rw seulement.
CREATE FUNCTION search_normalize(input text) RETURNS text LANGUAGE plpgsql IMMUTABLE STRICT PARALLEL SAFE
-- s := regexp_replace(lower(input COLLATE pg_unicode_fast), '<signes et invisibles>', '', 'g') ;
-- puis, pour chaque écriture (Latin-1, Latin étendu A, lettres arabes, chiffres, sigma), translate(s, <de>, <vers>)
-- seulement si s contient une de ses lettres ; enfin chaque suite de blancs devient une espace.
-- Formes stockées (Existe, 0062) : colonnes générées, recalculées par la base à chaque écriture de la source.
--   conversations.subject_search  text GENERATED ALWAYS AS (search_normalize(subject)) STORED
--   contacts.name_search          text GENERATED ALWAYS AS (search_normalize(display_name)) STORED
--   contact_emails.email_search   text GENERATED ALWAYS AS (search_normalize(email::text)) STORED
--   messages.body_search          text GENERATED ALWAYS AS (search_normalize(body_text)) STORED

-- Index de recherche (P2-T5b, SPEC F-SEARCH-1, ADR 0023). État : Existe (migration 0065). Servent `LIKE '%…%'`.
CREATE INDEX conversations_subject_trgm_idx ON conversations USING gin (subject_search gin_trgm_ops);
CREATE INDEX contacts_name_trgm_idx ON contacts USING gin (name_search gin_trgm_ops);
CREATE INDEX contact_emails_email_trgm_idx ON contact_emails USING gin (email_search gin_trgm_ops);
CREATE INDEX messages_body_trgm_idx ON messages USING gin (body_search gin_trgm_ops);
-- Réglage de la base (0065) : ALTER DATABASE <base> SET jit = off.

-- ===== Agents et authentification =====
CREATE TYPE agent_role AS ENUM ('admin','agent','kb_editor','viewer','owner');   -- 'owner' : migration 0048

-- État : Existe (migration 0001).
CREATE TABLE agents (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  email         citext NOT NULL UNIQUE,
  display_name  text   NOT NULL CHECK (length(display_name) BETWEEN 1 AND 80),
  role          agent_role NOT NULL,
  locale        text   NOT NULL DEFAULT 'fr' CHECK (locale IN ('fr','ar','en')), -- aucun écran ne l'écrit ; `fr` : pas un choix, les emails suivent la langue par défaut (P2-T41)
  available     boolean NOT NULL DEFAULT true,   -- P1-T13a : faux = en absence (choix de l'agent, pour lui seul)
  disabled_at   timestamptz,
  created_at    timestamptz NOT NULL DEFAULT now(),
  -- P2-T12f1 (0118) : avis de demande refusés par email (F-NOTIF-2) ; seuls les quatre réglables sont admis.
  muted_notices text[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(muted_notices) <= 4 AND muted_notices <@ ARRAY['conversation_mentioned',
      'conversation_assigned', 'conversation_reply_failed', 'conversation_sla_warning']),
  -- P2-T12f2 (0162) : heures calmes, à l'heure du fuseau ; les trois ensemble ou aucune ; 16 h au plus. Le fuseau est vérifié à
  -- l'enregistrement ; un nom que PostgreSQL ne connaît plus ne retient rien.
  quiet_from    time,
  quiet_until   time,
  quiet_zone    text CHECK (length(quiet_zone) BETWEEN 1 AND 64),
  -- P2-T12d (0166) : résumé quotidien des mentions et assignations, à cette heure dans ce fuseau ; les deux ou aucune.
  digest_at     time,
  digest_zone   text CHECK (length(digest_zone) BETWEEN 1 AND 64),
  -- P5-T3c (0133, G6) : création, clé d'accès ajoutée, code de secours utilisé, rôle changé ou droit en plus coché ;
  -- bloque les gestes du bot à clé d'accès (store::bot_key). N'avance que vers l'avant.
  security_changed_at timestamptz NOT NULL DEFAULT now(),
  bot_stopped_at timestamptz   -- P5-T3c (0134, V4) : dernier arrêt du bot par ce compte ; le suivant en 24 h exige sa clé
);
-- [DOM] au moins un admin actif : vérifié dans la commande DisableAgent/ChangeRole + test.

-- État : Existe (P5-T14b, migrations 0048 et 0049 ; ADR 0020, SPEC §0). agent_role a la valeur 'owner' (propriétaire).
--   Une invitation 'owner' n'existe que sans créateur (commande du serveur, G9) ; une invitation sans créateur reste
--   réservée à 'admin' ou 'owner' ; agent_invitation_acceptable compte le propriétaire comme un administrateur, et
--   n'accepte une invitation au rôle 'admin' que si son créateur est encore propriétaire (migration 0051, G10).
--   Existe (P5-T14d1b, migration 0050) : les comptes 'kb_editor' actifs sont devenus 'agent' avec bot_edit, bot_publish,
--   kb_edit, kb_publish, sans date de fin (granted_by NULL) ; désactivés, 'agent' sans droit en plus ; les invitations
--   ouvertes 'kb_editor' sont devenues 'agent'. Contraintes agents_no_kb_editor et agent_invitations_no_kb_editor
--   (NOT VALID : l'historique des invitations utilisées reste) : la valeur reste dans le type (PostgreSQL ne retire pas
--   une valeur d'énumération) mais ne se donne plus. Commande du serveur (P5-T14b2, store::owners) : nomme ou retire un propriétaire,
--   refuse de retirer le dernier actif ; l'invitation du premier compte porte 'owner'.
--   Les droits d'une personne ne sont jamais stockés : domain::rights les calcule à partir du rôle, de role_rights et des lignes ci-dessous
--   (store::agents::grants les relit ; store::sessions::find les lit avec la session, P5-T14c1 ; une combinaison
--   refusée par le domaine, comme un droit en plus sur un non-agent, refuse la session entière).
CREATE TYPE agent_grant AS ENUM ('bot_edit','bot_publish','bot_resume','kb_edit','kb_publish',
                                 'shared_macros','tag_catalog','bulk_reply');   -- D10, D11, D12, D13, D14, D5, D6, D24
CREATE TABLE agent_grants (
  agent_id    uuid NOT NULL REFERENCES agents(id),
  grant_name  agent_grant NOT NULL,
  granted_by  uuid REFERENCES agents(id) CHECK (granted_by IS DISTINCT FROM agent_id),  -- G8 : jamais sur soi ;
                                                  -- NULL seulement pour la conversion des comptes kb_editor (P5-T14d)
  granted_at  timestamptz NOT NULL,
  ends_at     timestamptz,  -- [DB] seulement bot_publish et bot_resume, de 24 à 2 160 heures après granted_at
  PRIMARY KEY (agent_id, grant_name)
);
-- app_rw : SELECT, INSERT, DELETE (un droit se donne ou se retire, jamais modifié en place).
-- [DOM] seulement sur un compte de rôle 'agent' ; bot_publish exige bot_edit, kb_publish exige kb_edit ; un retrait supprime
-- la ligne. Chaque ajout, retrait ou changement de rôle : audit + email (outbox) dans la même transaction (G5, P5-T14c2 et d).
-- Remplace bot_delegations (ancienne P5-T13).

-- Tableau des droits de l'agent et de l'administrateur (migration 0186, P2-T39, store::role_rights, domain::role_rights) : une seule ligne.
CREATE TABLE role_rights (
  singleton         boolean PRIMARY KEY DEFAULT true CHECK (singleton),
  version           bigint NOT NULL DEFAULT 0,       -- 0 : jamais réglé, valeurs de départ de domain::role_rights
  agent_rights      text[] NOT NULL,                 -- [DB] inclus dans admin_rights ; bot_publish exige bot_edit, kb_publish exige kb_edit
  admin_rights      text[] NOT NULL,                 -- [DB] parmi les 14 noms réglables, jamais D19 à D21
  wait_hours        integer,                         -- vide : aucune attente ; sinon 1 à 168
  next_agent_rights text[], next_admin_rights text[], next_wait_hours integer,
  next_at           timestamptz                      -- à cette date, next_* remplace les valeurs ci-dessus
);
-- app_rw : SELECT et UPDATE (sauf la clé) ; ni INSERT ni DELETE. Une ligne illisible refuse tout le monde.
-- agent_invitation_acceptable la lit : un lien ne vaut que si son auteur a encore D16.

-- État : Existe (migration 0001, modifiée par 0004 à 0006 et 0049).
CREATE TABLE agent_invitations (
  token_hash  bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),  -- [DB] SHA-256 du jeton (jamais le jeton en clair)
  email       citext NOT NULL,
  role        agent_role NOT NULL,
  created_by  uuid REFERENCES agents(id),         -- NULL : invitation du premier compte, propriétaire (`app bootstrap-admin`, migration 0005, 0049)
  expires_at  timestamptz NOT NULL,
  used_at     timestamptz,
  CHECK (role <> 'owner' OR created_by IS NULL),                    -- G9 (0049)
  CHECK (created_by IS NOT NULL OR role IN ('admin', 'owner'))      -- 0005, élargie par 0049
);
-- Règle d'acceptation écrite une seule fois : fonction agent_invitation_acceptable(invitation, instant), STABLE, search_path figé,
-- EXECUTE pour app_rw seul (migration 0006) : ni utilisée ni expirée, et créateur admin ou propriétaire actif (0049), propriétaire pour une invitation d'admin (0051), ou, sans créateur, aucun agent.
CREATE UNIQUE INDEX agent_invitations_one_bootstrap_used ON agent_invitations ((created_by IS NULL))
  WHERE created_by IS NULL AND used_at IS NOT NULL;     -- une seule invitation sans créateur utilisée (migration 0005)

-- État : Existe (migration 0001, modifiée par 0008).
CREATE TABLE agent_passkeys (
  credential_id bytea PRIMARY KEY,
  agent_id      uuid NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  passkey_json  jsonb NOT NULL,                   -- sérialisation webauthn-rs
  label         text NOT NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  last_used_at  timestamptz
);
-- Migration 0008 (P0-T8b2a) : app_rw ne modifie que passkey_json (compteur de signatures) et last_used_at.

-- État : Existe (migration 0001, modifiée par 0009).
CREATE TABLE agent_recovery_codes (
  agent_id   uuid NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  code_hash  bytea NOT NULL CHECK (octet_length(code_hash) = 32),  -- [DB] SHA-256 du code (code aléatoire de 128 bits : pas de hachage lent)
  used_at    timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),  -- migration 0009 : émission de la série
  PRIMARY KEY (agent_id, code_hash)
);
-- Migration 0009 (P0-T8b3a) : app_rw ne modifie que used_at ; régénérer supprime puis réinsère toute la série.
-- Un lien de remise à zéro (`app agent-reset`, `store::access_reset`) est une ligne de cette table, seule après la commande : empreinte
-- calculée avec un préfixe à elle et marquée (8 premiers octets `reset\0\0\0`), refusée 1 h après created_at
-- (`limits::ACCESS_RESET_VALIDITY`), effacée quand le compte est désactivé. Un code de la série n'expire pas.

-- État : Existe (migration 0001, modifiée par 0007, 0009 à 0011).
CREATE TABLE sessions (
  id_hash      bytea PRIMARY KEY CHECK (octet_length(id_hash) = 32),  -- [DB] SHA-256 de l'identifiant de session
  agent_id     uuid NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_seen_at timestamptz NOT NULL DEFAULT now(),
  expires_at   timestamptz NOT NULL,              -- max 7 jours
  user_agent   text,                              -- jamais rempli tant qu'aucun écran ne le montre (P0-T8b4a)
  revoked_at   timestamptz,
  kind         text NOT NULL DEFAULT 'full' CHECK (kind IN ('full', 'recovery')),  -- migration 0009
  reauth_at    timestamptz CHECK (kind = 'full' OR reauth_at IS NULL),  -- migration 0010 : passkey signée, sur la session neuve qui remplace celle qui a signé (H1) ; 5 min, consommée par l'action sensible
  reauth_token_hash bytea CHECK (octet_length(reauth_token_hash) = 32),  -- migration 0011 : SHA-256 du jeton à usage unique et de l'action visée ; posé et remis à NULL avec reauth_at
  CHECK (expires_at <= created_at + interval '7 days'),  -- [DB] migration 0007
  CHECK (kind = 'full' OR expires_at <= created_at + interval '15 minutes')  -- [DB] migration 0009
);
-- Règle d'usage écrite une seule fois : fonction session_usable(session, instant), STABLE, search_path figé, EXECUTE pour
-- app_rw seul (migrations 0007 et 0172) : ni révoquée, ni expirée, moins de 12 h d'inactivité et de 7 jours, ou les durées plus
-- courtes de `service_settings` ; la durée totale se compte depuis `expires_at` (connexion + 7 jours), que garde une session
-- neuve après ré-authentification. `session_usable_under` : la même règle pour des durées données (confirmation). app_rw ne met à jour que
-- last_seen_at, revoked_at, reauth_at (0010) et reauth_token_hash (0011). Index des sessions ouvertes par agent. Déclencheur : désactiver un agent révoque ses sessions.
-- Conservation (`ACCESS_TRACE_KEEP`, tâche `purge_acces`) : une session expirée ou révoquée est supprimée 30 jours après sa fin, sauf la
-- dernière vue de chaque compte (dernière activité, page « Équipe ») ; une invitation, utilisée ou non, 30 jours après son expiration.
-- Une session 'recovery' (code de récupération, 15 min) ne sert qu'à ajouter une passkey : `authn` la refuse ailleurs.

-- État : Existe (migrations 0001 et 0124, P2-T25a, `store::teams`). Destinations d'une règle de répartition (F-COLLAB-6).
CREATE TABLE teams (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  name       text NOT NULL CHECK (name ~ '^[^[:cntrl:]]{1,60}$'),
  version    bigint NOT NULL DEFAULT 1,              -- refuse l'enregistrement d'une page périmée
  retired_at timestamptz                             -- retirée : sans membre, son nom est libre
);
CREATE UNIQUE INDEX teams_active_name ON teams (lower(name)) WHERE retired_at IS NULL;
-- État : Existe (migration 0001). Membres : des agents assignables quand on les choisit ; relus à chaque répartition.
CREATE TABLE team_members (team_id uuid REFERENCES teams(id) ON DELETE CASCADE,
                           agent_id uuid REFERENCES agents(id) ON DELETE CASCADE,
                           PRIMARY KEY (team_id, agent_id));

-- ===== Contacts =====
-- État : Existe (migration 0002).
CREATE TABLE contacts (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  display_name  text,
  locale        text,                             -- fr, ar, en, … : code de langue seul (0091, `^[a-z]{2,3}$`), gardé à l'effacement
  mosque_ref    text,                             -- identifiant externe, facultatif
  notes         text,
  merged_into   uuid REFERENCES contacts(id) CHECK (merged_into <> id),  -- [DB] 0187 : fiche rangée dans une autre (lien de suivi, P3-T3a ; fusion, P1-T16b)
  unverified_email citext,                        -- contact provisoire du widget (SPEC F-WIDGET-4b) : email pas encore confirmé
  erased_at     timestamptz,                      -- RGPD : si non nul, plus aucune donnée personnelle
  created_at    timestamptz NOT NULL DEFAULT now(),
  former_names  text[] NOT NULL DEFAULT '{}' CHECK (cardinality(former_names) <= 10),  -- [DB] 0192 : noms d'avant une correction (P1-T16d), masqués avant l'IA, exportés ; vidés à l'effacement (`contacts_forget_former_names`)
  CHECK (erased_at IS NULL OR (display_name IS NULL AND notes IS NULL AND mosque_ref IS NULL AND unverified_email IS NULL))  -- [DB]
);
CREATE INDEX ON contacts (unverified_email) WHERE unverified_email IS NOT NULL;  -- 0034 : historique d'une adresse (P1-T15)
CREATE INDEX ON contacts (merged_into) WHERE merged_into IS NOT NULL;  -- 0187
-- [DB] fiche rangée : aucune demande ne s'y attache (`conversations_not_merged`, 0187). [DOM] `store::contact_merge` : ni adresse,
--   ni demande, un seul saut jusqu'à la fiche gardée ; elle reste l'auteur de ses anciens messages et garde son nom.
-- [DOM] un contact provisoire (unverified_email non nul) n'a aucune ligne dans contact_emails : il ne touche pas la fiche existante du même email.

CREATE TYPE email_status AS ENUM ('unverified','verified','bouncing');
-- État : Existe (migration 0002, index ajouté par 0032).
CREATE TABLE contact_emails (
  email       citext PRIMARY KEY,                 -- [DB] une adresse = un contact
  contact_id  uuid NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
  status      email_status NOT NULL DEFAULT 'unverified',
  created_at  timestamptz NOT NULL DEFAULT now(),
  bounced_at  timestamptz,                        -- 0115 (P2-T27) : date de l'échec, NULL sinon
  bounced_was_verified boolean NOT NULL DEFAULT false, -- 0115 : l'état à rendre quand l'échec est levé
  CHECK (bounced_at IS NULL OR status = 'bouncing')
);
CREATE INDEX ON contact_emails (contact_id);        -- 0032 : adresse d'un contact, lue par chaque écran (P2-T20)

-- ===== Boîtes mail connectées =====
-- État : Existe (migration 0002, modifiée par 0012, 0014, 0018, 0020, 0064, 0156, 0193).
CREATE TABLE mailboxes (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  address       citext NOT NULL UNIQUE,           -- ex. support@…
  reply_domain  text NOT NULL,                    -- domaine des adresses de réponse signées
  imap_host     text NOT NULL, imap_port int NOT NULL CHECK (imap_port BETWEEN 1 AND 65535),
  smtp_host     text NOT NULL, smtp_port int NOT NULL CHECK (smtp_port BETWEEN 1 AND 65535),
  secret_ref    text NOT NULL CHECK (secret_ref ~ '^mailbox-[a-z0-9_-][a-z0-9_.-]{0,55}$'),  -- [DB] nom du secret, jamais le secret ; toujours « mailbox-… » (jamais csrf_key, db_password…), jamais « .. » (0012, = SecretName)
  smtp_user     text CHECK (smtp_user ~ '^[!-~]{1,255}$'),  -- 0156 (P2-T38a) : identifiant d'un fournisseur d'envoi séparé ; NULL : l'adresse de la boîte
  smtp_secret_ref text CHECK (smtp_secret_ref ~ '^mailbox-[a-z0-9_-][a-z0-9_.-]{0,55}$'),  -- 0156 : nom du secret d'envoi, même règle que secret_ref ; NULL : secret_ref
  CHECK ((smtp_user IS NULL AND smtp_secret_ref IS NULL) OR (smtp_user IS NOT NULL AND smtp_secret_ref IS NOT NULL AND smtp_secret_ref <> secret_ref)),  -- [DB] les deux ou aucun, et jamais le secret de la réception : il partirait chez le fournisseur d'envoi
  enabled       boolean NOT NULL DEFAULT true,
  junk_folder   text CHECK (char_length(junk_folder) BETWEEN 1 AND 255 AND junk_folder !~ '[[:cntrl:]]'),  -- dossier des indésirables relevé aussi (découvert par \Junk ou configuré)
  sent_folder   text CHECK (char_length(sent_folder) BETWEEN 1 AND 255 AND sent_folder !~ '[[:cntrl:]]'),  -- dossier « Envoyés » (0018) ; NULL : contrôle du résultat inconnu impossible ; en 'append', dossier que le serveur marque \Sent (EMAIL §4.4)
  sent_copy     text NOT NULL DEFAULT 'append' CHECK (sent_copy IN ('server','append')),  -- qui dépose la copie dans « Envoyés »
  plus_addressing boolean NOT NULL DEFAULT false, -- la boîte accepte support+r.…@ (sinon : threading par en-têtes et sujet)
  imap_auth     text NOT NULL DEFAULT 'password' CHECK (imap_auth IN ('password','xoauth2')),  -- méthode d'authentification (EMAIL §1)
  authserv_id   text CHECK (char_length(authserv_id) BETWEEN 1 AND 255 AND authserv_id ~ '^[A-Za-z0-9.-]+$'),  -- serveur de confiance (0014) ; NULL : authentification inconnue
  send_mode     text NOT NULL DEFAULT 'live' CHECK (send_mode IN ('live','parallel')),  -- 0064 (P2-T10a) : parallel = marche parallèle, les réponses sont retenues (EMAIL §4.6) ; changé seulement par `app mailbox-send-mode`, audité
  setup_version bigint NOT NULL DEFAULT 1,         -- 0193 (P2-T38c) : version des réglages, une page périmée est refusée
  last_uid      bigint, uid_validity bigint,       -- reprise IMAP (dossier de réception)
  junk_last_uid bigint, junk_uid_validity bigint,  -- reprise IMAP (dossier des indésirables)
  -- [DB] curseur complet ou absent ; UIDVALIDITY de 1 à 2³²−1, dernier UID de 0 à 2³²−1 (RFC 9051)
  CHECK ((uid_validity IS NULL) = (last_uid IS NULL) AND uid_validity BETWEEN 1 AND 4294967295 AND last_uid BETWEEN 0 AND 4294967295),
  CHECK ((junk_uid_validity IS NULL) = (junk_last_uid IS NULL) AND junk_uid_validity BETWEEN 1 AND 4294967295 AND junk_last_uid BETWEEN 0 AND 4294967295)
);
-- app_rw : INSERT sans id ni curseurs ; UPDATE des réglages et des curseurs, jamais de id ni de address ; aucun DELETE (0012).
-- De 0020 à 0193, app_rw n'écrivait que les curseurs, puis `send_mode` (0064 : commande du serveur, la règle tient au code).
-- Depuis 0193 (P2-T38c), il écrit aussi les réglages que l'écran change (`store::mailbox_setup`), jamais l'adresse, le domaine
-- de réponse ni la méthode d'authentification.
CREATE TABLE mailbox_servers (                     -- 0193 : les serveurs de la première utilisation de chaque secret
  name          text PRIMARY KEY,                 -- nom du secret, même règle que secret_ref
  imap_host     text, smtp_host text,             -- NULL : jamais servi à cet usage, et n'y servira pas ; l'un des deux au moins
  CHECK (imap_host IS NOT NULL OR smtp_host IS NOT NULL)
);
-- [DB] déclencheur `mailbox_servers_pinned` : sous app_rw, un secret connu vers un autre serveur est refusé (check_violation) ;
-- sous le propriétaire de la table (migrator), le nouveau serveur remplace l'ancien. app_rw : SELECT, INSERT seulement.

CREATE TABLE mailbox_last_sent (                   -- 0217 (P2-T56e) : dernière réponse partie de chaque boîte, pour la page des boîtes
  mailbox_id    uuid PRIMARY KEY REFERENCES mailboxes(id),
  sent_at       timestamptz NOT NULL
);
-- [DB] écrite par le déclencheur `mailbox_note_sent` quand une ligne `send_email` d'`outbox` reçoit `sent_at`, sous le rôle de l'appelant ;
-- la date ne recule jamais. À part de `mailboxes` : la relève tient cette ligne pendant un lot, un envoi n'a pas à l'attendre.
-- app_rw : SELECT, INSERT, UPDATE de la date ; app_ro : SELECT.

-- ===== Registre de réception (P1-T2, 0013) =====
-- Une ligne par email relevé, avant tout traitement : file durable des étapes suivantes (P1-T3…). Aucune donnée personnelle.
-- État : Existe (migration 0013).
CREATE TABLE inbound_emails (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  mailbox_id    uuid NOT NULL REFERENCES mailboxes(id),
  folder        text NOT NULL CHECK (folder IN ('inbox','junk')),
  uid_validity  bigint NOT NULL CHECK (uid_validity BETWEEN 1 AND 4294967295),
  uid           bigint NOT NULL CHECK (uid BETWEEN 1 AND 4294967295),
  status        text NOT NULL CHECK (status IN ('stored','rejected')),     -- issue du traitement : inbound_outcomes (P1-T5b) ; purge : inbound_purges (0027)
  reject_reason text CHECK (reject_reason IN ('too_large','headers_too_large')),
  raw_sha256    bytea CHECK (octet_length(raw_sha256) = 32),               -- nom du blob ; absent pour un rejeté (jamais stocké)
  size_bytes    bigint NOT NULL CHECK (size_bytes >= 0),
  received_at   timestamptz NOT NULL DEFAULT now(),
  CHECK ((status = 'rejected') = (reject_reason IS NOT NULL)),
  CHECK ((status = 'stored') = (raw_sha256 IS NOT NULL)),
  UNIQUE (raw_sha256),                          -- [DB] INV-6 côté brut
  UNIQUE (mailbox_id, folder, uid_validity, uid) -- [DB] un même email IMAP, une seule ligne
);
-- app_rw : SELECT, INSERT sans id ni date ; ni UPDATE ni DELETE. app_ro : SELECT sans l'empreinte ni l'UID.
-- Effacement (G7, 0027) : le blob est supprimé, la ligne gardée et marquée dans `inbound_purges` ; elle empêche qu'une
-- relecture complète de la boîte (reprise après sinistre) ressuscite un email effacé. Durée de conservation du brut :
-- sans limite par défaut (décision du propriétaire du 8 déc. 2026) ; réglable depuis P2-T8b4 (`service_settings`, sinon `[retention] raw_days`, 45 jours au
-- moins depuis `received_at`). Un email relu dont le brut est purgé (même empreinte) ne crée rien, et le fichier réécrit par
-- la relève repart (`erasure_blobs`).

-- Issue du traitement d'un email stocké (P1-T5b, 0015) : une seule par email, ajoutée sans modifier le registre.
-- État : Existe (migration 0015, modifiée par 0027 et 0030).
CREATE TABLE inbound_outcomes (
  inbound_id     uuid PRIMARY KEY REFERENCES inbound_emails(id),   -- [DB] deux traitements du même email : une seule issue
  outcome        text NOT NULL CHECK (outcome IN ('ingested','duplicate','refused','failed','canary')),   -- canary : sonde du canari (P2-T17), ni message ni conversation
  refuse_reason  text CHECK (refuse_reason IN ('mime_too_deep','too_many_parts','unparsable')),
  message_id     uuid REFERENCES messages(id),
  decided_at     timestamptz NOT NULL DEFAULT now(),
  -- SHA-256 de lower(adresse du From) en UTF-8, calculé par la base (0027) ; NULL si illisible ou ligne plus ancienne.
  -- Retrouve à l'effacement les bruts refusés, doublons ou en échec, qui ne mènent à aucun message.
  sender_sha256  bytea CHECK (sender_sha256 IS NULL OR octet_length(sender_sha256) = 32),
  CHECK ((outcome = 'refused') = (refuse_reason IS NOT NULL)),
  CHECK ((outcome = 'ingested') = (message_id IS NOT NULL))
);
-- app_rw : SELECT, INSERT ; ni UPDATE ni DELETE. app_ro : inbound_id, outcome, refuse_reason, decided_at (pas l'empreinte d'adresse).

-- File des emails stockés à traiter (audit du 22 déc. 2026, 0093). Tenue par déclencheurs, dans la transaction de l'appelant : une
-- ligne entre avec celle du registre, sort avec l'issue ou la purge, revient si `migrator` supprime l'issue (rejeu,
-- OPERATIONS §3). Contrôlée face au registre une fois par jour (`jobs::queue_check`). Le registre reste la vérité ; la file évite de le relire en entier toutes les 5 s. Aucune donnée personnelle.
-- État : Existe (migration 0093).
CREATE TABLE inbound_queue (
  inbound_id   uuid PRIMARY KEY REFERENCES inbound_emails(id) ON DELETE CASCADE,
  mailbox_id   uuid NOT NULL REFERENCES mailboxes(id),
  received_at  timestamptz NOT NULL            -- copies du registre, immuable
);
-- app_rw : SELECT, INSERT, DELETE. app_ro : rien.

-- Débuts de traitement d'un email stocké (P1-T18c, 0029). Inscrit AVANT la lecture du brut, effacé du compte dès que le
-- traitement revient (issue, verrou, panne) : ce qui reste compte les traitements jamais revenus (processus mort en chemin).
-- Au-delà de PROCESS_MAX_STARTS, l'email passe en `failed` sans être relu. Aucune donnée personnelle.
-- État : Existe (migration 0029).
CREATE TABLE inbound_starts (
  inbound_id  uuid PRIMARY KEY REFERENCES inbound_emails(id),
  starts      smallint NOT NULL CHECK (starts BETWEEN 0 AND 100)   -- le code s'arrête à PROCESS_MAX_STARTS + 1
);
-- app_rw : SELECT, INSERT, UPDATE (starts) ; pas de DELETE. app_ro : rien. Rejouer un email : `migrator` supprime la ligne.

-- Sondes de l'email canari (P2-T17, 0030) : une ligne par email que l'outil s'envoie par la vraie boîte pour vérifier
-- qu'il lui revient. Le jeton voyage dans le sujet de l'email ; la base n'en garde que l'empreinte (lire la table ne
-- permet pas de forger une sonde). Aucune donnée personnelle.
-- État : Existe (migration 0030). Sondes de plus de 7 jours effacées par la tâche `canari` (`CANARY_KEEP`).
CREATE TABLE canary_probes (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  mailbox_id  uuid NOT NULL REFERENCES mailboxes(id),
  token_hash  bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),   -- SHA-256 du jeton
  sent_at     timestamptz NOT NULL,                                          -- inscrite AVANT l'envoi
  seen_at     timestamptz,                                                   -- posés ensemble quand l'email est relevé
  inbound_id  uuid UNIQUE REFERENCES inbound_emails(id),
  CHECK ((seen_at IS NULL) = (inbound_id IS NULL))
);
-- [DB] déclencheur : une sonde vue ne se modifie plus.
-- app_rw : SELECT, DELETE, INSERT (mailbox_id, token_hash, sent_at : jamais une sonde déjà vue), UPDATE (seen_at, inbound_id).
-- app_ro : id, mailbox_id, sent_at, seen_at (pas l'empreinte). Une sonde de plus de CANARY_PROBE_MAX_AGE (24 h) n'est plus reconnue.

-- Rapprochement de chaque boîte avec le registre (P2-T10b, 0066, EMAIL §4.7) : un rapport par boîte et par jour, et une
-- ligne par écart. Aucune donnée personnelle : des nombres, des UID IMAP et des identifiants internes.
-- État : Existe (migration 0066). Rapports de plus de 90 jours effacés par la tâche `rapprochement` (`RECONCILE_KEEP`).
CREATE TABLE reconcile_reports (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  mailbox_id   uuid NOT NULL REFERENCES mailboxes(id),
  ran_at       timestamptz NOT NULL,
  outcome      text NOT NULL CHECK (outcome IN ('done', 'failed')),
  failure      text,                     -- code court d'un rapport impossible (unavailable, auth_failed, folder_missing, protocol, secret_unavailable) ; `too_many` reste permis par 0066 mais n'est plus écrit (0067 : le dossier est sauté)
  listed, pending, missing, unprocessed, refused  integer NOT NULL DEFAULT 0,  -- tous à 0 pour un rapport impossible
  covered_from timestamptz,              -- 0067 : début de la période comparée (vide pour un rapport impossible ou d'avant 0067)
  partial      boolean NOT NULL DEFAULT false, -- 0067 : période plafonnée ou dossier sauté (trop d'emails)
  open_since   timestamptz              -- 0067 : plus ancien instant pas encore vérifié (email pas encore relevé, dossier sauté)
);
CREATE TABLE reconcile_gaps (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  report_id     uuid NOT NULL REFERENCES reconcile_reports(id) ON DELETE CASCADE,
  kind          text NOT NULL CHECK (kind IN ('missing', 'unprocessed', 'refused')),
  folder        text, uid_validity bigint, uid bigint,   -- seulement pour `missing` (email de la boîte absent du registre)
  inbound_id    uuid REFERENCES inbound_emails(id)       -- seulement pour `unprocessed` et `refused`
);
-- app_rw : SELECT, INSERT sur les deux ; DELETE sur reconcile_reports (purge ; les écarts suivent). Jamais d'UPDATE.
-- app_ro : SELECT sur reconcile_reports ; sur reconcile_gaps, id, report_id, kind, folder seulement (0067 : ni UID ni ligne
-- du registre, comme pour inbound_emails en 0013). Au plus RECONCILE_MAX_GAPS (200) écarts de chaque sorte par rapport.
-- Repère des emails pas encore relevés d'un rapport abouti (0067) : au plus une ligne par dossier ; le rapport suivant
-- le reprend tant que la relève ne l'a pas dépassé (EMAIL §4.7, alerte `rapprochement_en_attente`).
CREATE TABLE reconcile_pending (
  report_id     uuid NOT NULL REFERENCES reconcile_reports(id) ON DELETE CASCADE,
  folder        text NOT NULL CHECK (folder IN ('inbox', 'junk')),
  uid_validity  bigint NOT NULL, uid bigint NOT NULL,   -- le plus grand UID pas encore relevé
  arrived       timestamptz NOT NULL,                   -- arrivée du plus ancien (EPOCH si inconnue)
  PRIMARY KEY (report_id, folder)
);
-- app_rw : SELECT, INSERT. app_ro : report_id, folder, arrived seulement.

-- Copie déjà connue relevée sous un autre UID (P2-T10b, 0067, EMAIL §4.7) : brut identique à une ligne du registre,
-- de la même boîte, revu après une renumérotation du dossier ou copié dans l'autre dossier. Inscrite par la relève dans la
-- transaction du lot ; une ligne par email, par dossier et par renumérotation.
-- État : Existe (migration 0067). Aucune donnée personnelle.
CREATE TABLE inbound_copies (
  mailbox_id    uuid NOT NULL REFERENCES mailboxes(id),
  folder        text NOT NULL CHECK (folder IN ('inbox', 'junk')),
  uid_validity  bigint NOT NULL, uid bigint NOT NULL,
  inbound_id    uuid NOT NULL REFERENCES inbound_emails(id),   -- la ligne du registre au même brut
  PRIMARY KEY (mailbox_id, folder, uid_validity, uid)
);
-- app_rw : SELECT, INSERT. app_ro : rien.

-- Relevé des empreintes d'audit parties hors du serveur (P2-T18, 0031) : une ligne par envoi réussi (un par jour).
-- Sert à savoir quand le prochain envoi est dû et à vérifier que le journal porte encore chaque ligne dont l'empreinte
-- est partie (les 400 plus récentes). Ce n'est qu'un indice : le relevé est sur le même serveur que le journal. La
-- preuve est dans les emails reçus. Aucune donnée personnelle.
-- État : Existe (migration 0031) ; la tâche `empreinte_audit` envoie, si `audit_anchor_to` est réglé.
CREATE TABLE audit_anchors (
  id       uuid PRIMARY KEY DEFAULT uuidv7(),
  seq      bigint NOT NULL CHECK (seq > 0),                       -- numéro de la ligne d'audit
  hash     bytea NOT NULL CHECK (octet_length(hash) = 32),        -- son empreinte
  sent_at  timestamptz NOT NULL
);
-- [DB] déclencheur : une ligne datée de plus d'un jour après l'horloge de la base est refusée.
-- app_rw : SELECT, INSERT (seq, hash, sent_at) ; ni UPDATE ni DELETE. app_ro : SELECT (le contrôle joint le journal, qu'il est seul à lire).

-- Brut purgé (G7, 0027) : une ligne par brut effacé ou expiré. Le brut purgé n'est plus proposé au traitement.
-- État : Existe (migration 0027).
CREATE TABLE inbound_purges (
  inbound_id  uuid PRIMARY KEY REFERENCES inbound_emails(id),
  reason      text NOT NULL CHECK (reason IN ('erasure','retention')),
  purged_at   timestamptz NOT NULL DEFAULT now()
);
-- app_ro : SELECT. app_rw : SELECT, et INSERT (P2-T8b, 0091) d'une raison `erasure` pour un brut d'un contact effacé
-- seulement (déclencheur `erasure_guard`), ou `retention` (P2-T8b4, 0095) pour un email traité (`ingested`, `duplicate`, `canary`), sorti de `inbound_queue`,
-- reçu depuis 44 jours (déclencheur `retention_purge_guard`) ; `erase_mail_traces(contact)` (0027, sous `migrator`) reste pour l'exploitation.

-- Effacement d'un contact (P2-T8b). État : Existe (migration 0091).
-- Registre des contacts effacés, identifiants seulement ; `listed_at` : copié dans la liste hors base `<blob_dir>/erasures.list`
-- (tâche `effacement`), rejouée après toute restauration. app_rw : SELECT, INSERT, UPDATE (listed_at).
-- Rempli aussitôt, sans y être copié, pour une personne rendue anonyme par la règle des vieilles demandes (P2-T8b5) :
-- `listed_at = erased_at` ne veut dire que cela, une vraie copie est toujours notée après. Remis à NULL si la liste l'a perdu (P2-T8b8).
CREATE TABLE contact_erasures (
  contact_id  uuid PRIMARY KEY REFERENCES contacts(id),
  erased_at   timestamptz NOT NULL,
  listed_at   timestamptz
);
-- Contenus mis de côté par un effacement ou par la rétention (bruts purgés, pièces jointes, copies, fichiers joints), supprimés du stockage par la
-- tâche `effacement` s'ils ne servent plus (même verrou d'empreinte que les pièces jointes). app_rw : SELECT, INSERT, DELETE.
CREATE TABLE erasure_blobs (
  blob_sha256 bytea PRIMARY KEY CHECK (octet_length(blob_sha256) = 32),
  queued_at   timestamptz NOT NULL
);
-- Empreintes des bruts purgés par un effacement (P2-T8b1-suite, migration 0094, purges d'avant reprises), copiées dans la liste
-- hors base. Un brut de même empreinte enregistré ensuite (boîte IMAP relue après une restauration) est purgé dès son
-- enregistrement ; un brut arrivé avant son empreinte est purgé au passage suivant de la tâche `effacement`. app_rw : SELECT,
-- INSERT (refusé si un message d'un contact en service vient de ce brut : `erased_raw_guard`), UPDATE (listed_at).
-- Un brut purgé pour rétention (0095) y entre quand son contact est effacé ensuite : `erase_contact` l'inscrit elle-même, sa
-- ligne d'`inbound_purges` garde la raison `retention`. Contacts effacés avant 0095 : reprise par les messages seulement (le
-- lien par l'expéditeur, `sender_sha256`, avait déjà été vidé).
CREATE TABLE erased_raws (
  raw_sha256 bytea PRIMARY KEY CHECK (octet_length(raw_sha256) = 32),
  listed_at  timestamptz
);
-- Fiches liées à effacer à la suite d'un effacement (P2-T8b1-suite, 0094). app_rw : SELECT, INSERT, DELETE, UPDATE (queued_at).
CREATE TABLE erasure_followups (
  contact_id uuid PRIMARY KEY REFERENCES contacts(id) ON DELETE CASCADE,
  queued_at  timestamptz NOT NULL
);

-- ===== Conversations et messages =====
CREATE TYPE conv_status   AS ENUM ('open','pending','snoozed','resolved','closed','spam');
CREATE TYPE conv_priority AS ENUM ('low','normal','high','urgent');
CREATE TYPE conv_channel  AS ENUM ('email','widget','bot');

CREATE SEQUENCE conversation_number_seq START 1000;

-- État : Existe (migration 0002 ; colonne `sensitive` retirée par 0028, SPEC §9, index ajouté par 0032).
CREATE TABLE conversations (
  id               uuid PRIMARY KEY DEFAULT uuidv7(),
  number           bigint NOT NULL UNIQUE DEFAULT nextval('conversation_number_seq'), -- <préfixe>-<number>, préfixe de config.toml (ADR 0014)
  contact_id       uuid NOT NULL REFERENCES contacts(id),
  mailbox_id       uuid REFERENCES mailboxes(id),
  channel          conv_channel NOT NULL,
  subject          text NOT NULL DEFAULT '',
  status           conv_status NOT NULL,
  status_since     timestamptz NOT NULL,
  snoozed_until    timestamptz,
  status_by_kind   text CHECK (status_by_kind IN ('agent','system')),  -- auteur du statut courant (Resolved, Spam)
  status_by_agent  uuid REFERENCES agents(id),
  priority         conv_priority NOT NULL DEFAULT 'normal',
  assignee_id      uuid REFERENCES agents(id),
  team_id          uuid REFERENCES teams(id),
  language         text,
  product          text,                          -- code d'un produit de `catalogue_items` (P3-T3c2 : choisi dans le formulaire ; P2-T29b : par l'agent)
  topic            text,                          -- code d'un thème de `catalogue_items` (P2-T29b : choisi par l'agent)
  attributes       jsonb NOT NULL DEFAULT '{}',    -- plateforme, versions… (schéma validé dans domain)
  bot_path         text[] NOT NULL DEFAULT '{}',   -- P1-T22w : sorties prises dans le bot (`Tap::code`), si elles mènent à `bot_from` ; vide : aucune, ou chemin inconnu (demandes d'avant) ; vidé avec la personne (0208)
  bot_version      bigint REFERENCES bot_versions(number), -- 0141 : version du bot suivie avant d'écrire, déclarée par le visiteur
  bot_from         text,                          -- 0141 : dernier bloc, « parcours.bloc.appel.sorte » ; les deux ou aucune, jamais modifiées, sauf vidées avec la personne (0209) ; lue aussi par `bot_stats::handed` (P6-T8)
  bot_answers_lost boolean NOT NULL DEFAULT false, -- 0142 : une réponse au bot au moins n'a pas pu être lue ; écrite à la création seulement, remise à faux avec la personne (0209)
  first_response_due_at timestamptz,            -- non remplie : échéances SLA calculées à la lecture (P2-T4c1), règle écrite une
                                                --   seule fois : fonction conversation_sla(objectifs, instant), STABLE, search_path
                                                --   figé, EXECUTE pour app_rw seul (migration 0090), lue par la liste et les compteurs
                                                --   la règle est dans conversation_due(objectifs), 0212 : une échéance par demande,
                                                --   sans SET pour être fondue dans la requête, EXECUTE pour app_rw seul ; la liste la
                                                --   lit pour les lignes de la page
  resolution_due_at     timestamptz,            -- non remplie (idem)
  first_responded_at    timestamptz,            -- non remplie : lue dans messages (réponse publique partie)
  confirmed_email  citext REFERENCES contact_emails(email) ON UPDATE CASCADE ON DELETE SET NULL, -- 0112 : adresse du formulaire confirmée par le lien de suivi ; on y répond
  reply_email      citext REFERENCES contact_emails(email) ON UPDATE CASCADE ON DELETE SET NULL, -- 0187 : où l'on répond quand la fiche a plusieurs adresses (d'où la demande a été écrite) ; `confirmed_email` l'emporte ; NULL : la plus ancienne qui marche
  disowned_at      timestamptz,                   -- 0117 : « ce n'est pas moi » dit depuis le lien de suivi ; montré à l'agent, même hors des indésirables
  previous_conversation_id uuid REFERENCES conversations(id),
  merged_into      uuid REFERENCES conversations(id),
  bulletin_id      uuid,                          -- FK ajoutée après création de bulletins
  version          bigint NOT NULL DEFAULT 0,     -- verrou optimiste
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now(),
  CHECK ((status = 'snoozed') = (snoozed_until IS NOT NULL)),                  -- [DB]
  CHECK ((status IN ('resolved','spam')) = (status_by_kind IS NOT NULL)),      -- [DB] auteur connu si et seulement si Resolved ou Spam
  CHECK (status_by_agent IS NULL OR status_by_kind = 'agent'),                 -- [DB]
  CHECK (status_by_kind IS DISTINCT FROM 'agent' OR status_by_agent IS NOT NULL) -- [DB]
);
CREATE INDEX ON conversations (status, priority DESC, updated_at);
CREATE INDEX ON conversations (status, updated_at DESC, id DESC);  -- 0032 : tri « récentes » de la liste (P2-T20)
CREATE INDEX ON conversations (assignee_id) WHERE status IN ('open','pending','snoozed');
CREATE INDEX ON conversations (contact_id);
CREATE INDEX ON conversations (created_at);       -- 0071 : chiffres de l'équipe (P2-T6a), sans relire toute l'histoire
CREATE INDEX ON conversations (status_since);     -- 0071
CREATE INDEX ON conversations (previous_conversation_id) WHERE previous_conversation_id IS NOT NULL;  -- 0071

CREATE TYPE message_kind AS ENUM ('inbound','public_reply','internal_note','bot','system');
CREATE TYPE message_delivery AS ENUM ('none','queued','sent','failed','cancelled','held');  -- held : 0064 (P2-T10a), retenue par la marche parallèle, ne part jamais ; [DB] déclencheur messages_held_is_final : un message held le reste

-- État : Existe (migration 0002).
CREATE TABLE messages (
  id                 uuid PRIMARY KEY DEFAULT uuidv7(),
  conversation_id    uuid NOT NULL REFERENCES conversations(id),
  kind               message_kind NOT NULL,
  author_agent_id    uuid REFERENCES agents(id),
  author_contact_id  uuid REFERENCES contacts(id),
  body_text          text NOT NULL CHECK (length(body_text) <= 200000),
  body_new_text      text,                        -- partie nouvelle (citations retirées)
  body_html_clean    text,                        -- HTML nettoyé par ammonia (jamais le brut)
  language           text,
  raw_blob_sha256    bytea,                       -- email brut dans le stockage objet
  delivery           message_delivery NOT NULL DEFAULT 'none',
  ai_draft_run_id    uuid,                        -- brouillon de l'IA dont vient le texte (P6-T5b2c, `ai_runs.id`, sans clé étrangère)
  created_at         timestamptz NOT NULL DEFAULT now(),
  -- [DB] une note interne n'est jamais « envoyable »
  CHECK (kind <> 'internal_note' OR delivery = 'none'),
  CHECK (kind <> 'inbound' OR author_contact_id IS NOT NULL),
  CHECK (kind NOT IN ('public_reply','internal_note') OR author_agent_id IS NOT NULL),
  CHECK (author_agent_id IS NULL OR author_contact_id IS NULL),  -- [DB] un seul auteur
  CHECK (kind <> 'inbound' OR delivery = 'none')                 -- [DB] un message reçu ne s'envoie pas
);
CREATE INDEX ON messages (conversation_id, created_at);
CREATE INDEX ON messages (conversation_id) WHERE delivery = 'queued';  -- 0035 : réponse en file sur une autre demande (P1-T15c)

-- État : Existe (migration 0015).
CREATE TABLE email_meta (
  message_id_pk      uuid PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
  rfc_message_id     text CHECK (length(rfc_message_id) <= 998),  -- valeur brute (vidée à l'effacement RGPD)
  message_id_hash    bytea NOT NULL UNIQUE,       -- [DB] idempotence : SHA-256(Message-ID normalisé + From), ou du brut sans Message-ID (F-MAIL-IN-3)
  raw_sha256         bytea NOT NULL UNIQUE,
  in_reply_to        text CHECK (length(in_reply_to) <= 998),
  references_ids     text[] NOT NULL DEFAULT '{}' CHECK (cardinality(references_ids) <= 100),
  from_address       citext NOT NULL CHECK (length(from_address) <= 998),  -- vide si l'expéditeur manque (EMAIL §2bis)
  to_addresses       citext[] NOT NULL DEFAULT '{}' CHECK (cardinality(to_addresses) <= 100),
  auth_results       jsonb NOT NULL,              -- SPF/DKIM/DMARC/ARC
  suspicion          text[] NOT NULL DEFAULT '{}'   -- raisons (P1-T4b), valeurs vérifiées par CHECK
                     CHECK (suspicion <@ ARRAY['dmarc_not_pass','ambiguous_from','display_name_impersonation']),
  sender_mismatch    boolean NOT NULL DEFAULT false,
  category           text NOT NULL CHECK (category IN ('human','auto_reply_header','auto_reply_subject','bulk','bounce','ack_bounce','read_receipt','spam','loop')),  -- P1-T4 ; ack_bounce : avis d'un accusé (0182, P1-T16c)
  from_junk          boolean NOT NULL DEFAULT false, -- relevé dans le dossier des indésirables (affiché à l'agent)
  received_at        timestamptz NOT NULL DEFAULT now()  -- heure de traitement (horloge injectée), jamais la date annoncée
);
CREATE INDEX ON email_meta USING gin (references_ids);
CREATE INDEX ON email_meta (rfc_message_id);
CREATE INDEX ON email_meta (from_address, received_at);  -- décompte des boucles (P1-T4 D4)
-- app_rw : SELECT, INSERT ; ni UPDATE ni DELETE (effacement RGPD en P2). app_ro : category, sender_mismatch, from_junk, received_at.

CREATE TYPE scan_status AS ENUM ('pending','clean','infected','rejected','error');
CREATE TYPE antivirus_status AS ENUM ('pending','clean','infected','error');  -- 0184 (P1-T7c2)
-- État : Existe (migration 0022, modifiée par 0021, 0023).
CREATE TABLE attachments (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  message_id      uuid NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  blob_sha256     bytea NOT NULL,
  filename        text NOT NULL,                  -- nettoyé (pas de chemin, longueur bornée)
  declared_mime   text,                           -- vide pour un fichier du formulaire (P3-T3d)
  sniffed_mime    text NOT NULL,
  size_bytes      bigint NOT NULL CHECK (size_bytes BETWEEN 0 AND 26214400),  -- limits::MAX_RAW_EMAIL_BYTES = 25 Mio
  -- blob_sha256 n'est pas unique : un même fichier peut être partagé par deux messages. Le blob n'est supprimé que si plus aucune ligne ne le référence.
  scan            scan_status NOT NULL DEFAULT 'pending',  -- `rejected` : format hors de la liste fermée (P1-T7a)
  expires_at      timestamptz NOT NULL,                    -- `attachment_expiry` : réception + durée réglée (90 jours sans réglage) ; `infinity` : jamais (0171)
  purged_at       timestamptz,                             -- contenu supprimé ; nom et taille restent (« pièce jointe expirée »)
  rendered_sha256 bytea CHECK (length(rendered_sha256) = 32),  -- copie PNG reconstruite d'une image (P1-T7b2b) ou de la première page d'un PDF (P1-T7b3) ; NULL après la purge
  render_attempts smallint NOT NULL DEFAULT 0,                 -- requêtes prises sans réponse, ou contenu absent ou abîmé ; `error` à limits::RENDER_MAX_ATTEMPTS
  thumbnail       bytea CHECK (length(thumbnail) BETWEEN 1 AND 262144),  -- vignette JPEG de l'aperçu (limits::RENDER_THUMBNAIL_MAX_BYTES) ; NULL après la purge ou si la copie date d'avant 0105
  antivirus       antivirus_status NOT NULL DEFAULT 'pending',  -- avis de ClamAV sur l'original, à part de `scan` (état de la copie) ; `clean` seul ouvre le téléchargement
  antivirus_attempts smallint NOT NULL DEFAULT 0,               -- fichier envoyé, aucune réponse, ou contenu absent ; `error` à limits::ANTIVIRUS_MAX_ATTEMPTS
  CONSTRAINT attachments_thumbnail_with_copy CHECK (thumbnail IS NULL OR (rendered_sha256 IS NOT NULL AND purged_at IS NULL))
);
-- Migrations 0022 (P1-T7a) et 0023 (P1-T7b2b : `rendered_sha256`). [DB] app_rw : SELECT, INSERT, UPDATE de `purged_at`,
-- `rendered_sha256`, `thumbnail`, `render_attempts` et `scan` seulement (`scan` : `pending` → `clean` ou `error`, imposé par un déclencheur) ; app_ro : rien.
-- 0184 : app_rw met à jour `antivirus` et `antivirus_attempts` ; un avis donné ne change plus, sauf vers `infected` (même contenu reconnu plus tard ; déclencheur) ; seul `migrator` remet `error` en `pending`.
-- 0105 : `thumbnail`, dans la ligne et non dans les blobs : elle part avec la ligne à l'effacement d'une personne, et un déclencheur la retire avec la copie ou à la purge.
-- 0070 : `migrator` seul peut aussi remettre `error` à `pending` (`app images-retry`).

-- État : Existe (migration 0002).
CREATE TABLE conversation_events (
  id               uuid PRIMARY KEY DEFAULT uuidv7(),
  conversation_id  uuid NOT NULL REFERENCES conversations(id),
  type             text NOT NULL CHECK (type ~ '^[A-Z][A-Za-z]{2,63}$'),  -- [DB] nom d'événement en PascalCase, jamais une valeur
  schema_version   int  NOT NULL DEFAULT 1,
  payload          jsonb NOT NULL CHECK (octet_length(payload::text) <= 16384),  -- limits::EVENT_PAYLOAD_MAX_BYTES ; identifiants et énumérations seulement, AUCUNE donnée personnelle (ARCHITECTURE §6)
  actor_kind       text NOT NULL CHECK (actor_kind IN ('agent','contact','system','bot')),
  actor_id         uuid,
  at               timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON conversation_events (conversation_id, at);
-- [DB] app_rw n'a que INSERT et SELECT sur cette table (REVOKE UPDATE, DELETE).

-- ===== Tags, macros, brouillons, présence =====
-- Migration 0019 (P1-T11b), telle que livrée. Les CHECK reprennent les types de `domain::tag` (un test compare les deux).
-- État : Existe (migration 0019).
CREATE TABLE tags (id uuid PRIMARY KEY DEFAULT uuidv7(),
                   slug text NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$'),
                   label jsonb NOT NULL,  -- {"fr","ar","en"} obligatoires, 1 à 60 caractères sans contrôle, aucune autre clé (CHECK)
                   color text NOT NULL CHECK (color ~ '^#[0-9a-f]{6}$'), archived_at timestamptz,
                   created_at timestamptz NOT NULL DEFAULT now(),
                   -- 0114 (P2-T26a) : texte d'aide (300 au plus, sans contrôle), numéro de modification, fusion (une archivée seulement).
                   description text NOT NULL DEFAULT '', version bigint NOT NULL DEFAULT 1, merged_into uuid REFERENCES tags(id));
-- État : Existe (migration 0019).
CREATE TABLE conversation_tags (conversation_id uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                                tag_id uuid NOT NULL REFERENCES tags(id), PRIMARY KEY (conversation_id, tag_id));
-- [DB] app_rw : SELECT et INSERT sur tags, UPDATE de `archived_at`, `label`, `color`, `description`, `version`, `merged_into` (ni slug ni DELETE) ;
-- SELECT, INSERT et DELETE sur conversation_tags. app_ro : SELECT. Le catalogue est géré avec `CanManageTags` (D6, P5-T14c2a) et audité par `store::tags` (T11b1b).

-- Propositions d'étiquettes EN ATTENTE (P2-T26b) : accepter, refuser ou retirer supprime la ligne, l'audit garde qui a fait quoi.
-- État : Existe (migration 0119).
CREATE TABLE tag_proposals (id uuid PRIMARY KEY DEFAULT uuidv7(),
                            proposed_by uuid NOT NULL REFERENCES agents(id),  -- un agent se désactive, il ne se supprime pas
                            label_fr text NOT NULL, label_ar text NOT NULL, label_en text NOT NULL,  -- mêmes CHECK que `tags.label`
                            created_at timestamptz NOT NULL);
-- [DB] app_rw : SELECT, INSERT, DELETE (jamais UPDATE) ; app_ro : SELECT. Au plus `TAG_PROPOSALS_PER_AGENT` par agent et
-- `TAG_PROPOSALS_MAX` en tout, vérifiés par `store::tag_proposals` sous le verrou de création du catalogue.

-- Bibliothèque de réponses (P1-T12b, BOT §5) : remplace la table `macros` prévue jusqu'ici. Les macros et les réponses du
-- bot y puisent. Textes vérifiés par `domain::response` avant d'entrer, relus par `ResponseText::from_stored`.
-- État : Existe (migrations 0037, 0039, 0053, 0056 : app_rw peut changer `source_lang`, « changer l'original », P1-T21f4b).
CREATE TABLE responses (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  title        text NOT NULL,                       -- 1 à 80 caractères, sans contrôle ni espace de bord
  scope        text NOT NULL CHECK (scope IN ('public','agents')),
  official     boolean NOT NULL DEFAULT false,      -- « procédure officielle »
  after_action boolean NOT NULL DEFAULT false,      -- « après action » (0204, P6-T2b3) : dit une action de l'équipe comme faite ; jamais donnée à l'IA
  owner_id     uuid NOT NULL REFERENCES agents(id), -- responsable (transférable)
  verified_at  timestamptz NOT NULL,                -- dernière vérification
  archived_at  timestamptz,                         -- archivée, jamais supprimée
  import_key   text UNIQUE,                         -- identifiant dans l'ancien outil (0176, P4-T3c), fixe : relancer l'import ne crée aucun doublon
  to_review    boolean NOT NULL DEFAULT false,      -- reprise, pas encore relue (0176) : lue avec archived_at, qui la tient hors service partout
  created_at   timestamptz NOT NULL,
  source_lang  text NOT NULL DEFAULT 'fr',          -- langue de l'original (migration 0053, ADR 0022), 2 ou 3 lettres
  -- Actions de la macro (migration 0039, P1-T12e), exécutées à l'envoi de la réponse insérée, hors révisions :
  action_tags   uuid[] NOT NULL DEFAULT '{}',       -- étiquettes à poser, 5 au plus, sans NULL
  action_assign text,                               -- NULL, 'me' (l'agent qui envoie) ou l'uuid d'un agent
  action_status text                                -- NULL, 'resolve' ou 'snooze:<secondes>'
);
-- État : Existe (migrations 0037, 0053, 0055, 0057). Révisions immuables : app_rw n'a que INSERT et SELECT.
CREATE TABLE response_revisions (
  response_id        uuid NOT NULL REFERENCES responses(id),
  lang               text NOT NULL,                 -- code de langue (2 ou 3 lettres)
  revision           integer NOT NULL,              -- 1, 2, 3… par langue
  body               text NOT NULL,                 -- texte commun (1 200 car.), liens en repères `[libellé](lien:N)`
  body_links         jsonb NOT NULL DEFAULT '[]',   -- [{"host","path"}], 10 au plus (0150 ; 3 avant)
  email_body         text,                          -- texte d'email distinct (5 000 car.), seul à porter des variables
  email_links        jsonb,                         -- idem, 3 au plus
  source_fr_revision integer,                       -- avant 0053 : révision du français traduite (jamais pour le français)
  source_lang        text GENERATED ALWAYS AS (…'fr' si source_fr_revision…) STORED,
  -- Depuis 0053 (ADR 0022, migration « expand ») : langue et révision de l'original traduit, ensemble, jamais `lang`,
  -- jamais avec `source_fr_revision` ; NULL pour l'original. Lecture : `coalesce(origin_*, ('fr', source_fr_revision))`.
  -- Que la langue citée soit l'original en vigueur et la révision sa dernière : `store::responses`, sous le verrou.
  origin_lang        text,
  origin_revision    integer,
  -- Depuis 0055 (P1-T21f4, ADR 0022 point 4) : pour une traduction écrite par un geste sur un passage, ou d'un bloc en
  -- laissant tel quel un passage à revoir, le texte du
  -- passage de l'original que traduit chacun de ses passages (texte commun, texte d'email ; ensemble, 20 au plus chacun, vide =
  -- inconnue). NULL : chaque passage traduit celui de même place dans la révision citée. Nombre = passages, par `store`.
  body_sources       text[],
  email_sources      text[],
  title              text,                          -- depuis 0057 (P1-T21f5) : titre de cette langue, traduction seulement ;
                                                    -- NULL = `responses.title` (titre de l'original), mêmes règles
  author_id          uuid NOT NULL REFERENCES agents(id),
  created_at         timestamptz NOT NULL,
  PRIMARY KEY (response_id, lang, revision),
  FOREIGN KEY (response_id, source_lang, source_fr_revision) REFERENCES response_revisions (response_id, lang, revision),
  FOREIGN KEY (response_id, origin_lang, origin_revision) REFERENCES response_revisions (response_id, lang, revision)
);
-- [DB] app_rw : SELECT, INSERT sur les deux tables ; UPDATE de title, scope, official, owner_id, verified_at, archived_at,
-- action_tags, action_assign, action_status, source_lang (0056), to_review (0176) sur responses. app_ro : SELECT de id, title, archived_at seulement (0136, chiffres F-REPORT-3.2).

-- État : Existe (migration 0218, P1-T21f6, `store::response_images`). Captures d'une réponse type, hors révisions et communes à ses langues.
CREATE TABLE response_images (
  response_id uuid NOT NULL REFERENCES responses(id),
  image_id    uuid NOT NULL REFERENCES article_images(id),  -- [DB] l'image d'une réponse ne s'efface pas
  filename    text NOT NULL,                                -- nettoyé (`FileName`), toujours en .png ; nom du fichier joint
  PRIMARY KEY (response_id, image_id)
);
-- [DOM] 3 au plus, 15 Mio en tout, sous le verrou de la réponse. app_rw : SELECT, INSERT, DELETE. app_ro : aucun droit.

-- État : Existe (migration 0038, P1-T12f). Un brouillon par agent et par demande ; quand la réponse part en file (même
-- transaction), le texte est effacé et la ligne garde la version écrite (`body` NULL) : un enregistrement plus ancien
-- arrivé après l'envoi est ignoré. `updated_at` sert aussi de repère : un enregistrement qui ne connaît pas le dernier
-- (vieil onglet) est refusé et reçoit le plus récent. Oublié 30 jours après son dernier enregistrement (`DRAFT_KEEP`, tâche `purge_brouillons`).
CREATE TABLE drafts (
  conversation_id uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  agent_id        uuid NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  body            text,                           -- 1 à 20 000 caractères (REPLY_MAX_CHARS) ; NULL : réponse partie
  base_version    bigint NOT NULL,                -- version de la demande vue par l'agent
  updated_at      timestamptz NOT NULL,
  PRIMARY KEY (conversation_id, agent_id)
);
-- [DB] app_rw : SELECT, INSERT, DELETE ; UPDATE de body, base_version, updated_at. app_ro : aucun droit.

-- État : Existe (migration 0060, P1-T7d1). Fichiers qu'un agent joint à sa réponse, privés à lui jusqu'à l'envoi
-- (`message_id` NULL) ; contenu dans le stockage des blobs, supprimé seulement si plus rien ne l'utilise (verrou de
-- l'empreinte, comme `attachments`). Au plus REPLY_FILES_MAX (5) par agent et par demande, 15 Mio en tout, vérifiés sous
-- verrou. Rattachés au message à la mise en file de la réponse, dans sa transaction (migration 0061, P1-T7d2) ; rendus
-- au brouillon (message_id NULL, created_at remis à l'instant) par l'annulation ou un échec définitif, pas par un
-- résultat inconnu, `attachment_missing` ni une réponse retenue (held) ; un
-- fichier jamais envoyé est effacé après REPLY_FILE_DRAFT_RETENTION (7 jours).
CREATE TABLE reply_files (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  conversation_id uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  agent_id        uuid NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  message_id      uuid REFERENCES messages(id) ON DELETE CASCADE,  -- réponse qui l'a envoyé (P1-T7d2)
  blob_sha256     bytea NOT NULL,                 -- 32 octets
  filename        text NOT NULL,                  -- nettoyé, 1 à 200 octets
  sniffed_mime    text NOT NULL,                  -- image/jpeg, image/png, image/gif, image/webp, application/pdf
  size_bytes      bigint NOT NULL,                -- 1 à REPLY_FILE_MAX_BYTES (10 Mio)
  created_at      timestamptz NOT NULL,
  purged_at       timestamptz                     -- contenu purgé par la rétention (0095, P2-T8b4) ; jamais sur un brouillon ; nom et taille restent
);
-- [DB] app_rw : SELECT, DELETE ; INSERT de toutes les colonnes sauf id et message_id ; UPDATE de message_id et created_at (0061 ; created_at remis à l'instant d'une restitution).
-- Index : reply_files_draft (conversation_id, agent_id) WHERE message_id IS NULL ; reply_files_blob (blob_sha256) ;
-- reply_files_kept (conversation_id) WHERE message_id IS NOT NULL AND purged_at IS NULL (0095) ;
-- [DB] UPDATE de purged_at (0095) : une seule fois, demande fermée depuis 89 jours, réponse partie (ligne `send_email`) (`reply_file_purge_guard`).
-- reply_files_message (message_id) WHERE message_id IS NOT NULL (0068, P1-T7d3 : fichiers envoyés lus sous leur réponse).
-- app_ro : aucun droit. Toute ligne effacée (retrait, purge, cascade) écrit son contenu dans reply_file_cleanups
-- (déclencheur `reply_files_deleted`).

-- État : Existe (migration 0061, P1-T7d2). Contenus de fichiers joints à vérifier par la purge (`jobs::attachments`) :
-- supprimés du stockage s'ils ne servent plus à rien (sous le verrou de l'empreinte), puis la ligne est effacée. Un
-- ajout écrit la sienne avant de ranger le contenu, à now + REPLY_FILE_ORPHAN_GRACE (1 h), et l'efface avec sa ligne
-- de reply_files : un contenu rangé dont la ligne n'a jamais été écrite est ainsi retrouvé ; de même pour un fichier du formulaire et `attachments` (P3-T3d). Un effacement l'écrit à
-- `-infinity` (tout de suite).
CREATE TABLE reply_file_cleanups (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  blob_sha256 bytea NOT NULL,                     -- 32 octets
  not_before  timestamptz NOT NULL
);
-- [DB] app_rw : SELECT, INSERT, DELETE. app_ro : aucun droit.

-- État : Existe (migration 0042, P1-T12e2). Actions de la macro insérée, écrites avec la réponse en file (même
-- transaction) ; exécutées à la fin du délai d'annulation, jamais pour une réponse annulée (P1-T12e3).
CREATE TABLE reply_actions (
  message_id  uuid PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
  agent_id    uuid NOT NULL REFERENCES agents(id),  -- auteur de la réponse
  tags        uuid[] NOT NULL DEFAULT '{}',          -- 5 au plus
  assign      text,                                 -- NULL, 'me' ou l'uuid d'un agent
  status      text,                                 -- NULL, 'resolve' ou 'snooze:<secondes>'
  applied_at  timestamptz,                          -- exécutées (P1-T12e3)
  CHECK (cardinality(tags) > 0 OR assign IS NOT NULL OR status IS NOT NULL)
);
-- [DB] app_rw : SELECT, INSERT ; UPDATE de applied_at. app_ro : aucun droit.

-- État : Existe (migration 0058, P1-T10b). Mentions `@` d'une note interne : une ligne par note et par personne nommée,
-- écrite dans la transaction de la note ; seulement un agent actif qui peut être assigné, jamais l'auteur, 10 au plus
-- (`limits::NOTE_MENTIONS_MAX`). `seen_at` marque la mention lue (notifications, P1-T10c). Identifiants seulement.
CREATE TABLE note_mentions (
  message_id      uuid NOT NULL REFERENCES messages(id),
  agent_id        uuid NOT NULL REFERENCES agents(id),
  conversation_id uuid NOT NULL REFERENCES conversations(id),
  created_at      timestamptz NOT NULL DEFAULT now(),
  seen_at         timestamptz,                         -- index partiel des mentions non lues, par agent
  PRIMARY KEY (message_id, agent_id)
);
-- Vue « Mentions » (migration 0059, P1-T10c) : index (agent_id, conversation_id) ; ouvrir la demande pose seen_at.
-- [DB] app_rw : SELECT, INSERT, UPDATE de seen_at (0059). app_ro : SELECT.

CREATE TYPE presence_kind AS ENUM ('viewing','composing');
-- État : Existe (migration 0054, P1-T21f2, ADR 0022). Réglages de l'équipe : une ligne unique. app_rw : SELECT, et UPDATE
-- de `responses_source_lang` et `responses_unknown_lang` seulement (qui gère les réponses partagées, `store::responses`).
CREATE TABLE team_settings (
  singleton             boolean PRIMARY KEY DEFAULT true CHECK (singleton),
  responses_source_lang text NOT NULL DEFAULT 'fr',  -- langue proposée pour l'original des nouvelles réponses
  responses_unknown_lang text NOT NULL DEFAULT 'en'  -- migration 0164 : proposée si la langue de la demande est inconnue, et langue de l'email dans ce cas (0167)
);

-- État : Existe (migration 0110, P2-T8a, `store::service_settings`). Réglages changés depuis l'application : une ligne unique,
-- deux groupes. Un groupe est entier ou NULL (jamais enregistré : les valeurs de la configuration du serveur valent).
-- Bornes en CHECK, les mêmes que `domain::service_settings`. Chaque valeur changée laisse une ligne d'audit `settings.changed`
-- (nom du réglage, ancienne et nouvelle valeur ; protections du bot : `waits`, ou `cancelled` pour une annulation). app_rw : SELECT, UPDATE de tout sauf `singleton`. app_ro : aucun droit.
-- Fichier des réglages (P2-T42b, `kb::settings_file`) : JSON, `kind` = `waqf-settings`, `format` = 1, 32 Kio au plus. Une colonne
-- neuve va dans ce fichier (`domain::settings_copy`) ou dans la liste du test `ac_p2_t42_settings_file_every_column_placed`.
CREATE TABLE service_settings (
  singleton          boolean PRIMARY KEY DEFAULT true CHECK (singleton),
  everyday_version   bigint NOT NULL DEFAULT 0,      -- refuse l'enregistrement d'une page périmée
  auto_resolve_hours integer,                        -- 24 à 8 760
  reply_cancel_secs  integer,                        -- 0 à 30
  -- sla_{low,normal,high,urgent}_{first,resolution}_hours integer : 1 à 8 760, première réponse <= résolution
  lasting_version    bigint NOT NULL DEFAULT 0,
  auto_close_hours   integer,                        -- 0 : jamais ; sinon 168 à 8 760
  raw_days           integer,                        -- 0 : jamais ; sinon 45 à 3 650
  sent_file_days     integer,                        -- 0 : jamais ; sinon 90 à 3 650
  -- Même groupe et même version, mais toujours une valeur (migration 0171, P2-T40b). Changer `received_file_days` recalcule
  -- `attachments.expires_at` des pièces encore là (déclencheur ; un second refuse à app_rw toute autre valeur dans cette colonne).
  received_file_days      integer NOT NULL DEFAULT 90,   -- jours après la réception ; 0 : jamais ; sinon 30 à 3 650
  bot_list_email_months   integer NOT NULL DEFAULT 24,   -- email laissé avec une idée, 1 à 120
  bot_list_settled_months integer NOT NULL DEFAULT 36,   -- idée faite ou écartée, 1 à 120
  bot_report_days         integer NOT NULL DEFAULT 366,  -- signalement traité du bot, 30 à 3 650
  article_feedback_days   integer NOT NULL DEFAULT 180,  -- avis sur un article, 30 à 3 650
  mailbox_archive_months  integer NOT NULL DEFAULT 24,   -- emails de la boîte rangés aux archives (0185, P2-T16) ; 0 : jamais ; sinon 3 à 120
  anonymise_months        integer NOT NULL DEFAULT 0,    -- vieilles demandes rendues anonymes (0190, P2-T8b5) ; 0 : jamais, au départ ; sinon 6 à 120
  bot_review_days    integer,                        -- 0 : jamais ; sinon 7 à 366 (migration 0160) ; NULL : 30
  -- Place des images gardées (migration 0220, P2-T58), avec sa propre version.
  images_version     bigint NOT NULL DEFAULT 0,
  library_images     integer NOT NULL DEFAULT 1000,  -- en tout, 100 à 3 000
  person_images      integer NOT NULL DEFAULT 100,   -- par personne, hors articles et bot, 10 à 3 000
  -- Rappels et seuils (migration 0165, P2-T40a), avec leur propre version. Toujours une valeur.
  reminders_version     bigint NOT NULL DEFAULT 0,
  sla_soon_hours        integer NOT NULL DEFAULT 4,    -- « bientôt en retard », 1 à 168
  article_review_days   integer NOT NULL DEFAULT 182,  -- 0 : jamais ; sinon 30 à 1 096
  answer_review_days    integer NOT NULL DEFAULT 182,  -- réponses types citées par le bot ; mêmes bornes
  translation_late_days integer NOT NULL DEFAULT 14,   -- traduction du bot dite très en retard, 1 à 366
  notice_keep_hours     integer NOT NULL DEFAULT 0,    -- abandon d'un avis de demande pas parti (0170) ; 0 : jamais ; sinon 24 à 8 760
  -- Fuseau de l'organisation (migration 0169, P2-T40a), avec sa propre version : nom IANA, vérifié à l'enregistrement.
  zone_version       bigint NOT NULL DEFAULT 0,
  time_zone          text NOT NULL DEFAULT 'UTC',
  -- Langues proposées au public et à l'équipe (migration 0175, P2-T41), avec leur propre version.
  languages_version  bigint NOT NULL DEFAULT 0,
  languages          text[] NOT NULL DEFAULT '{fr,ar,en}',  -- parmi celles-là
  default_language   text NOT NULL DEFAULT 'fr',     -- une de `languages`, donc une au moins
  -- Horaires de l'équipe (migration 0206, P2-T32c), avec leur propre version : du lundi au dimanche, « HH:MM-HH:MM » ou vide (pas
  -- de réponse ce jour-là), la fin après le début ; à l'heure de `time_zone`. Au journal : le nom du réglage, sans les heures.
  hours_version      bigint NOT NULL DEFAULT 0,
  team_hours         text[] NOT NULL DEFAULT '{"","","","","","",""}',  -- sept éléments, toujours
  -- Première mise en route (migration 0178, P2-T42a, `store::first_setup`), sans version ni journal : étapes passées par le
  -- propriétaire (name, profile, languages, mailbox, form), et guide fermé (d'office si l'outil avait déjà des demandes).
  setup_passed       text[] NOT NULL DEFAULT '{}',
  setup_ended        boolean NOT NULL DEFAULT false,
  setup_profile      boolean NOT NULL DEFAULT false,  -- un profil a été appliqué (`store::profile`)
  -- Durées de « Mettre en pause », en heures (migration 0168, P2-T40a), avec leur propre version. Toujours une valeur.
  pauses_version     bigint NOT NULL DEFAULT 0,
  pause_usual_hours  integer NOT NULL DEFAULT 24,    -- touche z, 1 à 2 160
  pause_2_hours      integer NOT NULL DEFAULT 1,     -- 0 : pas proposée ; sinon 1 à 2 160, comme les trois suivantes
  pause_3_hours      integer NOT NULL DEFAULT 4,
  pause_4_hours      integer NOT NULL DEFAULT 72,
  pause_5_hours      integer NOT NULL DEFAULT 168,
  -- Brouillons de l'IA (migration 0163, P6-T5b2b), avec leur propre version. Éteints au départ.
  ai_version         bigint NOT NULL DEFAULT 0,
  ai_on              boolean NOT NULL DEFAULT false,
  ai_calls_a_day     integer NOT NULL DEFAULT 100,   -- appels au modèle par jour UTC, 2 à 2 000 (un brouillon : 4 à 6 ; l'écran en exige 4, ou 5 avec un service extérieur)
  ai_fresh_days      integer NOT NULL DEFAULT 365,   -- âge d'une fiche encore utilisée ; 0 : sans limite ; sinon 30 à 3 650
  ai_uses            text[] NOT NULL DEFAULT '{}',   -- migration 0207 (P6-T12), sous ai_version : « fonction:choix », seulement ce qui n'est pas le modèle du serveur
  ai_topics_version  bigint NOT NULL DEFAULT 0,      -- migration 0203 (P6-T10), avec sa propre version
  ai_topics          text[] NOT NULL DEFAULT '{}',   -- sujets réservés par l'organisation, « nom : mot, mot », 20 au plus
  -- Durée des connexions (migration 0172, P2-T40c), avec sa propre version. Le maximum est la règle du service.
  signed_in_version    bigint NOT NULL DEFAULT 0,
  signed_in_idle_hours integer NOT NULL DEFAULT 12,    -- 1 à 12
  signed_in_max_days   integer NOT NULL DEFAULT 7,     -- 1 à 7
  -- Mises à jour de l'application (migration 0188, P2-T52b, `store::service_settings::updates`), avec leur propre version.
  updates_version    bigint NOT NULL DEFAULT 0,
  updates_mode       text NOT NULL DEFAULT 'tell',   -- 'frozen', 'tell', 'security', 'every'
  updates_hour       integer NOT NULL DEFAULT 3,     -- 0 à 23, au fuseau de l'organisation
  -- Ce que le serveur a trouvé, sans journal : dernière vérification, puis la version qui attend (les trois ensemble, ou aucune).
  updates_checked_at timestamptz,
  updates_found      text,                           -- « 1.2.3 »
  updates_security   boolean,                        -- elle, ou une version entre les deux, corrige une faille
  updates_by_hand    boolean,                        -- elle, ou une version entre les deux : un geste avant, ou pas de retour arrière
  -- Signature des réponses (migration 0120, P2-T32b), dans le quotidien mais avec sa propre version. Domaine
  -- `signature_text` : 1 à 300 caractères, 4 lignes au plus, ni ligne vide ni espace aux bords, ni contrôle (hors saut de
  -- ligne) ni marque bidirectionnelle. NULL : le nom de l'outil. Au journal : le nom du réglage, jamais le texte.
  signature_version  bigint NOT NULL DEFAULT 0,
  signature_fr       signature_text,
  signature_ar       signature_text,
  signature_en       signature_text,
  -- Nom de l'outil (migration 0154, P2-T35a), avec sa propre version. NULL : « Waqf Support ». Journal : jamais le texte.
  tool_version       bigint NOT NULL DEFAULT 0,
  tool_name          organisation_line,              -- 40 caractères au plus ; le domaine refuse aussi les invisibles
  -- Couleur de l'organisation (migration 0194, P2-T35b), avec sa propre version. NULL : celle d'origine. Le domaine refuse aussi une couleur
  -- illisible ; lue ainsi en base, celle d'origine vaut. Journal : jamais la valeur.
  accent_version     bigint NOT NULL DEFAULT 0,
  accent             text,                           -- `#rrggbb`, en minuscules
  -- Logo de l'organisation (migration 0199, P2-T35b) : la copie faite par `render`, prise dans `article_images` au moment du choix, sans lien avec
  -- elle. Sa version fait son adresse, `/logo/{version}`. NULL : aucun. Jamais dans le fichier des réglages.
  logo_version       bigint NOT NULL DEFAULT 0,
  logo               bytea,                          -- PNG, 512 Kio au plus
  -- Ce que le public trouve (migrations 0155 et 0157, P2-T37a). Version 0 : jamais enregistré, la configuration du serveur vaut.
  -- Journal : `help_center` ou `contact_form`, état avant et après, et le nom de ce qui change (`mailbox`, `sites`, `disposable`), jamais un site ni un domaine.
  help_version       bigint NOT NULL DEFAULT 0,
  help_center        text,                           -- off, preview ou public ; NULL avec la version 0
  public_bot_version bigint NOT NULL DEFAULT 0,      -- migration 0200, P2-T37d ; journal : `public_bot`
  public_bot         text,                           -- off ou live ; NULL avec la version 0
  form_version       bigint NOT NULL DEFAULT 0,
  form_on            boolean NOT NULL DEFAULT false, -- exige `form_mailbox`
  form_sites         text[] NOT NULL DEFAULT '{}',   -- origines, 20 au plus, sans joker (elles vont dans une CSP)
  form_disposable    text[] NOT NULL DEFAULT '{}',   -- domaines, 10 000 au plus
  form_mailbox       uuid REFERENCES mailboxes (id), -- envoie l'accusé et les réponses
  -- Ce que l'outil envoie (migration 0158, P2-T37b). Version 0 : jamais enregistré, la configuration du serveur vaut.
  -- Journal : `mail_sending` et `mail_canary`, état avant et après.
  mail_version       bigint NOT NULL DEFAULT 0,
  mail_sending       text,                           -- off, replies ou replies_acks ; NULL avec la version 0
  mail_canary        boolean NOT NULL DEFAULT false,
  mail_origin        text,                           -- adresse publique où c'est décidé ; ailleurs, rien ne part
  -- Sites que les réponses et le bot peuvent citer (migration 0189, P2-T37c, `store::links`). Version 0 : jamais enregistré,
  -- `allowed_links` du serveur vaut. Journal : `allowed_links`, nombre de sites ajoutés et retirés.
  links_version      bigint NOT NULL DEFAULT 0,
  allowed_links      text[],                         -- « hôte/début-de-chemin », 50 au plus ; NULL avec la version 0
  routing_on         boolean NOT NULL DEFAULT true,  -- répartition des nouvelles demandes (migration 0121, P1-T13d)
  follow_up_same_person boolean NOT NULL DEFAULT true, -- la suite d'une demande fermée revient à qui la suivait (0198, P1-T24)
  -- Association (migration 0122, P2-T34), imprimée dans la politique publique ; entière ou NULL, avec sa propre version.
  -- Domaine `organisation_line` : 1 à 120 caractères, une ligne, mêmes refus que `signature_text`. Journal : jamais le texte.
  org_version        bigint NOT NULL DEFAULT 0,
  org_name           organisation_line,
  org_address        signature_text,
  org_contact        text,                           -- adresse email publique
  org_host           organisation_line,
  org_mail_host      organisation_line,
  org_backup_days    integer,                        -- 1 à 3 650
  org_outside_eu     boolean,
  privacy_updated_at timestamptz,                    -- dernier changement de l'association, d'une durée de conservation, ou de l'IA (allumée, éteinte)
  -- Protections de la mise en ligne du bot (migration 0153, P5-T17, `store::bot_rules`), avec leur propre version.
  bot_version            bigint NOT NULL DEFAULT 0,
  bot_lockout_on         boolean NOT NULL DEFAULT false, -- 0181 (P5-T17b) : délai de sécurité coché ; sinon rien n'attend
  bot_lockout_hours      integer,                    -- 1 à 168, lu seulement si la case est cochée ; NULL avec le suivant : réglage du serveur
  bot_second_person      text,                       -- always | risky | risky_agents | never
  -- Assouplissement qui attend : les trois ensemble ou aucun, seulement si les deux précédents sont remplis. Passé
  -- `bot_next_at`, ces valeurs sont les règles, sans qu'aucune tâche ne réécrive la ligne.
  bot_next_lockout_on    boolean NOT NULL DEFAULT false,
  bot_next_lockout_hours integer,
  bot_next_second_person text,
  bot_next_at            timestamptz
);

-- État : Existe (migration 0123, P1-T13e, `store::routing`). Règles de répartition des nouvelles demandes, lues dans l'ordre de
-- `position` (F-COLLAB-6). `version` (0125, P1-T13f) : une page périmée est refusée.
-- app_rw : une règle s'ajoute et se modifie, jamais supprimée ; ses parts sont remplacées à chaque enregistrement. app_ro : rien.
CREATE TABLE routing_rules (
  id        uuid PRIMARY KEY DEFAULT uuidv7(),
  name      text NOT NULL,                           -- 1 à 60 caractères, montré dans le fil
  position  integer NOT NULL,
  enabled   boolean NOT NULL DEFAULT true,
  language  text,                                    -- filtres : NULL ne filtre pas
  channel   conv_channel,
  tag_id    uuid REFERENCES tags(id),                -- compte seulement si posée par le système (bot, IA)
  version   bigint NOT NULL DEFAULT 1,               -- migration 0125 (P1-T13f)
  priority  conv_priority,                           -- fixée à l'arrivée (0191, P2-T23, F-CONV-3) ; NULL : n'y touche pas
  product_id uuid REFERENCES catalogue_items(id)     -- filtre (0191) ; [APP] un produit en service
);
CREATE TABLE routing_shares (
  id        uuid PRIMARY KEY DEFAULT uuidv7(),
  rule_id   uuid NOT NULL REFERENCES routing_rules(id) ON DELETE CASCADE,
  agent_id  uuid REFERENCES agents(id) ON DELETE CASCADE,  -- [DB] agent_id ou team_id, exactement un
  team_id   uuid REFERENCES teams(id) ON DELETE CASCADE,
  percent   smallint NOT NULL,                       -- 1 à 100 ; [APP] 100 au plus par règle (`domain::routing::Shares`)
  UNIQUE NULLS NOT DISTINCT (rule_id, agent_id, team_id)
);

-- État : Existe (migration 0052, P1-T11c). Purement informative (« X consulte », « X écrit… ») : une ligne par agent et
-- par demande, remplacée à chaque battement (toutes les 10 s), valable 30 s (`limits::PRESENCE_TTL`, heure de l'application).
-- Pas de tâche de purge : chaque battement efface au plus 100 lignes expirées (`limits::PRESENCE_PURGE_MAX`).
-- app_rw : SELECT, INSERT, DELETE, UPDATE (kind, expires_at) ; app_ro : SELECT. Aucune donnée personnelle.
CREATE TABLE presence (
  conversation_id uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  agent_id        uuid NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  kind            presence_kind NOT NULL,
  expires_at      timestamptz NOT NULL,                -- index presence_expires_at_idx
  PRIMARY KEY (conversation_id, agent_id)
);

-- ===== Outbox =====
CREATE TYPE outbox_kind AS ENUM ('send_email','ack_email','notify_agent','ai_task','webhook','sent_copy');
-- État : Existe (migration 0002, modifiée par 0016, 0017, 0018, 0024 à 0026, 0061, 0064, 0101, 0106).
-- sent_copy (0106, P1-T9b3, EMAIL §4.4) : copie d'une réponse envoyée à déposer dans « Envoyés » ; message_id = la réponse, recipient NULL,
-- payload = '{}', not_before = l'instant de l'envoi, clé `sent_copy:<message>` ; écrite avec « envoyé ». sent_at = déposée ou déjà là ;
-- lease_until échu = reprise (le dépôt cherche d'abord la copie), jamais unknown_result.
-- ack_email (accusé de réception, EMAIL §4.2, P1-T16a) : message_id = l'email reçu, recipient figé, payload = '{}'. [DB] déclencheur
-- outbox_one_ack_per_day (0101) : un second accusé vers la même adresse à moins de 24 h n'est pas inséré, même en concurrence.
-- Demande du formulaire (P3-T1c) : message_id = son message, recipient = `contacts.unverified_email`, mêmes règles.
CREATE TABLE outbox (
  id               uuid PRIMARY KEY DEFAULT uuidv7(),
  kind             outbox_kind NOT NULL,
  idempotency_key  text NOT NULL UNIQUE           -- [DB] préfixe puis 1 à 3 segments hexadécimaux (0016) : jamais une adresse ni un Message-ID
                   CHECK (idempotency_key ~ '^[a-z][a-z_.]{0,40}(:[0-9a-f-]{1,80}){1,3}$'),
  message_id       uuid REFERENCES messages(id) DEFERRABLE INITIALLY DEFERRED,
                   -- 0025 (M10) : lien propre vers le message à envoyer ; clé étrangère vérifiée au COMMIT (la ligne s'écrit avant le message, dans la même transaction) ; obligatoire pour send_email (CHECK outbox_send_email_message_link). Les lectures passent par cette colonne, plus par le JSON
  payload          jsonb NOT NULL,                -- identifiants seulement pour send_email (P1-T9a : message, conversation, Message-ID) ; le corps reste dans messages ; vidé ('{}') 30 jours après sent_at/dead_at/cancelled_at et à l'effacement RGPD
  not_before       timestamptz NOT NULL DEFAULT now(),   -- annulation d'envoi (délai réglé, 10 s par défaut)
  attempts         int NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 5),  -- limits::OUTBOX_MAX_ATTEMPTS
  next_attempt_at  timestamptz NOT NULL DEFAULT now(),
  send_error       text CHECK (send_error ~ '^(smtp_permanent|smtp_transient|network|tls|unknown_result|no_recipient|compose_failed|attachment_missing|attachment_unavailable|imap_auth|folder_missing|copy_failed)(:[245][0-9]{2})?$'),
                   -- P1-T9a (0016, remplace last_error) : code catégorisé et code SMTP seulement ; une réponse SMTP brute peut citer l'adresse du destinataire
  sent_at          timestamptz,
  cancelled_at     timestamptz,                   -- notify_agent (P5-T14e1a) : annonce abandonnée, pas partie dans le délai réglé (avis de demande : notice_keep_hours, jamais sans réglage) ou vieille de 24 h avant la toute première annonce partie (NOTICE_MAX_AGE ; rappel de relecture : toujours), devenue inutile, ou réunie dans un résumé (P2-T12d)
  dead_at          timestamptz,
  held_at          timestamptz,                   -- 0064 (P2-T10a) : réponse retenue par la marche parallèle ; [DB] outbox_held_check : held_at = cancelled_at, jamais sent_at ni dead_at (arrêtée sans envoi, jamais reprise) ; [DB] déclencheur outbox_frozen_columns : une fois posé, ni held_at ni cancelled_at ne changent, même pour app_rw
  settle_checks    smallint NOT NULL DEFAULT 0 CHECK (settle_checks BETWEEN 0 AND 3),  -- 0018 : contrôles d'« Envoyés » déjà faits après un unknown_result (limits::SETTLE_CHECK_DELAYS_SECS)
  recipient        text CHECK (recipient IS NULL OR (length(recipient) <= 254 AND recipient ~ '^[^@[:space:][:cntrl:]<>]+@[^@[:space:][:cntrl:]<>]+$')),
  signatures       text[],                        -- (0120) signatures fr, ar, en figées à la mise en file d'un send_email ; ne changent plus
  tool_name        text,                          -- (0154) nom de l'outil figé avec elles ; NULL : celui d'origine
  language         text CHECK (language ~ '^[a-z]{2,3}$'),  -- (0167) langue de l'email, figée avec elles : celle de la demande, sinon `team_settings.responses_unknown_lang` ; NULL : ligne d'avant ou autre genre
                   -- 0026 (G4) : destinataire figé à la mise en file (adresse du contact à cet instant), recopié par un renvoi ; NULL seulement pour les lignes d'avant 0026 et les autres genres (l'envoi retombe alors sur recipient::primary ; repli à retirer une version plus tard). Déclencheur outbox_frozen_columns : genre, message_id et recipient ne changent plus une fois écrits, et recipient ne revient jamais à NULL. Donnée personnelle
  lease_until      timestamptz,                   -- 0024 : bail d'envoi, posé à la réservation, retiré quand une issue est inscrite ; échu sans issue = fin en unknown_result, jamais de renvoi automatique
  created_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON outbox (next_attempt_at) WHERE sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL;
-- notify_agent (annonces, EMAIL §4.5) : payload = {template, agent_id (qui lit), about (compte concerné, absent pour le bot), at_us (instant du
-- changement, absent hors équipe), conversation (numéro de la demande, mention et assignation, P1-T10c), risks et languages (codes, nouvelle version du bot, P5-T3b4c), mentioned, assigned et more (numéros du résumé, P2-T12d)}, jamais d'adresse, de nom ni de texte ; l'adresse et la langue sont relues dans agents à l'envoi (store::notices).
CREATE INDEX ON outbox (message_id);                -- 0025
CREATE INDEX outbox_acks ON outbox (created_at) WHERE kind = 'ack_email';   -- 0101
CREATE INDEX outbox_notices_sent ON outbox (sent_at) WHERE kind = 'notify_agent' AND sent_at IS NOT NULL;  -- 0214
CREATE INDEX outbox_send_errors ON outbox (send_error) WHERE sent_at IS NULL AND send_error IS NOT NULL;   -- 0214
CREATE INDEX outbox_held ON outbox (held_at) WHERE kind = 'send_email' AND held_at IS NOT NULL;            -- 0217
-- 0217 aussi : inbound_emails_mailbox_received (mailbox_id, received_at), conversation_tags_tag (tag_id), tracking_tokens_revoked et
-- tracking_tokens_expires (liens de suivi à effacer)
-- 0214 aussi : attachments_copy_pending (copies à faire) et conversation_events_replies_sent (rapport par agent)

-- 0026 (G4) : ce qui a été présenté au serveur de courrier, une ligne par tentative, écrite AVANT l'envoi (jamais d'envoi sans trace) ; l'issue se lit dans outbox.
-- Ajout seul pour app_rw (SELECT, INSERT) ; app_ro lit tout sauf `recipient`.
-- État : Existe (migration 0026).
CREATE TABLE outbound_emails (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  outbox_id   uuid NOT NULL REFERENCES outbox(id),
  message_id  uuid NOT NULL REFERENCES messages(id),
  recipient   text NOT NULL,                      -- adresse réellement utilisée (donnée personnelle, jamais journalisée)
  raw_sha256  bytea NOT NULL CHECK (octet_length(raw_sha256) = 32),   -- empreinte du brut composé remis au serveur
  size_bytes  bigint NOT NULL CHECK (size_bytes >= 0),
  attempt     int NOT NULL CHECK (attempt >= 1),  -- rang de la remise ; = outbox.attempts, puis la suite quand une boîte inutilisable prolonge l'attente (EMAIL §4.4)
  handed_at   timestamptz NOT NULL,
  UNIQUE (outbox_id, attempt)
);
CREATE INDEX ON outbound_emails (message_id);
-- 0025 : file des emails stockés en attente (`inbound_emails (received_at, id) WHERE status = 'stored'`) et
-- recherche d'un message par l'empreinte de son brut (`messages (raw_blob_sha256) WHERE raw_blob_sha256 IS NOT NULL`).

-- ===== Base de connaissances =====
-- État : Existe (migration 0096, P4-T1b, `store::articles`). Colonnes exactes dans la migration ; résumé :
-- kb_status        : 'draft','review','published','archived'.
-- kb_collections   : id, slug UNIQUE, titles jsonb (langue → titre), position, revision (0099). app_rw : SELECT, INSERT, UPDATE sauf slug.
-- articles         : une page par langue et sa copie de travail : collection_id, translation_group (l'original du groupe : lui-même
--                    pour un original), original_id (générée, remplie pour un original seulement : une traduction ne se traduit pas
--                    [DB]), locale, slug, title, body_md (≤ 64 Kio), source_version (version de l'original que traduit la copie),
--                    author_id (dernier auteur du texte), status, live_version (version que voit le public), revision (+1 par geste),
--                    updated_at. UNIQUE (locale, slug) et (translation_group, locale). [DB] publié ⇒ live_version ; archivé ⇒ aucune.
--                    app_rw : SELECT, INSERT, UPDATE sauf langue et groupe ; pas de DELETE.
--                    import_key (0174, P4-T3a, `store::help_import`) : identifiant de l'article dans l'ancien outil, le même pour
--                    toutes ses langues, fixe ; UNIQUE (import_key, locale) : relancer l'import ne crée aucun doublon. Une traduction reprise
--                    n'a pas de source_version (« à comparer à l'original », `Link::Pending`) tant que personne n'a dit laquelle elle
--                    traduit ; [DB] sans source, ni publiée ni créée autrement que par l'import.
-- article_versions : (article_id, number) PK, title, body_md, source_version, author_id, reviewed_by (≠ auteur ; absent : l'auteur a
--                    publié seul), created_at. app_rw : SELECT, INSERT seulement (ajout seul) [DB].
-- Une traduction est « à mettre à jour » quand la version qu'elle cite n'a plus le texte de la dernière version publiée de
-- l'original, et signalée aussi quand l'original n'est plus visible : déduit à la lecture (`store::articles::Freshness`), jamais écrit.
-- Historique (P4-T1g1, `store::articles::versions`) : par la clé (article_id, number), sans le texte, 50 par page ; les
-- différences entre deux versions se calculent à la lecture (`domain::text_diff`), rien n'est stocké.
-- [DOM] Au plus 50 collections, 2 000 articles, 30 langues par article, 1 000 versions par article (`domain::limits`).
-- Écarts avec le schéma prévu, et raisons :
--   * versions numérotées par article, au lieu d'un uuid : même façon de faire que bot_versions et response_revisions ;
--   * live_version remplace current_version_id : absente quand l'article n'est pas visible, elle dit ce que voit le public ;
--   * title et body_md aussi sur articles : la copie de travail ne crée pas de version, seule une publication en crée ;
--   * body_html absent : figer un HTML nettoyé figerait aussi un défaut du nettoyage ; le rendu se refait à la lecture (`kb::article_html`, P4-T1d) ;
--   * search_text et tsv absents (l'ADR 0023 a écarté tsvector) : la recherche publique (P4-T2b, `store::help_public::search`)
--     normalise les textes à la lecture, 0,1 s pour 300 articles dans la langue, 0,3 à 0,5 s pour 1 000 : une colonne au-delà.
--   * l'adresse de collection « search » est refusée ([DOM], `SEARCH_SLUG`) : c'est celle de la recherche publique.

-- État : Existe (migration 0099, P4-T1c, `store::article_shelf`), sur articles ET article_versions (figées à la publication) :
--   products, platforms text[] (codes courts triés, ≤ 10 ; vide : tous), app_version_range text (« >=6.2,<7 », forme
--   canonique), authority kb_authority ('official','team', défaut 'team'), valid_from, valid_until [DB] from < until (articles).
--   Sur articles seulement : last_reviewed_at (dernière publication ou « toujours juste »). kb_collections.revision.
--   app_rw : UPDATE de ces colonnes, de slug et collection_id [DB : déclencheur, avant la première publication seulement], et de titles,
--   position, revision des collections.
-- État : Existe (migration 0107, P4-T1e, `store::article_images`), aucun écran encore :
-- article_images   : id (son adresse : /media/{id}), state ('pending','ready','refused'), source bytea (≤ 10 Mio, l'original,
--                    en attente seulement), png bytea (≤ 8 Mio), width, height (prête seulement), refusal ('too_heavy','unreadable',
--                    refusée seulement), attempts, author_id, created_at, settled_at. [DB] états cohérents (CHECK) ; une image prête ou
--                    refusée ne change plus (déclencheur). app_rw : SELECT, INSERT, DELETE, UPDATE sauf auteur et date d'envoi.
-- article_version_images : (article_id, number, image_id) PK, écrites avec la version. [DB] clé étrangère : l'image d'une version,
--                    visible ou non, ne s'efface pas. app_rw : SELECT, INSERT seulement. app_ro : aucun droit sur les deux.
-- [DOM] Au plus 20 images par article, 1 000 images en tout et 100 par personne hors articles et bot (réglables, P2-T58), 2 Gio en tout, bot compris (P5-T15f) ; 3 essais de copie sans réponse, puis `unreadable` ; une image
-- que rien ne cite (ni article, ni réponse type, ni version, changement en attente ou geste annulable du bot) est effacée 30 jours après son envoi
-- (`purge_unused`). Aucune donnée d'un contact : l'effacement ne les touche pas.

-- État : Existe (P4-T3b, migration 0177). Adresses des articles dans un ancien outil, décodées, sans `/` final (`domain::old_path`). La cible
-- est l'article : la redirection suit sa page, et n'existe que s'il est en ligne. app_rw : SELECT et INSERT seulement (écrites par l'import).
CREATE TABLE redirects (from_path text PRIMARY KEY, article_id uuid NOT NULL REFERENCES articles(id));

-- État : Existe (P4-T4a, migration 0127 : types, droits et CHECK dans le fichier). Correction (P4-T4e, migration 0179) :
-- app_rw écrit severity, symptoms, lasts_hours et les textes, et retire le texte d'une langue ; jamais un bulletin.
CREATE TYPE bulletin_status AS ENUM ('investigating','identified','monitoring','resolved');
CREATE TABLE bulletins (
  id uuid PRIMARY KEY DEFAULT uuidv7(), severity smallint NOT NULL, status bulletin_status NOT NULL,
  symptoms text[] NOT NULL DEFAULT '{}', lasts_hours integer,
  published_at timestamptz, ends_at timestamptz, resolved_at timestamptz,
  revision bigint NOT NULL DEFAULT 0, created_by uuid NOT NULL REFERENCES agents(id), created_at timestamptz NOT NULL
);
CREATE TABLE bulletin_texts (
  bulletin_id uuid NOT NULL REFERENCES bulletins(id), locale text NOT NULL,
  title text NOT NULL, message text NOT NULL, workaround text, PRIMARY KEY (bulletin_id, locale)
);
-- État : Existe (P4-T4f, migration 0195). Produits concernés, montrés à l'équipe. app_rw : SELECT, INSERT, DELETE ; app_ro :
-- rien. Le produit doit être en service, ou déjà sur ce bulletin (`store::bulletins`, sous verrou).
CREATE TABLE bulletin_products (
  bulletin_id uuid NOT NULL REFERENCES bulletins(id), item_id uuid NOT NULL REFERENCES catalogue_items(id),
  PRIMARY KEY (bulletin_id, item_id)
);
-- État : Existe (P4-T4c, 0137).
ALTER TABLE conversations ADD FOREIGN KEY (bulletin_id) REFERENCES bulletins(id);
-- Réponse groupée (P4-T4c, 0138, Existe) : le bulletin d'où vient un message public ; une seule réponse en file ou partie
-- par demande et par bulletin. Deux vues, lues par app_rw : bulletin_answered (réponse donnée, ou peut-être arrivée) et
-- bulletin_waiting (demandes liées qui attendent ; `ready` : la réponse peut partir).
ALTER TABLE messages ADD bulletin_id uuid REFERENCES bulletins(id) CHECK (bulletin_id IS NULL OR kind = 'public_reply');
CREATE UNIQUE INDEX messages_one_bulletin_reply ON messages (bulletin_id, conversation_id)
  WHERE bulletin_id IS NOT NULL AND delivery IN ('queued', 'sent');

-- État : jamais créée, REMPLACÉE par les tables bot_* ci-dessous (ADR 0016, BOT §5).

-- État : Prévu (ADR 0019, BOT §16) :
--   (la place des blocs et leurs notes, hors empreinte et sans audit, existent : 0149 et 0196),
--   bot_flow_stops (arrêt d'un parcours, motif en liste fermée) ; compteurs par bloc (P5-T8). La délégation
--   (ancienne P5-T13) devient les droits en plus bot_publish et bot_resume de agent_grants (P5-T14b).

-- État : Existe (migration 0040, P5-T3a). Colonnes exactes dans la migration ; résumé :
-- bot_versions  : number PK, origin (first|publish|fix|withdraw|rollback), languages, plan, texts (copie des textes),
--                 content_digest, record_digest, note ≤ 300, author_id (absent pour « first »), approver_id ≠ auteur,
--                 created_at. app_rw : SELECT, INSERT (ajout seul), et le caviardage (0140).
-- bot_live      : une ligne (id = 1), version → bot_versions, state (running|stopped), jamais en marche sans version ;
--                 insérée « stopped » sans version par la migration. app_rw : SELECT, UPDATE de version et d'état.
-- bot_draft     : une ligne (id = 1), format, revision, next_id, base_version, plan (format du fichier d'échange sans
--                 réponses, en text octet pour octet, ≤ 4 Mio depuis 0128), updated_by, updated_at.
-- bot_draft_ops : un geste par ligne, op_id UNIQUE (rejeu sans effet), revision, gesture, target, author_id, created_at,
--                 previous (plan d'avant, gardé pour les 50 derniers gestes que l'on peut encore annuler ou rétablir). Vidée à la mise en ligne (P5-T3b).
-- 0041 (P5-T3b2) : bot_versions.op_id uuid UNIQUE, identifiant de l'opération de mise en ligne (rejeu sans seconde version),
--                 absent pour la première version (commande du serveur). texts = fichier d'échange canonique (plan et réponses
--                 citées, textes des langues servies) ; record_digest = empreinte de l'enregistrement (numéro, origine,
--                 empreinte du contenu, note).
-- 0044 (P5-T3b3) : bot_live.stop_reason, motif du dernier arrêt en liste fermée (account_at_risk, wrong_answer, broken,
--                 other), jamais pour un bot en marche ; app_rw : UPDATE de la colonne. Arrêt et relance : store::bot_live.
-- 0045 (P5-T3b3b) : CHECK ((origin = 'first') = (number = 1)) sur bot_versions : la première version (commande du serveur,
--                 sans auteur) est la seule d'origine « first » ; toute autre porte un auteur.
-- 0046 (P5-T3b4b) : bot_discarded, écarts entre la dernière mise en ligne et la version remise par le dernier retour :
--                 version (le retour), change (added|removed|moved|text|kind|mark|response), topic, place
--                 (welcome|label|message, pour « text »), response_id (pour « response »), lang ; codes seulement, jamais
--                 de texte. Remplacés à chaque retour ; la mise en ligne est refusée tant qu'il en reste. app_rw : SELECT,
--                 INSERT, DELETE. Retour arrière : store::bot_rollback (les gestes en attente sont gardés).
-- 0047 (P5-T3, X39) : bot_live.instance, empreinte « système/ligne de temps/base » de l'instance PostgreSQL qui sert la
--                 base, relevée au démarrage (store::bot_live::check_instance) ; un écart (restauration) arrête le bot.
--                 app_rw : UPDATE de la colonne.
-- 0128 (P5-T3e) : format 2, le graphe (ADR 0019) ; format 3 écrit depuis P5-T15b, sans migration (BOT §8). bot_draft : format ≥ 2, next_id = prochain bloc, next_flow = prochain
--                 parcours (jamais reculés), plan ≤ 4 Mio, relu par kb::bot_format::read_graph_plan puis le domaine.
--                 bot_versions.texts = fichier au format du jour ; plan n'est plus écrit (vide), à retirer une version plus tard.
--                 bot_discarded : change (flow_added|flow_removed|flow_moved|flow_name|flow_kind|block_order|block_added|
--                 block_removed|kind|links|text|response), une seule cible parmi flow, block et response_id, place
--                 (block|button) et button (rang) pour « text » ; topic n'est plus écrit, à retirer une version plus tard.
-- 0132 (P5-T3b4b2) : bot_discarded.change admet « language » (langue servie d'un seul côté, dans lang, sans autre cible).
--                 La mise en ligne garde la marque d'une réponse qu'elle ne montre pas.
--                 Retirer un sujet (P5-T6b, store::bot_fix, sans migration) ajoute une marque « kind » ; une correction seule garde
--                 les marques et les gestes en attente. bot_versions.origin : « fix » et « withdraw » servent depuis ce lot.
-- 0135 (P5-T3c3, V1) : bot_approvals, dernier accord de chaque compte : approver_id PK, content_digest (32 octets),
--                 approved_at ; vidée à chaque nouvelle version, valable 7 jours (BOT_APPROVAL_VALIDITY). L'accord retenu va
--                 dans bot_versions.approver_id et à l'audit. agent_sponsors (agent_id, sponsor_id) : qui a invité ce compte,
--                 changé son rôle ou coché un de ses droits en plus ; ajout seul. Reprise incomplète pour les comptes d'avant 0135
--                 (invitations purgées, rôles : auteur à l'audit seulement), à compléter avant P5-T9.
-- 0139 (P5-T3d) : bot_draft_ops.file_digest, empreinte SHA-256 du fichier d'un geste « import », et de lui seul : le même
--                 identifiant avec un autre fichier est refusé. Import et export : store::bot_exchange.
-- 0140 (P5-T3d) : bot_versions.redacted_at ; CHECK : texts, plan et note vides si renseigné. app_rw reçoit UPDATE sur ces
--                 quatre colonnes ; le déclencheur bot_versions_redaction n'admet que le premier caviardage d'une version
--                 qui n'est pas désignée par bot_live (tout rôle sauf migrator et superutilisateur). store::bot_redact.

-- 0142 (P5-T15d, `store::bot_trail`) : bot_answers, réponses données au bot avant d'écrire, déclarées par le visiteur. PK
--                 (conversation_id, rank 1 à 5) ; version → bot_versions (NULL : inconnue) ; question (numéro du bloc, une fois
--                 par demande) ; verified (jamais sans version) ; value (≤ 1000). L'intitulé se lit dans la version. app_rw :
--                 SELECT, INSERT (pas pour un contact effacé), DELETE (pour un contact effacé seulement). app_ro : rien.
-- 0145 (P5-T16a, `store::bot_lists`) : listes sans demande.
-- bot_lists : id, name (≤ 60, unique sans égard à la casse parmi celles en service), created_at, archived_at. Jamais supprimée.
-- bot_list_entries : id, list_id, bot_version → bot_versions, bot_at (« parcours.bloc.appel »), locale, created_at, status
--                 (new, selected, done, discarded), status_since, note (≤ 5 000), revision (une page périmée est refusée),
--                 merged_into (doublon rangé sous une entrée de la même liste, dont il suit l'état ; NULL si elle disparaît).
-- bot_list_answers : (entry_id, rank 1 à 5) PK, question (une fois par entrée), is_email, value (≤ 1000). Jamais modifiées.
-- L'id d'une entrée envoyée par un visiteur (P5-T16b) est un UUID version 8 calculé sur sa clé et son contenu : un renvoi retrouve la même.
-- 0146 (P5-T16c) : bot_list_entries.note_search et bot_list_answers.value_search, GENERATED ALWAYS AS (search_normalize(…)) STORED,
--                 index GIN trigrammes, lus par `store::bot_entries` ; index (created_at, id) pour toutes les listes ensemble.
-- 0147 (P5-T16c3) : bot_list_entries.conversation_id → conversations, unique : la demande née de l'entrée ; effacée avec son contact.
-- [DOM] 20 listes en service, 200 en tout, 50 000 entrées par liste ; jamais de chaîne de doublons (verrou de la liste). Conservation (`bot_lists::purge`,
-- tâche `purge_acces`, 1 000 par passage) : réponse « email » effacée 731 jours après l'envoi, entrée faite ou écartée supprimée
-- 1 096 jours après ce geste ; une entrée ouverte reste. app_rw : pas de DELETE sur bot_lists. app_ro : aucun droit.
-- 0148 (P5-T5d, `store::bot_reports`) : bot_reports, signalements d'un texte du bot par l'équipe : id, block (numéro du bloc, jamais
--                 réutilisé), version → bot_versions (celle qui a été lue ; NULL : les changements en attente), reason (outdated,
--                 no_answer, translation), lang (avec « translation » seulement), comment (≤ 500), author_id, created_at ; outcome
--                 (fixed, up_to_date, duplicate, intended), settled_by, settled_at, écrits ensemble une seule fois [DOM]. Unique par bloc,
--                 auteur, motif et langue tant qu'il est ouvert. [DOM] 200 ouverts au plus, dont 50 par auteur. Conservation (`bot_reports::purge`, tâche
--                 `purge_acces`) : supprimé après la durée réglée (366 jours après la suite donnée, sans réglage). app_ro : aucun droit.
-- 0151 (P5-T8a, `store::bot_stats`) : bot_stats_daily, chiffres anonymes du bot : (day en UTC, version → bot_versions, lang, channel (site,
--                 app), block, event (shown, next, solved, team, listed)) PK, count. Aucune autre colonne sans revoir la politique de
--                 confidentialité. [DOM] 5 000 au plus par ligne. Conservation (`bot_stats::purge`, tâche `purge_acces`) : 757 jours.
--                 app_rw : SELECT, INSERT, DELETE, UPDATE (count). app_ro : aucun droit. Lue par `bot_stats::figures` (P5-T8b1), avec
--                 les imports du journal d'audit : ceux-ci séparent les numérotations des blocs.
-- 0160 (P5-T8b3b, `store::bot_reviews`) : bot_reviews, revues du bot : id, reviewer_id → agents, reviewed_at. [DOM] Une par heure au plus.
--                 app_rw : SELECT, INSERT. app_ro : aucun droit. L'intervalle : `service_settings.bot_review_days`.
-- 0149 (P5-T7, `store::bot_layout`) : bot_layout, blocs déplacés à la main dans le dessin des changements en attente : block (numéro)
--                 PK, x, y (écart avec la place calculée, pixels, sens de lecture ; ±20 000, pas tous deux nuls). Sans ligne : place
--                 calculée. Hors empreinte, révision et journal. Lignes de blocs retirés gardées pour « Annuler », ôtées au-delà de
--                 600 lignes [DOM] ; un import qui change le graphe vide la table. app_ro : aucun droit.
-- 0196 (P5-T7, `store::bot_notes`) : bot_notes, notes de l'équipe sur les blocs des changements en attente : block (numéro) PK, text (1 à
--                 500 caractères [DB]). Hors empreinte, révision, journal et versions. Note d'un bloc retiré gardée pour « Annuler », ôtée au-delà
--                 de 600 lignes [DOM] ; un import qui change le graphe vide la table, comme son annulation et son rétablissement : `undo` et `redo`
--                 d'un import gardent son `file_digest` dans bot_draft_ops. app_rw : SELECT, INSERT, DELETE, UPDATE (text). app_ro : aucun droit.
-- 0202 (P5-T12b, `store::bot_presence`) : bot_presence, qui modifie le bot en ce moment : agent_id PK → agents [CASCADE], flow, block (numéros,
--                 sans clé étrangère ; block vide : aucun bloc ouvert), kind (presence_kind), expires_at. Même règle que `presence` : battement de
--                 10 s, valable 30 s, lignes expirées effacées au battement. app_rw : SELECT, INSERT, DELETE, UPDATE (flow, block, kind,
--                 expires_at). app_ro : aucun droit. Hors de l'export complet.
-- 0143 (P5-T15f, `store::bot_review`) : bot_version_images, (version, image_id) PK, écrites avec la version ; image_id →
--                 article_images [DB] : l'image d'une version ne s'efface pas. app_rw : SELECT, INSERT, DELETE (déclencheur
--                 bot_version_images_kept : version caviardée seulement ; tout rôle sauf migrator et superutilisateur). app_ro : rien.
-- 0144 (P5-T5c2) : bot_live.stopped_version → bot_versions (la version vue du public au moment de l'arrêt, gardée si une autre
--                 est mise en place ou si le motif s'aggrave), stopped_by → agents (vide : l'outil), stopped_at ; vidées à la relance.
--                 app_rw : UPDATE des trois colonnes.

-- État : Existe (migration 0116, P4-T2c, `store::article_feedback`) :
-- article_feedback : id bigint croissant, (article_id, version_number) → article_versions (la version en ligne à l'envoi),
--                    locale, useful, comment (≤ 500, facultatif), created_at. Ni IP, ni empreinte, ni navigateur, ni référent.
--                    app_rw : SELECT, INSERT, DELETE, jamais UPDATE. app_ro : aucun droit.
-- [DOM] 100 000 avis au plus (le plus ancien part à l'envoi suivant) ; effacés après la durée réglée (180 jours sans réglage) par la purge des traces
-- d'accès, 1 000 par passage d'une heure.
-- Le commentaire est en clair, comme les notes et les messages (pas de chiffrement par colonne). Il peut contenir un nom ou
-- une adresse : il n'entre dans aucun journal, mais l'effacement d'une personne (P2-T8b) ne le retrouve pas, rien ne le
-- reliant à un contact. D'où une durée courte sans réglage. L'export d'un contact ne le contient pas non plus.

-- ===== Widget =====
-- État : Existe (migration 0097, P3-T1a). Défis de preuve de travail déjà utilisés : la clé primaire garantit l'usage
-- unique. Écrite dans la transaction qui crée la demande (`store::contact_form::create`) ; oubliée une heure après l'échéance du défi
-- (`limits::WIDGET_SPENT_GRACE`), 100 lignes au plus par passage. app_rw : SELECT, INSERT, DELETE ; rien pour app_ro.
-- Aucune donnée personnelle, aucun lien avec la demande.
CREATE TABLE contact_form_challenges (
  nonce      bytea PRIMARY KEY CHECK (octet_length(nonce) = 16),
  expires_at timestamptz NOT NULL                      -- index contact_form_challenges_expires_at_idx
);

-- État : Existe (migration 0100, P3-T1b). Réponses déjà données du formulaire (`Idempotency-Key`), gardées 24 heures
-- (`limits::IDEMPOTENCY_KEEP`) puis oubliées. L'empreinte de la demande est salée par la clé, que la base ne garde pas :
-- aucune donnée personnelle, rien à effacer. app_rw : SELECT, INSERT, DELETE ; rien pour app_ro.
CREATE TABLE contact_form_replies (
  key_sha256      bytea PRIMARY KEY CHECK (octet_length(key_sha256) = 32),
  request_sha256  bytea NOT NULL CHECK (octet_length(request_sha256) = 32),
  conversation_id uuid NOT NULL REFERENCES conversations(id),
  expires_at      timestamptz NOT NULL                 -- index contact_form_replies_expires_at_idx
);

-- État : Existe (migrations 0104 et 0111, P3-T1c et d). Jetons de suivi du formulaire, envoyés seulement dans l'accusé de réception. La ligne
-- s'écrit avec la trace de la remise, avant l'envoi ; un nouvel essai révoque le jeton du précédent. [DB] un seul jeton valable par
-- demande (index unique partiel `tracking_tokens_one_live`) ; révocation définitive (déclencheur
-- `tracking_tokens_revoked_for_good`). Un contact effacé : jetons révoqués par le déclencheur
-- `contacts_erased_revoke_tracking`. app_rw : SELECT, INSERT, UPDATE (revoked_at), DELETE (échus ou révoqués
-- depuis 30 jours, `store::access_purge`) ; rien pour app_ro. Lu par `store::tracking` (P3-T3, page `web::tracking_page`) : le
-- lien vaut 90 jours après le dernier échange public, `expires_at` n'en est que le minimum.
CREATE TABLE tracking_tokens (
  token_hash       bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),  -- SHA-256 du jeton de 128 bits
  conversation_id  uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE, -- index tracking_tokens_conversation_idx
  created_at       timestamptz NOT NULL,
  expires_at       timestamptz NOT NULL CHECK (expires_at > created_at),     -- limits::TRACKING_TOKEN_VALIDITY (90 jours)
  revoked_at       timestamptz
);

-- ===== IA =====
-- État : Existe (migration 0161, P6-T5b2, `store::ai_runs`), demandé depuis la page d'une demande, pris par la tâche `brouillons_ia` :
-- ai_runs : un passage de l'IA, demandé par un agent ; aussi sa file d'attente. id, conversation_id, message_id (message reçu lu),
--           requested_by → agents, requested_at, lang (langue de la réponse), started_at, finished_at, calls, input_used,
--           output_used (le pire au départ, puis la dépense réelle : leur somme du jour UTC est le budget dépensé), model, rules_version,
--           question_cut ; à la fin, soit proposal (answer, question), soit reason (liste fermée `domain::ai_run::Reason`). Aucun texte.
--           [DB] un seul passage pas fini par demande. [DOM] 20 pas finis au plus en tout, un seul fait à la fois.
-- ai_drafts : run_id PK, body : le texte proposé, valeurs du contact remises, comme un brouillon d'agent.
-- ai_run_sources : (run_id, place) PK, kind (response, article, bulletin), source_id, version et section d'un article, title : fiches
--           citées. Sans clé étrangère : la trace reste si la fiche disparaît.
--           Conservation (`ai_runs::purge`, tâche `purge_brouillons`) : texte 30 jours (`DRAFT_KEEP`), passage jamais fini un jour, trace
--           12 mois. app_ro : aucun droit.
-- ai_service : (migration 0197, P6-T11e1, `store::ai_service`, ADR 0031) le service d'IA extérieur, une ligne au plus. id, revision (change à
--           chaque enregistrement), address, model, clé d'API chiffrée (key_version, key_nonce, key_sealed : AES-256-GCM, sous-clé HKDF
--           d'`ip_hash_key`, liée à id et address), key_saved_at, tested_at (essai réussi avec ces réglages exacts), tries, tries_since
--           (10 essais par quart d'heure), contract_at, contract_by, register_at, register_by. Changer d'adresse remet tout à zéro.
--           Hors de l'export complet ; app_rw ne modifie ni id ni address ; app_ro : aucun droit. Qui s'en sert : `service_settings.ai_uses` (P6-T12b), remis au modèle du serveur quand l'adresse change ou que le service est oublié.
-- ai_sandbox : (migration 0201, P6-T7, `store::ai_sandbox`) un essai de l'IA sur une question inventée, demandé par un administrateur ; aussi sa
--           file d'attente. id, requested_by → agents, requested_at, lang, question, puis comme `ai_runs` (started_at, finished_at, calls,
--           input_used, output_used, comptés dans le même budget du jour, model, rules_version, proposal ou reason, question_cut), et le
--           chemin : masked (question lue par le modèle), failed_check (1 à 14, AI §4), raw (réponse refusée), body, cards (fiches lues, JSON),
--           sent (migration 0215 : le dernier texte parti vers le service extérieur ; nul, rien n'est parti, sauf arrêt brutal de l'application pendant l'essai).
--           [DB] un seul essai pas fini par personne. Aucun lien avec une demande ou un contact. Oublié deux jours après son départ
--           (`AI_SANDBOX_KEEP`, tâche `purge_brouillons`). Hors de l'export complet ; app_ro : aucun droit.
-- ai_texts : (migration 0205, P6-T3, `store::ai_texts`) un texte que l'IA écrit pour un agent, et sa file d'attente. id, kind (message : traduction d'un
--           message reçu, vue de l'équipe ; reply : celle de sa réponse, vue de son auteur ; summary : résumé de l'échange, vu de l'équipe), conversation_id, message_id, requested_by → agents,
--           requested_at, lang (langue demandée), source (la réponse à traduire), read_mark (résumé : empreinte des messages lus), puis comme `ai_runs` (started_at, finished_at, calls,
--           input_used, output_used, dans le même budget du jour, model, rules_version) ; à la fin body ou reason, source_cut, numbers_differ.
--           [DB] une seule demande pas finie par message, sorte et langue ; pour une réponse, par demande et auteur. L'original n'est jamais touché. Oublié en 30 jours (`DRAFT_KEEP`), jamais
--           fini : un jour (`purge_brouillons`). Hors de l'export complet ; app_ro : aucun droit.
-- ai_tags : (migration 0219, P6-T4a, `store::ai_tags`) étiquette que l'IA propose à l'arrivée, une ligne par demande lue : conversation_id,
--           message_id (premier message reçu), started_at, finished_at, calls, input_used, output_used (le pire au départ, puis le réel,
--           même budget du jour), model, rules_version, tag_id → tags (nul : rien à proposer), dismissed_at et dismissed_by → agents (écartée).
--           Rien n'y est posé : une étiquette ajoutée va dans `conversation_tags`, comme les autres. Oublié en 30 jours (`DRAFT_KEEP`, tâche
--           `purge_brouillons`). Hors de l'export complet ; app_ro : aucun droit.
-- ai_orders : (migration 0216, P1-T25b, `store::ai_orders`) dépense d'une phrase de « Demander » lue par le modèle : id, started_at, model, calls,
--           input_used, output_used (le pire au départ, puis le réel), dans le même budget du jour. Ni la phrase, ni son auteur, ni le choix.
--           Oubliée après deux jours (`AI_ORDERS_KEEP`, tâche `purge_brouillons`). Hors de l'export complet ; app_ro : aucun droit.
-- État : Prévu (P6-T5). Aucune migration ne la crée.
CREATE TABLE ai_feedback (ai_run_id uuid REFERENCES ai_runs(id) ON DELETE CASCADE,
                          by_agent uuid REFERENCES agents(id), by_contact boolean NOT NULL DEFAULT false,
                          rating smallint NOT NULL CHECK (rating IN (-1,1)), comment text, at timestamptz NOT NULL DEFAULT now());

-- ===== Paramètres et audit =====
-- État : Existe (migration 0001) mais AUCUN code ne la lit ni ne l'écrit (seuls des tests l'utilisent).
CREATE TABLE settings (key text PRIMARY KEY, value jsonb NOT NULL, updated_by uuid REFERENCES agents(id),
                       updated_at timestamptz NOT NULL DEFAULT now());

-- Schéma audit, possédé par audit_owner (NOLOGIN, sans membre) : ni migrator ni l'application ne peuvent modifier, désactiver ou supprimer
-- le journal. Seul un superutilisateur le peut, d'où verify_chain et l'export signé.
-- État : Existe (migration 0003, avec `audit.chain_lock`).
CREATE TABLE audit.audit_log (                    -- migration 0003 (P0-T6a), qui fait foi
  seq        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  at         timestamptz NOT NULL DEFAULT now(),  -- clock_timestamp() lu sous le verrou (suit l'horloge système, qui peut reculer)
  actor_kind text NOT NULL CHECK (actor_kind IN ('agent','contact','system','bot')),
  actor_id   uuid,                                -- présent si et seulement si agent ou contact
  action     text NOT NULL,                       -- code « a.b.c » : minuscules, chiffres, _ et points
  target     text,                                -- « genre:uuid » seulement
  ip_hash    bytea,                               -- HMAC à clé de l'IP (pas l'IP en clair), 32 octets
  details    jsonb NOT NULL DEFAULT '{}',         -- audit.details_ok : objet plat, ≤ 16 clés, ≤ 4 Kio, valeurs nombre/booléen/code/uuid/empreinte SHA-256 en 64 caractères hexadécimaux (0041)
  prev_hash  bytea NOT NULL UNIQUE,               -- 32 octets ; 32 octets nuls pour la première ligne
  hash       bytea NOT NULL                       -- audit.audit_hash(...) = SHA-256(prev_hash || ligne canonique)
);
-- [DB] personne ne peut UPDATE/DELETE/TRUNCATE : déclencheurs ENABLE ALWAYS (actifs même en mode réplication). Export quotidien en Object Lock.
-- L'application écrit via audit.audit_append(...) : SECURITY DEFINER possédée par audit_writer (SELECT et INSERT sur la table,
-- verrou de audit.chain_lock), exécutable par le seul app_rw, SET search_path = pg_catalog, pg_temp et lock_timeout = 2s. Le verrou
-- de ligne de chain_lock (FOR UPDATE, réservé à audit_writer) sérialise la chaîne. L'audit est ainsi dans la même transaction que l'état
-- (ARCHITECTURE §7). app_rw n'a aucun droit sur la table ; app_ro la lit et appelle audit.verify_chain(), qui renvoie le seq de la
-- première ligne rompue (NULL si intacte).
-- Ligne canonique (indépendante des réglages de session), champs séparés par « \n » : « audit-v1 », at en microsecondes Unix,
-- actor_kind, actor_id, action, target, ip_hash en hexadécimal (vide si absent), details en texte jsonb, en dernier (le texte jsonb
-- échappe les sauts de ligne : la ligne est sans ambiguïté). seq n'en fait pas partie. Vecteur figé : ac_p0_t6_canonical_hash_vector.
-- La suppression des dernières lignes ne se voit que par l'export quotidien.
-- La migration retire aussi TEMPORARY sur la base à PUBLIC (aucun objet dans pg_temp pour détourner une fonction SECURITY DEFINER).
-- Export (P0-T6c, store::audit), un fichier JSONL :
--   1. en-tête {"after_seq":N,"anchor":"<hex>","format":"audit-export-v1","kid":"<16 hex>"} ; anchor = hash actuel de la ligne N
--      (32 octets nuls si N = 0 ; ligne disparue => export refusé, AnchorMissing) ; kid = 8 premiers octets de SHA-256("audit-export-kid\n" || clé) ;
--   2. une ligne JSON par entrée (seq, at_us, actor_kind, actor_id, action, target, ip_hash, details en texte jsonb, prev_hash et hash en hexadécimal) ;
--   3. fin {"complete":bool,"end":true,"rows":k} ; complete est faux si une borne a coupé l'export (le suivant reprend au dernier seq) ;
--   4. {"signature":"hmac-sha256:<hex>"} = HMAC-SHA-256(clé d'export, "audit-export-v1\n" || lignes 1 à 3).
-- La vérification exige l'ancre attendue (last_hash du dernier export vérifié) : un export, même vide, se raccroche au précédent.
-- Bornes de domain::limits : codes de 4 segments de 32 octets au plus, 16 détails à clé d'un segment, 100 000 lignes et 32 Mio par export.
-- Catalogue des produits, plateformes et thèmes (P2-T33, migration 0126) : **Existe**. Vide au départ, jamais de DELETE.
CREATE TABLE catalogue_items (id uuid PRIMARY KEY DEFAULT uuidv7(), kind text, slug text,  -- le code ; UNIQUE (kind, slug), figés
  label_fr text, label_ar text, label_en text, position smallint, retired boolean, version bigint);  -- 100 par sorte, rang 0 à 999
-- [DB] app_rw : SELECT, INSERT, UPDATE des libellés, du rang, du retrait et de la version ; app_ro : SELECT.
```

## Invariants de domaine (résumé, testés et en partie prouvés)

| ID | Invariant |
|---|---|
| INV-1 | Le statut ne change que par `transition()` ; toute transition appliquée appartient à la table d'ARCHITECTURE §5 |
| INV-2 | Une note interne ne produit jamais d'email sortant |
| INV-3 | `version` augmente de exactement 1 à chaque commande acceptée et jamais autrement |
| INV-4 | Au plus une réponse publique est mise en file par couple (conversation, version de base) |
| INV-5 | *(retiré le 9 déc. 2026 avec les demandes sensibles : une étiquette suffit, SPEC §9)* |
| INV-6 | Un email avec le même `message_id_hash` ou `raw_sha256` n'est stocké qu'une fois (le brut : `inbound_emails`, P1-T2 ; le `Message-ID` : P1-T3) |
| INV-7 | Un contact effacé n'a plus aucune donnée personnelle, dans toutes les tables et tous les blobs de la liste d'effacement ci-dessous |
| INV-8 | Au moins un admin actif existe toujours |
| INV-9 | Tout jeton (session, invitation, suivi, réponse) n'est stocké que haché |
| INV-10 | Le public ne reçoit que la version désignée et non arrêtée du bot, qui a passé la vérification « prêt » (formulaire à un clic de tout écran, BOT §6) |
| INV-11 | Aucun `conversation_events.payload` ni `audit_log.details` ne contient de donnée personnelle |

## Export d'un contact (SPEC F-CONTACT-5)

**Existe (P2-T8b3)** : `store::contact_export::export` (capacité `CanExportPerson`), appelé par la commande `app contact-export` ; depuis l'écran
`/c/{numéro}/export` (P2-T8b6), `gather`, `pack` puis `release` mettent les mêmes fichiers dans une archive `.zip` en mémoire. Tout est lu dans une
transaction `REPEATABLE READ` en lecture seule, puis écrit, pour la commande, dans un dossier neuf (0700, fichiers 0600) : `export.json` et des fichiers `000001.bin`,
`000002.eml`… dont le nom n'est qu'un numéro. Une table ajoutée à la liste d'effacement ci-dessous se décide aussi ici. Format `contact-export-v1`
(un champ ajouté garde la version, un champ retiré ou changé de sens la change ; dates en UTC, `AAAA-MM-JJTHH:MM:SSZ`) :

- `format`, `exported_at_unix_seconds` ;
- `counts` : `messages`, `files_present`, `contents_expired`, `contents_absent` ; `left_out` : `internal_notes`, `replies_not_sent_to_this_contact`, `replies_returned` (nombres seulement) ;
- un **contenu** est toujours `state` + `file` : `present` (nom du fichier), `expired` (purgé, durée de garde passée, `file` à `null`) ou `absent` (il devrait être dans le stockage et n'y est pas, `file` à `null`) ;
- `contacts` : la fiche (`id`, `name`, `former_names`, `locale`, `mosque_ref`, `unverified_email`, `created_at`, `emails` avec `email`, `status`, `created_at`), et celles des contacts fusionnés en lui ;
- `conversations` : `number` (`WS-12`), `subject`, `channel`, `status`, `language`, `attributes`, `tags`, `created_at`, `bot_answers` (P5-T15d : `question`, l'intitulé par langue, vide si la version est effacée ou inconnue ; `answer` ; `verified`), et `messages` : `from` (`contact`, `support` ou `bot`, jamais le nom d'un agent), `address` (expéditeur déclaré), `at`, `language`, `text`, `raw_email` (un contenu, ou `null` si le message n'est pas un email reçu), `files` (`name`, `mime`, `size_bytes`, `scan`, et un contenu) ;
- `list_entries` (P5-T16a) : ce qu'il a envoyé dans une liste sans demande en laissant une adresse de sa fiche : `list`, `language`, `created_at`, `answers` (`question` par langue, `answer`) ; ni l'état ni la note de l'équipe, ni une entrée trouvée par une adresse seulement déclarée ;
- `messages_in_other_conversations` : ce qu'il a écrit dans la demande de quelqu'un d'autre (son message et le numéro de la demande, rien d'autre) ;
- `emails_without_message` : ses emails refusés, en double ou en échec, dont le brut est encore là (`outcome`, `received_at`, `raw_email`).

Une réponse n'est exportée que si le registre `outbound_emails` prouve qu'elle est partie vers une adresse de sa fiche, et vers aucune autre ; destinataire
effacé ou inconnu, ou envoi sans registre : laissée de côté et comptée. `replies_returned` compte
les réponses en échec (`failed`) dont le registre porte une adresse de sa fiche : revenues, ou refusées par un serveur de courrier. Les réponses en file
(`queued`), retenues (`held`) ou annulées (`cancelled`) ne sont pas parties : ni exportées ni comptées. Non signalés : les réponses reçues dans la demande de quelqu'un d'autre, et les
emails encore sans issue dans `inbound_outcomes`.

Jamais dans l'export : notes internes (celles des demandes et `contacts.notes`), brouillons, réponses jamais parties, messages d'un autre contact, noms des agents, priorité, suivi et échéances. Refus : contact inconnu, effacé, ou fusionné dans un autre
(l'erreur dit lequel exporter). Au-delà d'une borne `CONTACT_EXPORT_*`, rien n'est écrit.

## Export complet de portabilité (SPEC F-GDPR-3)

**Existe (P2-T13a, T13b, T13d)** : `store::full_export::export` (capacité `CanExportEverything`, D21), lancé depuis `/admin/export` et fait par la tâche `copie_complete`. Le dossier (0700,
fichiers 0600) paraît entier sous son nom, après la ligne d'audit `data.exported` (auteur et nombres), ou pas du tout ; si une personne est effacée pendant la copie, l'export est refusé.
Si le renommage final échoue, la ligne d'audit reste sans dossier. Format `full-export-v1` :
- `<table>.jsonl` : une ligne JSON par ligne de la table (`to_jsonb` de PostgreSQL : `bytea` en `\x…`, dates ISO 8601), colonnes calculées comprises ;
- `files/<sha256>` : chaque contenu de `blob_dir` encore gardé (emails bruts, pièces jointes et leur copie, fichiers des réponses), sous son empreinte,
  celle que citent les tables. Un contenu purgé ou effacé avant l'export n'y est jamais ;
- `files.jsonl` : `sha256`, `state` (`present`, `absent` du stockage, `damaged`, `unreadable` : le disque refuse de le lire) et `bytes` de chacun. Aucun n'arrête l'export, sauf plus de 100 illisibles, ou des illisibles et rien de lu : le stockage est alors en panne ;
- `manifest.json` : `format`, `exported_at_unix_micros`, `schema_version` (dernière migration), `tables` (`table`, `rows`, `sha256` du fichier),
  `left_out` (`table`, `reason`), `files` (`present`, `missing`) et `audit` (nombre de lignes, `null` sans journal joint) ;
- `audit-000001.jsonl`, `audit-000002.jsonl`… : le journal d'audit entier, dans son format signé (« audit_log »), lu en `app_ro` ; chaque fichier part de la dernière
  empreinte du précédent. Clé de signature : dérivée de `ip_hash_key` (contexte `waqf:audit-export:v1`), donc vérifiable seulement par qui tient ce secret. La même clé signe l'export du journal à la demande (P2-T24). Sans le secret
  `db_ro_password`, la copie se fait sans ces fichiers, et l'écran le dit. L'import ne les lit pas : le nouveau serveur commence son propre journal.

Toute table du schéma `public` (sauf `_sqlx_migrations`, tenue par sqlx) est dans `TABLES` ou dans `LEFT_OUT` avec sa raison : secrets (sessions, codes de secours, invitations, liens de suivi), clés
d'accès liées au domaine, relevé d'empreintes du journal d'audit (`audit_anchors`, faux ailleurs) et tables éphémères. Contrairement à l'export d'un contact, celui-ci
contient tout : notes internes, brouillons, noms des agents. Comme une sauvegarde, il garde
les données de qui serait effacé après lui : la copie du serveur est donc supprimée dès qu'une personne est effacée ou qu'une version du bot est caviardée.

**Copies demandées (existe, P2-T13d)** : table `full_exports` (migration 0159, `store::full_copies`), une ligne par demande : `status` (`running`, `ready`, `failed`, `removed`), auteur, dates,
`failure` ou `removal` (listes fermées), et pour une copie faite `files`, `missing`, `bytes`, `audit_rows`, `erasures` (personnes effacées et versions du bot caviardées quand elle a été lue). Une seule `running` ou `ready` à la fois
(index `full_exports_one`). La ligne dit l'état, elle ne lance rien : la demande va à la tâche par la mémoire, avec la capacité du propriétaire. La copie est le dossier `<blob_dir>/exports/<id>`.
Audit : `data.export.requested`, `data.exported` (nombres), `data.export.removed` (raison). La table n'est pas dans l'export.

**Import (existe, P2-T13c)** : `store::full_import::import`, par la seule commande `app import-all` (capacité `CanImportEverything`, OPERATIONS §3), dans une base neuve
de la **même version** (`schema_version`) et vide (hors `audit_anchors` et les réglages posés par les migrations). Une seule transaction, en `migrator` :
- d'abord l'empreinte et le nombre de lignes de chaque fichier, avant toute écriture : PostgreSQL citerait une ligne abîmée dans son journal ;
- déclencheurs et clés étrangères suspendus, chaque ligne posée par la requête `insert` de sa table et relue à l'identique (colonnes calculées à part), compteurs recalés, puis clés étrangères revérifiées par PostgreSQL sur toutes les lignes et déclencheurs remis ;
- `outbox` : tout ce qui attendait est annulé (`cancelled_at` ; réponses et accusés aussi `held_at`, message `held`). Un envoi en cours (bail) finit en « résultat inconnu »,
  jamais renvoyé, comme après une panne ;
- `mailboxes.send_mode` passe à `parallel` ; `contact_erasures.listed_at` et `erased_raws.listed_at` sont vidés : la tâche `effacement` réécrit la liste hors base du nouveau serveur, personnes rendues anonymes comprises (P2-T8b5) ;
- les contenus sont rangés après contrôle de leur empreinte ; l'audit `data.imported` (nombres seulement) est validé juste avant la transaction.
Un refus ne laisse rien en base (des contenus peuvent rester rangés, réécrits à l'identique au nouvel essai). Le manifeste montre un dossier **abîmé**, pas un dossier **falsifié** : il
n'est pas signé. **Nouvelle table** : écrire aussi sa requête `insert` ; nouveau compteur : l'ajouter à `COUNTERS` (des tests le rappellent).

## Liste d'effacement RGPD (SPEC F-CONTACT-4)

L'effacement d'un contact traite **exactement** les éléments suivants, dans une transaction, puis les blobs par un job. Toute nouvelle table ou tout nouveau blob
qui peut contenir une donnée personnelle DOIT être ajouté ici, avec son test (`ac_p2_t8b_erasure_*`).

**Existe (P2-T8b, lot 1, migration 0091 ; `erase_contact` redéfinie par 0095)** : `store::erasure::erase` (capacité `CanErasePerson`, D3) appelle la fonction SQL `erase_contact`, qui traite
toutes les lignes ci-dessous dans la transaction de l'appel, sous le rôle de l'application, et écrit l'identifiant dans `contact_erasures` ; l'audit
`contact.erased` (auteur, identifiant du contact, nombres de fiches liées et laissées) est dans la même transaction. Refus sans rien changer tant qu'une réponse au contact
est en file ou qu'un email stocké attend son traitement dans une boîte de ses demandes ; ré-authentification « clé » de l'agent consommée dans la
même transaction (`ReauthPurpose::ErasePerson`, liée à cette personne). Un effacement ne se défait pas et ne se pose qu'avec sa ligne de `contact_erasures` (vérifié à la
validation). Après l'effacement, la base refuse toute nouvelle adresse, conversation ou message du contact effacé, tout message de quelque genre dans
ses demandes, tout rattachement à lui ou depuis lui (`contact_id`, `author_contact_id`, `conversation_id` : l'ancien contact compte aussi),
toute demande neuve, même d'un autre contact, qui suit une de ses demandes (`previous_conversation_id`), toute pièce jointe sur un de ses
messages, et toute réécriture de ses demandes (brouillon, fichier joint, sujet, attributs, corps) : erreur typée
« demande effacée » (`RepoError::Erased`). Les droits d'effacement de l'application valent pour tout rôle sauf `migrator` et un superutilisateur
(un autre membre de `app_rw` n'y échappe pas). Un conflit de verrou passager (interblocage, sérialisation, attente trop longue) rend « occupé »,
comme une réponse en file : rien n'a changé. Un email qui cite une demande effacée (numéro, jeton, en-têtes) ouvre une
demande neuve ; un nouvel email de la même adresse ouvre un nouveau contact. La tâche `effacement`
copie l'identifiant dans la liste hors base, rejoue cette liste après une restauration (audit `contact.erasure.replayed`) et supprime les fichiers.
INV-7 est vérifié sur toute la base et le stockage (`testkit::erasure::personal_data_left`, tests `ac_p2_t8b_inv7_no_personal_data_left` et
`ac_p2_t8b_erasure_raw_blobs`). Écran : `/c/{numéro}/erase` (P2-T8b2).

**Existe (P2-T8b5, migration 0190)** : la fonction SQL `aged_contact(contact, avant)` dit si tout est fini pour une personne depuis cette date : elle a une demande, et toutes les siennes, celles où
elle ou une fiche rangée dans la sienne a écrit, celles de la même adresse sur une autre fiche et celles de toute autre personne qui a écrit dans les siennes sont résolues, fermées ou indésirables depuis plus longtemps, sans message depuis ; aucun envoi en attente,
aucun brouillon récent, aucune réponse groupée à venir, aucun email d'elle refusé depuis, aucune idée d'elle encore gardée dans une liste du bot. Dans le doute, faux. Jamais vrai à moins de six mois. `store::anonymise` relit le réglage et la règle sous verrou, puis efface la personne et les fiches rangées dans la sienne par `erase_contact` avec l'audit `contact.anonymised` (acteur système).

Limites connues du lot 1 : les copies des emails restées dans la boîte IMAP du fournisseur, réception ou dossier d'archives, ne sont pas supprimées (P2-T16 les range, sans rien effacer) ; les contenus des pièces
jointes sont rangés juste après l'enregistrement du message (`jobs::processing`, après `commit_inbound`) : un effacement qui passe entre les deux
supprime les lignes avant que le contenu soit écrit, et ce contenu reste orphelin dans le stockage, cité par aucune ligne (ni lisible par
l'application, ni repris par `erasure_blobs`) ; sa suppression attend un ramasse-miettes du stockage (suite de P2-T8b).

| Élément | Traitement |
|---|---|
| `contacts` | `display_name`, `notes`, `mosque_ref`, `unverified_email` à NULL ; `former_names` vidé (0192) ; `erased_at` rempli ; identifiant inscrit dans `contact_erasures`. **Fiches liées (P2-T8b1-suite, 0094, `linked_contacts`)** : le lien part des adresses de la fiche effacée (vérifiées, non vérifiée, et `email_meta.from_address` de ses messages, seule trace d'un email dont DMARC échoue). Les fiches rangées dans la sienne (`merged_into`, 0187) sont la même personne : toujours effacées à sa suite, leurs adresses et leurs messages comptés comme les siens. Les fiches « ombres » (aucune adresse vérifiée, et rien que des adresses de la personne) sont effacées à sa suite, chacune avec sa ligne d'audit. Une adresse que la personne n'a pas prouvée et qui est celle d'une autre fiche ne relie personne : l'effacement aboutit, l'autre fiche et ses demandes restent, l'écran la montre, et l'audit garde le nombre de fiches laissées (`kept`), sans adresse. Une fiche liée qui a aussi une adresse à elle, ou qui a écrit sous une autre adresse, n'est **jamais** effacée d'office ; l'écran la montre (P2-T8b2), elle et ses demandes restent (sauf ce qu'elle a écrit dans une demande effacée, lignes `messages`), comptée dans `kept`, à effacer à part si c'est la même personne ; pas encore montrée à l'agent, elle fait refuser (`ErasureError::Linked`). Le rejeu de la liste la laisse entière aussi. Deux fiches sans adresse vérifiée qui annoncent la même adresse, que personne n'a vérifiée, partent ensemble : c'est l'adresse que l'on efface. Les ombres sont notées dans la transaction de l'effacement (`erasure_followups`, nombre `linked` à l'audit), puis effacées à la suite par la tâche `effacement`, au plus 500 par passage (audit `contact.erasure.followup`), relues sous verrou ; une fiche refusée passe derrière les autres : une inondation d'emails usurpés ne retarde pas l'effacement. Limites : un `From` illisible qui contient l'adresse parmi d'autres mots n'est pas relié |
| `contact_emails` | lignes supprimées (l'adresse non vérifiée y est d'abord ajoutée le temps de la transaction, pour retrouver ses bruts) |
| `messages` (toutes celles de ses conversations, notes comprises, et celles qu'il a écrites ailleurs) | `body_text` remplacé par un texte fixe « [effacé] », `body_new_text` et `body_html_clean` à NULL |
| `conversations` | `subject` vidé, `attributes` vidés (`{}` : aucune clé n'est sûre d'être non personnelle), `confirmed_email` et `reply_email` vidés avec l'adresse (clés étrangères) |
| `email_meta` | `from_address`, `to_addresses`, `rfc_message_id`, `in_reply_to`, `references_ids`, `auth_results` vidés ; `message_id_hash` et `raw_sha256` conservés (idempotence, valeurs non réversibles) |
| `attachments` | lignes supprimées ; contenu et copie supprimés par la tâche `effacement` si plus aucune référence |
| `drafts` | lignes des conversations du contact supprimées |
| `reply_files` (ajout P2-T8b) | lignes des conversations du contact supprimées (nom de fichier) ; contenu supprimé s'il ne sert plus |
| `outbox`, `outbound_emails` | **Fait (0027 pour l'exploitation, 0091 pour l'application)** : refus tant qu'une réponse au contact est en file (un accusé de réception en file est annulé d'abord, P1-T16a ; de même une copie à déposer dans « Envoyés », P1-T9b3, et l'effacement attend la fin d'un dépôt en cours ; la copie déjà déposée est dans la boîte IMAP, que l'application ne vide pas : OPERATIONS §3) ; puis `recipient` remplacé par `erased@invalid` (jamais NULL, qui veut dire « ligne ancienne » et ferait recalculer l'adresse) et `payload` de l'outbox vidé, pour les messages des conversations du contact et ceux qu'il a écrits ailleurs. Seul `migrator` peut écrire cette valeur dans une adresse figée |
| `tracking_tokens` | **Fait (0104)** : révoqués, dans la transaction qui marque le contact effacé (empreinte seule en base, aucune donnée personnelle) |
| `bot_answers` | **Fait (0142)** : lignes de ses conversations supprimées, dans la transaction qui marque le contact effacé ; aucune ligne neuve ensuite |
| `conversations.bot_path`, `bot_version`, `bot_from`, `bot_answers_lost` | **Fait (0208, 0209)** : boutons choisis dans le bot, dernier bloc, version et mention d'une réponse perdue vidés, dans la transaction qui marque le contact effacé ; l'application ne peut changer les trois derniers que pour cela (`bot_step_erasure_only`). La demande ne compte donc plus parmi celles venues du bot ; les compteurs anonymes (`bot_stats_daily`) ne bougent pas |
| `bot_list_entries`, `bot_list_answers` | **Fait (0145)** : toute entrée dont une réponse « email » est une adresse du contact, y compris celle qu'annonçaient ses emails sans être sur sa fiche, supprimée en entier dans la transaction qui marque le contact effacé (même règle qu'ailleurs pour une adresse annoncée qui est celle d'une autre fiche : elle reste) ; et l'entrée dont une demande du contact est née (0147), même si son email a déjà été purgé. Une adresse ou un nom écrits dans un texte libre ne se retrouvent pas seuls : recherche par un administrateur (P5-T16c). Sans contact, ni l'effacement ni l'export d'une fiche ne la trouvent : une entrée se cherche par son email et se supprime à la main (P5-T16c) ; restaurer une sauvegarde d'avant la ferait revenir |
| `ai_runs`, `ai_drafts`, `ai_run_sources` | **Fait (0161)** : passages de ses demandes, et ceux qui répondent à un de ses messages dans la demande d'un autre, supprimés avec leur texte dans la transaction qui marque le contact effacé ; aucun neuf ensuite |
| `ai_texts` | **Fait (0205)** : comme `ai_runs`, texte compris |
| `ai_tags` | **Fait (0219)** : comme `ai_runs` ; l'étiquette proposée, sans texte |
| `ai_orders` | non concerné : une dépense, sans phrase ni personne ; oubliée en deux jours |
| `ai_sandbox` | non concerné : question inventée par une personne de l'équipe, sans lien avec un contact ; oubliée en deux jours |
| `ai_feedback` | `comment` à NULL pour les conversations du contact |
| `kb_feedback` | non concerné (anonyme) |
| `bot_layout` | non concerné : place des blocs du bot dans le dessin, sans lien avec une personne |
| `bot_notes` | non concerné : textes de l'équipe sur le bot, sans lien avec un contact (règle d'écriture dite avec le champ, aucun contrôle automatique) |
| `bot_presence` | non concerné : place d'un agent dans l'éditeur, effacée 30 s après son départ (au battement suivant de l'équipe) |
| `bot_stats_daily` | non concerné : des nombres par jour, sans lien avec une personne |
| `bot_reports` | non concerné : textes de l'équipe sur le bot, sans lien avec un contact (règle d'écriture dite sous le champ, aucun contrôle automatique) ; supprimés après la durée réglée (366 jours après la suite donnée, sans réglage) |
| `bot_reviews` | non concerné : un membre de l'équipe et une date, sans lien avec un contact |
| `articles`, `article_versions` | non concernés : textes de l'équipe, sans donnée d'un contact (règle d'écriture, aucun contrôle automatique) |
| `inbound_emails` | **Fait (0027 pour l'exploitation, 0091 pour l'application ; `inbound_outcomes.sender_sha256` de ses adresses remis à NULL)** : ligne gardée (aucune donnée personnelle, elle empêche de ressusciter l'email à une relecture de la boîte) et marquée dans `inbound_purges`. Bruts retrouvés : ceux des conversations du contact, ceux des messages qu'il a écrits ailleurs, et ceux (refusés, doublons, en échec) dont l'expéditeur a l'une de ses adresses (`sender_sha256`). Lancée application arrêtée, refus tant qu'un brut attend son traitement ; par l'application, refus tant qu'un email attend dans une boîte activée, quelle qu'elle soit (sauf rejeu de la liste : seulement les boîtes de ses demandes), et un email purgé pendant son traitement ne crée rien. Limites : un brut dont le `From` ou le fichier était illisible au traitement, un brut mis en échec sans être relu (P1-T18c), ou venu d'une adresse retirée de la fiche, ne se retrouve pas par l'adresse |
| Boîte IMAP (P2-T8b1-suite) | **Fait en partie (0094)** : l'empreinte de chaque brut purgé est gardée (`erased_raws`) et copiée dans la liste hors base ; un email de même empreinte relu dans la boîte est purgé dès son enregistrement, sorti de la file `inbound_queue` et jamais traité (`ac_p2_t8b_erasure_imap_mailbox`, `ac_p2_t8b_erased_raw_leaves_the_queue`), ou au passage suivant si l'empreinte arrive après lui (`ac_p2_t8b_fingerprint_after_email_swept`). La relève et le traitement attendent le premier passage de la tâche `effacement`. Email déjà traité : son message n'est pas effacé d'office, `/tasksz` rend `efface_revenu`. Les emails restent **dans la boîte** : les supprimer à la main (OPERATIONS §3) |
| Empreintes gardées (`erased_raws`, `inbound_emails.raw_sha256`, `email_meta.raw_sha256`, liste hors base) | **Gardées après l'effacement, et pourquoi** : SHA-256 de l'email entier. On ne retrouve ni la personne ni le texte à partir d'elle, mais **qui détient déjà l'email exact peut prouver qu'il a été reçu ici, puis effacé** : c'est une donnée pseudonyme, pas anonyme (`app_ro` ne la lit pas, les journaux ne la citent jamais). Sans elle, un email effacé reviendrait à la première relecture de la boîte. **Durée** : au moins celle des sauvegardes (35 jours), et plus longtemps tant que l'email peut rester dans la boîte IMAP, que l'application ne vide pas (P2-T16 déplace, sans supprimer) : une boîte renumérotée ou une base restaurée la relit en entier. Donc sans limite aujourd'hui ; quand la rétention de la boîte existera, P2-T8b4 fixera la fin (la plus longue des deux durées) |
| Blobs `.eml` bruts | **Fait (P2-T8b)** : supprimés par la tâche `effacement` (`erasure_blobs`) s'ils ne servent plus ; la procédure `erase_mail_traces` (0027) laisse encore la suppression à la main. **Cible** : supprimés, **y compris toutes leurs versions** (versioning du stockage objet) et la copie chez le second fournisseur |
| Sauvegardes | effacement au fil de la rotation (35 jours), mentionné dans la politique de confidentialité ; une base restaurée d'avant l'effacement est effacée de nouveau par la liste hors base `<blob_dir>/erasures.list` (tâche `effacement`, `ac_p2_t8b_erasure_replayed_after_restore`). Chaque ligne de la liste est signée (HMAC-SHA-256, sous-clé de `ip_hash_key`, hors du dossier de la liste) : une ligne modifiée ou ajoutée à la main est ignorée, avec une alerte et le passage en échec (`/tasksz` : `effacement_en_panne`). Limite : un serveur perdu avec son disque perd aussi la liste, d'où sa copie hors serveur (OPERATIONS §3) |
| `conversation_events`, `audit_log` | rien à faire : ne contiennent aucune donnée personnelle (INV-11) |
