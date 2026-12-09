-- Audit du 9 déc. 2026 (M10) — Lien propre entre la file d'envoi et le message.
-- Avant : le lien outbox -> message n'existait que dans le JSON (`payload->>'message_id'`), sans clé étrangère ni index :
-- une ligne pouvait pointer un message inexistant, et chaque lecture parcourait la table. Migration « expand » seule :
-- la colonne s'ajoute, la charge utile JSON garde ses champs (le code cesse de la lire ; elle se retirera une version plus tard).
-- La clé étrangère est différée : `write_change` insère la ligne d'outbox avant le message, dans la même transaction.
ALTER TABLE public.outbox ADD COLUMN message_id uuid REFERENCES public.messages(id) DEFERRABLE INITIALLY DEFERRED;
-- Reprise sans perte : la colonne est neuve, le JSON n'est pas modifié.
UPDATE public.outbox SET message_id = (payload->>'message_id')::uuid WHERE kind = 'send_email' AND payload ? 'message_id';
-- Compatibilité avec la version précédente (retour arrière de `deploy.sh` : l'ancienne image ne connaît pas la colonne) :
-- une ligne `send_email` insérée sans `message_id` le reçoit de sa charge utile. La contrainte qui suit tient donc pour
-- les deux versions du code.
CREATE FUNCTION public.outbox_fill_message_id() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.message_id IS NULL AND NEW.kind = 'send_email' AND NEW.payload ? 'message_id' THEN
    NEW.message_id := (NEW.payload->>'message_id')::uuid;
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.outbox_fill_message_id() OWNER TO migrator;
CREATE TRIGGER outbox_fill_message_id BEFORE INSERT ON public.outbox
  FOR EACH ROW EXECUTE FUNCTION public.outbox_fill_message_id();
ALTER TABLE public.outbox ADD CONSTRAINT outbox_send_email_message_link CHECK (kind <> 'send_email' OR message_id IS NOT NULL);
CREATE INDEX ON public.outbox (message_id);
-- Index relevés par les relectures : la file des emails stockés en attente de traitement, et la recherche d'un message
-- par l'empreinte de son brut. (`inbound_emails.raw_sha256` et `email_meta.raw_sha256` ont déjà leur index unique.)
CREATE INDEX ON public.inbound_emails (received_at, id) WHERE status = 'stored';
CREATE INDEX ON public.messages (raw_blob_sha256) WHERE raw_blob_sha256 IS NOT NULL;
-- Droits : ceux de la table (0002 : SELECT, INSERT, UPDATE sur outbox), donc `app_rw` écrit `message_id` à l'insertion.
