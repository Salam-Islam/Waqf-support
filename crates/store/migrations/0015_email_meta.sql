-- P1-T5b — Message reçu par email (DATA_MODEL `email_meta`, EMAIL §2 étapes 3 à 9) et issue du traitement de chaque
-- email stocké (`inbound_outcomes`). Le registre `inbound_emails` reste immuable : l'issue s'y ajoute, une seule fois.

CREATE TABLE public.email_meta (
  message_id_pk    uuid PRIMARY KEY REFERENCES public.messages(id) ON DELETE CASCADE,
  rfc_message_id   text CHECK (length(rfc_message_id) <= 998),
  -- Idempotence (F-MAIL-IN-3, INV-6) : SHA-256 de la clé (Message-ID normalisé + From, ou brut sans Message-ID).
  message_id_hash  bytea NOT NULL UNIQUE CHECK (octet_length(message_id_hash) = 32),
  raw_sha256       bytea NOT NULL UNIQUE CHECK (octet_length(raw_sha256) = 32),
  in_reply_to      text CHECK (length(in_reply_to) <= 998),
  references_ids   text[] NOT NULL DEFAULT '{}' CHECK (cardinality(references_ids) <= 100),
  -- Expéditeur brut tel que reçu (EMAIL §2bis) ; vide s'il manque.
  from_address     citext NOT NULL CHECK (length(from_address) <= 998),
  to_addresses     citext[] NOT NULL DEFAULT '{}' CHECK (cardinality(to_addresses) <= 100),
  auth_results     jsonb NOT NULL,
  suspicion        text[] NOT NULL DEFAULT '{}'
                   CHECK (suspicion <@ ARRAY['dmarc_not_pass', 'ambiguous_from', 'display_name_impersonation']::text[]),
  sender_mismatch  boolean NOT NULL DEFAULT false,
  category         text NOT NULL CHECK (category IN ('human', 'auto_reply_header', 'auto_reply_subject', 'bulk', 'bounce',
                                                     'read_receipt', 'spam', 'loop')),
  from_junk        boolean NOT NULL DEFAULT false,
  received_at      timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE public.email_meta OWNER TO migrator;
CREATE INDEX ON public.email_meta USING gin (references_ids);
CREATE INDEX ON public.email_meta (rfc_message_id);
-- Décompte des boucles (même expéditeur sur une heure, P1-T4 D4).
CREATE INDEX ON public.email_meta (from_address, received_at);

-- Issue du traitement d'un email stocké : une seule par email (la clé primaire arbitre deux traitements concurrents).
CREATE TABLE public.inbound_outcomes (
  inbound_id     uuid PRIMARY KEY REFERENCES public.inbound_emails(id),
  outcome        text NOT NULL CHECK (outcome IN ('ingested', 'duplicate', 'refused', 'failed')),
  refuse_reason  text CHECK (refuse_reason IN ('mime_too_deep', 'too_many_parts', 'unparsable')),
  message_id     uuid REFERENCES public.messages(id),
  decided_at     timestamptz NOT NULL DEFAULT now(),
  CHECK ((outcome = 'refused') = (refuse_reason IS NOT NULL)),
  CHECK ((outcome = 'ingested') = (message_id IS NOT NULL))
);
ALTER TABLE public.inbound_outcomes OWNER TO migrator;

-- app_rw écrit une fois et lit ; jamais de modification ni de suppression (l'effacement RGPD vide email_meta en P2).
GRANT SELECT, INSERT ON public.email_meta, public.inbound_outcomes TO app_rw;
-- Rapports : issues et catégories, sans adresse, sujet ni Message-ID.
GRANT SELECT (inbound_id, outcome, refuse_reason, decided_at) ON public.inbound_outcomes TO app_ro;
GRANT SELECT (category, sender_mismatch, from_junk, received_at) ON public.email_meta TO app_ro;
