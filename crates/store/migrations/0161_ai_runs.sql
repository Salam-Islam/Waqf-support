-- P6-T5b2 — Passages de l'IA (AI §4, F-AI-ASSIST) : la demande d'un agent, puis le brouillon proposé ou la raison de son absence, et
-- le coût. Une ligne est aussi la file d'attente : pas commencée, en cours, finie. Aucun texte ici (AI §5) : la trace dure 12 mois.
CREATE TABLE public.ai_runs (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  conversation_id uuid NOT NULL REFERENCES public.conversations(id) ON DELETE CASCADE,
  message_id      uuid NOT NULL REFERENCES public.messages(id),     -- message reçu auquel répondre
  requested_by    uuid NOT NULL REFERENCES public.agents(id),
  requested_at    timestamptz NOT NULL,
  lang            text NOT NULL CHECK (lang ~ '^[a-z]{2,3}$'),      -- langue de la réponse
  started_at      timestamptz,
  finished_at     timestamptz,
  -- Le pire est compté au départ, puis remplacé par la dépense réelle : un arrêt en plein passage reste compté.
  calls           integer NOT NULL DEFAULT 0 CHECK (calls >= 0),
  -- Jetons lus, puis écrits (« token » dans un nom de colonne est réservé aux secrets, INV-9).
  input_used      bigint NOT NULL DEFAULT 0 CHECK (input_used >= 0),
  output_used     bigint NOT NULL DEFAULT 0 CHECK (output_used >= 0),
  model           text CHECK (char_length(model) BETWEEN 1 AND 200),
  rules_version   integer CHECK (rules_version > 0),
  proposal        text CHECK (proposal IN ('answer', 'question')),
  reason          text CHECK (reason IN ('prayer_time', 'religious', 'mosque_account', 'not_covered', 'unclear', 'unreadable',
                                         'refused', 'budget', 'unavailable', 'interrupted')),
  question_cut    boolean NOT NULL DEFAULT false,                   -- la fin du message n'a pas été lue
  CHECK (started_at IS NOT NULL OR finished_at IS NULL),
  CHECK (num_nonnulls(proposal, reason) = CASE WHEN finished_at IS NULL THEN 0 ELSE 1 END),
  CHECK (num_nulls(model, rules_version) = CASE WHEN started_at IS NULL THEN 2 ELSE 0 END)
);
-- Un passage à la fois par demande.
CREATE UNIQUE INDEX ai_runs_open ON public.ai_runs (conversation_id) WHERE finished_at IS NULL;
CREATE INDEX ai_runs_latest ON public.ai_runs (conversation_id, requested_at DESC);
-- Dépense du jour.
CREATE INDEX ai_runs_started ON public.ai_runs (started_at);

-- Le texte proposé, valeurs du contact remises : comme un brouillon d'agent (`drafts`), et oublié comme lui (30 jours).
CREATE TABLE public.ai_drafts (
  run_id uuid PRIMARY KEY REFERENCES public.ai_runs(id) ON DELETE CASCADE,
  body   text NOT NULL CHECK (char_length(body) BETWEEN 1 AND 20000) -- limits::REPLY_MAX_CHARS
);

-- Fiches citées par un brouillon, dans l'ordre. Sans clé étrangère : la trace reste si la fiche disparaît.
CREATE TABLE public.ai_run_sources (
  run_id    uuid NOT NULL REFERENCES public.ai_runs(id) ON DELETE CASCADE,
  place     smallint NOT NULL CHECK (place BETWEEN 1 AND 10),
  kind      text NOT NULL CHECK (kind IN ('response', 'article', 'bulletin')),
  source_id uuid NOT NULL,
  version   integer CHECK (version > 0),
  section   integer CHECK (section >= 0),
  title     text NOT NULL CHECK (title <> ''),
  PRIMARY KEY (run_id, place),
  CHECK ((kind = 'article') = (version IS NOT NULL)),
  CHECK (kind = 'article' OR section IS NULL)
);
ALTER TABLE public.ai_runs OWNER TO migrator;
ALTER TABLE public.ai_drafts OWNER TO migrator;
ALTER TABLE public.ai_run_sources OWNER TO migrator;

-- app_ro : aucun droit, un brouillon est une donnée personnelle.
GRANT SELECT, INSERT, DELETE, UPDATE (started_at, finished_at, calls, input_used, output_used, model, rules_version, proposal,
  reason, question_cut) ON public.ai_runs TO app_rw;
GRANT SELECT, INSERT, DELETE ON public.ai_drafts TO app_rw;
GRANT SELECT, INSERT ON public.ai_run_sources TO app_rw;

-- Liste d'effacement RGPD : supprimés dans la transaction qui marque un contact effacé, pour ses demandes et pour ses messages dans
-- la demande de quelqu'un d'autre ; rien de neuf ensuite (0091).
CREATE FUNCTION public.refuse_run_of_erased() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  -- Un effacement en cours de la personne de la demande ou de l'auteur du message : attendu, puis vu par le contrôle qui suit
  -- (demandes puis contacts, comme lui).
  IF TG_OP = 'INSERT' THEN
    PERFORM 1 FROM public.contacts p WHERE p.id IN (
      SELECT unnest(ARRAY[c.contact_id, m.author_contact_id]) FROM public.messages m JOIN public.conversations c ON c.id = m.conversation_id
       WHERE m.id = NEW.message_id) ORDER BY p.id FOR KEY SHARE;
  END IF;
  IF public.message_of_erased(NEW.message_id) THEN
    RAISE EXCEPTION 'demande effacée' USING ERRCODE = 'object_not_in_prerequisite_state';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.refuse_run_of_erased() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.refuse_run_of_erased() FROM PUBLIC;
CREATE TRIGGER ai_runs_erased_frozen BEFORE INSERT OR UPDATE ON public.ai_runs
  FOR EACH ROW EXECUTE FUNCTION public.refuse_run_of_erased();

CREATE FUNCTION public.delete_ai_runs_of_erased() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  DELETE FROM public.ai_runs r USING public.conversations c, public.messages m
   WHERE c.id = r.conversation_id AND m.id = r.message_id AND (c.contact_id = NEW.id OR m.author_contact_id = NEW.id);
  RETURN NULL;
END $$;
ALTER FUNCTION public.delete_ai_runs_of_erased() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.delete_ai_runs_of_erased() FROM PUBLIC;
CREATE TRIGGER contacts_erased_delete_ai_runs AFTER UPDATE OF erased_at ON public.contacts
  FOR EACH ROW WHEN (OLD.erased_at IS NULL AND NEW.erased_at IS NOT NULL)
  EXECUTE FUNCTION public.delete_ai_runs_of_erased();
