-- Audit du 9 déc. 2026 (M10) — Lien propre entre la file d'envoi et le message.
-- Avant : le lien outbox -> message n'existait que dans le JSON (`payload->>'message_id'`), sans clé étrangère ni index :
-- une ligne pouvait pointer un message inexistant, et chaque lecture parcourait la table. Migration « expand » seule :
-- la colonne s'ajoute, la charge utile JSON garde ses champs (le code cesse de la lire ; elle se retirera une version plus tard).
-- La clé étrangère est différée : `write_change` insère la ligne d'outbox avant le message, dans la même transaction.
-- Ordre imposé : colonne nue, reprise, puis clé étrangère. Une clé différée posée avant la reprise laisserait des
-- vérifications en attente, et PostgreSQL refuse alors tout `ALTER TABLE` dans la même transaction.
ALTER TABLE public.outbox ADD COLUMN message_id uuid;
-- Reprise sans perte : la colonne est neuve, le JSON n'est pas modifié. Comparaison en texte, et seulement vers un
-- message qui existe : une ancienne ligne à la charge utile incomplète ou illisible reste sans lien au lieu de faire
-- échouer la livraison (elle n'était déjà plus envoyable).
UPDATE public.outbox o SET message_id = m.id FROM public.messages m
  WHERE o.kind = 'send_email' AND m.id::text = o.payload->>'message_id';
ALTER TABLE public.outbox ADD CONSTRAINT outbox_message_id_fkey
  FOREIGN KEY (message_id) REFERENCES public.messages(id) DEFERRABLE INITIALLY DEFERRED;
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
REVOKE ALL ON FUNCTION public.outbox_fill_message_id() FROM PUBLIC;
CREATE TRIGGER outbox_fill_message_id BEFORE INSERT ON public.outbox
  FOR EACH ROW EXECUTE FUNCTION public.outbox_fill_message_id();
-- NOT VALID : exigée de toute ligne nouvelle, sans juger les anciennes lignes restées sans lien.
ALTER TABLE public.outbox ADD CONSTRAINT outbox_send_email_message_link
  CHECK (kind <> 'send_email' OR message_id IS NOT NULL) NOT VALID;
CREATE INDEX ON public.outbox (message_id);
-- Index relevés par les relectures : la file des emails stockés en attente de traitement, et la recherche d'un message
-- par l'empreinte de son brut. (`inbound_emails.raw_sha256` et `email_meta.raw_sha256` ont déjà leur index unique.)
CREATE INDEX ON public.inbound_emails (received_at, id) WHERE status = 'stored';
CREATE INDEX ON public.messages (raw_blob_sha256) WHERE raw_blob_sha256 IS NOT NULL;
-- Droits : ceux de la table (0002 : SELECT, INSERT, UPDATE sur outbox), donc `app_rw` écrit `message_id` à l'insertion.
