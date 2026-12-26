-- P5-T15d — Réponses données au bot avant d'écrire (SPEC F-BOT-14, AC-BOT-21 et 23, ADR 0027), déclarées par le visiteur : le
-- numéro de la question et la valeur ; l'intitulé se lit dans la version. Écrites à la création de la demande, jamais modifiées.
CREATE TABLE public.bot_answers (
  conversation_id uuid NOT NULL REFERENCES public.conversations(id) ON DELETE CASCADE,
  rank            smallint NOT NULL CHECK (rank BETWEEN 1 AND 5),
  -- NULL : la page n'en a pas dit une que la base connaît.
  version         bigint REFERENCES public.bot_versions(number),
  question        bigint NOT NULL CHECK (question BETWEEN 1 AND 4294967295),
  -- Vrai : question posée sur le chemin rejoué, valeur lue selon son type.
  verified        boolean NOT NULL,
  value           text NOT NULL CHECK (value <> '' AND char_length(value) <= 1000),
  PRIMARY KEY (conversation_id, rank),
  UNIQUE (conversation_id, question),
  CHECK (version IS NOT NULL OR NOT verified)
);
ALTER TABLE public.bot_answers OWNER TO migrator;
-- Une réponse au moins n'a pas pu être lue : l'agent le voit.
ALTER TABLE public.conversations ADD COLUMN bot_answers_lost boolean NOT NULL DEFAULT false;

-- app_ro : aucun droit, une réponse est une donnée personnelle.
GRANT SELECT, INSERT, DELETE ON public.bot_answers TO app_rw;
GRANT INSERT (bot_answers_lost) ON public.conversations TO app_rw;

-- Liste d'effacement RGPD : supprimées dans la transaction qui marque leur contact effacé, et seulement alors ; rien de neuf
-- ensuite (0091).
CREATE FUNCTION public.bot_answers_erasure_guard() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF current_user <> 'migrator'
     AND NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND rolsuper)
     AND NOT public.conversation_of_erased(OLD.conversation_id) THEN
    RAISE EXCEPTION 'réservé à l''effacement d''un contact' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN OLD;
END $$;
ALTER FUNCTION public.bot_answers_erasure_guard() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.bot_answers_erasure_guard() FROM PUBLIC;
CREATE TRIGGER bot_answers_erasure BEFORE DELETE ON public.bot_answers
  FOR EACH ROW EXECUTE FUNCTION public.bot_answers_erasure_guard();
CREATE TRIGGER bot_answers_erased_frozen BEFORE INSERT ON public.bot_answers
  FOR EACH ROW EXECUTE FUNCTION public.refuse_erased_request();

CREATE FUNCTION public.delete_bot_answers_of_erased() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  DELETE FROM public.bot_answers a USING public.conversations c
   WHERE c.id = a.conversation_id AND c.contact_id = NEW.id;
  RETURN NULL;
END $$;
ALTER FUNCTION public.delete_bot_answers_of_erased() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.delete_bot_answers_of_erased() FROM PUBLIC;
CREATE TRIGGER contacts_erased_delete_bot_answers AFTER UPDATE OF erased_at ON public.contacts
  FOR EACH ROW WHEN (OLD.erased_at IS NULL AND NEW.erased_at IS NOT NULL)
  EXECUTE FUNCTION public.delete_bot_answers_of_erased();
