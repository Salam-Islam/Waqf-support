-- P1-T22n (SPEC F-MAIL-OUT-3, EMAIL §4.1) — La langue de l'email, figée à la mise en file d'une réponse comme la signature (0120) :
-- celle de la demande, sinon celle réglée pour une langue inconnue (0164). Chaque essai et la copie dans « Envoyés » composent
-- le même email. NULL : ligne d'avant, ou autre genre ; la langue de la demande sert alors, comme avant.
ALTER TABLE public.outbox ADD COLUMN language text CHECK (language ~ '^[a-z]{2,3}$');

-- Règle de 0154, plus la langue figée.
CREATE OR REPLACE FUNCTION public.outbox_frozen_columns() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.kind IS DISTINCT FROM OLD.kind
     OR (OLD.message_id IS NOT NULL AND NEW.message_id IS DISTINCT FROM OLD.message_id)
     OR (OLD.recipient IS NOT NULL AND NEW.recipient IS DISTINCT FROM OLD.recipient
         AND NOT (NEW.recipient = 'erased@invalid'
                  AND (current_user = 'migrator' OR public.message_of_erased(OLD.message_id)))) THEN
    RAISE EXCEPTION 'outbox : genre, message et destinataire ne se modifient pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF NEW.signatures IS DISTINCT FROM OLD.signatures OR NEW.tool_name IS DISTINCT FROM OLD.tool_name
     OR NEW.language IS DISTINCT FROM OLD.language THEN
    RAISE EXCEPTION 'outbox : la signature, le nom et la langue d''une réponse ne se modifient pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  -- Règle de 0064, reprise telle quelle.
  IF OLD.held_at IS NOT NULL
     AND (NEW.held_at IS DISTINCT FROM OLD.held_at OR NEW.cancelled_at IS DISTINCT FROM OLD.cancelled_at) THEN
    RAISE EXCEPTION 'outbox : une réponse retenue ne repart pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
