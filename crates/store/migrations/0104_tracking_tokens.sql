-- P3-T1c — Jetons de suivi du formulaire de contact (SPEC F-WIDGET-4, SECURITY §4). Le jeton (128 bits) part dans l'accusé
-- de réception ; la base n'en garde que l'empreinte SHA-256. La ligne s'écrit avec la trace de la remise, avant l'envoi.
-- Aucune page ne le lit encore (P3-T3).
CREATE TABLE public.tracking_tokens (
  token_hash      bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),
  conversation_id uuid NOT NULL REFERENCES public.conversations(id) ON DELETE CASCADE,
  created_at      timestamptz NOT NULL,
  expires_at      timestamptz NOT NULL CHECK (expires_at > created_at),
  revoked_at      timestamptz
);
CREATE INDEX tracking_tokens_conversation_idx ON public.tracking_tokens (conversation_id);
-- Un seul lien vaut par demande : un nouvel essai d'envoi révoque le précédent.
CREATE UNIQUE INDEX tracking_tokens_one_live ON public.tracking_tokens (conversation_id) WHERE revoked_at IS NULL;

ALTER TABLE public.tracking_tokens OWNER TO migrator;

-- app_rw : inscrire, lire, révoquer ; ni changer l'échéance ou la demande d'un jeton, ni le supprimer. Rien pour app_ro.
GRANT SELECT, INSERT, UPDATE (revoked_at) ON public.tracking_tokens TO app_rw;

-- Une révocation est définitive, pour tout rôle : un lien ne revit jamais.
CREATE FUNCTION public.tracking_revoked_for_good() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  RAISE EXCEPTION 'jeton de suivi déjà révoqué' USING ERRCODE = 'check_violation';
END $$;
ALTER FUNCTION public.tracking_revoked_for_good() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.tracking_revoked_for_good() FROM PUBLIC;
CREATE TRIGGER tracking_tokens_revoked_for_good BEFORE UPDATE ON public.tracking_tokens
  FOR EACH ROW WHEN (OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS DISTINCT FROM OLD.revoked_at)
  EXECUTE FUNCTION public.tracking_revoked_for_good();

-- Liste d'effacement RGPD : dans la transaction qui marque un contact effacé, les liens de ses demandes sont révoqués.
CREATE FUNCTION public.revoke_tracking_of_erased() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  UPDATE public.tracking_tokens t SET revoked_at = NEW.erased_at
    FROM public.conversations c WHERE c.id = t.conversation_id AND c.contact_id = NEW.id AND t.revoked_at IS NULL;
  RETURN NULL;
END $$;
ALTER FUNCTION public.revoke_tracking_of_erased() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.revoke_tracking_of_erased() FROM PUBLIC;
CREATE TRIGGER contacts_erased_revoke_tracking AFTER UPDATE OF erased_at ON public.contacts
  FOR EACH ROW WHEN (OLD.erased_at IS NULL AND NEW.erased_at IS NOT NULL)
  EXECUTE FUNCTION public.revoke_tracking_of_erased();
