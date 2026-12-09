-- Audit du 9 déc. 2026 (G7) — Pouvoir effacer les traces email d'un contact. Avant : le brut d'un email refusé, doublon
-- ou en échec ne menait à personne, rien ne marquait un brut purgé, et les adresses figées de l'outbox (0026) ne
-- pouvaient être remplacées par personne. La durée de conservation du brut reste une décision du propriétaire (sans
-- limite aujourd'hui) : la raison `retention` est prête pour le jour où elle sera réglée.

-- Empreinte de l'adresse de l'expéditeur, en minuscules : SHA-256 de `lower(adresse)` en UTF-8, calculée par la base
-- à l'écriture (une seule normalisation). NULL si l'expéditeur est illisible, et pour les lignes d'avant cette migration.
-- Pas l'adresse elle-même ; une empreinte d'adresse reste une donnée pseudonyme : `app_ro` ne la lit pas.
ALTER TABLE public.inbound_outcomes ADD COLUMN sender_sha256 bytea
  CHECK (sender_sha256 IS NULL OR octet_length(sender_sha256) = 32);
CREATE INDEX ON public.inbound_outcomes (sender_sha256) WHERE sender_sha256 IS NOT NULL;

-- Brut purgé (fichier à supprimer ou supprimé). Le registre `inbound_emails` reste immuable et garde la ligne : elle
-- empêche qu'une relecture complète de la boîte ressuscite l'email. `app_rw` lit seulement (le brut purgé n'est plus
-- proposé au traitement) ; seule la procédure d'effacement, hors de l'application, écrit.
CREATE TABLE public.inbound_purges (
  inbound_id  uuid PRIMARY KEY REFERENCES public.inbound_emails(id),
  reason      text NOT NULL CHECK (reason IN ('erasure', 'retention')),
  purged_at   timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE public.inbound_purges OWNER TO migrator;
GRANT SELECT ON public.inbound_purges TO app_rw, app_ro;

-- Valeur d'effacement d'une adresse : garde la forme exigée par la colonne, et `.invalid` ne se remet jamais (RFC 2606).
-- Seul `migrator` (l'exploitation) peut l'écrire dans une adresse figée ; jamais l'application.
CREATE OR REPLACE FUNCTION public.outbox_frozen_columns() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.kind IS DISTINCT FROM OLD.kind
     OR (OLD.message_id IS NOT NULL AND NEW.message_id IS DISTINCT FROM OLD.message_id)
     OR (OLD.recipient IS NOT NULL AND NEW.recipient IS DISTINCT FROM OLD.recipient
         AND NOT (NEW.recipient = 'erased@invalid' AND current_user = 'migrator')) THEN
    RAISE EXCEPTION 'outbox : genre, message et destinataire ne se modifient pas' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;

-- Effacement des traces email d'un contact, à lancer par l'exploitation sous `migrator`, en une transaction :
--   SELECT encode(h, 'hex') FROM erase_mail_traces('<contact>') AS h;
-- Renvoie l'empreinte de chaque brut nouvellement purgé : le fichier `<blob_dir>/sha256/ab/cd/<empreinte>` est à
-- supprimer ensuite (aucune suppression de fichier depuis la base). Bruts concernés : ceux des conversations du contact,
-- ceux des messages qu'il a écrits ailleurs, et ceux dont l'expéditeur a l'une de ses adresses (vérifiées ou non).
-- À lancer application ARRÊTÉE (sinon un email reçu ou une réponse mise en file pendant l'appel lui échappe). Refus,
-- sans rien changer, si une réponse à ce contact est encore en file (la terminer ou l'annuler d'abord) ou si un brut
-- stocké attend encore son traitement (son expéditeur n'est pas encore connu : laisser l'application finir le lot).
-- Pièces jointes et copies PNG (fichiers à part, partagés par contenu) : non traitées ici. Le reste de la liste
-- d'effacement (fiche, textes, métadonnées, pièces jointes) est P2-T8b.
CREATE FUNCTION public.erase_mail_traces(p_contact uuid) RETURNS SETOF bytea
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_messages uuid[];
BEGIN
  -- Messages des conversations du contact, et ceux qu'il a écrits dans une autre.
  SELECT coalesce(array_agg(m.id), '{}') INTO v_messages FROM public.messages m
   WHERE m.author_contact_id = p_contact
      OR m.conversation_id IN (SELECT c.id FROM public.conversations c WHERE c.contact_id = p_contact);
  IF EXISTS (SELECT 1 FROM public.inbound_emails i WHERE i.status = 'stored'
              AND NOT EXISTS (SELECT 1 FROM public.inbound_outcomes o WHERE o.inbound_id = i.id)
              AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id)) THEN
    RAISE EXCEPTION 'email stocké pas encore traité : laisser l''application finir, puis l''arrêter avant l''effacement'
      USING ERRCODE = 'object_in_use';
  END IF;
  IF EXISTS (SELECT 1 FROM public.outbox o WHERE o.message_id = ANY (v_messages)
              AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL) THEN
    RAISE EXCEPTION 'réponse en file pour ce contact : la terminer ou l''annuler avant l''effacement'
      USING ERRCODE = 'object_in_use';
  END IF;
  UPDATE public.outbox SET recipient = 'erased@invalid', payload = '{}'
   WHERE message_id = ANY (v_messages) AND recipient IS DISTINCT FROM 'erased@invalid';
  UPDATE public.outbound_emails SET recipient = 'erased@invalid'
   WHERE message_id = ANY (v_messages) AND recipient <> 'erased@invalid';
  RETURN QUERY
  WITH senders AS (
    SELECT sha256(convert_to(lower(e.email::text), 'UTF8')) AS h FROM public.contact_emails e WHERE e.contact_id = p_contact
    UNION
    SELECT sha256(convert_to(lower(c.unverified_email::text), 'UTF8')) FROM public.contacts c
     WHERE c.id = p_contact AND c.unverified_email IS NOT NULL
  ), targets AS (
    SELECT i.id, i.raw_sha256 FROM public.inbound_emails i
     WHERE i.raw_sha256 IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id)
       AND (EXISTS (SELECT 1 FROM public.inbound_outcomes o
                     WHERE o.inbound_id = i.id
                       AND (o.message_id = ANY (v_messages) OR o.sender_sha256 IN (SELECT h FROM senders)))
            OR i.raw_sha256 IN (SELECT m.raw_blob_sha256 FROM public.messages m
                                 WHERE m.id = ANY (v_messages) AND m.raw_blob_sha256 IS NOT NULL))
  ), purged AS (
    INSERT INTO public.inbound_purges (inbound_id, reason) SELECT t.id, 'erasure' FROM targets t RETURNING inbound_id
  )
  SELECT t.raw_sha256 FROM targets t JOIN purged p ON p.inbound_id = t.id;
END $$;
ALTER FUNCTION public.erase_mail_traces(uuid) OWNER TO migrator;
REVOKE ALL ON FUNCTION public.erase_mail_traces(uuid) FROM PUBLIC;
