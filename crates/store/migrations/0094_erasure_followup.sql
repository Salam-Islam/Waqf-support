-- P2-T8b1-suite — Suites des relectures de sécurité des PR 299 et 321 (effacement d'un contact, migration 0091).
--
-- 1. Plusieurs fiches d'une même personne : un email dont DMARC échoue ouvre un contact sans adresse vérifiée ; l'adresse
--    annoncée n'est que dans `email_meta.from_address`. Effacer une adresse efface aussi ces fiches « ombres ». Une
--    adresse annoncée ne prouve rien : une fiche liée qui a une adresse vérifiée, ou qui a aussi écrit sous une autre
--    adresse, n'est jamais effacée d'office ; l'effacement est refusé en la nommant.
-- 2. Bruts de la boîte IMAP : l'empreinte de chaque brut purgé par un effacement est gardée (`erased_raws`) et copiée
--    dans la liste hors base. Un email relu dans la boîte avec la même empreinte (relève reprise après une restauration)
--    est purgé dès son enregistrement : il n'est jamais traité et ne ressuscite personne.

-- 1. Fiches liées, de la plus petite à la plus grande : `shadow` vrai si la fiche n'a que des adresses de la personne, et
--    aucune vérifiée. Adresses de la personne : vérifiées, non vérifiée, et celles qu'annoncent ses messages (un
--    expéditeur illisible, sans « @ », ne relie personne). `search_path` sans `public` : l'égalité `citext` est nommée,
--    sinon elle distinguerait la casse et n'aurait pas d'index.
CREATE INDEX messages_author_contact_idx ON public.messages (author_contact_id) WHERE author_contact_id IS NOT NULL;
CREATE FUNCTION public.linked_contacts(p_contact uuid) RETURNS TABLE (id uuid, shadow boolean) LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  WITH addresses AS MATERIALIZED (
    SELECT email AS address FROM public.contact_emails WHERE contact_id = p_contact
    UNION
    SELECT unverified_email FROM public.contacts WHERE id = p_contact AND unverified_email IS NOT NULL
    UNION
    SELECT e.from_address FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
     WHERE m.author_contact_id = p_contact AND e.from_address::text LIKE '%@%'
  ), found AS (
    SELECT o.contact_id AS id FROM addresses a JOIN public.contact_emails o ON o.email OPERATOR(public.=) a.address
    UNION
    SELECT c.id FROM addresses a JOIN public.contacts c ON c.unverified_email OPERATOR(public.=) a.address
    UNION
    SELECT m.author_contact_id FROM addresses a JOIN public.email_meta e ON e.from_address OPERATOR(public.=) a.address
      JOIN public.messages m ON m.id = e.message_id_pk
  )
  SELECT c.id, NOT EXISTS (SELECT 1 FROM public.contact_emails o WHERE o.contact_id = c.id)
           AND NOT EXISTS (SELECT 1 FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
                            WHERE m.author_contact_id = c.id AND e.from_address::text <> ''
                              AND NOT EXISTS (SELECT 1 FROM addresses a WHERE a.address OPERATOR(public.=) e.from_address))
           AND (c.unverified_email IS NULL
                OR EXISTS (SELECT 1 FROM addresses a WHERE a.address OPERATOR(public.=) c.unverified_email))
    FROM found f JOIN public.contacts c ON c.id = f.id
   WHERE c.id <> p_contact AND c.erased_at IS NULL
   ORDER BY c.id
$$;
ALTER FUNCTION public.linked_contacts(uuid) OWNER TO migrator;
REVOKE ALL ON FUNCTION public.linked_contacts(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.linked_contacts(uuid) TO app_rw;

-- 2. Empreintes des bruts effacés. `listed_at` : copiée dans la liste hors base.
CREATE TABLE public.erased_raws (
  raw_sha256 bytea PRIMARY KEY CHECK (octet_length(raw_sha256) = 32),
  listed_at  timestamptz
);
CREATE INDEX erased_raws_unlisted ON public.erased_raws (raw_sha256) WHERE listed_at IS NULL;
ALTER TABLE public.erased_raws OWNER TO migrator;
GRANT SELECT, INSERT ON public.erased_raws TO app_rw;
GRANT UPDATE (listed_at) ON public.erased_raws TO app_rw;
-- Purges d'effacement d'avant cette migration (0027, 0091) : le registre a gardé l'empreinte de chaque brut.
INSERT INTO public.erased_raws (raw_sha256)
  SELECT i.raw_sha256 FROM public.inbound_purges p JOIN public.inbound_emails i ON i.id = p.inbound_id
   WHERE p.reason = 'erasure' AND i.raw_sha256 IS NOT NULL;

-- Inscrire une empreinte ouvre le droit de purger le brut (`inbound_of_erased`) : refusé à l'application si un message
-- vivant en vient, sinon elle viderait le brut d'un contact en service. Mêmes rôles exemptés que `erasure_guard` (0091).
CREATE FUNCTION public.erased_raw_guard() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF current_user <> 'migrator' AND NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND rolsuper)
     AND EXISTS (SELECT 1 FROM public.messages m WHERE m.raw_blob_sha256 = NEW.raw_sha256
                  AND NOT public.message_of_erased(m.id)) THEN
    RAISE EXCEPTION 'empreinte du message d''un contact en service' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.erased_raw_guard() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erased_raw_guard() FROM PUBLIC;
CREATE TRIGGER erased_raws_guard BEFORE INSERT ON public.erased_raws
  FOR EACH ROW EXECUTE FUNCTION public.erased_raw_guard();

-- Un brut dont l'empreinte est effacée se purge aussi par l'application (garde de 0091).
CREATE OR REPLACE FUNCTION public.inbound_of_erased(p_inbound uuid) RETURNS boolean LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  SELECT EXISTS (SELECT 1 FROM public.inbound_outcomes o WHERE o.inbound_id = p_inbound
                  AND (public.message_of_erased(o.message_id) OR public.erased_sender(o.sender_sha256)))
      OR EXISTS (SELECT 1 FROM public.inbound_emails i JOIN public.messages m ON m.raw_blob_sha256 = i.raw_sha256
                  WHERE i.id = p_inbound AND public.message_of_erased(m.id))
      OR EXISTS (SELECT 1 FROM public.inbound_emails i JOIN public.erased_raws r ON r.raw_sha256 = i.raw_sha256
                  WHERE i.id = p_inbound)
$$;

-- Chaque brut purgé par un effacement inscrit son empreinte.
CREATE FUNCTION public.erased_raw_recorded() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  INSERT INTO public.erased_raws (raw_sha256)
    SELECT i.raw_sha256 FROM public.inbound_emails i WHERE i.id = NEW.inbound_id AND i.raw_sha256 IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM public.erased_raws r WHERE r.raw_sha256 = i.raw_sha256)
    ON CONFLICT (raw_sha256) DO NOTHING;
  RETURN NULL;
END $$;
ALTER FUNCTION public.erased_raw_recorded() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erased_raw_recorded() FROM PUBLIC;
CREATE TRIGGER inbound_purges_erased_raw AFTER INSERT ON public.inbound_purges
  FOR EACH ROW WHEN (NEW.reason = 'erasure') EXECUTE FUNCTION public.erased_raw_recorded();

-- Un brut enregistré dont l'empreinte est effacée : purgé, et son fichier mis de côté pour la tâche `effacement`. Une
-- empreinte inscrite après l'email est rattrapée par cette tâche, à chaque passage (`store::erasure::sweep_raws`).
CREATE FUNCTION public.erased_raw_purged() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.erased_raws WHERE raw_sha256 = NEW.raw_sha256) THEN
    INSERT INTO public.inbound_purges (inbound_id, reason) VALUES (NEW.id, 'erasure');
    INSERT INTO public.erasure_blobs (blob_sha256, queued_at) VALUES (NEW.raw_sha256, now())
      ON CONFLICT (blob_sha256) DO NOTHING;
  END IF;
  RETURN NULL;
END $$;
ALTER FUNCTION public.erased_raw_purged() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erased_raw_purged() FROM PUBLIC;
-- Le nom compte : PostgreSQL lance les déclencheurs dans l'ordre alphabétique, et celui-ci doit passer après
-- `inbound_emails_queue` (0093), qui met l'email en file, pour que la purge l'en sorte.
CREATE TRIGGER inbound_emails_raw_erased AFTER INSERT ON public.inbound_emails
  FOR EACH ROW WHEN (NEW.raw_sha256 IS NOT NULL) EXECUTE FUNCTION public.erased_raw_purged();
