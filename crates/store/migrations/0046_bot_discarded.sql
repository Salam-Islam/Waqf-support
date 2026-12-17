-- P5-T3b4b — Retour arrière (BOT §6.5, X40) : les écarts entre la dernière mise en ligne (ce que valent les changements
-- en attente sans leurs gestes) et la version remise restent en attente, marqués ici ; la mise en ligne est refusée
-- tant qu'il en reste (confirmer ou annuler un par un : P5-T3b4b2).
-- Codes et identifiants seulement, jamais de texte. Un nouveau retour remplace toutes les marques.
CREATE TABLE public.bot_discarded (
  id           bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  version      bigint NOT NULL REFERENCES public.bot_versions(number),  -- la version créée par le retour
  change       text NOT NULL CHECK (change IN ('added', 'removed', 'moved', 'text', 'kind', 'mark', 'response')),
  topic        bigint CHECK (topic BETWEEN 1 AND 4294967295),
  place        text CHECK (place IN ('welcome', 'label', 'message')),
  response_id  uuid,
  lang         text CHECK (lang ~ '^[a-z]{2,3}$'),
  CHECK ((change = 'text') = (place IS NOT NULL)),
  CHECK ((change = 'response') = (response_id IS NOT NULL)),
  CHECK ((change IN ('text', 'response')) = (lang IS NOT NULL)),
  CHECK ((topic IS NULL) = (change = 'response' OR coalesce(place, '') = 'welcome'))
);

ALTER TABLE public.bot_discarded OWNER TO migrator;
GRANT SELECT, INSERT, DELETE ON public.bot_discarded TO app_rw;
