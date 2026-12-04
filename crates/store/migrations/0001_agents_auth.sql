-- P0-T5a — Agents et authentification (DATA_MODEL.md). Jamais modifiée après fusion : toute évolution passe par une nouvelle migration.

-- ===== Rôles =====
-- Un rôle appartient au serveur, pas à la base. Création seulement s'il manque (en production, l'exploitation peut les créer avant),
-- et tolérante à la création simultanée par une autre base (tests en parallèle). Aucun mot de passe ici : sans mot de passe,
-- la connexion par mot de passe est impossible ; il est posé hors dépôt. audit_writer ne se connecte jamais.
DO $$
DECLARE
  r record;
BEGIN
  FOR r IN SELECT * FROM (VALUES ('app_rw', 'LOGIN'), ('app_ro', 'LOGIN'), ('migrator', 'LOGIN'), ('audit_writer', 'NOLOGIN')) AS v(name, login)
  LOOP
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r.name) THEN
      BEGIN
        EXECUTE format('CREATE ROLE %I %s', r.name, r.login);
      EXCEPTION WHEN duplicate_object OR unique_violation THEN
        NULL;
      END;
    END IF;
  END LOOP;
END $$;

-- Personne d'autre que migrator ne crée d'objet dans le schéma.
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO app_rw, app_ro;
GRANT USAGE, CREATE ON SCHEMA public TO migrator;

CREATE EXTENSION IF NOT EXISTS citext;

-- ===== Agents et authentification =====
CREATE TYPE agent_role AS ENUM ('admin','agent','kb_editor','viewer');

CREATE TABLE agents (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  email         citext NOT NULL UNIQUE,
  display_name  text   NOT NULL CHECK (length(display_name) BETWEEN 1 AND 80),
  role          agent_role NOT NULL,
  locale        text   NOT NULL DEFAULT 'fr' CHECK (locale IN ('fr','ar','en')),
  available     boolean NOT NULL DEFAULT true,
  disabled_at   timestamptz,
  created_at    timestamptz NOT NULL DEFAULT now()
);

-- INV-9 : un jeton n'est stocké que sous forme d'empreinte SHA-256 (32 octets), jamais en clair.
CREATE TABLE agent_invitations (
  token_hash  bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),
  email       citext NOT NULL,
  role        agent_role NOT NULL,
  created_by  uuid NOT NULL REFERENCES agents(id),
  expires_at  timestamptz NOT NULL,
  used_at     timestamptz
);

CREATE TABLE agent_passkeys (
  credential_id bytea PRIMARY KEY,
  agent_id      uuid NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  passkey_json  jsonb NOT NULL,
  label         text NOT NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  last_used_at  timestamptz
);

CREATE TABLE agent_recovery_codes (
  agent_id   uuid NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  code_hash  bytea NOT NULL CHECK (octet_length(code_hash) = 32),
  used_at    timestamptz,
  PRIMARY KEY (agent_id, code_hash)
);

CREATE TABLE sessions (
  id_hash      bytea PRIMARY KEY CHECK (octet_length(id_hash) = 32),
  agent_id     uuid NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_seen_at timestamptz NOT NULL DEFAULT now(),
  expires_at   timestamptz NOT NULL,
  user_agent   text,
  revoked_at   timestamptz
);

CREATE TABLE teams (id uuid PRIMARY KEY DEFAULT uuidv7(), name text NOT NULL UNIQUE);
CREATE TABLE team_members (team_id uuid REFERENCES teams(id) ON DELETE CASCADE,
                           agent_id uuid REFERENCES agents(id) ON DELETE CASCADE,
                           PRIMARY KEY (team_id, agent_id));

CREATE TABLE settings (key text PRIMARY KEY, value jsonb NOT NULL, updated_by uuid REFERENCES agents(id),
                       updated_at timestamptz NOT NULL DEFAULT now());

-- ===== Propriété et droits =====
-- migrator possède le schéma : seul le propriétaire peut modifier ou supprimer une table.
ALTER TYPE  agent_role           OWNER TO migrator;
ALTER TABLE agents               OWNER TO migrator;
ALTER TABLE agent_invitations    OWNER TO migrator;
ALTER TABLE agent_passkeys       OWNER TO migrator;
ALTER TABLE agent_recovery_codes OWNER TO migrator;
ALTER TABLE sessions             OWNER TO migrator;
ALTER TABLE teams                OWNER TO migrator;
ALTER TABLE team_members         OWNER TO migrator;
ALTER TABLE settings             OWNER TO migrator;

-- app_rw : données seulement (ni TRUNCATE, ni REFERENCES, ni TRIGGER). Un agent est désactivé (disabled_at), jamais supprimé.
GRANT SELECT, INSERT, UPDATE ON agents TO app_rw;
GRANT SELECT, INSERT, UPDATE, DELETE
  ON sessions, agent_invitations, agent_passkeys, agent_recovery_codes, teams, team_members, settings TO app_rw;

-- app_ro (rapports) : lecture, sauf les tables d'authentification (empreintes de secrets, clés publiques).
GRANT SELECT ON agents, teams, team_members, settings TO app_ro;

-- audit_writer : aucun droit ici ; il possédera audit_log et audit_append (P0-T6).
