-- P2-T27 — Adresse qui rebondit (F-MAIL-IN-5). `bounced_at` date l'échec ; `bounced_was_verified` garde la preuve d'avant,
-- pour que lever l'échec ne la perde ni ne l'invente. `app_rw` a déjà le droit d'écrire la table entière.
ALTER TABLE public.contact_emails
  ADD COLUMN bounced_at timestamptz,
  ADD COLUMN bounced_was_verified boolean NOT NULL DEFAULT false,
  ADD CONSTRAINT contact_emails_bounced CHECK (bounced_at IS NULL OR status = 'bouncing');
