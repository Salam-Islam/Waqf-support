-- P5-T17 (SECURITY §4bis) — Protections de la mise en ligne du bot réglées par le propriétaire : durée du blocage d'un
-- compte qui vient de changer (G6), et accord d'une deuxième personne. Vides : 24 heures, et le réglage du serveur pour
-- l'accord. `bot_next_*` : assouplissement demandé, en vigueur à partir de `bot_next_at`. Bornes de `domain::limits`.
ALTER TABLE public.service_settings
  ADD COLUMN bot_version            bigint NOT NULL DEFAULT 0,
  ADD COLUMN bot_lockout_hours      integer CHECK (bot_lockout_hours BETWEEN 1 AND 168),
  ADD COLUMN bot_second_person      text CHECK (bot_second_person IN ('always', 'risky', 'risky_agents', 'never')),
  ADD COLUMN bot_next_lockout_hours integer CHECK (bot_next_lockout_hours BETWEEN 1 AND 168),
  ADD COLUMN bot_next_second_person text CHECK (bot_next_second_person IN ('always', 'risky', 'risky_agents', 'never')),
  ADD COLUMN bot_next_at            timestamptz,
  ADD CONSTRAINT service_settings_bot_whole CHECK (num_nulls(bot_lockout_hours, bot_second_person) IN (0, 2)),
  ADD CONSTRAINT service_settings_bot_next_whole
    CHECK (num_nulls(bot_next_lockout_hours, bot_next_second_person, bot_next_at) IN (0, 3)),
  ADD CONSTRAINT service_settings_bot_next_after CHECK (bot_next_at IS NULL OR bot_lockout_hours IS NOT NULL);

GRANT UPDATE (bot_version, bot_lockout_hours, bot_second_person, bot_next_lockout_hours, bot_next_second_person,
              bot_next_at) ON public.service_settings TO app_rw;
