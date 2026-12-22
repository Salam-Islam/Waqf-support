-- P2-T8b1-suite — Suites de la relecture de sécurité de la PR 299 (effacement d'un contact, migration 0091).
--
-- 1. Plusieurs fiches d'une même personne : un email dont DMARC échoue ouvre un contact sans adresse vérifiée, avec
--    l'adresse annoncée (`unverified_email`, `email_meta.from_address`). Effacer la personne efface aussi ces fiches
--    « ombres » ; une autre fiche liée qui a ses propres adresses vérifiées fait refuser l'effacement (l'administrateur
--    l'efface à part s'il s'agit de la même personne).
-- 2. Bruts de la boîte IMAP : l'empreinte de chaque brut purgé par un effacement est gardée (`erased_raws`) et copiée
--    dans la liste hors base. Un email relu dans la boîte avec la même empreinte (relève reprise après une restauration)
--    est purgé dès son enregistrement : il n'est jamais traité et ne ressuscite personne.

-- 1. Fiches liées, de la plus petite à la plus grande : `shadow` vrai pour une fiche sans adresse vérifiée.
CREATE FUNCTION public.linked_contacts(p_contact uuid) RETURNS TABLE (id uuid, shadow boolean) LANGUAGE sql STABLE
  SET search_path = pg_catalog, pg_temp AS $$
  WITH addresses AS (
    SELECT lower(email::text) AS address FROM public.contact_emails WHERE contact_id = p_contact
    UNION
    SELECT lower(unverified_email::text) FROM public.contacts WHERE id = p_contact AND unverified_email IS NOT NULL
  )
  SELECT c.id, NOT EXISTS (SELECT 1 FROM public.contact_emails o WHERE o.contact_id = c.id)
    FROM public.contacts c
   WHERE c.id <> p_contact AND c.erased_at IS NULL
     AND (lower(c.unverified_email::text) IN (SELECT address FROM addresses)
          OR EXISTS (SELECT 1 FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
                      WHERE m.author_contact_id = c.id AND lower(e.from_address::text) IN (SELECT address FROM addresses)))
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
    SELECT raw_sha256 FROM public.inbound_emails WHERE id = NEW.inbound_id AND raw_sha256 IS NOT NULL
    ON CONFLICT (raw_sha256) DO NOTHING;
  RETURN NULL;
END $$;
ALTER FUNCTION public.erased_raw_recorded() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erased_raw_recorded() FROM PUBLIC;
CREATE TRIGGER inbound_purges_erased_raw AFTER INSERT ON public.inbound_purges
  FOR EACH ROW WHEN (NEW.reason = 'erasure') EXECUTE FUNCTION public.erased_raw_recorded();

-- Un brut enregistré (ou une empreinte rejouée) dont l'empreinte est effacée : purgé, et son fichier mis de côté
-- pour la tâche `effacement`.
CREATE FUNCTION public.erased_raw_purged() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM public.erased_raws WHERE raw_sha256 = NEW.raw_sha256) THEN
    RETURN NULL;
  END IF;
  WITH purged AS (
    INSERT INTO public.inbound_purges (inbound_id, reason)
      SELECT i.id, 'erasure' FROM public.inbound_emails i
       WHERE i.raw_sha256 = NEW.raw_sha256
         AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id)
      RETURNING inbound_id
  )
  INSERT INTO public.erasure_blobs (blob_sha256, queued_at)
    SELECT NEW.raw_sha256, now() WHERE EXISTS (SELECT 1 FROM purged)
    ON CONFLICT (blob_sha256) DO NOTHING;
  RETURN NULL;
END $$;
ALTER FUNCTION public.erased_raw_purged() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erased_raw_purged() FROM PUBLIC;
CREATE TRIGGER inbound_emails_erased_raw AFTER INSERT OR UPDATE OF raw_sha256 ON public.inbound_emails
  FOR EACH ROW WHEN (NEW.raw_sha256 IS NOT NULL) EXECUTE FUNCTION public.erased_raw_purged();
CREATE TRIGGER erased_raws_purge AFTER INSERT ON public.erased_raws
  FOR EACH ROW EXECUTE FUNCTION public.erased_raw_purged();
