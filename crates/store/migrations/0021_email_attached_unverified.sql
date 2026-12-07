-- Relecture du 7 déc. 2026 (S1) : un email rattaché à une conversation par ses en-têtes ou son sujet, sans DMARC `pass`
-- pour le domaine exact du `From`, n'est pas prouvé venir du contact. Il reste dans le fil, marqué pour avertir l'agent.
-- `app_rw` a déjà le droit d'insérer dans `email_meta` (0015) : une colonne de plus n'élargit rien.
ALTER TABLE public.email_meta ADD COLUMN attached_unverified boolean NOT NULL DEFAULT false;
