-- P5-T14d1b (ADR 0020, SPEC §0, AC-RBAC-2-3) : chaque compte `kb_editor` devient agent. Actif, il reçoit les quatre
-- droits en plus de l'ancien rôle (modifier et mettre en ligne le bot, modifier et publier le centre d'aide), sans
-- auteur ni date de fin (seul cas permis par `agent_grants_author`) : il garde exactement ce qu'il pouvait faire.
-- Désactivé, il devient agent sans droit en plus (une désactivation retire les droits en plus, `store::team`).
-- La valeur `kb_editor` reste dans l'énumération (PostgreSQL ne retire pas une valeur) : une contrainte la refuse
-- désormais sur les comptes et les invitations. Une invitation non utilisée qui la porte (échue ou non : l'horloge de
-- la base n'est pas celle de l'application) devient une invitation d'agent : l'administrateur donne les droits en plus
-- après l'acceptation. Les invitations déjà utilisées gardent leur trace (contrainte NOT VALID : vérifiée pour toute ligne nouvelle ou modifiée). Rejouée, la migration
-- ne fait rien de plus.
-- Verrous pris d'emblée, dans l'ordre d'une acceptation d'invitation (invitation puis compte) : l'ancienne image qui
-- tourne pendant la migration attend au lieu de s'interbloquer avec elle.
LOCK TABLE public.agent_invitations, public.agents IN SHARE ROW EXCLUSIVE MODE;

INSERT INTO public.agent_grants (agent_id, grant_name, granted_by, granted_at, ends_at)
SELECT a.id, g.name, NULL, now(), NULL
FROM public.agents a
CROSS JOIN (VALUES ('bot_edit'::public.agent_grant), ('bot_publish'), ('kb_edit'), ('kb_publish')) AS g (name)
WHERE a.role = 'kb_editor' AND a.disabled_at IS NULL
ON CONFLICT (agent_id, grant_name) DO NOTHING;

UPDATE public.agents SET role = 'agent' WHERE role = 'kb_editor';
ALTER TABLE public.agents DROP CONSTRAINT IF EXISTS agents_no_kb_editor;
ALTER TABLE public.agents ADD CONSTRAINT agents_no_kb_editor CHECK (role <> 'kb_editor');

UPDATE public.agent_invitations SET role = 'agent' WHERE role = 'kb_editor' AND used_at IS NULL;
ALTER TABLE public.agent_invitations DROP CONSTRAINT IF EXISTS agent_invitations_no_kb_editor;
ALTER TABLE public.agent_invitations
  ADD CONSTRAINT agent_invitations_no_kb_editor CHECK (role <> 'kb_editor') NOT VALID;
