-- P5-T3b3 — Arrêter et relancer le bot (BOT §5, §7). Le pointeur garde le motif du dernier arrêt, en liste fermée
-- (`domain::bot::StopReason`), jamais en texte libre ; un bot en marche n'a pas de motif. L'état initial (arrêté, sans
-- version) n'en a pas non plus.
ALTER TABLE public.bot_live
  ADD COLUMN stop_reason text CHECK (stop_reason IN ('account_at_risk', 'wrong_answer', 'broken', 'other')),
  ADD CHECK (state = 'stopped' OR stop_reason IS NULL);
GRANT UPDATE (stop_reason) ON public.bot_live TO app_rw;
