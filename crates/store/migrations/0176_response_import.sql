-- P4-T3c — Reprise des réponses types d'un ancien outil. `import_key` : l'identifiant de la réponse là-bas, fixe ; un second
-- passage de l'import ne crée aucun doublon.
-- `to_review` : reprise et pas encore relue. Une telle réponse est aussi archivée (`archived_at`) : ni les agents ni le bot ne
-- s'en servent, même avec la version précédente de l'application, qui la montre comme archivée. Sans `archived_at`, la marque
-- ne dit plus rien.
ALTER TABLE public.responses
  ADD COLUMN import_key text UNIQUE CHECK (import_key ~ '^[A-Za-z0-9_-][A-Za-z0-9._-]{0,99}$'),
  ADD COLUMN to_review boolean NOT NULL DEFAULT false;
GRANT UPDATE (to_review) ON public.responses TO app_rw;
