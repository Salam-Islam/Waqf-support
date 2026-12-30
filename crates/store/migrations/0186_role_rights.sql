-- P2-T39 (ADR 0028, F-RBAC-6) — Tableau des droits réglé par le propriétaire : une seule ligne, les droits réglables cochés pour
-- l'agent et pour l'administrateur. Noms et valeurs de départ de `domain::role_rights` (choix du propriétaire du 30 déc. 2026).
-- `wait_hours` vide : un droit ajouté vaut tout de suite. `next_*` : ce qui remplacera ces valeurs à `next_at`.
CREATE TABLE public.role_rights (
  singleton         boolean PRIMARY KEY DEFAULT true CHECK (singleton),
  version           bigint  NOT NULL DEFAULT 0,
  agent_rights      text[]  NOT NULL DEFAULT '{shared_macros,tag_catalog,bot_edit,kb_edit,reception}',
  admin_rights      text[]  NOT NULL DEFAULT '{person_data,shared_macros,tag_catalog,bot_edit,bot_publish,bot_resume,kb_edit,kb_publish,manage_team,settings,audit_log,bot_administer,reception,bulk_reply}',
  wait_hours        integer CHECK (wait_hours BETWEEN 1 AND 168),
  next_agent_rights text[],
  next_admin_rights text[],
  next_wait_hours   integer CHECK (next_wait_hours BETWEEN 1 AND 168),
  next_at           timestamptz,
  -- L'administrateur a au moins ce que l'agent a ; mettre en ligne exige de pouvoir modifier.
  CHECK (agent_rights <@ admin_rights),
  CHECK (admin_rights <@ '{person_data,shared_macros,tag_catalog,bot_edit,bot_publish,bot_resume,kb_edit,kb_publish,manage_team,settings,audit_log,bot_administer,reception,bulk_reply}'),
  CHECK (NOT agent_rights @> '{bot_publish}' OR agent_rights @> '{bot_edit}'),
  CHECK (NOT agent_rights @> '{kb_publish}'  OR agent_rights @> '{kb_edit}'),
  CHECK (NOT admin_rights @> '{bot_publish}' OR admin_rights @> '{bot_edit}'),
  CHECK (NOT admin_rights @> '{kb_publish}'  OR admin_rights @> '{kb_edit}'),
  CHECK (next_agent_rights <@ next_admin_rights),
  CHECK (next_admin_rights <@ '{person_data,shared_macros,tag_catalog,bot_edit,bot_publish,bot_resume,kb_edit,kb_publish,manage_team,settings,audit_log,bot_administer,reception,bulk_reply}'),
  CHECK (NOT next_agent_rights @> '{bot_publish}' OR next_agent_rights @> '{bot_edit}'),
  CHECK (NOT next_agent_rights @> '{kb_publish}'  OR next_agent_rights @> '{kb_edit}'),
  CHECK (NOT next_admin_rights @> '{bot_publish}' OR next_admin_rights @> '{bot_edit}'),
  CHECK (NOT next_admin_rights @> '{kb_publish}'  OR next_admin_rights @> '{kb_edit}'),
  CHECK (num_nulls(next_agent_rights, next_admin_rights, next_at) IN (0, 3)),
  CHECK (next_wait_hours IS NULL OR next_at IS NOT NULL)
);
ALTER TABLE public.role_rights OWNER TO migrator;
INSERT INTO public.role_rights DEFAULT VALUES;
GRANT SELECT ON public.role_rights TO app_rw;
GRANT UPDATE (version, agent_rights, admin_rights, wait_hours, next_agent_rights, next_admin_rights, next_wait_hours, next_at)
  ON public.role_rights TO app_rw;

-- Une invitation n'est acceptable que si son créateur gère encore l'équipe (D16), selon le tableau en vigueur à cet instant ;
-- le reste de la règle (0051) ne change pas : seul un propriétaire nomme un administrateur. Sans ligne de droits : refusée.
CREATE OR REPLACE FUNCTION public.agent_invitation_acceptable(i public.agent_invitations, at_time timestamptz)
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT i.used_at IS NULL AND i.expires_at > at_time
     AND (EXISTS (SELECT 1 FROM public.agents a CROSS JOIN public.role_rights r
                  WHERE a.id = i.created_by AND a.disabled_at IS NULL
                    AND (a.role = 'owner'
                         OR (i.role <> 'admin' AND 'manage_team' = ANY (CASE
                               WHEN a.role = 'admin' AND r.next_at <= at_time THEN r.next_admin_rights
                               WHEN a.role = 'admin' THEN r.admin_rights
                               WHEN a.role IN ('agent', 'kb_editor') AND r.next_at <= at_time THEN r.next_agent_rights
                               WHEN a.role IN ('agent', 'kb_editor') THEN r.agent_rights
                             END))))
          OR (i.created_by IS NULL AND i.role IN ('admin', 'owner') AND NOT EXISTS (SELECT 1 FROM public.agents)))
$$;
