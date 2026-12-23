-- Relecture de l'audit du 22 déc. 2026 (P2-T8b) — Effacer une personne efface aussi les contacts sans adresse dont un
-- email disait, sans le prouver, venir d'une de ses adresses. Leur nombre dépend de qui envoie : une inondation d'emails
-- usurpés ne doit jamais empêcher l'effacement demandé. L'effacement les note donc ici, dans sa transaction (après lui,
-- plus rien ne les relie à la personne), et la tâche `effacement` les efface ensuite un à un, par lots.
--
-- Identifiants seulement (INV-11). Sans clé étrangère : la noter ne doit attendre aucun de ces contacts. Rien pour
-- `app_ro`. `queued_at` change pour passer derrière les autres. Migration « expand » : l'image d'avant l'ignore.
CREATE TABLE public.erasure_followups (
  contact_id uuid PRIMARY KEY,
  queued_at  timestamptz NOT NULL
);
ALTER TABLE public.erasure_followups OWNER TO migrator;
REVOKE ALL ON public.erasure_followups FROM PUBLIC;
GRANT SELECT, INSERT, DELETE, UPDATE (queued_at) ON public.erasure_followups TO app_rw;
