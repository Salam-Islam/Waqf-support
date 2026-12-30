-- P2-T37c (SPEC AC-ADMIN-1-10, SECURITY §4bis) — Les liens permis dans les réponses et le bot se règlent à l'écran. Version 0 :
-- jamais enregistré, la configuration du serveur vaut encore. Entrées `hôte/début-de-chemin`, relues par `domain::response`.
ALTER TABLE public.service_settings
  ADD COLUMN links_version bigint NOT NULL DEFAULT 0,
  -- Une entrée ne contient pas d'espace : le séparateur ne peut donc pas en cacher deux.
  ADD COLUMN allowed_links text[]
    CHECK (cardinality(allowed_links) = 0
           OR (cardinality(allowed_links) <= 50 AND array_position(allowed_links, NULL) IS NULL
               AND array_to_string(allowed_links, '') !~ ' '
               AND array_to_string(allowed_links, ' ') ~ '^[a-z0-9.-]+/[A-Za-z0-9/_.-]*( [a-z0-9.-]+/[A-Za-z0-9/_.-]*)*$')),
  ADD CONSTRAINT service_settings_links_saved CHECK ((links_version = 0) = (allowed_links IS NULL));
GRANT UPDATE (links_version, allowed_links) ON public.service_settings TO app_rw;
