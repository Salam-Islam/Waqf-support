-- P2-T12f2 (F-NOTIF-2) — heures calmes d'un agent : ses avis de demande attendent leur fin (`store::notices::claim`). Les
-- trois colonnes vont ensemble, vides = pas d'heures calmes. Heures du fuseau `quiet_zone`, de `quiet_from` (comprise) à
-- `quiet_until` (non comprise), minuit franchi ou non ; 16 heures au plus, donc jamais deux heures égales : un avis non parti
-- après 24 h est abandonné. L'existence du fuseau est vérifiée par `store::notices::set_quiet_hours`, pas ici : une contrainte
-- qui l'évalue bloquerait toute écriture de la ligne (rôle, désactivation) le jour où une version de PostgreSQL ne connaît
-- plus ce nom. `app_rw` écrit déjà toute la ligne d'`agents` (0001) : aucun droit de plus.
ALTER TABLE public.agents
  ADD COLUMN quiet_from time,
  ADD COLUMN quiet_until time,
  ADD COLUMN quiet_zone text,
  ADD CONSTRAINT agents_quiet_hours_whole CHECK (num_nulls(quiet_from, quiet_until, quiet_zone) IN (0, 3)),
  ADD CONSTRAINT agents_quiet_hours_length CHECK (
    quiet_until - quiet_from + CASE WHEN quiet_until > quiet_from THEN interval '0' ELSE interval '24 hours' END
      <= interval '16 hours'),
  ADD CONSTRAINT agents_quiet_zone_length CHECK (length(quiet_zone) BETWEEN 1 AND 64);
