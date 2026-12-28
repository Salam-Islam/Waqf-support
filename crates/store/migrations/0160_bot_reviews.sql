-- P5-T8b3b (BOT §13, V5) — Revues du bot : un rédacteur dit qu'il a relu « À faire ». Une ligne par revue, jamais modifiée.
CREATE TABLE public.bot_reviews (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  reviewer_id uuid NOT NULL REFERENCES public.agents(id),
  reviewed_at timestamptz NOT NULL
);
CREATE INDEX bot_reviews_last ON public.bot_reviews (reviewed_at DESC);
ALTER TABLE public.bot_reviews OWNER TO migrator;
GRANT SELECT, INSERT ON public.bot_reviews TO app_rw;

-- Jours entre deux revues ; 0 : jamais, vide : 30. Bornes de `domain::service_settings::BOT_REVIEW`.
ALTER TABLE public.service_settings
  ADD COLUMN bot_review_days integer CHECK (bot_review_days = 0 OR bot_review_days BETWEEN 7 AND 366);
GRANT UPDATE (bot_review_days) ON public.service_settings TO app_rw;
