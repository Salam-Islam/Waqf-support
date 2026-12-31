-- P2-T32c (F-ADMIN-1, ADR 0028) — Quand l'équipe répond, du lundi au dimanche : « HH:MM-HH:MM », ou vide. Vide partout au départ :
-- rien ne se montre au public. Règles de `domain::team_hours` : une plage par jour, qui finit après avoir commencé.
ALTER TABLE public.service_settings
  ADD COLUMN hours_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN team_hours    text[] NOT NULL DEFAULT '{"","","","","","",""}',
  ADD CONSTRAINT service_settings_team_hours_form CHECK (
    cardinality(team_hours) = 7 AND array_lower(team_hours, 1) = 1 AND array_position(team_hours, NULL) IS NULL
    AND array_to_string(team_hours, ',') ~ ('^' || '(([01][0-9]|2[0-3]):[0-5][0-9]-([01][0-9]|2[0-3]):[0-5][0-9])?'
                                         || '(,(([01][0-9]|2[0-3]):[0-5][0-9]-([01][0-9]|2[0-3]):[0-5][0-9])?){6}$')),
  ADD CONSTRAINT service_settings_team_hours_order CHECK (
        (team_hours[1] = '' OR left(team_hours[1], 5) < right(team_hours[1], 5))
    AND (team_hours[2] = '' OR left(team_hours[2], 5) < right(team_hours[2], 5))
    AND (team_hours[3] = '' OR left(team_hours[3], 5) < right(team_hours[3], 5))
    AND (team_hours[4] = '' OR left(team_hours[4], 5) < right(team_hours[4], 5))
    AND (team_hours[5] = '' OR left(team_hours[5], 5) < right(team_hours[5], 5))
    AND (team_hours[6] = '' OR left(team_hours[6], 5) < right(team_hours[6], 5))
    AND (team_hours[7] = '' OR left(team_hours[7], 5) < right(team_hours[7], 5)));
GRANT UPDATE (hours_version, team_hours) ON public.service_settings TO app_rw;
