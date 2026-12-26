-- P5-T15f — Images que montre une version du bot (SPEC F-BOT-15, BOT §17), dans la bibliothèque commune avec le
-- centre d'aide (0107). La clé étrangère interdit d'effacer une image tant qu'une version la cite ; caviarder la version la
-- libère.
CREATE TABLE public.bot_version_images (
  version  bigint NOT NULL REFERENCES public.bot_versions(number),
  image_id uuid NOT NULL REFERENCES public.article_images(id),
  PRIMARY KEY (version, image_id)
);
CREATE INDEX bot_version_images_image ON public.bot_version_images (image_id);
ALTER TABLE public.bot_version_images OWNER TO migrator;
GRANT SELECT, INSERT, DELETE ON public.bot_version_images TO app_rw;

-- Pour tout rôle sauf un superutilisateur et `migrator` (exploitation), comme `bot_version_redaction_only` (0140).
CREATE FUNCTION public.bot_version_images_guard() RETURNS trigger LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF current_user <> 'migrator'
     AND NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND rolsuper)
     AND NOT EXISTS (SELECT 1 FROM public.bot_versions WHERE number = OLD.version AND redacted_at IS NOT NULL) THEN
    RAISE EXCEPTION 'réservé au caviardage de la version' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN OLD;
END $$;
ALTER FUNCTION public.bot_version_images_guard() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.bot_version_images_guard() FROM PUBLIC;
CREATE TRIGGER bot_version_images_kept BEFORE DELETE ON public.bot_version_images
  FOR EACH ROW EXECUTE FUNCTION public.bot_version_images_guard();
