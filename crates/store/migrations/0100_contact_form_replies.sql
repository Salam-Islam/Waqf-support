-- P3-T1b — Formulaire de contact : réponses déjà données (en-tête `Idempotency-Key`). Une relance avec la même clé et la
-- même demande, dans les 24 heures (`limits::IDEMPOTENCY_KEEP`), retrouve la demande créée au lieu d'en créer une autre ;
-- la même clé avec une autre demande est refusée. La ligne s'écrit dans la transaction qui crée la demande.
-- Aucune donnée personnelle : l'empreinte de la demande est salée par la clé, tirée au hasard par le navigateur et dont
-- la base ne garde que l'empreinte. Une adresse devinée ne se vérifie donc pas avec cette table, et l'effacement d'un
-- contact n'a rien à y faire.
CREATE TABLE public.contact_form_replies (
  key_sha256      bytea PRIMARY KEY CHECK (octet_length(key_sha256) = 32),
  request_sha256  bytea NOT NULL CHECK (octet_length(request_sha256) = 32),
  conversation_id uuid NOT NULL REFERENCES public.conversations(id),
  expires_at      timestamptz NOT NULL
);
CREATE INDEX contact_form_replies_expires_at_idx ON public.contact_form_replies (expires_at);

ALTER TABLE public.contact_form_replies OWNER TO migrator;

-- app_rw : inscrire, lire et oublier les réponses échues ; jamais modifier. Rien pour app_ro.
GRANT SELECT, INSERT, DELETE ON public.contact_form_replies TO app_rw;
