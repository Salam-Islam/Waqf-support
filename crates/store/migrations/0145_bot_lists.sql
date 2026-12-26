-- P5-T16a — Listes sans demande (SPEC F-BOT-17, BOT §17, ADR 0027) : ce qui n'attend pas de réponse (une idée, par exemple) y est
-- rangé, sans demande, ni email, ni alerte. Bornes de nombre : `domain::limits`, vérifiées sous verrou par le code.
CREATE TABLE public.bot_lists (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  name        text NOT NULL CHECK (name ~ '^[^[:cntrl:]]{1,60}$'),
  created_at  timestamptz NOT NULL,
  archived_at timestamptz
);
-- Une liste archivée libère son nom.
CREATE UNIQUE INDEX bot_lists_name ON public.bot_lists (lower(name)) WHERE archived_at IS NULL;

CREATE TABLE public.bot_list_entries (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  list_id      uuid NOT NULL REFERENCES public.bot_lists(id),
  -- Version suivie et bloc de la liste, « parcours.bloc.appel » : l'intitulé des questions s'y lit, comme pour une demande (0141, 0142).
  bot_version  bigint NOT NULL REFERENCES public.bot_versions(number),
  bot_at       text NOT NULL CHECK (bot_at ~ '^[0-9]{1,10}\.[0-9]{1,10}\.[0-9]{1,10}$'),
  locale       text NOT NULL CHECK (locale ~ '^[a-z]{2,3}$'),
  created_at   timestamptz NOT NULL,
  status       text NOT NULL DEFAULT 'new' CHECK (status IN ('new', 'selected', 'done', 'discarded')),
  status_since timestamptz NOT NULL,
  note         text CHECK (note <> '' AND char_length(note) <= 5000),
  revision     bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
  -- Doublon rangé sous l'entrée gardée, de la même liste ; il en suit l'état. Jamais de chaîne : le code l'assure sous le
  -- verrou de la liste. L'entrée gardée supprimée ou effacée, ses doublons redeviennent des entrées.
  merged_into  uuid CHECK (merged_into <> id),
  UNIQUE (id, list_id),
  FOREIGN KEY (merged_into, list_id) REFERENCES public.bot_list_entries (id, list_id) ON DELETE SET NULL (merged_into)
);
CREATE INDEX bot_list_entries_list ON public.bot_list_entries (list_id, created_at, id);
CREATE INDEX bot_list_entries_merged ON public.bot_list_entries (merged_into) WHERE merged_into IS NOT NULL;
CREATE INDEX bot_list_entries_settled ON public.bot_list_entries (status_since) WHERE status IN ('done', 'discarded');

CREATE TABLE public.bot_list_answers (
  entry_id uuid NOT NULL REFERENCES public.bot_list_entries(id) ON DELETE CASCADE,
  rank     smallint NOT NULL CHECK (rank BETWEEN 1 AND 5),
  question bigint NOT NULL CHECK (question BETWEEN 1 AND 4294967295),
  -- Vrai : réponse à une question « email », en minuscules. Elle sert à retrouver les entrées d'une personne et s'efface avant le reste.
  is_email boolean NOT NULL,
  value    text NOT NULL CHECK (value <> '' AND char_length(value) <= 1000),
  PRIMARY KEY (entry_id, rank),
  UNIQUE (entry_id, question)
);
CREATE INDEX bot_list_answers_email ON public.bot_list_answers (lower(value)) WHERE is_email;

ALTER TABLE public.bot_lists OWNER TO migrator;
ALTER TABLE public.bot_list_entries OWNER TO migrator;
ALTER TABLE public.bot_list_answers OWNER TO migrator;

-- app_ro : aucun droit, une entrée porte des données personnelles.
GRANT SELECT, INSERT, UPDATE (name, archived_at) ON public.bot_lists TO app_rw;
GRANT SELECT, INSERT, DELETE, UPDATE (status, status_since, note, revision, merged_into) ON public.bot_list_entries TO app_rw;
GRANT SELECT, INSERT, DELETE ON public.bot_list_answers TO app_rw;

-- Liste d'effacement RGPD : les entrées qui portent une adresse du contact, en entier, dans la transaction qui le marque effacé.
-- `erase_contact` (0095) a déjà réuni ses adresses dans `contact_emails`, sauf celles de l'expéditeur de ses emails, lues ici avant
-- qu'il les vide ; une adresse annoncée qui est celle d'une autre fiche n'est pas la sienne, comme dans `linked_contacts` (0094).
CREATE FUNCTION public.delete_list_entries_of_erased() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  DELETE FROM public.bot_list_entries WHERE id IN (
    SELECT a.entry_id FROM public.bot_list_answers a JOIN (
        SELECT lower(email::text) AS address FROM public.contact_emails WHERE contact_id = NEW.id
        UNION
        SELECT lower(e.from_address::text) FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
         WHERE m.author_contact_id = NEW.id
           AND NOT EXISTS (SELECT 1 FROM public.contact_emails o
                            WHERE o.email OPERATOR(public.=) e.from_address AND o.contact_id <> NEW.id)
      ) AS his ON lower(a.value) = his.address
     WHERE a.is_email);
  RETURN NULL;
END $$;
ALTER FUNCTION public.delete_list_entries_of_erased() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.delete_list_entries_of_erased() FROM PUBLIC;
CREATE TRIGGER contacts_erased_delete_list_entries AFTER UPDATE OF erased_at ON public.contacts
  FOR EACH ROW WHEN (OLD.erased_at IS NULL AND NEW.erased_at IS NOT NULL)
  EXECUTE FUNCTION public.delete_list_entries_of_erased();

-- Un doublon libéré par la suppression de l'entrée gardée (à la main, purge ou effacement) change de révision : une page qui le
-- montrait encore rangé est périmée.
CREATE FUNCTION public.free_list_duplicate() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  NEW.revision := OLD.revision + 1;
  RETURN NEW;
END $$;
ALTER FUNCTION public.free_list_duplicate() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.free_list_duplicate() FROM PUBLIC;
CREATE TRIGGER bot_list_entries_free_duplicate BEFORE UPDATE OF merged_into ON public.bot_list_entries
  FOR EACH ROW WHEN (OLD.merged_into IS NOT NULL AND NEW.merged_into IS NULL)
  EXECUTE FUNCTION public.free_list_duplicate();
