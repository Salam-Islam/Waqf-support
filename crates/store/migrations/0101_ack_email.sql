-- P1-T16a — Accusé de réception automatique (EMAIL §4.2, F-WIDGET-4). Le genre `ack_email` de l'outbox existe depuis 0002.
-- Une ligne `ack_email` vise l'email reçu (`message_id`) et porte son destinataire figé (`recipient`), déjà sur la liste
-- d'effacement RGPD (0091). Aucune colonne ni table de plus.
--
-- Au plus un accusé par adresse et par 24 h, tenu par la base : l'insertion d'un second est ignorée (0 ligne), comme un
-- `ON CONFLICT DO NOTHING`. Le verrou sur l'adresse fait attendre une insertion simultanée, qui relit ensuite les lignes
-- validées ; cette relecture n'existe qu'en READ COMMITTED (réglage de l'application), tout autre niveau est donc refusé.
-- Toute ligne compte, partie ou non (retenue, abandonnée, en échec) : au plus un essai par jour vers une adresse.
CREATE FUNCTION public.outbox_one_ack_per_day() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF current_setting('transaction_isolation') <> 'read committed' THEN
    RAISE EXCEPTION 'accusé : niveau d''isolation refusé' USING ERRCODE = 'invalid_transaction_state';
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('ack:' || lower(NEW.recipient), 0));
  IF EXISTS (SELECT 1 FROM public.outbox o WHERE o.kind = 'ack_email' AND lower(o.recipient) = lower(NEW.recipient)
              AND o.created_at > NEW.created_at - interval '24 hours'
              AND o.created_at < NEW.created_at + interval '24 hours') THEN
    RETURN NULL;
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.outbox_one_ack_per_day() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.outbox_one_ack_per_day() FROM PUBLIC;
CREATE TRIGGER outbox_one_ack_per_day BEFORE INSERT ON public.outbox
  FOR EACH ROW WHEN (NEW.kind = 'ack_email') EXECUTE FUNCTION public.outbox_one_ack_per_day();
-- Lu par ce contrôle et par la borne horaire (`limits::ACK_MAX_PER_HOUR`), qui garde ces deux lectures courtes.
CREATE INDEX outbox_acks ON public.outbox (created_at) WHERE kind = 'ack_email';
