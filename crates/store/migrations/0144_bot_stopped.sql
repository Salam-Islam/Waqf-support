-- P5-T5c2 — Ce que montre l'écran d'arrêt et de relance (BOT §6.6, §7) : la version en marche au
-- moment de l'arrêt (une version mise en place pendant l'arrêt change `version`, pas elle), qui a donné le motif en
-- cours et quand (arrêt, puis compte peut-être volé signalé).
-- `changed_by` et `changed_at` ne le disent plus après une mise en ligne pendant l'arrêt. Vides quand le bot est en marche,
-- quand il n'a jamais marché, et pour un arrêt d'avant cette migration.
ALTER TABLE public.bot_live
  ADD COLUMN stopped_version bigint REFERENCES public.bot_versions(number),
  ADD COLUMN stopped_by uuid REFERENCES public.agents(id),
  ADD COLUMN stopped_at timestamptz;
GRANT UPDATE (stopped_version, stopped_by, stopped_at) ON public.bot_live TO app_rw;
