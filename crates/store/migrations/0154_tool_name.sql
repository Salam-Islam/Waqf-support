-- P2-T35a (SPEC F-ADMIN-3, ADR 0028) — Le nom que l'organisation donne à l'outil. NULL : « Waqf Support », comme avant. Règles
-- d'`organisation_line` (0122), 40 caractères au plus ; `domain::tool_name` refuse en plus les caractères invisibles.
ALTER TABLE public.service_settings
  ADD COLUMN tool_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN tool_name public.organisation_line CHECK (char_length(tool_name) <= 40);
GRANT UPDATE (tool_version, tool_name) ON public.service_settings TO app_rw;

-- Le nom figé à la mise en file d'une réponse, comme les signatures (0120) : chaque essai et la copie dans « Envoyés »
-- composent le même email. NULL : ligne d'avant, autre genre, ou aucun nom choisi.
ALTER TABLE public.outbox ADD COLUMN tool_name text;

-- Règle de 0120, plus le nom figé.
CREATE OR REPLACE FUNCTION public.outbox_frozen_columns() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.kind IS DISTINCT FROM OLD.kind
     OR (OLD.message_id IS NOT NULL AND NEW.message_id IS DISTINCT FROM OLD.message_id)
     OR (OLD.recipient IS NOT NULL AND NEW.recipient IS DISTINCT FROM OLD.recipient
         AND NOT (NEW.recipient = 'erased@invalid'
                  AND (current_user = 'migrator' OR public.message_of_erased(OLD.message_id)))) THEN
    RAISE EXCEPTION 'outbox : genre, message et destinataire ne se modifient pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF NEW.signatures IS DISTINCT FROM OLD.signatures OR NEW.tool_name IS DISTINCT FROM OLD.tool_name THEN
    RAISE EXCEPTION 'outbox : la signature et le nom d''une réponse ne se modifient pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  -- Règle de 0064, reprise telle quelle.
  IF OLD.held_at IS NOT NULL
     AND (NEW.held_at IS DISTINCT FROM OLD.held_at OR NEW.cancelled_at IS DISTINCT FROM OLD.cancelled_at) THEN
    RAISE EXCEPTION 'outbox : une réponse retenue ne repart pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
