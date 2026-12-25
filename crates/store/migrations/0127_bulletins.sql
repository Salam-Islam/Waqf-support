-- P4-T4a — Bulletins d'incident (SPEC F-BULLETIN-1, F-BULLETIN-2) : brouillon (jamais publié), en ligne avec son
-- avancement, puis clos. Textes vérifiés par `domain::bulletin` avant d'entrer et à chaque lecture ; les CHECK ne sont
-- qu'un filet. Produits et versions concernés : avec le catalogue (P2-T33). Aucune donnée d'un contact.
CREATE TYPE public.bulletin_status AS ENUM ('investigating', 'identified', 'monitoring', 'resolved');

CREATE TABLE public.bulletins (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  severity      smallint NOT NULL CHECK (severity BETWEEN 1 AND 4),
  status        public.bulletin_status NOT NULL DEFAULT 'investigating',
  symptoms      text[] NOT NULL DEFAULT '{}' CHECK (cardinality(symptoms) <= 10),
  lasts_hours   integer CHECK (lasts_hours BETWEEN 1 AND 720),  -- durée prévue à compter de la publication
  published_at  timestamptz,                                    -- absent : brouillon
  ends_at       timestamptz,                                    -- au-delà, plus servi au public
  resolved_at   timestamptz,
  revision      bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),  -- +1 à chaque geste (conflit de version)
  created_by    uuid NOT NULL REFERENCES public.agents(id),
  created_at    timestamptz NOT NULL,
  CHECK ((status = 'resolved') = (resolved_at IS NOT NULL)),
  CHECK (published_at IS NOT NULL OR (status = 'investigating' AND ends_at IS NULL))
);

CREATE TABLE public.bulletin_texts (
  bulletin_id  uuid NOT NULL REFERENCES public.bulletins(id),
  locale       text NOT NULL CHECK (locale ~ '^[a-z]{2,3}$'),
  title        text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 150 AND title !~ '[[:cntrl:]]'),
  message      text NOT NULL CHECK (char_length(message) BETWEEN 1 AND 2000),
  workaround   text CHECK (char_length(workaround) BETWEEN 1 AND 2000),
  PRIMARY KEY (bulletin_id, locale)
);

ALTER TYPE public.bulletin_status OWNER TO migrator;
ALTER TABLE public.bulletins OWNER TO migrator;
ALTER TABLE public.bulletin_texts OWNER TO migrator;

-- app_rw : rien ne se supprime ; les textes sont fixes dans ce lot. app_ro : aucun droit.
GRANT SELECT, INSERT ON public.bulletins, public.bulletin_texts TO app_rw;
GRANT UPDATE (status, published_at, ends_at, resolved_at, revision) ON public.bulletins TO app_rw;
