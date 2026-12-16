-- P1-T12e — Actions d'une macro (SPEC F-MACRO-1) : étiquettes à poser, assignation, statut, appliqués à l'envoi de la
-- réponse. Formes lues par `domain::response_actions::MacroActions` ; les CHECK ne sont qu'un filet.
ALTER TABLE public.responses
  ADD COLUMN action_tags   uuid[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(action_tags) <= 5 AND array_position(action_tags, NULL) IS NULL),  -- RESPONSE_ACTION_TAGS_MAX
  ADD COLUMN action_assign text
    CHECK (action_assign = 'me' OR action_assign ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
  ADD COLUMN action_status text
    CHECK (action_status = 'resolve' OR action_status ~ '^snooze:[0-9]{1,7}$');

GRANT UPDATE (action_tags, action_assign, action_status) ON public.responses TO app_rw;
