-- P2-T18 — Empreinte de l'audit hors serveur. Chaque jour, l'outil envoie hors du serveur le numéro et l'empreinte de
-- la dernière ligne du journal d'audit. Cette table est le relevé de ce qui est parti : une ligne par envoi réussi.
-- Elle sert à savoir quand le prochain envoi est dû, et à vérifier que le journal porte encore, à l'identique, chaque
-- ligne dont l'empreinte est partie. La preuve elle-même est hors du serveur (les emails reçus) : ce relevé n'est qu'un
-- indice de plus. Qui peut réécrire le journal (superutilisateur, accès au disque) peut aussi réécrire ce relevé ; et le
-- rôle de l'application peut y ajouter une ligne fausse. Un écart dit donc « journal retouché ou relevé faussé », et
-- l'absence d'écart ne prouve rien : seuls les emails reçus tranchent.
-- Aucune donnée personnelle : un numéro de ligne, une empreinte, une heure.

CREATE TABLE public.audit_anchors (
  id       uuid PRIMARY KEY DEFAULT uuidv7(),
  seq      bigint NOT NULL CHECK (seq > 0),
  hash     bytea NOT NULL CHECK (octet_length(hash) = 32),
  sent_at  timestamptz NOT NULL
);
ALTER TABLE public.audit_anchors OWNER TO migrator;
CREATE INDEX ON public.audit_anchors (sent_at);

-- Une ligne datée du futur ferait croire qu'un envoi vient d'avoir lieu et retarderait les suivants : refusée au-delà
-- d'un jour d'avance sur l'horloge de la base (la marge couvre un écart d'horloge entre l'application et la base).
CREATE FUNCTION public.audit_anchor_not_in_future() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.sent_at > pg_catalog.now() + interval '1 day' THEN
    RAISE EXCEPTION 'empreinte datée du futur' USING ERRCODE = 'check_violation';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.audit_anchor_not_in_future() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.audit_anchor_not_in_future() FROM PUBLIC;
CREATE TRIGGER audit_anchor_not_in_future BEFORE INSERT ON public.audit_anchors
  FOR EACH ROW EXECUTE FUNCTION public.audit_anchor_not_in_future();

-- L'application ajoute et relit ; elle ne modifie ni ne supprime (une ligne par jour : la table reste petite).
GRANT SELECT ON public.audit_anchors TO app_rw, app_ro;
GRANT INSERT (seq, hash, sent_at) ON public.audit_anchors TO app_rw;
