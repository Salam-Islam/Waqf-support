-- P4-T1e — Images du centre d'aide (SPEC F-KB-1) : image envoyée par un auteur, puis sa copie PNG faite par `render`, la
-- seule jamais servie. En base et non dans le dossier des pièces jointes : ni leur purge ni l'effacement d'un contact ne
-- peuvent atteindre une image publiée. Bornes : `domain::limits` (ARTICLE_IMAGE_*).
CREATE TYPE public.article_image_state AS ENUM ('pending', 'ready', 'refused');
CREATE TYPE public.article_image_refusal AS ENUM ('too_heavy', 'unreadable');

CREATE TABLE public.article_images (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  state        public.article_image_state NOT NULL DEFAULT 'pending',
  source       bytea CHECK (octet_length(source) BETWEEN 1 AND 10485760),  -- l'original, effacé dès qu'il a une suite
  png          bytea CHECK (octet_length(png) BETWEEN 1 AND 8388608),
  width        integer CHECK (width BETWEEN 1 AND 1600),
  height       integer CHECK (height BETWEEN 1 AND 1600),
  refusal      public.article_image_refusal,
  attempts     smallint NOT NULL DEFAULT 0 CHECK (attempts >= 0),  -- essais de copie sans réponse
  author_id    uuid NOT NULL REFERENCES public.agents(id),
  created_at   timestamptz NOT NULL,
  settled_at   timestamptz,                                        -- copie prête ou refusée
  CONSTRAINT article_images_source_while_pending
    CHECK ((state = 'pending') = (source IS NOT NULL) AND (state = 'pending') = (settled_at IS NULL)),
  CONSTRAINT article_images_copy_when_ready
    CHECK (num_nonnulls(png, width, height) = CASE WHEN state = 'ready' THEN 3 ELSE 0 END),
  CONSTRAINT article_images_reason_when_refused CHECK ((state = 'refused') = (refusal IS NOT NULL))
);
-- Des images déjà compressées : inutile que la base réessaie.
ALTER TABLE public.article_images ALTER COLUMN source SET STORAGE EXTERNAL, ALTER COLUMN png SET STORAGE EXTERNAL;

-- Images citées par chaque version publiée, écrites avec elle. La clé étrangère rend impossible la suppression de
-- l'image d'une version, visible ou non.
CREATE TABLE public.article_version_images (
  article_id  uuid NOT NULL,
  number      integer NOT NULL,
  image_id    uuid NOT NULL REFERENCES public.article_images(id),
  PRIMARY KEY (article_id, number, image_id),
  FOREIGN KEY (article_id, number) REFERENCES public.article_versions (article_id, number)
);
CREATE INDEX article_version_images_image ON public.article_version_images (image_id);

-- Une image prête ou refusée ne change plus, pour tous les rôles : une version publiée garde ses images telles quelles.
CREATE FUNCTION public.article_image_settled() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  RAISE EXCEPTION 'une image prête ou refusée ne change plus' USING ERRCODE = 'integrity_constraint_violation';
END $$;
CREATE TRIGGER article_images_settled BEFORE UPDATE ON public.article_images FOR EACH ROW
  WHEN (OLD.state <> 'pending') EXECUTE FUNCTION public.article_image_settled();

ALTER TYPE public.article_image_state OWNER TO migrator;
ALTER TYPE public.article_image_refusal OWNER TO migrator;
ALTER TABLE public.article_images OWNER TO migrator;
ALTER TABLE public.article_version_images OWNER TO migrator;
ALTER FUNCTION public.article_image_settled() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.article_image_settled() FROM PUBLIC;

-- app_rw : une image s'ajoute, reçoit sa copie et s'efface si rien ne la cite ; un lien s'ajoute et se lit. app_ro : rien.
GRANT SELECT, INSERT, DELETE ON public.article_images TO app_rw;
GRANT UPDATE (state, source, png, width, height, refusal, attempts, settled_at) ON public.article_images TO app_rw;
GRANT SELECT, INSERT ON public.article_version_images TO app_rw;
