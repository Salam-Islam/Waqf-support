-- P2-T8b9 — Le dernier bloc du bot et sa version (`bot_from`, `bot_version`, 0141), et la mention d'une réponse perdue (0142),
-- disparaissent avec la personne, comme `bot_path` (0213) : dans la transaction qui marque son contact effacé. Les compteurs anonymes
-- du bot (`bot_stats_daily`) restent.
-- D'abord, attendre les effacements en cours : la version précédente tourne encore, et le rattrapage ne verrait pas le leur.
LOCK TABLE public.contacts IN SHARE ROW EXCLUSIVE MODE;

CREATE OR REPLACE FUNCTION public.clear_bot_path_of_erased() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  UPDATE public.conversations SET bot_path = '{}', bot_version = NULL, bot_from = NULL, bot_answers_lost = false
   WHERE contact_id = NEW.id AND (bot_path <> '{}' OR bot_version IS NOT NULL OR bot_answers_lost);
  RETURN NULL;
END $$;

-- Écrits à la création, jamais modifiés, sauf pour être vidés dans la demande d'une personne effacée. Pour tout rôle sauf `migrator`
-- (exploitation) et un superutilisateur, comme les réponses au bot (0142).
GRANT UPDATE (bot_version, bot_from, bot_answers_lost) ON public.conversations TO app_rw;
CREATE FUNCTION public.bot_step_erasure_only() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF current_user <> 'migrator'
     AND NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND rolsuper)
     AND NOT (NEW.bot_version IS NULL AND NEW.bot_from IS NULL AND NOT NEW.bot_answers_lost
              AND public.conversation_of_erased(OLD.id)) THEN
    RAISE EXCEPTION 'réservé à l''effacement d''un contact' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.bot_step_erasure_only() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.bot_step_erasure_only() FROM PUBLIC;
CREATE TRIGGER conversations_bot_step BEFORE UPDATE OF bot_version, bot_from, bot_answers_lost ON public.conversations
  FOR EACH ROW EXECUTE FUNCTION public.bot_step_erasure_only();

-- Rattrapage : les personnes déjà effacées ou anonymisées.
UPDATE public.conversations v SET bot_path = '{}', bot_version = NULL, bot_from = NULL, bot_answers_lost = false
  FROM public.contacts c
 WHERE c.id = v.contact_id AND c.erased_at IS NOT NULL
   AND (v.bot_path <> '{}' OR v.bot_version IS NOT NULL OR v.bot_answers_lost);
