-- P2-T13d — Copies complètes demandées depuis l'écran du propriétaire (SPEC F-GDPR-3, D21). La copie elle-même est un dossier du
-- serveur (`<blob_dir>/exports/<id>`) ; ici, son état seulement. Une ligne ne lance rien : le geste passe par la mémoire du service,
-- avec la capacité du propriétaire, et une demande coupée par un arrêt finit en « interrupted ».
CREATE TABLE public.full_exports (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  status       text NOT NULL DEFAULT 'running' CHECK (status IN ('running', 'ready', 'failed', 'removed')),
  requested_by uuid NOT NULL REFERENCES public.agents(id),
  requested_at timestamptz NOT NULL,
  finished_at  timestamptz,
  failure      text CHECK (failure IN ('no_room', 'too_large', 'storage', 'erased', 'interrupted', 'other')),
  files        bigint CHECK (files >= 0),
  missing      bigint CHECK (missing >= 0),
  bytes        bigint CHECK (bytes >= 0),
  -- Lignes du journal d'audit jointes ; vide : le service n'a pas le mot de passe du rôle de lecture.
  audit_rows   bigint CHECK (audit_rows >= 0),
  -- Personnes effacées et versions du bot caviardées quand la copie a été lue : une de plus, et la copie est supprimée.
  erasures     bigint CHECK (erasures >= 0),
  removal      text CHECK (removal IN ('asked', 'expired', 'erased', 'gone')),
  removed_at   timestamptz,
  CHECK ((status = 'running') = (finished_at IS NULL)),
  CHECK ((status = 'failed') = (failure IS NOT NULL)),
  CHECK (num_nulls(files, missing, bytes, erasures) = CASE WHEN status IN ('ready', 'removed') THEN 0 ELSE 4 END),
  CHECK (audit_rows IS NULL OR status IN ('ready', 'removed')),
  CHECK (num_nulls(removal, removed_at) = CASE WHEN status = 'removed' THEN 0 ELSE 2 END)
);
-- Une seule copie à la fois, en préparation ou prête : deux doubleraient la place prise et ce qu'un intrus trouverait.
CREATE UNIQUE INDEX full_exports_one ON public.full_exports ((true)) WHERE status IN ('running', 'ready');
CREATE INDEX full_exports_latest ON public.full_exports (requested_at DESC);
ALTER TABLE public.full_exports OWNER TO migrator;
GRANT SELECT, INSERT, UPDATE (status, finished_at, failure, files, missing, bytes, audit_rows, erasures, removal, removed_at)
  ON public.full_exports TO app_rw;
