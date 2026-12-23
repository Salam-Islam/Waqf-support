-- P2-T8b4 — Durées de conservation (SPEC F-GDPR-1) : le brut des emails, et le contenu des fichiers envoyés avec nos
-- réponses. Tout est éteint tant que `[retention]` n'est pas dans la configuration (décision du propriétaire du 8 déc.
-- 2026 : brut gardé sans limite pour l'instant). Les lignes restent, marquées ; les contenus passent par
-- `erasure_blobs` (0091) : la tâche `effacement` les supprime sous le verrou de leur empreinte, s'ils ne servent plus.
--
-- Les bornes ci-dessous sont celles de `domain::limits`, moins un jour (écart d'horloge entre `app` et la base).

-- 1. L'application peut marquer un brut purgé pour `retention`, seulement si l'email est traité (message, doublon,
--    sonde du canari), sorti de la file `inbound_queue` (0093) et reçu depuis 44 jours. `received_at` est posé par la
--    base et ne s'écrit pas : une application compromise ne peut pas vieillir un email. La raison `erasure` garde sa
--    propre garde (0091).
CREATE FUNCTION public.retention_purge_guard() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF current_user <> 'migrator'
     AND NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND rolsuper)
     AND NOT EXISTS (SELECT 1 FROM public.inbound_emails i JOIN public.inbound_outcomes o ON o.inbound_id = i.id
                      WHERE i.id = NEW.inbound_id AND o.outcome IN ('ingested', 'duplicate', 'canary')
                        AND i.received_at < now() - interval '1056 hours'
                        AND NOT EXISTS (SELECT 1 FROM public.inbound_queue q WHERE q.inbound_id = i.id)) THEN
    RAISE EXCEPTION 'brut trop récent ou pas traité : gardé' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.retention_purge_guard() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.retention_purge_guard() FROM PUBLIC;
DROP TRIGGER inbound_purges_erasure ON public.inbound_purges;
CREATE TRIGGER inbound_purges_erasure BEFORE INSERT ON public.inbound_purges
  FOR EACH ROW WHEN (NEW.reason IS DISTINCT FROM 'retention') EXECUTE FUNCTION public.erasure_guard();
-- Après l'insertion, et le nom compte (ordre alphabétique) : après la clé étrangère (`RI_…`), qui attend un rejeu en cours
-- (0093, OPERATIONS §3) avant que la garde relise l'issue et la file ; avant `inbound_purges_queue`, qui vide la file.
CREATE TRIGGER inbound_purges_kept AFTER INSERT ON public.inbound_purges
  FOR EACH ROW WHEN (NEW.reason = 'retention') EXECUTE FUNCTION public.retention_purge_guard();

-- Le brut sert-il encore : email reçu pas purgé, ou message dont l'email n'est pas au registre. Lu par la purge des
-- pièces jointes et des fichiers joints : un contenu identique à un brut purgé doit pouvoir partir.
CREATE FUNCTION public.raw_in_use(p_sha bytea) RETURNS boolean LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  SELECT EXISTS (SELECT 1 FROM public.inbound_emails i WHERE i.raw_sha256 = p_sha
                  AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id))
      OR (EXISTS (SELECT 1 FROM public.messages WHERE raw_blob_sha256 = p_sha)
          AND NOT EXISTS (SELECT 1 FROM public.inbound_emails WHERE raw_sha256 = p_sha))
$$;
ALTER FUNCTION public.raw_in_use(bytea) OWNER TO migrator;
REVOKE ALL ON FUNCTION public.raw_in_use(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.raw_in_use(bytea) TO app_rw;

-- 2. Fichier envoyé dont le contenu est purgé : le nom et la taille restent. Jamais un brouillon.
ALTER TABLE public.reply_files ADD COLUMN purged_at timestamptz
  CHECK (purged_at IS NULL OR message_id IS NOT NULL);
-- Fichiers envoyés encore gardés, par demande : la purge ne relit pas ceux qu'elle a déjà traités.
CREATE INDEX reply_files_kept ON public.reply_files (conversation_id) WHERE message_id IS NOT NULL AND purged_at IS NULL;
GRANT UPDATE (purged_at) ON public.reply_files TO app_rw;

-- Marquer un fichier purgé : une seule fois, et seulement dans une demande fermée depuis 89 jours, sa réponse partie.
CREATE FUNCTION public.reply_file_purge_guard() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF OLD.purged_at IS NOT NULL OR NEW.purged_at IS NULL
     OR NOT EXISTS (SELECT 1 FROM public.conversations c WHERE c.id = OLD.conversation_id AND c.status = 'closed'
                     AND c.status_since < now() - interval '2136 hours')
     OR EXISTS (SELECT 1 FROM public.outbox o WHERE o.message_id = OLD.message_id AND o.kind = 'send_email'
                 AND o.sent_at IS NULL) THEN
    RAISE EXCEPTION 'fichier envoyé : contenu encore à garder' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.reply_file_purge_guard() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.reply_file_purge_guard() FROM PUBLIC;
CREATE TRIGGER reply_files_purge BEFORE UPDATE OF purged_at ON public.reply_files
  FOR EACH ROW EXECUTE FUNCTION public.reply_file_purge_guard();

-- 3. Un brut purgé pour rétention, puis son contact effacé : l'empreinte entre dans `erased_raws` (0094), donc dans la
--    liste hors base, comme celle d'un brut purgé par l'effacement. `erase_contact` (0091) est redéfinie pour cela
--    seulement (étape « traces email ») ; le reste, le propriétaire et les droits sont inchangés. La garde
--    `erased_raw_guard` (0094) vaut toujours : l'application n'inscrit pas l'empreinte d'un contact en service.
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
  -- Bruts déjà purgés compris (rétention, 0095) : leur empreinte doit être connue de l'effacement. Un autre écrivain
  -- (rétention, balayage) peut marquer le même brut au même instant : attendu, puis ignoré, l'empreinte s'inscrit ici.
  WITH targets AS (
    SELECT i.id, i.raw_sha256 FROM public.inbound_emails i
     WHERE i.raw_sha256 IS NOT NULL
       AND (EXISTS (SELECT 1 FROM public.inbound_outcomes o WHERE o.inbound_id = i.id
                     AND (o.message_id = ANY (v_messages) OR o.sender_sha256 = ANY (v_senders)))
            OR i.raw_sha256 IN (SELECT m.raw_blob_sha256 FROM public.messages m WHERE m.id = ANY (v_messages)))
  ), purged AS (
    INSERT INTO public.inbound_purges (inbound_id, reason) SELECT id, 'erasure' FROM targets
    ON CONFLICT (inbound_id) DO NOTHING
  ), known AS (
    INSERT INTO public.erased_raws (raw_sha256)
      SELECT t.raw_sha256 FROM targets t
       WHERE NOT EXISTS (SELECT 1 FROM public.erased_raws r WHERE r.raw_sha256 = t.raw_sha256)
    ON CONFLICT (raw_sha256) DO NOTHING
  )
  INSERT INTO public.erasure_blobs (blob_sha256, queued_at) SELECT raw_sha256, p_at FROM targets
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
-- Contacts effacés avant cette migration dont un brut avait été purgé pour rétention.
INSERT INTO public.erased_raws (raw_sha256)
  SELECT i.raw_sha256 FROM public.inbound_purges p JOIN public.inbound_emails i ON i.id = p.inbound_id
   WHERE p.reason = 'retention' AND i.raw_sha256 IS NOT NULL
     AND EXISTS (SELECT 1 FROM public.messages m WHERE m.raw_blob_sha256 = i.raw_sha256 AND public.message_of_erased(m.id))
  ON CONFLICT (raw_sha256) DO NOTHING;
