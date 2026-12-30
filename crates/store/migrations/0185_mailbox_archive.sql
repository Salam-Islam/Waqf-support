-- P2-T16 — Âge auquel un email de la boîte est rangé dans son dossier d'archives, jamais supprimé (choix du propriétaire du
-- 30 déc. 2026 : après deux ans). Réglé avec les durées de conservation (`lasting_version`) ; 0 : jamais. Bornes et
-- valeur de départ de `domain::service_settings::Lasting`.
ALTER TABLE public.service_settings
  ADD COLUMN mailbox_archive_months integer NOT NULL DEFAULT 24
    CHECK (mailbox_archive_months = 0 OR mailbox_archive_months BETWEEN 3 AND 120);
GRANT UPDATE (mailbox_archive_months) ON public.service_settings TO app_rw;
