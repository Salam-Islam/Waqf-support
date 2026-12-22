-- P2-T10a — Marche parallèle : envoi coupé par boîte (EMAIL §4.6, OPERATIONS §2).
--
-- `mailboxes.send_mode` : `live` (les réponses partent, valeur de toute boîte existante) ou `parallel` (la boîte reçoit
-- et traite tout, l'équipe répond, mais aucune réponse ne part au public). Il se change par la commande du serveur
-- `app mailbox-send-mode`, qui écrit l'audit dans la même transaction : le rôle de l'application reçoit le droit sur
-- cette seule colonne (comme `agents.role` pour `app owner-add`, la règle tient au code : aucune route ne l'écrit). Les
-- serveurs, le secret et l'activation restent hors de sa portée (migration 0020). Un web compromis pourrait rallumer
-- l'envoi d'une boîte, pas faire repartir une réponse retenue (déclencheurs plus bas).
ALTER TABLE public.mailboxes ADD COLUMN send_mode text NOT NULL DEFAULT 'live'
  CHECK (send_mode IN ('live', 'parallel'));
GRANT UPDATE (send_mode) ON public.mailboxes TO app_rw;

-- Réponse retenue : ni envoyée ni en échec. Le message passe en `held` ; sa ligne d'outbox est arrêtée sans envoi
-- (`cancelled_at`, donc jamais reprise par aucun chemin) et marquée `held_at` au même instant, pour la distinguer
-- d'une annulation par son auteur. Rien ne la remet en file : elle ne part jamais plus tard.
ALTER TYPE public.message_delivery ADD VALUE 'held';
ALTER TABLE public.outbox ADD COLUMN held_at timestamptz;
ALTER TABLE public.outbox ADD CONSTRAINT outbox_held_check
  CHECK (held_at IS NULL OR (cancelled_at IS NOT DISTINCT FROM held_at AND sent_at IS NULL AND dead_at IS NULL));

-- Une retenue est définitive, même pour le rôle de l'application (web compromis) : une fois `held_at` posé, ni lui ni
-- `cancelled_at` ne changent plus (la ligne n'est jamais reprise), et un message `held` ne quitte plus cet état (aucun
-- chemin d'envoi ne prend un message qui n'est pas `queued`). Le rôle de l'application peut encore rallumer l'envoi
-- d'une boîte et écrire de nouvelles lignes : il ne peut pas faire repartir une réponse retenue.
CREATE OR REPLACE FUNCTION public.outbox_frozen_columns() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.kind IS DISTINCT FROM OLD.kind
     OR (OLD.message_id IS NOT NULL AND NEW.message_id IS DISTINCT FROM OLD.message_id)
     OR (OLD.recipient IS NOT NULL AND NEW.recipient IS DISTINCT FROM OLD.recipient
         AND NOT (NEW.recipient = 'erased@invalid' AND current_user = 'migrator')) THEN
    RAISE EXCEPTION 'outbox : genre, message et destinataire ne se modifient pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF OLD.held_at IS NOT NULL
     AND (NEW.held_at IS DISTINCT FROM OLD.held_at OR NEW.cancelled_at IS DISTINCT FROM OLD.cancelled_at) THEN
    RAISE EXCEPTION 'outbox : une réponse retenue ne repart pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;

CREATE FUNCTION public.messages_held_is_final() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF OLD.delivery = 'held' AND NEW.delivery IS DISTINCT FROM OLD.delivery THEN
    RAISE EXCEPTION 'messages : une réponse retenue le reste' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.messages_held_is_final() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.messages_held_is_final() FROM PUBLIC;
CREATE TRIGGER messages_held_is_final BEFORE UPDATE OF delivery ON public.messages
  FOR EACH ROW EXECUTE FUNCTION public.messages_held_is_final();
