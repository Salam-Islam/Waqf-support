-- P4-T1b — Centre d'aide (SPEC F-KB-2, F-KB-4) : collections, articles (une page par langue, copie de travail), versions
-- publiées en ajout seul. Textes vérifiés par `domain::article` avant d'entrer et à chaque lecture ; les CHECK ne sont
-- qu'un filet. Métadonnées (F-KB-3), rendu et recherche : lots suivants (PLAN P4-T1).
CREATE TYPE public.kb_status AS ENUM ('draft', 'review', 'published', 'archived');

CREATE TABLE public.kb_collections (
  id        uuid PRIMARY KEY DEFAULT uuidv7(),
  slug      text NOT NULL UNIQUE CHECK (octet_length(slug) <= 80 AND slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
  titles    jsonb NOT NULL CHECK (jsonb_typeof(titles) = 'object' AND titles <> '{}'),  -- langue → titre
  position  integer NOT NULL DEFAULT 0
);

CREATE TABLE public.articles (
  id                 uuid PRIMARY KEY DEFAULT uuidv7(),
  collection_id      uuid NOT NULL REFERENCES public.kb_collections(id),
  -- L'original du groupe : lui-même pour un original, son original pour une traduction. `original_id` n'est rempli que
  -- pour un original : la clé étrangère refuse la traduction d'une traduction.
  translation_group  uuid NOT NULL,
  original_id        uuid UNIQUE GENERATED ALWAYS AS (CASE WHEN translation_group = id THEN id END) STORED,
  locale             text NOT NULL CHECK (locale ~ '^[a-z]{2,3}$'),
  slug               text NOT NULL CHECK (octet_length(slug) <= 80 AND slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
  title              text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 150 AND title !~ '[[:cntrl:]]'),
  body_md            text NOT NULL CHECK (octet_length(body_md) BETWEEN 1 AND 65536),
  source_version     integer,                     -- version de l'original que traduit la copie de travail
  author_id          uuid NOT NULL REFERENCES public.agents(id),  -- dernière personne qui a écrit le texte
  status             public.kb_status NOT NULL DEFAULT 'draft',
  live_version       integer,                     -- version que voit le public ; absente : article non visible
  revision           bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),  -- +1 à chaque geste (conflit de version)
  updated_at         timestamptz NOT NULL,
  UNIQUE (locale, slug),
  UNIQUE (translation_group, locale),
  FOREIGN KEY (translation_group) REFERENCES public.articles (original_id),
  CHECK ((translation_group = id) = (source_version IS NULL)),
  CHECK (status <> 'published' OR live_version IS NOT NULL),
  CHECK (status <> 'archived' OR live_version IS NULL)
);

CREATE TABLE public.article_versions (
  article_id      uuid NOT NULL REFERENCES public.articles(id),
  number          integer NOT NULL CHECK (number >= 1),
  title           text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 150 AND title !~ '[[:cntrl:]]'),
  body_md         text NOT NULL CHECK (octet_length(body_md) BETWEEN 1 AND 65536),
  source_version  integer,
  author_id       uuid NOT NULL REFERENCES public.agents(id),
  reviewed_by     uuid REFERENCES public.agents(id) CHECK (reviewed_by <> author_id),  -- absent : l'auteur a publié seul
  created_at      timestamptz NOT NULL,
  PRIMARY KEY (article_id, number)
);
ALTER TABLE public.articles
  ADD FOREIGN KEY (id, live_version) REFERENCES public.article_versions (article_id, number),
  ADD FOREIGN KEY (translation_group, source_version) REFERENCES public.article_versions (article_id, number);

ALTER TYPE public.kb_status OWNER TO migrator;
ALTER TABLE public.kb_collections OWNER TO migrator;
ALTER TABLE public.articles OWNER TO migrator;
ALTER TABLE public.article_versions OWNER TO migrator;

-- app_rw : rien ne se supprime ; une version publiée s'ajoute et se lit, jamais modifiée ; l'adresse, la langue et le
-- groupe d'un article sont fixes. app_ro : aucun droit.
GRANT SELECT, INSERT ON public.kb_collections, public.articles, public.article_versions TO app_rw;
GRANT UPDATE (title, body_md, source_version, author_id, status, live_version, revision, updated_at)
  ON public.articles TO app_rw;
