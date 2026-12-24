-- P3-T1d2 — Les jetons de suivi échus ou révoqués s'oublient (`store::access_purge`), comme les autres traces d'accès.
-- app_rw pouvait déjà les révoquer tous : pouvoir les supprimer n'ouvre aucun accès de plus. Rien pour app_ro.
GRANT DELETE ON public.tracking_tokens TO app_rw;
