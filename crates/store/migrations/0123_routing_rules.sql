-- P1-T13e (F-COLLAB-6) — Règles de répartition des nouvelles demandes : lues dans l'ordre de `position`, la première qui
-- convient décide, sinon le hasard. L'ordre et le total des parts (100 au plus) sont tenus par `domain::routing`.
CREATE TABLE public.routing_rules (
  id        uuid PRIMARY KEY DEFAULT uuidv7(),
  name      text NOT NULL CHECK (name ~ '^[^[:cntrl:]]{1,60}$'),
  position  integer NOT NULL,
  enabled   boolean NOT NULL DEFAULT true,
  -- Filtres, NULL : ne filtre pas. L'étiquette compte seulement si le bot ou l'IA l'a posée.
  language  text CHECK (language ~ '^[a-z]{2,3}$'),
  channel   public.conv_channel,
  tag_id    uuid REFERENCES public.tags(id)
);

CREATE TABLE public.routing_shares (
  id        uuid PRIMARY KEY DEFAULT uuidv7(),
  rule_id   uuid NOT NULL REFERENCES public.routing_rules(id) ON DELETE CASCADE,
  agent_id  uuid REFERENCES public.agents(id) ON DELETE CASCADE,
  team_id   uuid REFERENCES public.teams(id) ON DELETE CASCADE,
  percent   smallint NOT NULL CHECK (percent BETWEEN 1 AND 100),
  CHECK (num_nonnulls(agent_id, team_id) = 1),
  UNIQUE NULLS NOT DISTINCT (rule_id, agent_id, team_id)
);

ALTER TABLE public.routing_rules OWNER TO migrator;
ALTER TABLE public.routing_shares OWNER TO migrator;

-- app_rw : lit les règles, et suit une fusion d'étiquettes ; l'écran des règles (P1-T13f) ajoutera ses droits.
GRANT SELECT ON public.routing_rules, public.routing_shares TO app_rw;
GRANT UPDATE (tag_id) ON public.routing_rules TO app_rw;
