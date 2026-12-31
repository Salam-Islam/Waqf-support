-- Audit du 31 déc. 2026 : le chemin suivi dans le bot (`bot_path`, rangs des boutons choisis) disparaît avec la personne, comme ses
-- réponses au bot (0142) : dans la transaction qui marque son contact effacé. L'écran dit alors « chemin non connu ».
CREATE FUNCTION public.clear_bot_path_of_erased() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  UPDATE public.conversations SET bot_path = '{}' WHERE contact_id = NEW.id AND bot_path <> '{}';
  RETURN NULL;
END $$;
ALTER FUNCTION public.clear_bot_path_of_erased() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.clear_bot_path_of_erased() FROM PUBLIC;
CREATE TRIGGER contacts_erased_clear_bot_path AFTER UPDATE OF erased_at ON public.contacts
  FOR EACH ROW WHEN (OLD.erased_at IS NULL AND NEW.erased_at IS NOT NULL)
  EXECUTE FUNCTION public.clear_bot_path_of_erased();
-- Personnes déjà effacées.
UPDATE public.conversations c SET bot_path = '{}' FROM public.contacts k
 WHERE k.id = c.contact_id AND k.erased_at IS NOT NULL AND c.bot_path <> '{}';
