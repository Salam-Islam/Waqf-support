-- P1-T16b — Fusion de deux fiches contact (SPEC F-CONTACT-3). La fiche rangée (`contacts.merged_into`) garde son nom et reste
-- l'auteur de ses anciens messages, qui ne change jamais ; ses adresses et ses demandes passent à la fiche gardée.

-- 1. Une fiche peut désormais avoir plusieurs adresses : chaque demande garde celle où l'on répond. Sans elle, la réponse
--    partirait à la plus ancienne adresse de la fiche, pas à celle d'où la personne a écrit. L'adresse confirmée par le lien
--    de suivi (0112) l'emporte. Retirée de la fiche, elle s'oublie ici aussi. NULL (demandes d'avant) : la plus ancienne.
ALTER TABLE public.conversations
  ADD COLUMN reply_email citext REFERENCES public.contact_emails(email) ON UPDATE CASCADE ON DELETE SET NULL;
CREATE INDEX conversations_reply_email_idx ON public.conversations (reply_email) WHERE reply_email IS NOT NULL;
GRANT INSERT (reply_email), UPDATE (reply_email) ON public.conversations TO app_rw;

-- 2. Aucune demande ne s'attache à une fiche rangée : un email lu pendant la fusion est repris et trouve la fiche gardée.
CREATE INDEX contacts_merged_into_idx ON public.contacts (merged_into) WHERE merged_into IS NOT NULL;
ALTER TABLE public.contacts ADD CONSTRAINT contacts_merged_elsewhere CHECK (merged_into <> id);
CREATE FUNCTION public.refuse_merged_contact() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  -- Le verrou attend la fin d'une fusion en cours ; `conversations_not_erased` l'a déjà pris.
  PERFORM 1 FROM public.contacts WHERE id = NEW.contact_id FOR KEY SHARE;
  IF EXISTS (SELECT 1 FROM public.contacts WHERE id = NEW.contact_id AND merged_into IS NOT NULL) THEN
    RAISE EXCEPTION 'fiche rangée dans une autre' USING ERRCODE = 'object_not_in_prerequisite_state';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.refuse_merged_contact() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.refuse_merged_contact() FROM PUBLIC;
CREATE TRIGGER conversations_not_merged BEFORE INSERT OR UPDATE OF contact_id ON public.conversations
  FOR EACH ROW EXECUTE FUNCTION public.refuse_merged_contact();

-- 3. Effacer une fiche efface aussi celles qui y sont rangées : 0094, avec `same`. Leurs adresses et leurs messages sont
--    ceux de la personne ; elles sont toujours des « ombres », même vidées de leur adresse (fiche du formulaire, 0112).
CREATE OR REPLACE FUNCTION public.linked_contacts(p_contact uuid) RETURNS TABLE (id uuid, shadow boolean) LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  WITH same AS MATERIALIZED (
    SELECT p_contact AS id
    UNION
    SELECT c.id FROM public.contacts c WHERE c.merged_into = p_contact
  ), addresses AS MATERIALIZED (
    SELECT email AS address FROM public.contact_emails WHERE contact_id IN (SELECT s.id FROM same s)
    UNION
    SELECT u.address FROM (
      SELECT unverified_email AS address FROM public.contacts
       WHERE contacts.id IN (SELECT s.id FROM same s) AND unverified_email IS NOT NULL
      UNION
      SELECT e.from_address FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
       WHERE m.author_contact_id IN (SELECT s.id FROM same s) AND e.from_address::text LIKE '%@%') AS u
     WHERE NOT EXISTS (SELECT 1 FROM public.contact_emails o
                        WHERE o.email OPERATOR(public.=) u.address AND o.contact_id NOT IN (SELECT s.id FROM same s))
  ), found AS (
    SELECT s.id FROM same s
    UNION
    SELECT c.id FROM addresses a JOIN public.contacts c ON c.unverified_email OPERATOR(public.=) a.address
    UNION
    SELECT m.author_contact_id FROM addresses a JOIN public.email_meta e ON e.from_address OPERATOR(public.=) a.address
      JOIN public.messages m ON m.id = e.message_id_pk
  )
  SELECT c.id, c.id IN (SELECT s.id FROM same s)
           OR (NOT EXISTS (SELECT 1 FROM public.contact_emails o WHERE o.contact_id = c.id)
           AND NOT EXISTS (SELECT 1 FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
                            WHERE m.author_contact_id = c.id AND e.from_address::text <> ''
                              AND NOT EXISTS (SELECT 1 FROM addresses a WHERE a.address OPERATOR(public.=) e.from_address))
           AND (c.unverified_email IS NULL
                OR EXISTS (SELECT 1 FROM addresses a WHERE a.address OPERATOR(public.=) c.unverified_email)))
    FROM found f JOIN public.contacts c ON c.id = f.id
   WHERE c.id <> p_contact AND c.erased_at IS NULL
   ORDER BY c.id
$$;

-- 4. Réponse groupée (0138) : la même règle d'adresse que `store::recipient::primary`.
CREATE OR REPLACE VIEW public.bulletin_waiting AS
  SELECT w.*, w.email IS NOT NULL AND w.status NOT IN ('spam', 'closed')
           AND EXISTS (SELECT 1 FROM public.mailboxes b WHERE b.id = w.mailbox_id AND b.send_mode = 'live') AS ready
  FROM (SELECT c.id, c.bulletin_id, c.contact_id, c.mailbox_id, c.status,
               coalesce((SELECT ce.email::text FROM public.contact_emails ce
                         WHERE ce.contact_id = c.contact_id AND ce.status <> 'bouncing'
                         ORDER BY ce.email = c.confirmed_email DESC NULLS LAST, ce.email = c.reply_email DESC NULLS LAST, ce.created_at, ce.email LIMIT 1),
                        CASE WHEN c.channel = 'widget' THEN k.unverified_email::text END) AS email
        FROM public.conversations c JOIN public.contacts k ON k.id = c.contact_id
        WHERE c.bulletin_id IS NOT NULL
          AND NOT EXISTS (SELECT 1 FROM public.bulletin_answered a
                          WHERE a.bulletin_id = c.bulletin_id AND a.conversation_id = c.id)) w;
