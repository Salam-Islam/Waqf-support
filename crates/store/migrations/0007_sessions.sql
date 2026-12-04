-- P0-T8b1 — Sessions d'agent (SPEC F-AUTH-4, F-AUTH-5 ; SECURITY §3). Règle d'usage écrite une seule fois, en SQL.

-- 7 jours au plus, quoi que fasse l'application (limits::SESSION_MAX_LIFETIME).
ALTER TABLE public.sessions ADD CONSTRAINT sessions_max_lifetime CHECK (expires_at <= created_at + interval '7 days');
CREATE INDEX sessions_open_by_agent ON public.sessions (agent_id, created_at) WHERE revoked_at IS NULL;

-- Utilisable à `at_time` : ni révoquée, ni expirée, et moins de 12 h sans activité (limits::SESSION_IDLE_TIMEOUT).
-- L'état du compte n'en fait pas partie : la couche `authn` le lit et le passe à `Principal::new`.
CREATE FUNCTION public.session_usable(s public.sessions, at_time timestamptz)
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT s.revoked_at IS NULL AND at_time < s.expires_at AND at_time < s.last_seen_at + interval '12 hours'
$$;
REVOKE EXECUTE ON FUNCTION public.session_usable(public.sessions, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.session_usable(public.sessions, timestamptz) TO app_rw;

-- L'application ne modifie d'une session que son activité et sa révocation : ni l'agent, ni l'échéance.
REVOKE UPDATE ON public.sessions FROM app_rw;
GRANT UPDATE (last_seen_at, revoked_at) ON public.sessions TO app_rw;

-- Désactiver un compte révoque ses sessions dans la même requête (F-AUTH-5), en plus du refus par `authn`.
-- SECURITY INVOKER : il faut le droit UPDATE (revoked_at), qu'a l'application.
CREATE FUNCTION public.revoke_sessions_of_disabled_agent()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  UPDATE public.sessions SET revoked_at = NEW.disabled_at WHERE agent_id = NEW.id AND revoked_at IS NULL;
  RETURN NULL;
END
$$;
REVOKE EXECUTE ON FUNCTION public.revoke_sessions_of_disabled_agent() FROM PUBLIC;
CREATE TRIGGER agents_disabled_revokes_sessions
  AFTER UPDATE OF disabled_at ON public.agents
  FOR EACH ROW WHEN (OLD.disabled_at IS NULL AND NEW.disabled_at IS NOT NULL)
  EXECUTE FUNCTION public.revoke_sessions_of_disabled_agent();
