-- P2-T5b — Index de recherche (SPEC F-SEARCH-1, AC-SEARCH-1-3, ADR 0023). Une suite de mots est cherchée n'importe où
-- dans le texte (« مسجد » trouve « المسجد ») : un index de mots (`tsvector`) ne le permet pas. Les index GIN de `pg_trgm`
-- sur les formes stockées `*_search` (migration 0062) servent `LIKE '%…%'` : l'index donne les lignes qui contiennent
-- les trigrammes du motif, `LIKE` revérifie chaque ligne (le sens reste exact, comme `strpos`).

-- Extension « de confiance » (trusted) de contrib, comme `citext` : `migrator`, propriétaire de la base (vérifié par
-- `app migrate`), la crée sans superutilisateur. Pas d'entrée dans `SUPERUSER_MIGRATIONS`.
CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- Créés dans la transaction de la migration (`CREATE INDEX CONCURRENTLY` ne peut pas y tourner) : chaque index bloque
-- les écritures de sa table le temps de sa construction, jamais les lectures (OPERATIONS §2).
CREATE INDEX conversations_subject_trgm_idx ON public.conversations USING gin (subject_search gin_trgm_ops);
CREATE INDEX contacts_name_trgm_idx ON public.contacts USING gin (name_search gin_trgm_ops);
CREATE INDEX contact_emails_email_trgm_idx ON public.contact_emails USING gin (email_search gin_trgm_ops);
CREATE INDEX messages_body_trgm_idx ON public.messages USING gin (body_search gin_trgm_ops);

-- Compilation JIT coupée pour la base : la requête de recherche est estimée chère (sous-requêtes par ligne, sous-plans
-- hachés), PostgreSQL la compilait à chaque fois (environ 0,6 s mesurées, pour 6 ms d'exécution). Une application de
-- requêtes courtes n'en tire rien. Le propriétaire de la base (`migrator`) peut le régler ; vaut pour les connexions
-- suivantes (OPERATIONS §2 : à refaire après une restauration dans une base neuve).
DO $$ BEGIN EXECUTE format('ALTER DATABASE %I SET jit = off', current_database()); END $$;
