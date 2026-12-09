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
-- d'envoi sans trace). `raw_sha256` et `size_bytes` décrivent le brut composé. La ligne dit ce qui a été présenté et à
-- qui ; l'issue (accepté, refusé, inconnu) se lit dans `outbox`.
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

-- « Figé » tenu par la base, pas seulement par le code : une fois écrits, le genre, le message visé et le destinataire
-- d'une ligne d'outbox ne changent plus (une application compromise ne détourne pas une réponse en file vers une autre
-- adresse ou un autre message). Le destinataire ne peut pas non plus être remis à NULL : NULL veut dire « ligne d'avant
-- cette migration », jamais « effacé ». L'effacement RGPD (P2) aura sa propre procédure, hors de `app_rw`.
CREATE FUNCTION public.outbox_frozen_columns() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.kind IS DISTINCT FROM OLD.kind
     OR (OLD.message_id IS NOT NULL AND NEW.message_id IS DISTINCT FROM OLD.message_id)
     OR (OLD.recipient IS NOT NULL AND NEW.recipient IS DISTINCT FROM OLD.recipient) THEN
    RAISE EXCEPTION 'outbox : genre, message et destinataire ne se modifient pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.outbox_frozen_columns() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.outbox_frozen_columns() FROM PUBLIC;
CREATE TRIGGER outbox_frozen_columns BEFORE UPDATE ON public.outbox
  FOR EACH ROW EXECUTE FUNCTION public.outbox_frozen_columns();
