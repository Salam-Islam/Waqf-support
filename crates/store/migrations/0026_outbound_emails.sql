-- Audit du 9 déc. 2026 (G4) — Destinataire figé à la mise en file, et trace durable de ce qui a été remis au serveur de courrier.
-- Avant : le destinataire et le message composé étaient recalculés à chaque tentative, et rien ne gardait l'adresse
-- réellement utilisée ni l'empreinte de ce qui était parti.
-- `outbox.recipient` : adresse que l'agent a vue en écrivant (validée à la mise en file), recopiée par un renvoi.
-- NULL pour les lignes existantes et les autres genres : l'envoi retombe alors sur le calcul du moment. Même forme que
-- l'adresse d'un contact (une seule arobase, ni espace ni caractère de contrôle, ni chevron), 254 octets au plus
-- (`limits::EMAIL_MAX_BYTES`). C'est une donnée personnelle, comme `outbound_emails.recipient` (effacement RGPD : P2).
ALTER TABLE public.outbox ADD COLUMN recipient text
  CHECK (recipient IS NULL OR (length(recipient) <= 254 AND recipient ~ '^[^@[:space:][:cntrl:]<>]+@[^@[:space:][:cntrl:]<>]+$'));

-- Registre en ajout seul : une ligne par tentative, écrite AVANT de présenter le message au serveur de courrier (jamais
-- d'envoi sans trace). `raw_sha256` et `size_bytes` décrivent le brut composé remis au serveur.
CREATE TABLE public.outbound_emails (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  outbox_id   uuid NOT NULL REFERENCES public.outbox(id),
  message_id  uuid NOT NULL REFERENCES public.messages(id),
  recipient   text NOT NULL,
  raw_sha256  bytea NOT NULL CHECK (octet_length(raw_sha256) = 32),
  size_bytes  bigint NOT NULL CHECK (size_bytes >= 0),
  attempt     int NOT NULL CHECK (attempt >= 1),
  handed_at   timestamptz NOT NULL,
  UNIQUE (outbox_id, attempt)
);
CREATE INDEX ON public.outbound_emails (message_id);
ALTER TABLE public.outbound_emails OWNER TO migrator;
-- app_rw : lire et ajouter, ni modifier ni supprimer. app_ro (rapports) : tout sauf l'adresse du destinataire.
GRANT SELECT, INSERT ON public.outbound_emails TO app_rw;
GRANT SELECT (id, outbox_id, message_id, raw_sha256, size_bytes, attempt, handed_at) ON public.outbound_emails TO app_ro;
