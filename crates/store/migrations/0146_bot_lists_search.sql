-- P5-T16c — Recherche dans les listes sans demande (BOT §17) : comme pour les demandes (0062, 0065), la forme cherchée est stockée et
-- indexée. C'est par elle qu'on retrouve ce qu'a envoyé une personne sans fiche : elle ne doit pas échouer sur une liste pleine.
ALTER TABLE public.bot_list_entries ADD COLUMN note_search text GENERATED ALWAYS AS (public.search_normalize(note)) STORED;
ALTER TABLE public.bot_list_answers ADD COLUMN value_search text GENERATED ALWAYS AS (public.search_normalize(value)) STORED;
CREATE INDEX bot_list_entries_note_trgm_idx ON public.bot_list_entries USING gin (note_search gin_trgm_ops);
CREATE INDEX bot_list_answers_value_trgm_idx ON public.bot_list_answers USING gin (value_search gin_trgm_ops);
-- Toutes les listes ensemble, de la plus récente à la plus ancienne.
CREATE INDEX bot_list_entries_sent ON public.bot_list_entries (created_at, id);
