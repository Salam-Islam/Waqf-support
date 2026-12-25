-- P5-T3b4b2 — Un retour arrière marque aussi chaque langue servie d'un côté et pas de l'autre : `change = 'language'`,
-- la langue dans `lang`, sans autre cible. Le code précédent n'écrit jamais ce code et sait encore lire la table ; pendant le
-- déploiement, il ne bloque pas sur cette marque et refuse seulement de la confirmer.
ALTER TABLE public.bot_discarded
  DROP CONSTRAINT bot_discarded_change_check,
  DROP CONSTRAINT bot_discarded_one_target,
  DROP CONSTRAINT bot_discarded_lang,
  ADD CONSTRAINT bot_discarded_change_check CHECK (change IN (
    'flow_added', 'flow_removed', 'flow_moved', 'flow_name', 'flow_kind', 'block_order',
    'block_added', 'block_removed', 'kind', 'links', 'text', 'response', 'language')),
  ADD CONSTRAINT bot_discarded_one_target CHECK (
    num_nonnulls(flow, block, response_id) = CASE WHEN change = 'language' THEN 0 ELSE 1 END),
  ADD CONSTRAINT bot_discarded_lang CHECK ((lang IS NOT NULL) = (change IN ('text', 'response', 'language')));
