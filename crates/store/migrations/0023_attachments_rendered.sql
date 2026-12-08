-- P1-T7b2b — Copie reconstruite des images (DATA_MODEL `attachments`, plan P1-T7b). `rendered_sha256` : la copie PNG
-- rangée dans les blobs, supprimée avec l'original à la purge (la colonne repasse alors à NULL). `scan` passe de
-- `pending` à `clean` (copie obtenue) ou `error` (image illisible, service muet après `render_attempts` essais) ;
-- `infected` et `rejected` restent réservées à l'antivirus et à l'insertion.
ALTER TABLE public.attachments
  ADD COLUMN rendered_sha256 bytea CHECK (length(rendered_sha256) = 32),
  ADD COLUMN render_attempts smallint NOT NULL DEFAULT 0;
CREATE INDEX ON public.attachments (rendered_sha256) WHERE rendered_sha256 IS NOT NULL;

GRANT UPDATE (rendered_sha256, scan, render_attempts) ON public.attachments TO app_rw;

-- Défense en profondeur : le droit de modifier `scan` ne permet que `pending` → `clean` ou `error`. Un refus
-- (`rejected`) ou un fichier infecté ne devient jamais montrable par une requête du rôle applicatif.
CREATE FUNCTION public.attachments_scan_transition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.scan IS DISTINCT FROM OLD.scan AND NOT (OLD.scan = 'pending' AND NEW.scan IN ('clean', 'error')) THEN
    RAISE EXCEPTION 'transition de scan interdite' USING ERRCODE = '23514';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.attachments_scan_transition() OWNER TO migrator;
CREATE TRIGGER attachments_scan_transition BEFORE UPDATE OF scan ON public.attachments
  FOR EACH ROW EXECUTE FUNCTION public.attachments_scan_transition();
