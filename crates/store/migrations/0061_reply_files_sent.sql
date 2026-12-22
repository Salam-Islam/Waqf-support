-- P1-T7d2 — Les fichiers joints partent avec la réponse (SPEC F-MAIL-OUT-7).
-- 1. À la mise en file, les fichiers du brouillon de l'auteur sont rattachés au message, dans la même transaction.
GRANT UPDATE (message_id, created_at) ON public.reply_files TO app_rw;

-- 2. Contenus à vérifier : un contenu rangé peut rester sans ligne (rangement réussi puis échec ou arrêt avant
-- l'écriture de la ligne), ou perdre sa dernière ligne (retrait, purge des brouillons, effacement en cascade avec la
-- demande, le message ou l'agent). La purge (`jobs::attachments`) supprime le contenu s'il ne sert plus à rien, sous le
-- verrou de son empreinte, puis efface la ligne. `not_before` : un ajout en cours écrit la sienne dans le futur (délai
-- `limits::REPLY_FILE_ORPHAN_GRACE`) et l'efface avec sa ligne ; un effacement l'écrit à `-infinity` (tout de suite).
CREATE TABLE public.reply_file_cleanups (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  blob_sha256 bytea NOT NULL CHECK (length(blob_sha256) = 32),
  not_before  timestamptz NOT NULL
);
CREATE INDEX reply_file_cleanups_due ON public.reply_file_cleanups (not_before, id);
ALTER TABLE public.reply_file_cleanups OWNER TO migrator;
GRANT SELECT, INSERT, DELETE ON public.reply_file_cleanups TO app_rw;

-- Toute ligne effacée, quel qu'en soit le chemin (cascade comprise), laisse son contenu à vérifier.
CREATE FUNCTION public.reply_files_deleted() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  INSERT INTO public.reply_file_cleanups (blob_sha256, not_before) VALUES (OLD.blob_sha256, '-infinity');
  RETURN NULL;
END $$;
ALTER FUNCTION public.reply_files_deleted() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.reply_files_deleted() FROM PUBLIC;
CREATE TRIGGER reply_files_deleted AFTER DELETE ON public.reply_files
  FOR EACH ROW EXECUTE FUNCTION public.reply_files_deleted();

-- 3. Fichier joint au moment de l'envoi : contenu absent, empreinte ou type différents (`attachment_missing`, échec
-- définitif) ; stockage momentanément illisible (`attachment_unavailable`, nouvel essai). Jamais d'envoi sans la pièce.
ALTER TABLE public.outbox DROP CONSTRAINT outbox_send_error_check;
ALTER TABLE public.outbox ADD CONSTRAINT outbox_send_error_check
  CHECK (send_error ~ '^(smtp_permanent|smtp_transient|network|tls|unknown_result|no_recipient|compose_failed|attachment_missing|attachment_unavailable)(:[245][0-9]{2})?$');
