-- P2-T40c (ADR 0028, F-AUTH-4) — Durée des connexions, réglée par un propriétaire vers le bas seulement : les maximums restent
-- 12 h d'inactivité et 7 jours (0007). Bornes et valeurs de départ de `domain::service_settings::SessionRule`.
ALTER TABLE public.service_settings
  ADD COLUMN signed_in_version    bigint  NOT NULL DEFAULT 0,
  ADD COLUMN signed_in_idle_hours integer NOT NULL DEFAULT 12 CHECK (signed_in_idle_hours BETWEEN 1 AND 12),
  ADD COLUMN signed_in_max_days   integer NOT NULL DEFAULT 7  CHECK (signed_in_max_days BETWEEN 1 AND 7);
GRANT UPDATE (signed_in_version, signed_in_idle_hours, signed_in_max_days) ON public.service_settings TO app_rw;

-- La règle, pour des durées données. La durée totale se compte depuis l'échéance, posée 7 jours après la connexion : une
-- ré-authentification ouvre une session neuve qui garde cette échéance. En heures : un jour ne suit pas l'heure d'été.
-- Une session 'recovery' (15 minutes) garde la sienne.
CREATE FUNCTION public.session_usable_under(s public.sessions, at_time timestamptz, idle_hours integer, max_days integer)
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT s.revoked_at IS NULL AND at_time < s.last_seen_at + idle_hours * interval '1 hour'
     AND at_time < s.expires_at - CASE WHEN s.kind = 'full' THEN (7 - max_days) * interval '24 hours' ELSE interval '0' END
$$;
REVOKE EXECUTE ON FUNCTION public.session_usable_under(public.sessions, timestamptz, integer, integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.session_usable_under(public.sessions, timestamptz, integer, integer) TO app_rw;

-- Les durées en vigueur valent tout de suite pour les sessions ouvertes. Sans ligne de réglages : refusée.
CREATE OR REPLACE FUNCTION public.session_usable(s public.sessions, at_time timestamptz)
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT public.session_usable_under(s, at_time, c.signed_in_idle_hours, c.signed_in_max_days) FROM public.service_settings c
$$;
