-- P2-T34 (SPEC F-GDPR-2) — L'association qui se sert de l'outil, montrée dans la politique de confidentialité : entière ou
-- absente. Règles de `domain::organisation` ; `signature_text` (0120) refuse contrôles, marques bidirectionnelles et bords vides.
CREATE DOMAIN public.organisation_line AS public.signature_text
  CHECK (char_length(VALUE) <= 120 AND strpos(VALUE, E'\n') = 0);
ALTER DOMAIN public.organisation_line OWNER TO migrator;

ALTER TABLE public.service_settings
  ADD COLUMN org_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN org_name public.organisation_line,
  ADD COLUMN org_address public.signature_text,
  ADD COLUMN org_contact text CHECK (octet_length(org_contact) BETWEEN 3 AND 254),
  ADD COLUMN org_host public.organisation_line,
  ADD COLUMN org_mail_host public.organisation_line,
  ADD COLUMN org_backup_days integer CHECK (org_backup_days BETWEEN 1 AND 3650),
  ADD COLUMN org_outside_eu boolean,
  -- Dernier changement de ce que la politique affiche : l'association, ou les durées de conservation.
  ADD COLUMN privacy_updated_at timestamptz,
  ADD CHECK (num_nulls(org_name, org_address, org_contact, org_host, org_mail_host, org_backup_days, org_outside_eu) IN (0, 7)),
  ADD CHECK (org_name IS NULL OR privacy_updated_at IS NOT NULL);
GRANT UPDATE (org_version, org_name, org_address, org_contact, org_host, org_mail_host, org_backup_days, org_outside_eu,
              privacy_updated_at) ON public.service_settings TO app_rw;
