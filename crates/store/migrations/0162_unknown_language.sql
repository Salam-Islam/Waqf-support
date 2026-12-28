-- P1-T22m (SPEC F-MACRO-3, ADR 0028) — Langue proposée quand celle de la demande est inconnue, réglée par l'organisation.
-- Migration « expand » : l'image précédente ignore la colonne. Au départ l'anglais, comme avant.
ALTER TABLE public.team_settings
  ADD COLUMN responses_unknown_lang text NOT NULL DEFAULT 'en' CHECK (responses_unknown_lang ~ '^[a-z]{2,3}$');

GRANT UPDATE (responses_unknown_lang) ON public.team_settings TO app_rw;
