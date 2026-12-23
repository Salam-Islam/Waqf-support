-- Audit du 22 déc. 2026 (R3) — Vignette JPEG d'une image reçue, faite par `render` avec la copie : l'aperçu d'une demande
-- n'envoie plus la copie entière. Rangée dans la ligne (au plus 256 Kio, `limits::RENDER_THUMBNAIL_MAX_BYTES`), pas dans
-- les blobs : elle part avec la ligne à l'effacement d'une personne, sans compte de références. NULL : pas de copie, ou
-- copie faite avant cette migration.
ALTER TABLE public.attachments
  ADD COLUMN thumbnail bytea CHECK (length(thumbnail) BETWEEN 1 AND 262144),
  ADD CONSTRAINT attachments_thumbnail_with_copy
    CHECK (thumbnail IS NULL OR (rendered_sha256 IS NOT NULL AND purged_at IS NULL));

GRANT UPDATE (thumbnail) ON public.attachments TO app_rw;

-- La ligne survit à la purge des 90 jours, pas la vignette : la base la retire avec la copie, quelle que soit la version de
-- l'application qui purge (une version d'avant cette migration ne la connaît pas, et doit pouvoir purger après un retour
-- arrière).
CREATE FUNCTION public.attachments_drop_thumbnail() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  NEW.thumbnail := NULL;
  RETURN NEW;
END $$;
ALTER FUNCTION public.attachments_drop_thumbnail() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.attachments_drop_thumbnail() FROM PUBLIC;
CREATE TRIGGER attachments_drop_thumbnail BEFORE UPDATE OF rendered_sha256, purged_at ON public.attachments
  FOR EACH ROW WHEN (NEW.rendered_sha256 IS NULL OR NEW.purged_at IS NOT NULL)
  EXECUTE FUNCTION public.attachments_drop_thumbnail();
