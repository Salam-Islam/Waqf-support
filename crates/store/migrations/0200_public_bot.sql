-- P2-T37d (SPEC AC-ADMIN-1-13, SECURITY §4bis) — Montrer au public la version en ligne du bot se règle à l'écran. Version 0 :
-- jamais enregistré, la configuration du serveur vaut encore.
ALTER TABLE public.service_settings
  ADD COLUMN public_bot_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN public_bot text CHECK (public_bot IN ('off', 'live')),
  ADD CONSTRAINT service_settings_public_bot_saved CHECK ((public_bot_version = 0) = (public_bot IS NULL));
GRANT UPDATE (public_bot_version, public_bot) ON public.service_settings TO app_rw;
