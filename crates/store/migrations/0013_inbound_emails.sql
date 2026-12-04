-- P1-T2 — Registre de réception (F-MAIL-IN-2, AC-MAIL-IN-2 et 4 ; DATA_MODEL) : une ligne par email relevé, stocké ou
-- rejeté, avant tout traitement. File durable des étapes suivantes (P1-T3 et après, qui ajouteront leurs statuts).
-- Aucune donnée personnelle : ni adresse, ni sujet, ni Message-ID ; le brut est dans le stockage des blobs.

CREATE TABLE public.inbound_emails (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  mailbox_id    uuid NOT NULL REFERENCES public.mailboxes(id),
  folder        text NOT NULL CHECK (folder IN ('inbox', 'junk')),
  uid_validity  bigint NOT NULL CHECK (uid_validity BETWEEN 1 AND 4294967295),
  uid           bigint NOT NULL CHECK (uid BETWEEN 1 AND 4294967295),
  status        text NOT NULL CHECK (status IN ('stored', 'rejected')),
  reject_reason text CHECK (reject_reason IN ('too_large', 'headers_too_large')),
  -- Empreinte SHA-256 du brut, nom du blob ; absente pour un rejeté (jamais stocké).
  raw_sha256    bytea CHECK (octet_length(raw_sha256) = 32),
  size_bytes    bigint NOT NULL CHECK (size_bytes >= 0),
  received_at   timestamptz NOT NULL DEFAULT now(),
  CHECK ((status = 'rejected') = (reject_reason IS NOT NULL)),
  CHECK ((status = 'stored') = (raw_sha256 IS NOT NULL)),
  -- Idempotence (INV-6, côté brut) : un même contenu, une seule ligne ; un même email IMAP, une seule ligne.
  UNIQUE (raw_sha256),
  UNIQUE (mailbox_id, folder, uid_validity, uid)
);
ALTER TABLE public.inbound_emails OWNER TO migrator;

-- app_rw inscrit et lit ; ni identifiant ni date choisis par l'application ; aucune modification ni suppression
-- (l'effacement RGPD supprime le blob et garde la ligne : P2).
GRANT SELECT ON public.inbound_emails TO app_rw;
GRANT INSERT (mailbox_id, folder, uid_validity, uid, status, reject_reason, raw_sha256, size_bytes)
  ON public.inbound_emails TO app_rw;
-- Rapports : volumes et rejets, sans l'empreinte ni l'UID.
GRANT SELECT (mailbox_id, folder, status, reject_reason, size_bytes, received_at) ON public.inbound_emails TO app_ro;
