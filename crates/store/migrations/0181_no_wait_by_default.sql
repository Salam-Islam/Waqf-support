-- P5-T17b (décision du propriétaire du 30 déc. 2026, SECURITY §4bis) — Aucune attente par défaut : le délai de sécurité du
-- bot devient une option, `bot_lockout_on`, éteinte partout, installations existantes comprises. `bot_lockout_hours` ne
-- compte que si elle est cochée. `bot_next_lockout_on` : ce que l'assouplissement demandé en fera,
-- lu seulement avec `bot_next_at` ; pas de contrainte entre les deux : l'image précédente vide la date sans connaître la case.
ALTER TABLE public.service_settings
  ADD COLUMN bot_lockout_on      boolean NOT NULL DEFAULT false,
  ADD COLUMN bot_next_lockout_on boolean NOT NULL DEFAULT false,
  ADD CONSTRAINT service_settings_bot_lockout_hours_known CHECK (NOT bot_lockout_on OR bot_lockout_hours IS NOT NULL);

-- Un assouplissement déjà demandé n'attend plus. Sa date passe à maintenant, il n'est pas recopié : une base restaurée le
-- retire encore (`store::bot_rules::forget_waiting`).
UPDATE public.service_settings SET bot_next_at = now() WHERE bot_next_at > now();

GRANT UPDATE (bot_lockout_on, bot_next_lockout_on) ON public.service_settings TO app_rw;
