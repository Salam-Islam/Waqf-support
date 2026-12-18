-- P5-T14b (ADR 0020, SPEC §0, DATA_MODEL) : droits en plus d'un agent, et place du propriétaire dans les invitations.
-- Les droits (D1 à D24) ne sont jamais stockés : `domain::rights` les calcule à partir du rôle et de ces lignes.
-- La conversion des comptes `kb_editor` arrive avec le branchement des capacités (P5-T14c), pour qu'aucun compte ne
-- perde un droit entre deux livraisons.
CREATE TYPE public.agent_grant AS ENUM
  ('bot_edit', 'bot_publish', 'bot_resume', 'kb_edit', 'kb_publish', 'shared_macros', 'tag_catalog', 'bulk_reply');
ALTER TYPE public.agent_grant OWNER TO migrator;

CREATE TABLE public.agent_grants (
  agent_id    uuid NOT NULL REFERENCES public.agents(id),
  grant_name  public.agent_grant NOT NULL,
  granted_by  uuid REFERENCES public.agents(id),   -- NULL seulement pour la conversion de kb_editor (P5-T14c)
  granted_at  timestamptz NOT NULL,
  ends_at     timestamptz,
  PRIMARY KEY (agent_id, grant_name),
  -- G8 : personne ne se donne un droit.
  CONSTRAINT agent_grants_not_self CHECK (granted_by IS DISTINCT FROM agent_id),
  -- Sans auteur : seulement les quatre droits de l'ancien rôle kb_editor, sans date de fin (conversion, P5-T14c).
  CONSTRAINT agent_grants_author CHECK (granted_by IS NOT NULL
    OR (grant_name IN ('bot_edit', 'bot_publish', 'kb_edit', 'kb_publish') AND ends_at IS NULL)),
  -- Date de fin sur « mettre en ligne » et « relancer » seulement, de 1 à 90 jours écoulés (heures, pas jours du
  -- calendrier : un changement d'heure ne l'allonge pas).
  CONSTRAINT agent_grants_end CHECK (ends_at IS NULL OR (grant_name IN ('bot_publish', 'bot_resume')
    AND ends_at >= granted_at + interval '24 hours' AND ends_at <= granted_at + interval '2160 hours'))
);
ALTER TABLE public.agent_grants OWNER TO migrator;
GRANT SELECT, INSERT, DELETE ON public.agent_grants TO app_rw;

-- G9 : un propriétaire n'est jamais invité par un compte ; seule une invitation sans créateur (commande du serveur)
-- peut le porter. L'invitation sans créateur reste réservée à un administrateur ou à un propriétaire.
ALTER TABLE public.agent_invitations
  DROP CONSTRAINT agent_invitations_bootstrap_admin_only,
  ADD CONSTRAINT agent_invitations_owner_by_server CHECK (role <> 'owner' OR created_by IS NULL),
  ADD CONSTRAINT agent_invitations_bootstrap_admin_or_owner CHECK (created_by IS NOT NULL OR role IN ('admin', 'owner'));

-- Même règle d'acceptation (0006), le propriétaire comptant comme administrateur.
CREATE OR REPLACE FUNCTION public.agent_invitation_acceptable(i public.agent_invitations, at_time timestamptz)
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT i.used_at IS NULL AND i.expires_at > at_time
     AND (EXISTS (SELECT 1 FROM public.agents a
                  WHERE a.id = i.created_by AND a.disabled_at IS NULL AND a.role IN ('admin', 'owner'))
          OR (i.created_by IS NULL AND i.role IN ('admin', 'owner') AND NOT EXISTS (SELECT 1 FROM public.agents)))
$$;
