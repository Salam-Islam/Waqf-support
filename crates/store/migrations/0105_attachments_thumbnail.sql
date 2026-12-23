-- Audit du 22 déc. 2026 (R3) — Vignette JPEG d'une image reçue, faite par `render` avec la copie : l'aperçu d'une demande
-- n'envoie plus la copie entière. Rangée dans la ligne (au plus 256 Kio, `limits::RENDER_THUMBNAIL_MAX_BYTES`), pas dans
-- les blobs : elle part avec la ligne à l'effacement d'une personne, sans compte de références. NULL : pas de copie, ou
-- copie faite avant cette migration.
-- La ligne survit à la purge des 90 jours : la seconde contrainte refuse toute vignette sans copie ou sur une pièce
-- purgée. Une purge qui l'oublierait échoue au lieu de garder l'image.
ALTER TABLE public.attachments
  ADD COLUMN thumbnail bytea CHECK (length(thumbnail) BETWEEN 1 AND 262144),
  ADD CONSTRAINT attachments_thumbnail_with_copy
    CHECK (thumbnail IS NULL OR (rendered_sha256 IS NOT NULL AND purged_at IS NULL));

GRANT UPDATE (thumbnail) ON public.attachments TO app_rw;
