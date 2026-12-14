-- P2-T17 — Email canari. L'outil s'envoie un email par la vraie boîte du support (une « sonde ») et vérifie qu'il lui
-- revient : c'est la preuve de bout en bout que rien ne se perd (boîte, relève, traitement, base).
-- Une ligne par sonde envoyée. Le jeton de la sonde voyage dans le sujet de l'email ; la base n'en garde que
-- l'empreinte : lire cette table ne permet pas de fabriquer un email qui se ferait passer pour une sonde.
-- Aucune donnée personnelle : un identifiant de boîte, une empreinte, deux heures.

CREATE TABLE public.canary_probes (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  mailbox_id    uuid NOT NULL REFERENCES public.mailboxes(id),
  token_hash  bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
  sent_at       timestamptz NOT NULL,
  -- Posés ensemble par le traitement, quand l'email de la sonde est relevé : l'heure, et sa ligne du registre.
  seen_at       timestamptz,
  inbound_id    uuid UNIQUE REFERENCES public.inbound_emails(id),
  CHECK ((seen_at IS NULL) = (inbound_id IS NULL))
);
ALTER TABLE public.canary_probes OWNER TO migrator;
CREATE INDEX ON public.canary_probes (mailbox_id, sent_at);

-- Une sonde vue ne se modifie plus : ni « pas vue », ni vue par un autre email. Seul le rôle de l'application écrit ici.
CREATE FUNCTION public.canary_probe_seen_once() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF OLD.seen_at IS NOT NULL THEN
    RAISE EXCEPTION 'sonde déjà vue : elle ne se modifie plus' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.canary_probe_seen_once() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.canary_probe_seen_once() FROM PUBLIC;
CREATE TRIGGER canary_probe_seen_once BEFORE UPDATE ON public.canary_probes
  FOR EACH ROW EXECUTE FUNCTION public.canary_probe_seen_once();

-- app_rw inscrit une sonde jamais vue (trois colonnes), la marque vue (deux colonnes) et supprime les anciennes (table
-- bornée) ; la suppression vaut aussi pour une sonde vue.
GRANT SELECT, DELETE ON public.canary_probes TO app_rw;
GRANT INSERT (mailbox_id, token_hash, sent_at) ON public.canary_probes TO app_rw;
GRANT UPDATE (seen_at, inbound_id) ON public.canary_probes TO app_rw;
-- Rapports : les heures, sans l'empreinte.
GRANT SELECT (id, mailbox_id, sent_at, seen_at) ON public.canary_probes TO app_ro;

-- Issue d'un email reconnu comme une sonde : ni message ni conversation, donc rien dans la liste des agents.
ALTER TABLE public.inbound_outcomes DROP CONSTRAINT inbound_outcomes_outcome_check;
ALTER TABLE public.inbound_outcomes ADD CONSTRAINT inbound_outcomes_outcome_check
  CHECK (outcome IN ('ingested', 'duplicate', 'refused', 'failed', 'canary'));
