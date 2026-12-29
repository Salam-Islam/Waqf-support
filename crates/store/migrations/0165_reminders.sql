-- P2-T40a (ADR 0028) — Seuil « bientôt en retard » et rappels de relecture, réglés par l'organisation. Bornes et valeurs de
-- départ de `domain::service_settings::Reminders` ; 0 : jamais, pour les deux relectures.
ALTER TABLE public.service_settings
  ADD COLUMN reminders_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN sla_soon_hours integer NOT NULL DEFAULT 4 CHECK (sla_soon_hours BETWEEN 1 AND 168),
  ADD COLUMN article_review_days integer NOT NULL DEFAULT 182
    CHECK (article_review_days = 0 OR article_review_days BETWEEN 30 AND 1096),
  ADD COLUMN answer_review_days integer NOT NULL DEFAULT 182
    CHECK (answer_review_days = 0 OR answer_review_days BETWEEN 30 AND 1096),
  ADD COLUMN translation_late_days integer NOT NULL DEFAULT 14 CHECK (translation_late_days BETWEEN 1 AND 366);
GRANT UPDATE (reminders_version, sla_soon_hours, article_review_days, answer_review_days, translation_late_days)
  ON public.service_settings TO app_rw;
