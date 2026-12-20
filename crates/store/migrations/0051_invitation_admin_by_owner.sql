-- P5-T14d2b3 (G10 jusqu'à l'acceptation) : une invitation au rôle administrateur n'est acceptable que si son
-- créateur est encore propriétaire. Un propriétaire retiré (`app owner-remove`, il redevient administrateur) ne
-- nomme plus d'administrateur par un lien envoyé avant. Le reste de la règle (0049) ne change pas.
CREATE OR REPLACE FUNCTION public.agent_invitation_acceptable(i public.agent_invitations, at_time timestamptz)
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT i.used_at IS NULL AND i.expires_at > at_time
     AND (EXISTS (SELECT 1 FROM public.agents a
                  WHERE a.id = i.created_by AND a.disabled_at IS NULL AND a.role IN ('admin', 'owner')
                    AND (i.role <> 'admin' OR a.role = 'owner'))
          OR (i.created_by IS NULL AND i.role IN ('admin', 'owner') AND NOT EXISTS (SELECT 1 FROM public.agents)))
$$;
