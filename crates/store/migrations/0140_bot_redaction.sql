-- P5-T3d — Caviarder une version du bot (BOT §6.7, SPEC AC-BOT-5) : seule exception à l'ajout seul de `bot_versions`.
-- Une version qui n'est plus désignée perd son texte et sa note, une fois et pour de bon ; numéro, origine, langues, auteur,
-- date et empreintes restent. `migrator` ne possède aucune fonction SECURITY DEFINER (garde de la migration 0027) :
-- l'application reçoit le droit sur ces quatre colonnes, et un déclencheur n'admet que le caviardage.
ALTER TABLE public.bot_versions
  ADD COLUMN redacted_at timestamptz,
  ADD CONSTRAINT bot_versions_redacted CHECK (redacted_at IS NULL OR (texts = '' AND plan = '' AND note = ''));

-- Pour tout rôle sauf un superutilisateur (qui peut de toute façon couper un déclencheur) et `migrator` (exploitation).
CREATE FUNCTION public.bot_version_redaction_only() RETURNS trigger LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF current_user = 'migrator' OR EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND rolsuper) THEN
    RETURN NEW;
  END IF;
  IF OLD.redacted_at IS NOT NULL OR NEW.redacted_at IS NULL
     OR EXISTS (SELECT 1 FROM public.bot_live WHERE version = OLD.number) THEN
    RAISE EXCEPTION 'une version du bot ne se modifie pas' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.bot_version_redaction_only() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.bot_version_redaction_only() FROM PUBLIC;
CREATE TRIGGER bot_versions_redaction BEFORE UPDATE ON public.bot_versions
  FOR EACH ROW EXECUTE FUNCTION public.bot_version_redaction_only();
GRANT UPDATE (texts, plan, note, redacted_at) ON public.bot_versions TO app_rw;
