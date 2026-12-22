-- P2-T8b (lot 1) — Effacement d'un contact par l'application (SPEC F-CONTACT-4, D3 ; DATA_MODEL « Liste d'effacement
-- RGPD »). Une seule fonction, `erase_contact`, traite toute la liste dans la transaction de l'appelant, avec les droits
-- de l'appelant (pas de SECURITY DEFINER : `migrator` n'en possède aucune, garde de la migration 0027). L'application
-- (`app_rw`) reçoit quelques droits de plus, chacun tenu par un déclencheur : il ne vaut que pour les lignes d'un
-- contact déjà effacé (`contacts.erased_at`), que la fonction écrit en premier. Un effacement ne se défait pas, ne se
-- pose qu'avec sa ligne du registre (vérifié à la validation), et rien ne se rattache ni ne se réécrit ensuite chez un
-- contact effacé (section 5). Une application compromise ne peut donc pas vider les métadonnées d'un contact en
-- service ; elle pourrait effacer un contact, comme un administrateur (relecture de sécurité de la PR 299).

-- 1. Registre des contacts effacés : identifiants seulement. `listed_at` : copié dans la liste hors base
--    (`<blob_dir>/erasures.list`), rejouée après toute restauration (PLAN P2-T8b).
CREATE TABLE public.contact_erasures (
  contact_id  uuid PRIMARY KEY REFERENCES public.contacts(id),
  erased_at   timestamptz NOT NULL,
  listed_at   timestamptz
);
CREATE INDEX contact_erasures_unlisted ON public.contact_erasures (erased_at) WHERE listed_at IS NULL;
ALTER TABLE public.contact_erasures OWNER TO migrator;
GRANT SELECT, INSERT ON public.contact_erasures TO app_rw;
GRANT UPDATE (listed_at) ON public.contact_erasures TO app_rw;

-- 2. Contenus à supprimer du stockage (bruts purgés, pièces jointes et leurs copies), par la tâche `effacement`, sous le
--    verrou de l'empreinte, s'ils ne servent plus à rien.
CREATE TABLE public.erasure_blobs (
  blob_sha256 bytea PRIMARY KEY CHECK (octet_length(blob_sha256) = 32),
  queued_at   timestamptz NOT NULL
);
ALTER TABLE public.erasure_blobs OWNER TO migrator;
GRANT SELECT, INSERT, DELETE ON public.erasure_blobs TO app_rw;

-- 3. Rattachements à un contact effacé (lus par les déclencheurs).
CREATE FUNCTION public.message_of_erased(p_message uuid) RETURNS boolean LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  SELECT EXISTS (SELECT 1 FROM public.messages m JOIN public.conversations v ON v.id = m.conversation_id
                  JOIN public.contacts c ON c.id = v.contact_id OR c.id = m.author_contact_id
                  WHERE m.id = p_message AND c.erased_at IS NOT NULL)
$$;
-- Empreintes des adresses d'un contact effacé : elles n'existent que pendant la transaction d'effacement (ses adresses
-- sont supprimées à la fin).
CREATE FUNCTION public.erased_sender(p_sha bytea) RETURNS boolean LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  SELECT EXISTS (SELECT 1 FROM public.contact_emails e JOIN public.contacts c ON c.id = e.contact_id
                  WHERE c.erased_at IS NOT NULL AND sha256(convert_to(lower(e.email::text), 'UTF8')) = p_sha)
$$;
CREATE FUNCTION public.conversation_of_erased(p_conversation uuid) RETURNS boolean LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  SELECT EXISTS (SELECT 1 FROM public.conversations v JOIN public.contacts c ON c.id = v.contact_id
                  WHERE v.id = p_conversation AND c.erased_at IS NOT NULL)
$$;
CREATE FUNCTION public.inbound_of_erased(p_inbound uuid) RETURNS boolean LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  SELECT EXISTS (SELECT 1 FROM public.inbound_outcomes o WHERE o.inbound_id = p_inbound
                  AND (public.message_of_erased(o.message_id) OR public.erased_sender(o.sender_sha256)))
      OR EXISTS (SELECT 1 FROM public.inbound_emails i JOIN public.messages m ON m.raw_blob_sha256 = i.raw_sha256
                  WHERE i.id = p_inbound AND public.message_of_erased(m.id))
$$;

-- 4. Droits de l'application tenus par la base : seulement les lignes d'un contact effacé, pour tout rôle sauf
--    `migrator` (exploitation) et un superutilisateur (qui peut de toute façon couper un déclencheur). Un autre compte
--    membre de `app_rw` ne la contourne donc pas. Le premier argument du déclencheur nomme la colonne du message visé.
CREATE FUNCTION public.erasure_guard() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_allowed boolean;
BEGIN
  IF current_user = 'migrator' OR EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND rolsuper) THEN
    v_allowed := true;
  ELSIF TG_TABLE_NAME = 'inbound_purges' THEN
    v_allowed := NEW.reason = 'erasure' AND public.inbound_of_erased(NEW.inbound_id);
  ELSIF TG_TABLE_NAME = 'inbound_outcomes' THEN
    v_allowed := NEW.sender_sha256 IS NULL AND public.erased_sender(OLD.sender_sha256);
  ELSIF TG_TABLE_NAME = 'email_meta' THEN
    -- Seules les valeurs vides de l'effacement s'écrivent.
    v_allowed := NEW.from_address = '' AND NEW.to_addresses = '{}' AND NEW.rfc_message_id IS NULL
                 AND NEW.in_reply_to IS NULL AND NEW.references_ids = '{}' AND NEW.auth_results = '{}'
                 AND public.message_of_erased(OLD.message_id_pk);
  ELSIF TG_TABLE_NAME = 'outbound_emails' THEN
    -- Un destinataire ne prend que la valeur d'effacement.
    v_allowed := NEW.recipient = 'erased@invalid' AND public.message_of_erased(OLD.message_id);
  ELSE
    v_allowed := public.message_of_erased((to_jsonb(OLD) ->> TG_ARGV[0])::uuid);
  END IF;
  IF NOT coalesce(v_allowed, false) THEN
    RAISE EXCEPTION 'réservé à l''effacement d''un contact' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF TG_OP = 'DELETE' THEN
    RETURN OLD;
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.erasure_guard() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erasure_guard() FROM PUBLIC;

GRANT UPDATE (rfc_message_id, in_reply_to, references_ids, from_address, to_addresses, auth_results)
  ON public.email_meta TO app_rw;
CREATE TRIGGER email_meta_erasure
  BEFORE UPDATE OF rfc_message_id, in_reply_to, references_ids, from_address, to_addresses, auth_results
  ON public.email_meta FOR EACH ROW EXECUTE FUNCTION public.erasure_guard();
GRANT DELETE ON public.attachments TO app_rw;
CREATE TRIGGER attachments_erasure BEFORE DELETE ON public.attachments
  FOR EACH ROW EXECUTE FUNCTION public.erasure_guard('message_id');
GRANT UPDATE (recipient) ON public.outbound_emails TO app_rw;
CREATE TRIGGER outbound_emails_erasure BEFORE UPDATE ON public.outbound_emails
  FOR EACH ROW EXECUTE FUNCTION public.erasure_guard('message_id');
GRANT INSERT ON public.inbound_purges TO app_rw;
CREATE TRIGGER inbound_purges_erasure BEFORE INSERT ON public.inbound_purges
  FOR EACH ROW EXECUTE FUNCTION public.erasure_guard();
GRANT UPDATE (sender_sha256) ON public.inbound_outcomes TO app_rw;
CREATE TRIGGER inbound_outcomes_erasure BEFORE UPDATE ON public.inbound_outcomes
  FOR EACH ROW EXECUTE FUNCTION public.erasure_guard();

-- Destinataire figé de l'outbox (0026, 0027, 0064) : la valeur d'effacement s'écrit aussi par l'application, pour le message
-- d'un contact effacé. Elle ne détourne rien : `.invalid` ne se remet jamais.
CREATE OR REPLACE FUNCTION public.outbox_frozen_columns() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.kind IS DISTINCT FROM OLD.kind
     OR (OLD.message_id IS NOT NULL AND NEW.message_id IS DISTINCT FROM OLD.message_id)
     OR (OLD.recipient IS NOT NULL AND NEW.recipient IS DISTINCT FROM OLD.recipient
         AND NOT (NEW.recipient = 'erased@invalid'
                  AND (current_user = 'migrator' OR public.message_of_erased(OLD.message_id)))) THEN
    RAISE EXCEPTION 'outbox : genre, message et destinataire ne se modifient pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  -- Règle de 0064, reprise telle quelle.
  IF OLD.held_at IS NOT NULL
     AND (NEW.held_at IS DISTINCT FROM OLD.held_at OR NEW.cancelled_at IS DISTINCT FROM OLD.cancelled_at) THEN
    RAISE EXCEPTION 'outbox : une réponse retenue ne repart pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;

-- 4b. Un effacement ne se défait pas (pour tous les rôles), et ne se pose qu'avec sa ligne du registre : à la
--     validation, `contacts.erased_at` non vide si et seulement si `contact_erasures` a la ligne, à la même date.
--     L'application n'a ni UPDATE ni DELETE sur le registre : se marquer « effacé » pour vider un contact en service,
--     puis revenir, est impossible (relecture de sécurité de la PR 299).
CREATE FUNCTION public.contact_erasure_kept() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF OLD.erased_at IS NOT NULL AND NEW.erased_at IS DISTINCT FROM OLD.erased_at THEN
    RAISE EXCEPTION 'un effacement ne se défait pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.contact_erasure_kept() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.contact_erasure_kept() FROM PUBLIC;
CREATE TRIGGER contacts_erasure_kept BEFORE UPDATE OF erased_at ON public.contacts
  FOR EACH ROW EXECUTE FUNCTION public.contact_erasure_kept();

CREATE FUNCTION public.contact_erasure_registered() RETURNS trigger LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_contact uuid;
BEGIN
  IF TG_TABLE_NAME = 'contacts' THEN
    v_contact := NEW.id;
  ELSE
    v_contact := NEW.contact_id;
  END IF;
  IF NOT EXISTS (SELECT 1 FROM public.contacts c JOIN public.contact_erasures e ON e.contact_id = c.id
                  WHERE c.id = v_contact AND e.erased_at = c.erased_at) THEN
    RAISE EXCEPTION 'effacement sans registre' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NULL;
END $$;
ALTER FUNCTION public.contact_erasure_registered() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.contact_erasure_registered() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER contacts_erasure_registered AFTER INSERT OR UPDATE OF erased_at ON public.contacts
  DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.erased_at IS NOT NULL)
  EXECUTE FUNCTION public.contact_erasure_registered();
CREATE CONSTRAINT TRIGGER contact_erasures_registered AFTER INSERT ON public.contact_erasures
  DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.contact_erasure_registered();

-- 5. Rien de neuf pour un contact effacé : une adresse, une conversation ou un message de lui, ni un message de
--    quelque genre dans une de ses demandes, ni un rattachement à lui ou depuis lui (`contact_id`, `author_contact_id`,
--    `conversation_id` modifiés : l'ancien contact compte aussi). Verrous dans l'ordre des réponses et des
--    rattachements : demandes (dont celle que suit une demande neuve, `previous_conversation_id`), puis contacts ;
--    l'effacement prend le même. Le verrou partagé attend la fin d'un effacement en cours (une écriture commencée avant
--    lui ne lui échappe pas). Un nouvel email de la même personne ouvre un nouveau contact.
CREATE FUNCTION public.refuse_erased_contact() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_contacts uuid[];
  v_conversations uuid[];
  v_erased boolean;
BEGIN
  IF TG_TABLE_NAME = 'messages' THEN
    v_conversations := ARRAY[NEW.conversation_id];
    v_contacts := ARRAY[NEW.author_contact_id];
    IF TG_OP = 'UPDATE' THEN
      v_conversations := v_conversations || OLD.conversation_id;
      v_contacts := v_contacts || OLD.author_contact_id;
    END IF;
  ELSE
    v_contacts := ARRAY[NEW.contact_id];
    IF TG_OP = 'UPDATE' THEN
      v_contacts := v_contacts || OLD.contact_id;
    END IF;
    IF TG_TABLE_NAME = 'conversations' THEN
      IF NEW.previous_conversation_id IS NOT NULL THEN
        v_conversations := ARRAY[NEW.previous_conversation_id];
      END IF;
    END IF;
  END IF;
  -- Deux requêtes par ligne (insertions en masse) : demandes verrouillées et leurs contacts lus, puis contacts
  -- verrouillés et vérifiés.
  IF v_conversations IS NOT NULL THEN
    SELECT v_contacts || array_agg(contact_id) INTO v_contacts
      FROM (SELECT contact_id FROM public.conversations WHERE id = ANY (v_conversations) ORDER BY id FOR KEY SHARE) AS locked;
  END IF;
  SELECT bool_or(erased_at IS NOT NULL) INTO v_erased
    FROM (SELECT erased_at FROM public.contacts WHERE id = ANY (v_contacts) ORDER BY id FOR KEY SHARE) AS locked;
  IF v_erased THEN
    RAISE EXCEPTION 'contact effacé' USING ERRCODE = 'object_not_in_prerequisite_state';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.refuse_erased_contact() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.refuse_erased_contact() FROM PUBLIC;
CREATE TRIGGER contact_emails_not_erased BEFORE INSERT OR UPDATE OF contact_id ON public.contact_emails
  FOR EACH ROW EXECUTE FUNCTION public.refuse_erased_contact();
CREATE TRIGGER conversations_not_erased BEFORE INSERT OR UPDATE OF contact_id, previous_conversation_id
  ON public.conversations
  FOR EACH ROW EXECUTE FUNCTION public.refuse_erased_contact();
CREATE TRIGGER messages_not_erased BEFORE INSERT OR UPDATE OF author_contact_id, conversation_id ON public.messages
  FOR EACH ROW EXECUTE FUNCTION public.refuse_erased_contact();

-- 5b. Rien ne se réécrit dans une demande effacée : brouillon, fichier joint, sujet, attributs, corps d'un message (le
--     sien, ou celui d'un contact effacé ailleurs), pièce jointe d'un tel message. Seules les valeurs de l'effacement passent. Le reste de la demande
--     (statut, priorité…) vit encore.
CREATE FUNCTION public.refuse_erased_request() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_refused boolean;
BEGIN
  IF TG_TABLE_NAME = 'conversations' THEN
    v_refused := NOT (NEW.subject = '' AND NEW.attributes = '{}') AND public.conversation_of_erased(NEW.id);
  ELSIF TG_TABLE_NAME = 'attachments' THEN
    v_refused := public.message_of_erased(NEW.message_id);
  ELSIF TG_TABLE_NAME = 'messages' THEN
    v_refused := NOT (NEW.body_text = '[effacé]' AND NEW.body_new_text IS NULL AND NEW.body_html_clean IS NULL)
                 AND public.message_of_erased(NEW.id);
  ELSE
    v_refused := public.conversation_of_erased(NEW.conversation_id);
  END IF;
  IF v_refused THEN
    RAISE EXCEPTION 'demande effacée' USING ERRCODE = 'object_not_in_prerequisite_state';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.refuse_erased_request() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.refuse_erased_request() FROM PUBLIC;
CREATE TRIGGER conversations_erased_frozen BEFORE UPDATE OF subject, attributes ON public.conversations
  FOR EACH ROW EXECUTE FUNCTION public.refuse_erased_request();
CREATE TRIGGER messages_erased_frozen BEFORE UPDATE OF body_text, body_new_text, body_html_clean ON public.messages
  FOR EACH ROW EXECUTE FUNCTION public.refuse_erased_request();
CREATE TRIGGER attachments_erased_frozen BEFORE INSERT ON public.attachments
  FOR EACH ROW EXECUTE FUNCTION public.refuse_erased_request();
CREATE TRIGGER drafts_erased_frozen BEFORE INSERT OR UPDATE ON public.drafts
  FOR EACH ROW EXECUTE FUNCTION public.refuse_erased_request();
CREATE TRIGGER reply_files_erased_frozen BEFORE INSERT OR UPDATE ON public.reply_files
  FOR EACH ROW EXECUTE FUNCTION public.refuse_erased_request();

-- 6. L'effacement. Rend faux si le contact l'était déjà (rien ne change), refuse un contact inconnu (`no_data_found`).
-- Refus sans rien changer (`object_in_use`), comme `erase_mail_traces` : réponse au contact encore en file, ou email
-- stocké pas encore traité dans une boîte de ses demandes (son expéditeur n'est pas connu). Ordre : verrous (ses
-- demandes, puis le contact, puis une demande ouverte entre-temps ; l'ordre des réponses et des rattachements), refus,
-- adresse non vérifiée gardée le temps de la transaction parmi ses adresses (empreintes), fiche marquée effacée (les
-- déclencheurs de l'étape 4 ouvrent alors les droits), puis chaque ligne de la liste ; adresses supprimées en dernier.
CREATE FUNCTION public.erase_contact(p_contact uuid, p_at timestamptz) RETURNS boolean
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
  IF EXISTS (SELECT 1 FROM public.inbound_emails i WHERE i.status = 'stored'
              AND i.mailbox_id IN (SELECT v.mailbox_id FROM public.messages m
                                   JOIN public.conversations v ON v.id = m.conversation_id WHERE m.id = ANY (v_messages)
                                   UNION SELECT mailbox_id FROM public.conversations WHERE id = ANY (v_conversations))
              AND NOT EXISTS (SELECT 1 FROM public.inbound_outcomes o WHERE o.inbound_id = i.id)
              AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id))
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
  WITH targets AS (
    SELECT i.id, i.raw_sha256 FROM public.inbound_emails i
     WHERE i.raw_sha256 IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id)
       AND (EXISTS (SELECT 1 FROM public.inbound_outcomes o WHERE o.inbound_id = i.id
                     AND (o.message_id = ANY (v_messages) OR o.sender_sha256 = ANY (v_senders)))
            OR i.raw_sha256 IN (SELECT m.raw_blob_sha256 FROM public.messages m WHERE m.id = ANY (v_messages)))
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
ALTER FUNCTION public.erase_contact(uuid, timestamptz) OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erase_contact(uuid, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.erase_contact(uuid, timestamptz) TO app_rw;
REVOKE ALL ON FUNCTION public.message_of_erased(uuid), public.erased_sender(bytea), public.inbound_of_erased(uuid),
  public.conversation_of_erased(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.message_of_erased(uuid), public.erased_sender(bytea), public.inbound_of_erased(uuid),
  public.conversation_of_erased(uuid) TO app_rw;
ALTER FUNCTION public.conversation_of_erased(uuid) OWNER TO migrator;
ALTER FUNCTION public.message_of_erased(uuid) OWNER TO migrator;
ALTER FUNCTION public.erased_sender(bytea) OWNER TO migrator;
ALTER FUNCTION public.inbound_of_erased(uuid) OWNER TO migrator;

-- 7. La langue d'un contact reste après l'effacement : un code de langue seulement (`domain::Locale`, comme 0033), jamais
--    un texte libre où une donnée personnelle survivrait.
ALTER TABLE public.contacts ADD CONSTRAINT contacts_locale_code CHECK (locale ~ '^[a-z]{2,3}$');
