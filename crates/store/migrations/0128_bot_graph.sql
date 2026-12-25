-- P5-T3e — Le bot se garde au format 2, le graphe (ADR 0019, BOT §5 et §16). Aucune donnée à convertir : aucun écran
-- n'écrit encore ces tables, et `next_flow` sans valeur par défaut arrête la migration si une ligne existait.
-- Limite `BOT_FILE_MAX_BYTES` : 4 Mio (4194304), la même pour le brouillon, le plan d'avant d'un geste et les textes
-- d'une version (déjà 4 Mio) : un graphe aux limites, en français, arabe et anglais, s'enregistre.

-- `next_id` devient le prochain bloc ; `next_flow`, le prochain parcours. Ni l'un ni l'autre ne recule.
ALTER TABLE public.bot_draft
  ADD COLUMN next_flow bigint NOT NULL CHECK (next_flow BETWEEN 1 AND 4294967295),
  ADD CONSTRAINT bot_draft_graph_format CHECK (format >= 2),
  DROP CONSTRAINT bot_draft_plan_check,
  ADD CONSTRAINT bot_draft_plan_check CHECK (octet_length(plan) <= 4194304);
GRANT UPDATE (next_flow) ON public.bot_draft TO app_rw;

ALTER TABLE public.bot_draft_ops
  DROP CONSTRAINT bot_draft_ops_previous_check,
  ADD CONSTRAINT bot_draft_ops_previous_check CHECK (octet_length(previous) <= 4194304);

-- Le graphe d'une version est dans `texts`, seul couvert par l'empreinte. `plan` n'est plus écrit ; la colonne se retire
-- une version plus tard (OPERATIONS, migrations « contract »).
ALTER TABLE public.bot_versions ALTER COLUMN plan SET DEFAULT '';

-- Écarts d'un retour arrière, en codes et identifiants du graphe : parcours ou bloc, texte du bloc ou bouton par son
-- rang (à partir de 0). `topic` n'est plus écrit ; il se retire une version plus tard.
ALTER TABLE public.bot_discarded
  DROP CONSTRAINT bot_discarded_change_check,
  DROP CONSTRAINT bot_discarded_place_check,
  DROP CONSTRAINT bot_discarded_check,
  DROP CONSTRAINT bot_discarded_check1,
  DROP CONSTRAINT bot_discarded_check2,
  DROP CONSTRAINT bot_discarded_check3,
  ADD COLUMN flow bigint CHECK (flow BETWEEN 1 AND 4294967295),
  ADD COLUMN block bigint CHECK (block BETWEEN 1 AND 4294967295),
  ADD COLUMN button smallint CHECK (button BETWEEN 0 AND 8),
  ADD CONSTRAINT bot_discarded_change_check CHECK (change IN (
    'flow_added', 'flow_removed', 'flow_moved', 'flow_name', 'flow_kind', 'block_order',
    'block_added', 'block_removed', 'kind', 'links', 'text', 'response')),
  ADD CONSTRAINT bot_discarded_place_check CHECK (place IN ('block', 'button')),
  ADD CONSTRAINT bot_discarded_one_target CHECK (num_nonnulls(flow, block, response_id) = 1),
  ADD CONSTRAINT bot_discarded_flow CHECK (
    (flow IS NOT NULL) = (change IN ('flow_added', 'flow_removed', 'flow_moved', 'flow_name', 'flow_kind', 'block_order'))),
  ADD CONSTRAINT bot_discarded_response CHECK ((response_id IS NOT NULL) = (change = 'response')),
  ADD CONSTRAINT bot_discarded_text CHECK ((place IS NOT NULL) = (change = 'text')),
  ADD CONSTRAINT bot_discarded_button CHECK ((button IS NOT NULL) = (coalesce(place, '') = 'button')),
  ADD CONSTRAINT bot_discarded_lang CHECK ((lang IS NOT NULL) = (change IN ('text', 'response')));
