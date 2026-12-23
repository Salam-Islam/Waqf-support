-- P2-T8b1-suite — Suites des relectures de sécurité des PR 299 et 321 (effacement d'un contact, migration 0091).
--
-- 1. Plusieurs fiches d'une même personne : un email dont DMARC échoue ouvre un contact sans adresse vérifiée ; l'adresse
--    annoncée n'est que dans `email_meta.from_address`. Effacer une adresse efface aussi ces fiches « ombres ». Une
--    adresse annoncée ne prouve rien : une fiche liée qui a une adresse vérifiée, ou qui a aussi écrit sous une autre
--    adresse, n'est jamais effacée d'office ; l'effacement est refusé en la nommant.
-- 2. Bruts de la boîte IMAP : l'empreinte de chaque brut purgé par un effacement est gardée (`erased_raws`) et copiée
--    dans la liste hors base. Un email relu dans la boîte avec la même empreinte (relève reprise après une restauration)
--    est purgé dès son enregistrement : il n'est jamais traité et ne ressuscite personne.

-- 1. Fiches liées, de la plus petite à la plus grande : `shadow` vrai si la fiche n'a que des adresses de la personne, et
--    aucune vérifiée. Adresses de la personne : vérifiées, non vérifiée, et celles qu'annoncent ses messages (un
--    expéditeur illisible, sans « @ », ne relie personne). Une adresse qu'elle n'a pas prouvée et qui est celle d'une
--    autre fiche (`contact_emails`) ne relie personne non plus : effacer l'une ne touche ni ne bloque l'autre. `search_path` sans `public` : l'égalité `citext` est nommée,
--    sinon elle distinguerait la casse et n'aurait pas d'index.
CREATE INDEX messages_author_contact_idx ON public.messages (author_contact_id) WHERE author_contact_id IS NOT NULL;
CREATE FUNCTION public.linked_contacts(p_contact uuid) RETURNS TABLE (id uuid, shadow boolean) LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  WITH addresses AS MATERIALIZED (
    SELECT email AS address FROM public.contact_emails WHERE contact_id = p_contact
    UNION
    SELECT u.address FROM (
      SELECT unverified_email AS address FROM public.contacts WHERE id = p_contact AND unverified_email IS NOT NULL
      UNION
      SELECT e.from_address FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
       WHERE m.author_contact_id = p_contact AND e.from_address::text LIKE '%@%') AS u
     WHERE NOT EXISTS (SELECT 1 FROM public.contact_emails o
                        WHERE o.email OPERATOR(public.=) u.address AND o.contact_id <> p_contact)
  ), found AS (
    SELECT c.id FROM addresses a JOIN public.contacts c ON c.unverified_email OPERATOR(public.=) a.address
    UNION
    SELECT m.author_contact_id FROM addresses a JOIN public.email_meta e ON e.from_address OPERATOR(public.=) a.address
      JOIN public.messages m ON m.id = e.message_id_pk
  )
  SELECT c.id, NOT EXISTS (SELECT 1 FROM public.contact_emails o WHERE o.contact_id = c.id)
           AND NOT EXISTS (SELECT 1 FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
                            WHERE m.author_contact_id = c.id AND e.from_address::text <> ''
                              AND NOT EXISTS (SELECT 1 FROM addresses a WHERE a.address OPERATOR(public.=) e.from_address))
           AND (c.unverified_email IS NULL
                OR EXISTS (SELECT 1 FROM addresses a WHERE a.address OPERATOR(public.=) c.unverified_email))
    FROM found f JOIN public.contacts c ON c.id = f.id
   WHERE c.id <> p_contact AND c.erased_at IS NULL
   ORDER BY c.id
$$;
ALTER FUNCTION public.linked_contacts(uuid) OWNER TO migrator;
REVOKE ALL ON FUNCTION public.linked_contacts(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.linked_contacts(uuid) TO app_rw;

-- Fiches « ombres » à effacer à la suite, notées dans la transaction de l'effacement : n'importe qui en crée une par email
-- usurpé, leur nombre ne doit ni le retarder ni le faire échouer. La tâche `effacement` les efface par lots, la plus
-- ancienne d'abord ; `queued_at` avance à chaque refus, pour passer derrière les autres.
CREATE TABLE public.erasure_followups (
  contact_id uuid PRIMARY KEY REFERENCES public.contacts(id) ON DELETE CASCADE,
  queued_at  timestamptz NOT NULL
);
CREATE INDEX ON public.erasure_followups (queued_at, contact_id);
ALTER TABLE public.erasure_followups OWNER TO migrator;
GRANT SELECT, INSERT, DELETE ON public.erasure_followups TO app_rw;
GRANT UPDATE (queued_at) ON public.erasure_followups TO app_rw;

-- 2. Empreintes des bruts effacés. `listed_at` : copiée dans la liste hors base.
CREATE TABLE public.erased_raws (
  raw_sha256 bytea PRIMARY KEY CHECK (octet_length(raw_sha256) = 32),
  listed_at  timestamptz
);
CREATE INDEX erased_raws_unlisted ON public.erased_raws (raw_sha256) WHERE listed_at IS NULL;
ALTER TABLE public.erased_raws OWNER TO migrator;
GRANT SELECT, INSERT ON public.erased_raws TO app_rw;
GRANT UPDATE (listed_at) ON public.erased_raws TO app_rw;
-- Purges d'effacement d'avant cette migration (0027, 0091) : le registre a gardé l'empreinte de chaque brut.
INSERT INTO public.erased_raws (raw_sha256)
  SELECT i.raw_sha256 FROM public.inbound_purges p JOIN public.inbound_emails i ON i.id = p.inbound_id
   WHERE p.reason = 'erasure' AND i.raw_sha256 IS NOT NULL;

-- Inscrire une empreinte ouvre le droit de purger le brut (`inbound_of_erased`) : refusé à l'application si un message
-- vivant en vient, sinon elle viderait le brut d'un contact en service. Mêmes rôles exemptés que `erasure_guard` (0091).
CREATE FUNCTION public.erased_raw_guard() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF current_user <> 'migrator' AND NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND rolsuper)
     AND EXISTS (SELECT 1 FROM public.messages m WHERE m.raw_blob_sha256 = NEW.raw_sha256
                  AND NOT public.message_of_erased(m.id)) THEN
    RAISE EXCEPTION 'empreinte du message d''un contact en service' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.erased_raw_guard() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erased_raw_guard() FROM PUBLIC;
CREATE TRIGGER erased_raws_guard BEFORE INSERT ON public.erased_raws
  FOR EACH ROW EXECUTE FUNCTION public.erased_raw_guard();

-- Un brut dont l'empreinte est effacée se purge aussi par l'application (garde de 0091).
CREATE OR REPLACE FUNCTION public.inbound_of_erased(p_inbound uuid) RETURNS boolean LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  SELECT EXISTS (SELECT 1 FROM public.inbound_outcomes o WHERE o.inbound_id = p_inbound
                  AND (public.message_of_erased(o.message_id) OR public.erased_sender(o.sender_sha256)))
      OR EXISTS (SELECT 1 FROM public.inbound_emails i JOIN public.messages m ON m.raw_blob_sha256 = i.raw_sha256
                  WHERE i.id = p_inbound AND public.message_of_erased(m.id))
      OR EXISTS (SELECT 1 FROM public.inbound_emails i JOIN public.erased_raws r ON r.raw_sha256 = i.raw_sha256
                  WHERE i.id = p_inbound)
$$;

-- Chaque brut purgé par un effacement inscrit son empreinte.
CREATE FUNCTION public.erased_raw_recorded() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  INSERT INTO public.erased_raws (raw_sha256)
    SELECT i.raw_sha256 FROM public.inbound_emails i WHERE i.id = NEW.inbound_id AND i.raw_sha256 IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM public.erased_raws r WHERE r.raw_sha256 = i.raw_sha256)
    ON CONFLICT (raw_sha256) DO NOTHING;
  RETURN NULL;
END $$;
ALTER FUNCTION public.erased_raw_recorded() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erased_raw_recorded() FROM PUBLIC;
CREATE TRIGGER inbound_purges_erased_raw AFTER INSERT ON public.inbound_purges
  FOR EACH ROW WHEN (NEW.reason = 'erasure') EXECUTE FUNCTION public.erased_raw_recorded();

-- Un brut enregistré dont l'empreinte est effacée : purgé, et son fichier mis de côté pour la tâche `effacement`. Une
-- empreinte inscrite après l'email est rattrapée par cette tâche, à chaque passage (`store::erasure::sweep_raws`).
CREATE FUNCTION public.erased_raw_purged() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.erased_raws WHERE raw_sha256 = NEW.raw_sha256) THEN
    INSERT INTO public.inbound_purges (inbound_id, reason) VALUES (NEW.id, 'erasure');
    INSERT INTO public.erasure_blobs (blob_sha256, queued_at) VALUES (NEW.raw_sha256, now())
      ON CONFLICT (blob_sha256) DO NOTHING;
  END IF;
  RETURN NULL;
END $$;
ALTER FUNCTION public.erased_raw_purged() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erased_raw_purged() FROM PUBLIC;
-- Le nom compte : PostgreSQL lance les déclencheurs dans l'ordre alphabétique, et celui-ci doit passer après
-- `inbound_emails_queue` (0093), qui met l'email en file, pour que la purge l'en sorte.
CREATE TRIGGER inbound_emails_raw_erased AFTER INSERT ON public.inbound_emails
  FOR EACH ROW WHEN (NEW.raw_sha256 IS NOT NULL) EXECUTE FUNCTION public.erased_raw_purged();

-- 3. `erase_contact` (0091) sans parcourir tout le registre : n'importe qui crée une fiche « ombre » par email usurpé, et
--    chacune passe ici. Deux lectures changent, au même résultat : ce qui attend se lit dans la file (0093), et les
--    bruts à purger se cherchent par index. Le reste est celui de 0091, mot pour mot.
CREATE INDEX inbound_outcomes_message_idx ON public.inbound_outcomes (message_id) WHERE message_id IS NOT NULL;
CREATE OR REPLACE FUNCTION public.erase_contact(p_contact uuid, p_at timestamptz) RETURNS boolean
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_erased_at timestamptz;
  v_conversations uuid[];
  v_messages uuid[];
  v_senders bytea[];
BEGIN
  PERFORM 1 FROM public.conversations WHERE contact_id = p_contact ORDER BY id FOR UPDATE;
  SELECT erased_at INTO v_erased_at FROM public.contacts WHERE id = p_contact FOR UPDATE;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'contact inconnu' USING ERRCODE = 'no_data_found';
  END IF;
  IF v_erased_at IS NOT NULL THEN
    RETURN false;
  END IF;
  SELECT coalesce(array_agg(id ORDER BY id), '{}') INTO v_conversations
    FROM (SELECT id FROM public.conversations WHERE contact_id = p_contact ORDER BY id FOR UPDATE) AS locked;
  SELECT coalesce(array_agg(m.id), '{}') INTO v_messages FROM public.messages m
   WHERE m.author_contact_id = p_contact OR m.conversation_id = ANY (v_conversations);
  IF EXISTS (SELECT 1 FROM public.inbound_queue q
              WHERE q.mailbox_id IN (SELECT v.mailbox_id FROM public.messages m
                                     JOIN public.conversations v ON v.id = m.conversation_id WHERE m.id = ANY (v_messages)
                                     UNION SELECT mailbox_id FROM public.conversations WHERE id = ANY (v_conversations))
                AND NOT EXISTS (SELECT 1 FROM public.inbound_outcomes o WHERE o.inbound_id = q.inbound_id)
                AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = q.inbound_id))
     OR EXISTS (SELECT 1 FROM public.outbox o WHERE o.message_id = ANY (v_messages)
                 AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL) THEN
    RAISE EXCEPTION 'réponse en file ou email pas encore traité' USING ERRCODE = 'object_in_use';
  END IF;
  INSERT INTO public.contact_emails (email, contact_id)
    SELECT unverified_email, id FROM public.contacts WHERE id = p_contact AND unverified_email IS NOT NULL
    ON CONFLICT (email) DO NOTHING;
  UPDATE public.contacts SET display_name = NULL, notes = NULL, mosque_ref = NULL, unverified_email = NULL,
                             erased_at = p_at WHERE id = p_contact;
  INSERT INTO public.contact_erasures (contact_id, erased_at) VALUES (p_contact, p_at);
  SELECT coalesce(array_agg(sha256(convert_to(lower(email::text), 'UTF8'))), '{}') INTO v_senders
    FROM public.contact_emails WHERE contact_id = p_contact;
  -- Traces email (comme `erase_mail_traces`, 0027).
  UPDATE public.outbox SET recipient = 'erased@invalid', payload = '{}'
   WHERE message_id = ANY (v_messages) AND (recipient IS DISTINCT FROM 'erased@invalid' OR payload <> '{}');
  UPDATE public.outbound_emails SET recipient = 'erased@invalid'
   WHERE message_id = ANY (v_messages) AND recipient <> 'erased@invalid';
  WITH found AS (
    SELECT o.inbound_id AS id FROM public.inbound_outcomes o WHERE o.message_id = ANY (v_messages)
    UNION SELECT o.inbound_id FROM public.inbound_outcomes o WHERE o.sender_sha256 = ANY (v_senders)
    UNION SELECT i.id FROM public.messages m JOIN public.inbound_emails i ON i.raw_sha256 = m.raw_blob_sha256
           WHERE m.id = ANY (v_messages)
  ), targets AS (
    SELECT i.id, i.raw_sha256 FROM found f JOIN public.inbound_emails i ON i.id = f.id
     WHERE i.raw_sha256 IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id)
  ), purged AS (
    INSERT INTO public.inbound_purges (inbound_id, reason) SELECT id, 'erasure' FROM targets RETURNING inbound_id
  )
  INSERT INTO public.erasure_blobs (blob_sha256, queued_at)
    SELECT t.raw_sha256, p_at FROM targets t JOIN purged p ON p.inbound_id = t.id
    ON CONFLICT (blob_sha256) DO NOTHING;
  UPDATE public.inbound_outcomes SET sender_sha256 = NULL WHERE sender_sha256 = ANY (v_senders);
  UPDATE public.email_meta SET from_address = '', to_addresses = '{}', rfc_message_id = NULL, in_reply_to = NULL,
                               references_ids = '{}', auth_results = '{}'
   WHERE message_id_pk = ANY (v_messages);
  -- Pièces jointes : les lignes, puis leurs contenus et copies à supprimer s'ils ne servent plus. Les empreintes sont
  -- celles des lignes supprimées (une copie posée par `render` juste avant n'échappe pas).
  WITH gone AS (
    DELETE FROM public.attachments WHERE message_id = ANY (v_messages) RETURNING blob_sha256, rendered_sha256
  )
  INSERT INTO public.erasure_blobs (blob_sha256, queued_at)
    SELECT DISTINCT s.sha, p_at FROM gone, LATERAL (VALUES (gone.blob_sha256), (gone.rendered_sha256)) AS s (sha)
     WHERE s.sha IS NOT NULL
    ON CONFLICT (blob_sha256) DO NOTHING;
  UPDATE public.messages SET body_text = '[effacé]', body_new_text = NULL, body_html_clean = NULL
   WHERE id = ANY (v_messages);
  UPDATE public.conversations SET subject = '', attributes = '{}' WHERE id = ANY (v_conversations);
  DELETE FROM public.drafts WHERE conversation_id = ANY (v_conversations);
  -- Fichiers joints aux réponses : leur contenu part aussi s'il ne sert plus (et `reply_file_cleanups`, 0061).
  WITH gone AS (DELETE FROM public.reply_files WHERE conversation_id = ANY (v_conversations) RETURNING blob_sha256)
  INSERT INTO public.erasure_blobs (blob_sha256, queued_at)
    SELECT DISTINCT blob_sha256, p_at FROM gone
    ON CONFLICT (blob_sha256) DO NOTHING;
  DELETE FROM public.contact_emails WHERE contact_id = p_contact;
  RETURN true;
END $$;
