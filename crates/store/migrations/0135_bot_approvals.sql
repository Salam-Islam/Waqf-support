-- P5-T3c (V1) : accord d'une deuxième personne pour les changements du bot à risque.
-- Qui a fait entrer ou monter qui dans l'équipe : invitation acceptée, rôle changé, droit en plus coché. Ajout seul. Un
-- accord donné par quelqu'un que le demandeur a invité ou promu ne compte pas. Reprise
-- incomplète : les invitations acceptées sont purgées après 30 jours, et l'auteur d'un ancien changement de rôle n'est
-- qu'au journal d'audit, que `migrator` ne lit pas. À compléter par le propriétaire avant la mise en ligne du bot (P5-T9).
CREATE TABLE public.agent_sponsors (
  agent_id    uuid NOT NULL REFERENCES public.agents(id),
  sponsor_id  uuid NOT NULL REFERENCES public.agents(id),
  PRIMARY KEY (agent_id, sponsor_id),
  CHECK (agent_id <> sponsor_id)
);
INSERT INTO public.agent_sponsors (agent_id, sponsor_id)
  SELECT a.id, i.created_by FROM public.agents a JOIN public.agent_invitations i ON i.email = a.email
  WHERE i.used_at IS NOT NULL AND i.created_by <> a.id
  UNION
  SELECT agent_id, granted_by FROM public.agent_grants WHERE granted_by IS NOT NULL;

-- Le dernier accord de chaque personne, pour un contenu précis ; vidée à chaque nouvelle version.
CREATE TABLE public.bot_approvals (
  approver_id     uuid PRIMARY KEY REFERENCES public.agents(id),
  content_digest  bytea NOT NULL CHECK (octet_length(content_digest) = 32),
  approved_at     timestamptz NOT NULL
);
ALTER TABLE public.agent_sponsors OWNER TO migrator;
ALTER TABLE public.bot_approvals OWNER TO migrator;
GRANT SELECT, INSERT ON public.agent_sponsors TO app_rw;
GRANT SELECT, INSERT, DELETE, UPDATE (content_digest, approved_at) ON public.bot_approvals TO app_rw;
