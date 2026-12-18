-- P5-T14b (ADR 0020, SPEC §0) : rôle Propriétaire. Seul dans sa migration : PostgreSQL refuse d'utiliser une valeur
-- d'énumération dans la transaction qui l'ajoute. Aucun compte ne le reçoit ici ; une invitation ne peut le porter que
-- sans créateur (commande du serveur, migration 0049).
ALTER TYPE public.agent_role ADD VALUE 'owner';
