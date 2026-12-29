-- P2-T41 (ADR 0014 §2, ADR 0028) — Langues que l'organisation propose au public et à l'équipe, et celle par défaut. Règles de
-- `domain::languages::Languages`.
ALTER TABLE public.service_settings
  ADD COLUMN languages_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN languages         text[] NOT NULL DEFAULT '{fr,ar,en}' CHECK (languages <@ '{fr,ar,en}'::text[]),
  ADD COLUMN default_language  text   NOT NULL DEFAULT 'fr',
  ADD CONSTRAINT service_settings_default_offered CHECK (default_language = ANY(languages));
GRANT UPDATE (languages_version, languages, default_language) ON public.service_settings TO app_rw;
