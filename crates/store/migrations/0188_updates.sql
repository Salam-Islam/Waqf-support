-- P2-T52b (ADR 0014 et 0028) — Mises à jour de l'application : le choix du propriétaire (prévenir seulement au départ), et ce que le
-- serveur a trouvé à sa dernière vérification. Bornes et valeurs de départ de `domain::updates`.
ALTER TABLE public.service_settings
  ADD COLUMN updates_version    bigint  NOT NULL DEFAULT 0,
  ADD COLUMN updates_mode       text    NOT NULL DEFAULT 'tell' CHECK (updates_mode IN ('frozen', 'tell', 'security', 'every')),
  ADD COLUMN updates_hour       integer NOT NULL DEFAULT 3 CHECK (updates_hour BETWEEN 0 AND 23),
  ADD COLUMN updates_checked_at timestamptz,
  -- La version la plus récente, si elle dépasse celle en service ; corrige-t-elle une faille, demande-t-elle un geste ?
  ADD COLUMN updates_found      text CHECK (updates_found ~ '^(0|[1-9][0-9]{0,5})(\.(0|[1-9][0-9]{0,5})){2}$'),
  ADD COLUMN updates_security   boolean,
  ADD COLUMN updates_by_hand    boolean,
  ADD CONSTRAINT service_settings_updates_found CHECK (num_nulls(updates_found, updates_security, updates_by_hand) IN (0, 3)),
  ADD CONSTRAINT service_settings_updates_checked CHECK (updates_found IS NULL OR updates_checked_at IS NOT NULL);
GRANT UPDATE (updates_version, updates_mode, updates_hour, updates_checked_at, updates_found, updates_security, updates_by_hand)
  ON public.service_settings TO app_rw;
