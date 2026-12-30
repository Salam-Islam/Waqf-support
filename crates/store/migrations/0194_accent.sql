-- P2-T35b (SPEC F-ADMIN-3, ADR 0028) — La couleur que l'organisation donne à l'outil. NULL : celle d'origine. Le domaine refuse en
-- plus une couleur qui ne se lit pas (`domain::accent`).
ALTER TABLE public.service_settings
  ADD COLUMN accent_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN accent text CHECK (accent ~ '^#[0-9a-f]{6}$');
GRANT UPDATE (accent_version, accent) ON public.service_settings TO app_rw;
