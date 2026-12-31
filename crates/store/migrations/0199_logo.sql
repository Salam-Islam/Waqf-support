-- P2-T35b (SPEC F-ADMIN-3, ADR 0028) — Le logo de l'organisation : la copie PNG faite par le service `render`, jamais le fichier envoyé.
-- NULL : aucun. Sa version fait son adresse (`/logo/{version}`). Le poids recopie `LOGO_MAX_BYTES`.
ALTER TABLE public.service_settings
  ADD COLUMN logo_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN logo bytea CHECK (octet_length(logo) BETWEEN 1 AND 524288);
-- Un PNG est déjà compressé ; rangé à part, il n'alourdit pas les autres lectures de la ligne.
ALTER TABLE public.service_settings ALTER COLUMN logo SET STORAGE EXTERNAL;
GRANT UPDATE (logo_version, logo) ON public.service_settings TO app_rw;
