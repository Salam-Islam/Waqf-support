-- P2-T40b (ADR 0028) — Durées de conservation qui valaient en dur, réglées par le propriétaire avec les autres (`lasting_version`).
-- Bornes et valeurs de départ de `domain::service_settings::Lasting`. 0 : jamais, pour les pièces reçues seulement.
ALTER TABLE public.service_settings
  ADD COLUMN received_file_days integer NOT NULL DEFAULT 90
    CHECK (received_file_days = 0 OR received_file_days BETWEEN 30 AND 3650),
  ADD COLUMN bot_list_email_months integer NOT NULL DEFAULT 24 CHECK (bot_list_email_months BETWEEN 1 AND 120),
  ADD COLUMN bot_list_settled_months integer NOT NULL DEFAULT 36 CHECK (bot_list_settled_months BETWEEN 1 AND 120),
  ADD COLUMN bot_report_days integer NOT NULL DEFAULT 366 CHECK (bot_report_days BETWEEN 30 AND 3650),
  ADD COLUMN article_feedback_days integer NOT NULL DEFAULT 180 CHECK (article_feedback_days BETWEEN 30 AND 3650);
GRANT UPDATE (received_file_days, bot_list_email_months, bot_list_settled_months, bot_report_days, article_feedback_days)
  ON public.service_settings TO app_rw;

-- Fin de garde du contenu d'une pièce reçue ; 0 jour : jamais. En heures : un jour ne suit pas l'heure d'été.
CREATE FUNCTION public.attachment_expiry(received timestamptz, days integer) RETURNS timestamptz
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, pg_temp
AS $$ SELECT CASE WHEN days = 0 THEN 'infinity'::timestamptz ELSE received + days * interval '24 hours' END $$;
REVOKE EXECUTE ON FUNCTION public.attachment_expiry(timestamptz, integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.attachment_expiry(timestamptz, integer) TO app_rw;

-- Durée changée : les pièces encore là la suivent, dans la même transaction. L'application écrit donc `expires_at`, mais
-- seulement la valeur que donne la durée réglée, sur une pièce encore gardée : `check_attachment_expiry` refuse le reste.
CREATE FUNCTION public.realign_attachments() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  UPDATE public.attachments a SET expires_at = public.attachment_expiry(m.created_at, NEW.received_file_days)
    FROM public.messages m WHERE m.id = a.message_id AND a.purged_at IS NULL;
  RETURN NULL;
END
$$;
REVOKE EXECUTE ON FUNCTION public.realign_attachments() FROM PUBLIC;
CREATE TRIGGER service_settings_realign_attachments AFTER UPDATE OF received_file_days ON public.service_settings
  FOR EACH ROW WHEN (OLD.received_file_days IS DISTINCT FROM NEW.received_file_days)
  EXECUTE FUNCTION public.realign_attachments();

CREATE FUNCTION public.check_attachment_expiry() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  IF OLD.purged_at IS NOT NULL OR NEW.expires_at IS DISTINCT FROM (
       SELECT public.attachment_expiry(m.created_at, s.received_file_days)
         FROM public.messages m CROSS JOIN public.service_settings s WHERE m.id = NEW.message_id) THEN
    RAISE EXCEPTION 'attachments.expires_at suit la durée réglée' USING ERRCODE = '23000';
  END IF;
  RETURN NEW;
END
$$;
REVOKE EXECUTE ON FUNCTION public.check_attachment_expiry() FROM PUBLIC;
CREATE TRIGGER attachments_check_expiry BEFORE UPDATE OF expires_at ON public.attachments
  FOR EACH ROW WHEN (current_user = 'app_rw') EXECUTE FUNCTION public.check_attachment_expiry();
GRANT UPDATE (expires_at) ON public.attachments TO app_rw;
