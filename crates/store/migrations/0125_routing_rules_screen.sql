-- P1-T13f (F-COLLAB-6) — Les règles de répartition se changent depuis l'application (D17) : ajoutées, modifiées, ordonnées,
-- coupées ; jamais supprimées, le fil d'une demande cite la sienne. `version` : une page périmée est refusée.
ALTER TABLE public.routing_rules ADD COLUMN version bigint NOT NULL DEFAULT 1;
GRANT INSERT ON public.routing_rules TO app_rw;
GRANT UPDATE (name, position, enabled, language, channel, version) ON public.routing_rules TO app_rw;
GRANT INSERT, DELETE ON public.routing_shares TO app_rw;
