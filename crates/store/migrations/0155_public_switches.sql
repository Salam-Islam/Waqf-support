-- P2-T37a1 (SPEC F-ADMIN-1, ADR 0028) — Le centre d'aide s'allume à l'écran. Version 0 : jamais enregistré, la configuration
-- du serveur vaut encore.
ALTER TABLE public.service_settings
  ADD COLUMN help_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN help_center text CHECK (help_center IN ('off', 'preview', 'public')),
  ADD CONSTRAINT service_settings_help_saved CHECK ((help_version = 0) = (help_center IS NULL));
GRANT UPDATE (help_version, help_center) ON public.service_settings TO app_rw;
