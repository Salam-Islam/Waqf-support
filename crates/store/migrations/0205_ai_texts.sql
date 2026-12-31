-- P6-T3 (AI §2, F-AI-ASSIST) — Textes que l'IA écrit pour un agent, sans jamais les envoyer : la traduction d'un message reçu, celle de
-- sa réponse avant l'envoi, le résumé d'une demande. L'original n'est ni remplacé ni modifié. Une ligne est aussi la file d'attente.
CREATE TABLE public.ai_texts (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  kind            text NOT NULL CHECK (kind IN ('message', 'reply', 'summary')),
  conversation_id uuid NOT NULL REFERENCES public.conversations(id) ON DELETE CASCADE,
  message_id      uuid NOT NULL REFERENCES public.messages(id),     -- le message traduit ; sinon le dernier reçu à cet instant
  requested_by    uuid NOT NULL REFERENCES public.agents(id),
  requested_at    timestamptz NOT NULL,
  lang            text NOT NULL CHECK (lang ~ '^[a-z]{2,3}$'),      -- langue du texte demandé
  read_mark       text CHECK (read_mark ~ '^[0-9a-f]{32}$'),        -- résumé : empreinte des messages lus ; elle change dès qu'un autre suit
  source          text CHECK (char_length(source) BETWEEN 1 AND 20000), -- la réponse à traduire, telle que l'agent l'a écrite
  started_at      timestamptz,
  finished_at     timestamptz,
  -- Comme `ai_runs` : le pire au départ, puis la dépense réelle, dans le même budget du jour.
  calls           integer NOT NULL DEFAULT 0 CHECK (calls >= 0),
  input_used      bigint NOT NULL DEFAULT 0 CHECK (input_used >= 0),
  output_used     bigint NOT NULL DEFAULT 0 CHECK (output_used >= 0),
  model           text CHECK (char_length(model) BETWEEN 1 AND 200),
  rules_version   integer CHECK (rules_version > 0),
  body            text CHECK (char_length(body) BETWEEN 1 AND 50000), -- le texte écrit, valeurs du contact remises
  reason          text CHECK (reason IN ('unreadable', 'refused', 'budget', 'unavailable', 'interrupted')),
  source_cut      boolean NOT NULL DEFAULT false,                   -- la fin n'a pas été lue
  numbers_differ  boolean NOT NULL DEFAULT false,                   -- un nombre a changé : relire l'original
  CHECK ((kind = 'reply') = (source IS NOT NULL)),
  CHECK (kind = 'summary' OR read_mark IS NULL),
  CHECK (started_at IS NOT NULL OR finished_at IS NULL),
  CHECK (num_nonnulls(body, reason) = CASE WHEN finished_at IS NULL THEN 0 ELSE 1 END),
  CHECK (num_nulls(model, rules_version) = CASE WHEN started_at IS NULL THEN 2 ELSE 0 END)
);
-- Une demande à la fois pour un même texte.
CREATE UNIQUE INDEX ai_texts_open ON public.ai_texts (message_id, kind, lang) WHERE finished_at IS NULL AND kind <> 'reply';
CREATE UNIQUE INDEX ai_texts_open_reply ON public.ai_texts (conversation_id, requested_by) WHERE finished_at IS NULL AND kind = 'reply';
CREATE INDEX ai_texts_latest ON public.ai_texts (conversation_id, requested_at DESC);
CREATE INDEX ai_texts_started ON public.ai_texts (started_at);
ALTER TABLE public.ai_texts OWNER TO migrator;
-- app_ro : aucun droit, ce sont des données personnelles.
GRANT SELECT, INSERT, DELETE, UPDATE (started_at, finished_at, calls, input_used, output_used, model, rules_version, body, reason,
  source_cut, numbers_differ, read_mark) ON public.ai_texts TO app_rw;

-- Effacement RGPD : comme `ai_runs` (0161), dont la fonction de refus ne lit que `message_id`.
CREATE TRIGGER ai_texts_erased_frozen BEFORE INSERT OR UPDATE ON public.ai_texts
  FOR EACH ROW EXECUTE FUNCTION public.refuse_run_of_erased();
CREATE FUNCTION public.delete_ai_texts_of_erased() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  -- Un résumé lit tous les messages : un seul de cette personne suffit à l'emporter.
  DELETE FROM public.ai_texts r USING public.conversations c
   WHERE c.id = r.conversation_id AND (c.contact_id = NEW.id OR EXISTS (
     SELECT 1 FROM public.messages m WHERE m.conversation_id = r.conversation_id AND m.author_contact_id = NEW.id
       AND (r.kind = 'summary' OR m.id = r.message_id)));
  RETURN NULL;
END $$;
ALTER FUNCTION public.delete_ai_texts_of_erased() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.delete_ai_texts_of_erased() FROM PUBLIC;
CREATE TRIGGER contacts_erased_delete_ai_texts AFTER UPDATE OF erased_at ON public.contacts
  FOR EACH ROW WHEN (OLD.erased_at IS NULL AND NEW.erased_at IS NOT NULL)
  EXECUTE FUNCTION public.delete_ai_texts_of_erased();
