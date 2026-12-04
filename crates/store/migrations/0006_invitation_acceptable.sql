-- P0-T8a (partie 2a-i) : règle d'acceptation d'une invitation, écrite une seule fois. `store::invitations::accept`
-- (qui la marque utilisée) et `peek` (page d'invitation) l'appellent tous les deux.
-- Utilisable : ni utilisée ni expirée à `at_time`, et créée par un admin actif, ou, sans créateur (premier admin,
-- P0-T8c), tant qu'aucun agent n'existe. SECURITY INVOKER : les droits de l'appelant sur `agents` s'appliquent.
CREATE FUNCTION public.agent_invitation_acceptable(i public.agent_invitations, at_time timestamptz)
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT i.used_at IS NULL AND i.expires_at > at_time
     AND (EXISTS (SELECT 1 FROM public.agents a WHERE a.id = i.created_by AND a.disabled_at IS NULL AND a.role = 'admin')
          OR (i.created_by IS NULL AND i.role = 'admin' AND NOT EXISTS (SELECT 1 FROM public.agents)))
$$;

-- Exécutable à sa création par PUBLIC : on retire ce droit, puis on l'accorde au seul rôle de l'application.
REVOKE EXECUTE ON FUNCTION public.agent_invitation_acceptable(public.agent_invitations, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.agent_invitation_acceptable(public.agent_invitations, timestamptz) TO app_rw;
