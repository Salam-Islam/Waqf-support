-- P2-T8b4 — Durées de conservation (SPEC F-GDPR-1) : le brut des emails, et le contenu des fichiers envoyés avec nos
-- réponses. Tout est éteint tant que `[retention]` n'est pas dans la configuration (décision du propriétaire du 8 déc.
-- 2026 : brut gardé sans limite pour l'instant). Les lignes restent, marquées ; les contenus passent par
-- `erasure_blobs` (0091) : la tâche `effacement` les supprime sous le verrou de leur empreinte, s'ils ne servent plus.
--
-- Les bornes ci-dessous sont celles de `domain::limits`, moins un jour (écart d'horloge entre `app` et la base).

-- 1. L'application peut marquer un brut purgé pour `retention`, seulement si l'email est traité (message, doublon,
--    sonde du canari) et reçu depuis 44 jours. `received_at` est posé par la base et ne s'écrit pas : une application
--    compromise ne peut pas vieillir un email. La raison `erasure` garde sa propre garde (0091).
CREATE FUNCTION public.retention_purge_guard() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF current_user <> 'migrator'
     AND NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND rolsuper)
     AND NOT EXISTS (SELECT 1 FROM public.inbound_emails i JOIN public.inbound_outcomes o ON o.inbound_id = i.id
                      WHERE i.id = NEW.inbound_id AND o.outcome IN ('ingested', 'duplicate', 'canary')
                        AND i.received_at < now() - interval '1056 hours') THEN
    RAISE EXCEPTION 'brut trop récent ou pas traité : gardé' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.retention_purge_guard() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.retention_purge_guard() FROM PUBLIC;
DROP TRIGGER inbound_purges_erasure ON public.inbound_purges;
CREATE TRIGGER inbound_purges_erasure BEFORE INSERT ON public.inbound_purges
  FOR EACH ROW WHEN (NEW.reason IS DISTINCT FROM 'retention') EXECUTE FUNCTION public.erasure_guard();
CREATE TRIGGER inbound_purges_retention BEFORE INSERT ON public.inbound_purges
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
     OR EXISTS (SELECT 1 FROM public.outbox o WHERE o.message_id = OLD.message_id AND o.sent_at IS NULL) THEN
    RAISE EXCEPTION 'fichier envoyé : contenu encore à garder' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.reply_file_purge_guard() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.reply_file_purge_guard() FROM PUBLIC;
CREATE TRIGGER reply_files_purge BEFORE UPDATE OF purged_at ON public.reply_files
  FOR EACH ROW EXECUTE FUNCTION public.reply_file_purge_guard();
