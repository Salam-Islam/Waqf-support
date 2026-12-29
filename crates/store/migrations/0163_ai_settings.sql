-- P6-T5b2b (SPEC F-AI-ASSIST, ADR 0028) — Brouillons de l'IA : éteints tant que le propriétaire ne les allume pas (écran en P6-T5b2d).
-- Valeurs et bornes de `domain::service_settings::AI_DRAFTS`. Jours de fraîcheur : 0, une fiche sert sans limite d'âge.
ALTER TABLE public.service_settings
  ADD COLUMN ai_version     bigint  NOT NULL DEFAULT 0,
  ADD COLUMN ai_on          boolean NOT NULL DEFAULT false,
  ADD COLUMN ai_calls_a_day integer NOT NULL DEFAULT 100 CHECK (ai_calls_a_day BETWEEN 2 AND 2000),
  ADD COLUMN ai_fresh_days  integer NOT NULL DEFAULT 365 CHECK (ai_fresh_days = 0 OR ai_fresh_days BETWEEN 30 AND 3650);
GRANT UPDATE (ai_version, ai_on, ai_calls_a_day, ai_fresh_days) ON public.service_settings TO app_rw;
