-- P1-T12b — Bibliothèque de réponses (BOT §5) : identifiant stable, révisions immuables par langue, jamais supprimée.
-- Textes vérifiés par `domain::response` avant d'entrer et à chaque lecture ; les CHECK ne sont qu'un filet.
CREATE TABLE public.responses (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  title        text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 80 AND title = btrim(title)
                                   AND title !~ '[[:cntrl:]]'),
  scope        text NOT NULL CHECK (scope IN ('public', 'agents')),
  official     boolean NOT NULL DEFAULT false,  -- marque « procédure officielle » (BOT §4)
  owner_id     uuid NOT NULL REFERENCES public.agents(id),
  verified_at  timestamptz NOT NULL,            -- date de dernière vérification
  archived_at  timestamptz,
  created_at   timestamptz NOT NULL
);

-- Liens stockés en parties : un tableau d'au plus 3 objets `{"host", "path"}`.
CREATE FUNCTION public.response_links_ok(links jsonb) RETURNS boolean
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
  RETURN CASE WHEN jsonb_typeof(links) = 'array' THEN jsonb_array_length(links) <= 3 AND NOT EXISTS (
    SELECT 1 FROM jsonb_array_elements(links) e
    WHERE CASE WHEN jsonb_typeof(e) = 'object' THEN e - 'host' - 'path' <> '{}'::jsonb
      OR jsonb_typeof(e->'host') IS DISTINCT FROM 'string' OR jsonb_typeof(e->'path') IS DISTINCT FROM 'string'
      ELSE true END) ELSE false END;

CREATE TABLE public.response_revisions (
  response_id        uuid NOT NULL REFERENCES public.responses(id),
  lang               text NOT NULL CHECK (lang ~ '^[a-z]{2,3}$'),
  revision           integer NOT NULL CHECK (revision >= 1),
  body               text NOT NULL CHECK (char_length(body) BETWEEN 1 AND 1200),
  body_links         jsonb NOT NULL DEFAULT '[]' CHECK (public.response_links_ok(body_links)),
  -- Texte d'email distinct (variables, formule de politesse) ; absent, le texte commun sert.
  email_body         text CHECK (char_length(email_body) BETWEEN 1 AND 5000),
  email_links        jsonb CHECK (public.response_links_ok(email_links)),
  -- Pour une traduction, la révision du français qu'elle traduit ; jamais pour le français lui-même.
  source_fr_revision integer,
  source_lang        text GENERATED ALWAYS AS (CASE WHEN source_fr_revision IS NULL THEN NULL ELSE 'fr' END) STORED,
  author_id          uuid NOT NULL REFERENCES public.agents(id),
  created_at         timestamptz NOT NULL,
  PRIMARY KEY (response_id, lang, revision),
  CHECK ((email_body IS NULL) = (email_links IS NULL)),
  CHECK ((lang = 'fr') = (source_fr_revision IS NULL)),
  FOREIGN KEY (response_id, source_lang, source_fr_revision)
    REFERENCES public.response_revisions (response_id, lang, revision)
);

ALTER TABLE public.responses OWNER TO migrator;
ALTER TABLE public.response_revisions OWNER TO migrator;
ALTER FUNCTION public.response_links_ok(jsonb) OWNER TO migrator;

-- app_rw : une réponse se crée et change de titre, portée, marque, responsable, vérification, archivage ; rien ne se
-- supprime. Une révision s'ajoute et se lit, jamais modifiée. app_ro : aucun droit.
GRANT SELECT, INSERT ON public.responses TO app_rw;
GRANT UPDATE (title, scope, official, owner_id, verified_at, archived_at) ON public.responses TO app_rw;
GRANT SELECT, INSERT ON public.response_revisions TO app_rw;
