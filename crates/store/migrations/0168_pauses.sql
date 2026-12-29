-- P2-T40a (ADR 0028) — Durées proposées par « Mettre en pause », en heures, réglées par l'organisation. Bornes et valeurs de
-- départ de `domain::pause::Pauses` ; 0 : durée retirée du menu.
ALTER TABLE public.service_settings
  ADD COLUMN pauses_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN pause_usual_hours integer NOT NULL DEFAULT 24 CHECK (pause_usual_hours BETWEEN 1 AND 2160),
  ADD COLUMN pause_2_hours integer NOT NULL DEFAULT 1 CHECK (pause_2_hours BETWEEN 0 AND 2160),
  ADD COLUMN pause_3_hours integer NOT NULL DEFAULT 4 CHECK (pause_3_hours BETWEEN 0 AND 2160),
  ADD COLUMN pause_4_hours integer NOT NULL DEFAULT 72 CHECK (pause_4_hours BETWEEN 0 AND 2160),
  ADD COLUMN pause_5_hours integer NOT NULL DEFAULT 168 CHECK (pause_5_hours BETWEEN 0 AND 2160);
GRANT UPDATE (pauses_version, pause_usual_hours, pause_2_hours, pause_3_hours, pause_4_hours, pause_5_hours)
  ON public.service_settings TO app_rw;
