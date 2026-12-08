-- P1-T7b2b — Copie reconstruite des images (DATA_MODEL `attachments`, plan P1-T7b). `rendered_sha256` : la copie PNG
-- rangée dans les blobs, supprimée avec l'original à la purge (la colonne repasse alors à NULL). `scan` passe de
-- `pending` à `clean` (copie obtenue) ou `error` (image illisible ou service muet) ; les valeurs `infected` et
-- `rejected` restent réservées à l'antivirus et à l'insertion.
ALTER TABLE public.attachments
  ADD COLUMN rendered_sha256 bytea CHECK (length(rendered_sha256) = 32);
CREATE INDEX ON public.attachments (rendered_sha256) WHERE rendered_sha256 IS NOT NULL;

GRANT UPDATE (rendered_sha256, scan) ON public.attachments TO app_rw;
