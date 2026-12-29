-- P2-T12d (F-NOTIF-1, AC-NOTIF-6) — résumé quotidien des avis d'un agent : à `digest_at`, à l'heure du fuseau `digest_zone`,
-- ses mentions et assignations en attente partent dans un seul email (`store::notices::gather`). Les deux colonnes vont
-- ensemble, vides = pas de résumé. Le fuseau a sa propre colonne : celle des heures calmes (0162) n'existe que si elles sont
-- allumées, et l'image précédente la lit ainsi. Son existence est vérifiée par `store::notices::set_schedule`, pas ici, pour
-- la raison dite en 0162. `app_rw` écrit déjà toute la ligne d'`agents` (0001) : aucun droit de plus.
ALTER TABLE public.agents
  ADD COLUMN digest_at time,
  ADD COLUMN digest_zone text,
  ADD CONSTRAINT agents_digest_whole CHECK (num_nulls(digest_at, digest_zone) IN (0, 2)),
  ADD CONSTRAINT agents_digest_zone_length CHECK (length(digest_zone) BETWEEN 1 AND 64);
