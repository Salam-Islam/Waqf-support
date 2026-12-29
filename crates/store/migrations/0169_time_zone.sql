-- P2-T40a (ADR 0028) — Fuseau horaire de l'organisation : les semaines et la charge des chiffres de l'équipe le suivent. UTC au
-- départ, comme avant. Nom IANA, même forme que `domain::time_zone` ; son existence est vérifiée à l'enregistrement.
ALTER TABLE public.service_settings
  ADD COLUMN zone_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN time_zone text NOT NULL DEFAULT 'UTC' CHECK (time_zone ~ '^[A-Za-z0-9/_+-]{1,64}$');
GRANT UPDATE (zone_version, time_zone) ON public.service_settings TO app_rw;
