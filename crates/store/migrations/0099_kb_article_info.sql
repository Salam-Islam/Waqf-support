-- P4-T1c — Centre d'aide (SPEC F-KB-3) : métadonnées d'un article, figées avec chaque version ; rangement des collections.
-- Vérifiées par `domain::article_info` avant d'entrer et à chaque lecture ; les CHECK ne sont qu'un filet. « Expand » :
-- des colonnes à valeur par défaut, que la version précédente du code ignore.
CREATE TYPE public.kb_authority AS ENUM ('official', 'team');
ALTER TYPE public.kb_authority OWNER TO migrator;

ALTER TABLE public.articles
  ADD COLUMN products          text[] NOT NULL DEFAULT '{}' CHECK (cardinality(products) <= 10),
  ADD COLUMN platforms         text[] NOT NULL DEFAULT '{}' CHECK (cardinality(platforms) <= 10),
  ADD COLUMN app_version_range text CHECK (app_version_range ~ '^(>=[0-9.]+)?(,?<[0-9.]+)?$' AND app_version_range <> ''),
  ADD COLUMN authority         public.kb_authority NOT NULL DEFAULT 'team',
  ADD COLUMN valid_from        timestamptz,
  ADD COLUMN valid_until       timestamptz,
  ADD COLUMN last_reviewed_at  timestamptz,       -- dernière relecture (publication, ou « toujours juste »)
  ADD CONSTRAINT articles_validity CHECK (valid_from < valid_until);

ALTER TABLE public.article_versions
  ADD COLUMN products          text[] NOT NULL DEFAULT '{}' CHECK (cardinality(products) <= 10),
  ADD COLUMN platforms         text[] NOT NULL DEFAULT '{}' CHECK (cardinality(platforms) <= 10),
  ADD COLUMN app_version_range text CHECK (app_version_range ~ '^(>=[0-9.]+)?(,?<[0-9.]+)?$' AND app_version_range <> ''),
  ADD COLUMN authority         public.kb_authority NOT NULL DEFAULT 'team',
  ADD COLUMN valid_from        timestamptz,
  ADD COLUMN valid_until       timestamptz,
  ADD CONSTRAINT article_versions_validity CHECK (valid_from < valid_until);

ALTER TABLE public.kb_collections ADD COLUMN revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0);

-- L'adresse (`slug`, `collection_id`) ne change que tant que l'article n'a jamais été publié, pour tous les rôles ;
-- `store::article_shelf` le vérifie d'abord, sous le verrou de l'article. Les redirections (P4-T3) lèveront ce refus.
-- L'adresse d'une collection reste fixe.
CREATE FUNCTION public.article_address_kept() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.article_versions WHERE article_id = OLD.id) THEN
    RAISE EXCEPTION 'l''adresse d''un article publié ne change pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.article_address_kept() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.article_address_kept() FROM PUBLIC;
CREATE TRIGGER articles_address_kept BEFORE UPDATE OF slug, collection_id ON public.articles FOR EACH ROW
  WHEN (NEW.slug <> OLD.slug OR NEW.collection_id <> OLD.collection_id)
  EXECUTE FUNCTION public.article_address_kept();

GRANT UPDATE (products, platforms, app_version_range, authority, valid_from, valid_until, last_reviewed_at, slug, collection_id)
  ON public.articles TO app_rw;
GRANT UPDATE (titles, position, revision) ON public.kb_collections TO app_rw;
