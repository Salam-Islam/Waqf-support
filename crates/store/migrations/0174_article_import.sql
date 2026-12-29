-- P4-T3a — Reprise des articles d'un ancien outil. `import_key` : l'identifiant de l'article là-bas, le même pour toutes
-- ses langues ; un second passage de l'import ne crée aucun doublon. Fixe : aucun droit de le modifier.
ALTER TABLE public.articles
  ADD COLUMN import_key text CHECK (import_key ~ '^[A-Za-z0-9_-][A-Za-z0-9._-]{0,99}$'),
  ADD CONSTRAINT articles_import_key_locale_key UNIQUE (import_key, locale);

-- Une traduction reprise arrive en même temps que son original, jamais publié ici : aucune version à citer. Elle reste un
-- brouillon que le public ne voit pas, jusqu'à ce qu'une personne dise quelle version elle traduit. La règle de 0096
-- (source absente = original) tient pour tout le reste.
-- `articles_check` : le nom que PostgreSQL a donné à cette règle.
ALTER TABLE public.articles
  DROP CONSTRAINT articles_check,
  ADD CONSTRAINT articles_source CHECK (
    CASE WHEN translation_group = id THEN source_version IS NULL
         ELSE source_version IS NOT NULL OR (import_key IS NOT NULL AND live_version IS NULL) END);
