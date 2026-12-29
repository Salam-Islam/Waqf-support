-- P4-T3b — Adresses qu'avaient les articles dans un ancien centre d'aide (SPEC F-HC-4). La cible est un article, pas une
-- adresse : la redirection suit la page. Écrites par l'import seul ; une ligne ne change jamais.
CREATE TABLE public.redirects (
  from_path   text PRIMARY KEY CHECK (octet_length(from_path) BETWEEN 2 AND 500 AND from_path ~ '^/[^/]'
                                      AND from_path !~ '[[:cntrl:]]'),
  article_id  uuid NOT NULL REFERENCES public.articles(id)
);
ALTER TABLE public.redirects OWNER TO migrator;
GRANT SELECT, INSERT ON public.redirects TO app_rw;
