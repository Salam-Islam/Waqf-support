-- P2-T25a (F-COLLAB-6) — Équipes, destinations d'une règle de répartition : une équipe retirée garde sa ligne (une règle peut
-- la citer), sans membre, et rend son nom. `version` : une page qui n'a pas la dernière est refusée.
ALTER TABLE public.teams
  ADD COLUMN version bigint NOT NULL DEFAULT 1,
  ADD COLUMN retired_at timestamptz,
  ADD CONSTRAINT teams_name_check CHECK (name ~ '^[^[:cntrl:]]{1,60}$'),
  DROP CONSTRAINT teams_name_key;
CREATE UNIQUE INDEX teams_active_name ON public.teams (lower(name)) WHERE retired_at IS NULL;
