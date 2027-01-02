-- P6-T4a (F-COLLAB-7) — Étiquette que l'IA propose à l'arrivée d'une demande : une ligne par demande, lue une seule fois. Rien n'est posé : un
-- agent ajoute l'étiquette (`conversation_tags`, comme les autres), ou écarte la proposition.
CREATE TABLE public.ai_tags (
  conversation_id uuid PRIMARY KEY REFERENCES public.conversations(id) ON DELETE CASCADE,
  message_id      uuid NOT NULL REFERENCES public.messages(id),     -- le premier message reçu
  started_at      timestamptz NOT NULL,
  finished_at     timestamptz,
  -- Comme `ai_runs` : le pire au départ, puis la dépense réelle, dans le même budget du jour.
  calls           integer NOT NULL CHECK (calls >= 0),
  input_used      bigint NOT NULL CHECK (input_used >= 0),
  output_used     bigint NOT NULL CHECK (output_used >= 0),
  model           text NOT NULL CHECK (char_length(model) BETWEEN 1 AND 200),
  rules_version   integer NOT NULL CHECK (rules_version > 0),
  tag_id          uuid REFERENCES public.tags(id),                  -- nul : rien à proposer
  dismissed_at    timestamptz,
  dismissed_by    uuid REFERENCES public.agents(id),
  CHECK (finished_at IS NOT NULL OR tag_id IS NULL),
  CHECK (num_nulls(dismissed_at, dismissed_by) <> 1),
  CHECK (tag_id IS NOT NULL OR dismissed_at IS NULL)
);
-- Lectures coupées, cherchées à chaque passage.
CREATE INDEX ai_tags_open ON public.ai_tags (conversation_id) WHERE finished_at IS NULL;
CREATE INDEX ai_tags_started ON public.ai_tags (started_at);
ALTER TABLE public.ai_tags OWNER TO migrator;
-- app_ro : aucun droit, comme les autres textes de l'IA.
GRANT SELECT, INSERT, DELETE, UPDATE (finished_at, calls, input_used, output_used, tag_id, dismissed_at, dismissed_by) ON public.ai_tags TO app_rw;

-- Effacement RGPD : comme `ai_runs` (0161), dont la fonction de refus ne lit que `message_id`.
CREATE TRIGGER ai_tags_erased_frozen BEFORE INSERT OR UPDATE ON public.ai_tags
  FOR EACH ROW EXECUTE FUNCTION public.refuse_run_of_erased();
CREATE FUNCTION public.delete_ai_tags_of_erased() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  DELETE FROM public.ai_tags t USING public.conversations c, public.messages m
   WHERE c.id = t.conversation_id AND m.id = t.message_id AND (c.contact_id = NEW.id OR m.author_contact_id = NEW.id);
  RETURN NULL;
END $$;
ALTER FUNCTION public.delete_ai_tags_of_erased() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.delete_ai_tags_of_erased() FROM PUBLIC;
CREATE TRIGGER contacts_erased_delete_ai_tags AFTER UPDATE OF erased_at ON public.contacts
  FOR EACH ROW WHEN (OLD.erased_at IS NULL AND NEW.erased_at IS NOT NULL)
  EXECUTE FUNCTION public.delete_ai_tags_of_erased();
