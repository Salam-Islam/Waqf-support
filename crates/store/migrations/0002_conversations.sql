-- P0-T5b — Contacts, boîtes mail, conversations, messages, journal d'événements, outbox (DATA_MODEL.md).
-- Jamais modifiée après fusion : toute évolution passe par une nouvelle migration.

-- ===== Contacts =====
CREATE TABLE contacts (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  display_name  text,
  locale        text,
  mosque_ref    text,
  notes         text,
  merged_into   uuid REFERENCES contacts(id),
  unverified_email citext,
  erased_at     timestamptz,
  created_at    timestamptz NOT NULL DEFAULT now(),
  CHECK (erased_at IS NULL OR (display_name IS NULL AND notes IS NULL AND mosque_ref IS NULL AND unverified_email IS NULL))
);

CREATE TYPE email_status AS ENUM ('unverified','verified','bouncing');
CREATE TABLE contact_emails (
  email       citext PRIMARY KEY,
  contact_id  uuid NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
  status      email_status NOT NULL DEFAULT 'unverified',
  created_at  timestamptz NOT NULL DEFAULT now()
);

-- ===== Boîtes mail connectées =====
CREATE TABLE mailboxes (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  address       citext NOT NULL UNIQUE,
  reply_domain  text NOT NULL,
  imap_host     text NOT NULL, imap_port int NOT NULL CHECK (imap_port BETWEEN 1 AND 65535),
  smtp_host     text NOT NULL, smtp_port int NOT NULL CHECK (smtp_port BETWEEN 1 AND 65535),
  secret_ref    text NOT NULL CHECK (secret_ref ~ '^[a-z0-9_.-]{1,64}$'),  -- nom du secret, jamais le secret
  enabled       boolean NOT NULL DEFAULT true,
  junk_folder   text,
  sent_copy     text NOT NULL DEFAULT 'append' CHECK (sent_copy IN ('server','append')),
  plus_addressing boolean NOT NULL DEFAULT false,
  last_uid      bigint, uid_validity bigint,
  junk_last_uid bigint, junk_uid_validity bigint
);

-- ===== Conversations et messages =====
CREATE TYPE conv_status   AS ENUM ('open','pending','snoozed','resolved','closed','spam');
CREATE TYPE conv_priority AS ENUM ('low','normal','high','urgent');
CREATE TYPE conv_channel  AS ENUM ('email','widget','bot');

CREATE SEQUENCE conversation_number_seq START 1000;

CREATE TABLE conversations (
  id               uuid PRIMARY KEY DEFAULT uuidv7(),
  number           bigint NOT NULL UNIQUE DEFAULT nextval('conversation_number_seq'),
  contact_id       uuid NOT NULL REFERENCES contacts(id),
  mailbox_id       uuid REFERENCES mailboxes(id),
  channel          conv_channel NOT NULL,
  subject          text NOT NULL DEFAULT '',
  status           conv_status NOT NULL,
  status_since     timestamptz NOT NULL,
  snoozed_until    timestamptz,
  status_by_kind   text CHECK (status_by_kind IN ('agent','system')),
  status_by_agent  uuid REFERENCES agents(id),
  priority         conv_priority NOT NULL DEFAULT 'normal',
  assignee_id      uuid REFERENCES agents(id),
  team_id          uuid REFERENCES teams(id),
  language         text,
  product          text,
  topic            text,
  attributes       jsonb NOT NULL DEFAULT '{}',
  sensitive        boolean NOT NULL DEFAULT false,
  bot_path         text[] NOT NULL DEFAULT '{}',
  first_response_due_at timestamptz,
  resolution_due_at     timestamptz,
  first_responded_at    timestamptz,
  previous_conversation_id uuid REFERENCES conversations(id),
  merged_into      uuid REFERENCES conversations(id),
  bulletin_id      uuid,                          -- clé étrangère ajoutée avec la table bulletins (P4)
  version          bigint NOT NULL DEFAULT 0,
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now(),
  CHECK ((status = 'snoozed') = (snoozed_until IS NOT NULL)),
  CHECK ((status IN ('resolved','spam')) = (status_by_kind IS NOT NULL)),
  CHECK (status_by_agent IS NULL OR status_by_kind = 'agent'),
  CHECK (status_by_kind IS DISTINCT FROM 'agent' OR status_by_agent IS NOT NULL)
);
ALTER SEQUENCE conversation_number_seq OWNED BY conversations.number;
CREATE INDEX ON conversations (status, priority DESC, updated_at);
CREATE INDEX ON conversations (assignee_id) WHERE status IN ('open','pending','snoozed');
CREATE INDEX ON conversations (contact_id);

CREATE TYPE message_kind AS ENUM ('inbound','public_reply','internal_note','bot','system');
CREATE TYPE message_delivery AS ENUM ('none','queued','sent','failed','cancelled');

CREATE TABLE messages (
  id                 uuid PRIMARY KEY DEFAULT uuidv7(),
  conversation_id    uuid NOT NULL REFERENCES conversations(id),
  kind               message_kind NOT NULL,
  author_agent_id    uuid REFERENCES agents(id),
  author_contact_id  uuid REFERENCES contacts(id),
  body_text          text NOT NULL CHECK (length(body_text) <= 200000),
  body_new_text      text,
  body_html_clean    text,
  language           text,
  raw_blob_sha256    bytea,
  delivery           message_delivery NOT NULL DEFAULT 'none',
  ai_draft_run_id    uuid,
  created_at         timestamptz NOT NULL DEFAULT now(),
  CHECK (kind <> 'internal_note' OR delivery = 'none'),
  CHECK (kind <> 'inbound' OR author_contact_id IS NOT NULL),
  CHECK (kind NOT IN ('public_reply','internal_note') OR author_agent_id IS NOT NULL),
  CHECK (author_agent_id IS NULL OR author_contact_id IS NULL),   -- un seul auteur
  CHECK (kind <> 'inbound' OR delivery = 'none')                  -- un message reçu ne s'envoie pas
);
CREATE INDEX ON messages (conversation_id, created_at);

-- Identifiants et énumérations seulement, aucune donnée personnelle (INV-11, ARCHITECTURE §6).
CREATE TABLE conversation_events (
  id               uuid PRIMARY KEY DEFAULT uuidv7(),
  conversation_id  uuid NOT NULL REFERENCES conversations(id),
  type             text NOT NULL CHECK (type ~ '^[A-Z][A-Za-z]{2,63}$'),          -- nom d'événement (ARCHITECTURE §6), jamais une valeur
  schema_version   int  NOT NULL DEFAULT 1,
  payload          jsonb NOT NULL CHECK (octet_length(payload::text) <= 16384),  -- limits::EVENT_PAYLOAD_MAX_BYTES = 16 Kio
  actor_kind       text NOT NULL CHECK (actor_kind IN ('agent','contact','system','bot')),
  actor_id         uuid,
  at               timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON conversation_events (conversation_id, at);

-- ===== Outbox =====
CREATE TYPE outbox_kind AS ENUM ('send_email','ack_email','notify_agent','ai_task','webhook');
CREATE TABLE outbox (
  id               uuid PRIMARY KEY DEFAULT uuidv7(),
  kind             outbox_kind NOT NULL,
  idempotency_key  text NOT NULL UNIQUE,
  payload          jsonb NOT NULL,
  not_before       timestamptz NOT NULL DEFAULT now(),
  attempts         int NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 5),  -- limits::OUTBOX_MAX_ATTEMPTS
  next_attempt_at  timestamptz NOT NULL DEFAULT now(),
  last_error       text CHECK (length(last_error) <= 1000),                   -- limits::OUTBOX_LAST_ERROR_MAX_CHARS
  sent_at          timestamptz,
  cancelled_at     timestamptz,
  dead_at          timestamptz,
  created_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON outbox (next_attempt_at) WHERE sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL;

-- ===== Propriété et droits (mêmes règles que 0001 : migrator possède, droits explicites, aucun droit par défaut) =====
ALTER TYPE  email_status     OWNER TO migrator;
ALTER TYPE  conv_status      OWNER TO migrator;
ALTER TYPE  conv_priority    OWNER TO migrator;
ALTER TYPE  conv_channel     OWNER TO migrator;
ALTER TYPE  message_kind     OWNER TO migrator;
ALTER TYPE  message_delivery OWNER TO migrator;
ALTER TYPE  outbox_kind      OWNER TO migrator;
ALTER TABLE contacts            OWNER TO migrator;
ALTER TABLE contact_emails      OWNER TO migrator;
ALTER TABLE mailboxes           OWNER TO migrator;
ALTER TABLE conversations       OWNER TO migrator;   -- la séquence liée (OWNED BY) suit la table
ALTER TABLE messages            OWNER TO migrator;
ALTER TABLE conversation_events OWNER TO migrator;
ALTER TABLE outbox              OWNER TO migrator;

-- app_rw : rien ne se supprime (contacts effacés par UPDATE, RGPD ; conversations et messages conservés),
-- sauf les adresses d'un contact (effacement RGPD). Le journal d'événements est en ajout seul.
GRANT SELECT, INSERT, UPDATE ON contacts, mailboxes, outbox TO app_rw;
GRANT SELECT, INSERT, UPDATE, DELETE ON contact_emails TO app_rw;
GRANT SELECT, INSERT ON conversation_events TO app_rw;
GRANT USAGE ON SEQUENCE conversation_number_seq TO app_rw;
-- Conversation : le numéro vient toujours de la séquence ; identifiant, numéro, canal et date de création ne changent jamais.
GRANT SELECT ON conversations TO app_rw;
GRANT INSERT (id, contact_id, mailbox_id, channel, subject, status, status_since, snoozed_until, status_by_kind, status_by_agent,
              priority, assignee_id, team_id, language, product, topic, attributes, sensitive, bot_path, first_response_due_at,
              resolution_due_at, first_responded_at, previous_conversation_id, merged_into, bulletin_id, version, created_at, updated_at)
  ON conversations TO app_rw;
GRANT UPDATE (contact_id, mailbox_id, subject, status, status_since, snoozed_until, status_by_kind, status_by_agent,
              priority, assignee_id, team_id, language, product, topic, attributes, sensitive, bot_path, first_response_due_at,
              resolution_due_at, first_responded_at, previous_conversation_id, merged_into, bulletin_id, version, updated_at)
  ON conversations TO app_rw;
-- Message : nature, conversation et auteurs immuables (une note interne ne devient jamais une réponse, INV-2) ;
-- seuls l'état d'envoi, la langue et le corps (effacement RGPD) changent.
GRANT SELECT, INSERT ON messages TO app_rw;
GRANT UPDATE (delivery, body_text, body_new_text, body_html_clean, language) ON messages TO app_rw;

-- app_ro (rapports) : liste blanche, jamais de donnée personnelle (ni sujet, ni attributs, ni contacts, ni messages, ni outbox,
-- ni configuration des boîtes).
GRANT SELECT (id, number, contact_id, mailbox_id, channel, status, status_since, snoozed_until, status_by_kind, status_by_agent,
              priority, assignee_id, team_id, language, product, topic, sensitive, bot_path, first_response_due_at,
              resolution_due_at, first_responded_at, previous_conversation_id, merged_into, bulletin_id, version, created_at, updated_at)
  ON conversations TO app_ro;
GRANT SELECT ON conversation_events TO app_ro;
