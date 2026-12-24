-- P1-T13d (F-COLLAB-6) — Répartition automatique des nouvelles demandes, allumée par défaut (demande du propriétaire du
-- 24 déc. 2026) ; coupée, tout arrive dans « Libres ». Changée depuis la page des réglages (D17).
ALTER TABLE public.service_settings ADD COLUMN routing_on boolean NOT NULL DEFAULT true;
GRANT UPDATE (routing_on) ON public.service_settings TO app_rw;
