-- P1-T7c2 — Avis de l'antivirus sur l'original d'une pièce jointe (SECURITY §6, F-MAIL-IN-8). À part de `scan`, qui dit où en
-- est la copie reconstruite : une image illisible peut avoir un original sain, et un PDF n'a pas encore de copie. L'original
-- ne se télécharge que s'il est `clean`. Sans antivirus installé, tout reste `pending`, donc fermé.
CREATE TYPE public.antivirus_status AS ENUM ('pending', 'clean', 'infected', 'error');

ALTER TABLE public.attachments
  ADD COLUMN antivirus public.antivirus_status NOT NULL DEFAULT 'pending',
  ADD COLUMN antivirus_attempts smallint NOT NULL DEFAULT 0;
CREATE INDEX attachments_antivirus_pending ON public.attachments (message_id, id)
  WHERE antivirus = 'pending' AND purged_at IS NULL AND scan <> 'rejected';

GRANT UPDATE (antivirus, antivirus_attempts) ON public.attachments TO app_rw;

-- Défense en profondeur : un avis est donné une fois. Il peut encore devenir `infected` (même contenu reconnu plus tard dans
-- une autre pièce), et un fichier refusé ne redevient jamais sain. Seul `migrator` peut redemander l'avis d'un fichier que l'antivirus n'a pas su analyser (`error`), après une panne (OPERATIONS §7).
CREATE FUNCTION public.attachments_antivirus_transition() RETURNS trigger LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.antivirus IS DISTINCT FROM OLD.antivirus
     AND OLD.antivirus <> 'pending' AND NEW.antivirus <> 'infected'
     AND NOT (OLD.antivirus = 'error' AND NEW.antivirus = 'pending' AND current_user = 'migrator') THEN
    RAISE EXCEPTION 'avis de l''antivirus déjà donné' USING ERRCODE = '23514';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.attachments_antivirus_transition() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.attachments_antivirus_transition() FROM PUBLIC;
CREATE TRIGGER attachments_antivirus_transition BEFORE UPDATE OF antivirus ON public.attachments
  FOR EACH ROW EXECUTE FUNCTION public.attachments_antivirus_transition();
