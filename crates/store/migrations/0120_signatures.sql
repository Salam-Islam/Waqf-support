-- P2-T32b (SPEC F-MAIL-OUT-3) — Signature de l'équipe, par langue, sous le nom de l'agent. NULL : le nom de l'outil,
-- comme avant. Les règles sont celles de `domain::signature` : ni contrôle (hors saut de ligne) ni marque
-- bidirectionnelle, aucune ligne vide ni espace aux bords, 4 lignes et 300 caractères au plus.
CREATE DOMAIN public.signature_text AS text CHECK (
  char_length(VALUE) BETWEEN 1 AND 300
  AND char_length(VALUE) - char_length(replace(VALUE, E'\n', '')) <= 3
  AND VALUE !~ '[\u0001-\u0009\u000B-\u001F\u007F-\u009F\u2028-\u202E\u2066-\u2069]'
  AND VALUE !~ '(^|\n)($|\n|[ \u00A0\u1680\u2000-\u200A\u202F\u205F\u3000])'
  AND VALUE !~ '[ \u00A0\u1680\u2000-\u200A\u202F\u205F\u3000]($|\n)');
ALTER DOMAIN public.signature_text OWNER TO migrator;

ALTER TABLE public.service_settings
  ADD COLUMN signature_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN signature_fr public.signature_text,
  ADD COLUMN signature_ar public.signature_text,
  ADD COLUMN signature_en public.signature_text;
GRANT UPDATE (signature_version, signature_fr, signature_ar, signature_en) ON public.service_settings TO app_rw;

-- Les signatures (français, arabe, anglais) figées à la mise en file d'une réponse : chaque essai et la copie dans
-- « Envoyés » composent le même corps, quel que soit le réglage du moment. NULL : ligne d'avant, ou autre genre.
ALTER TABLE public.outbox ADD COLUMN signatures text[];

-- Règle de 0091, plus les signatures figées.
CREATE OR REPLACE FUNCTION public.outbox_frozen_columns() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.kind IS DISTINCT FROM OLD.kind
     OR (OLD.message_id IS NOT NULL AND NEW.message_id IS DISTINCT FROM OLD.message_id)
     OR (OLD.recipient IS NOT NULL AND NEW.recipient IS DISTINCT FROM OLD.recipient
         AND NOT (NEW.recipient = 'erased@invalid'
                  AND (current_user = 'migrator' OR public.message_of_erased(OLD.message_id)))) THEN
    RAISE EXCEPTION 'outbox : genre, message et destinataire ne se modifient pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF NEW.signatures IS DISTINCT FROM OLD.signatures THEN
    RAISE EXCEPTION 'outbox : la signature d''une réponse ne se modifie pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  -- Règle de 0064, reprise telle quelle.
  IF OLD.held_at IS NOT NULL
     AND (NEW.held_at IS DISTINCT FROM OLD.held_at OR NEW.cancelled_at IS DISTINCT FROM OLD.cancelled_at) THEN
    RAISE EXCEPTION 'outbox : une réponse retenue ne repart pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
