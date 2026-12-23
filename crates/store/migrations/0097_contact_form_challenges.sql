-- P3-T1a — Formulaire de contact (SPEC F-WIDGET-6) : défis de preuve de travail déjà utilisés. La clé primaire garantit
-- qu'un défi ne sert qu'une fois, même si deux demandes arrivent en même temps ou si l'application redémarre. La ligne
-- s'écrit dans la transaction qui crée la demande : si la création échoue, le défi reste utilisable.
-- Aucune donnée personnelle : un nombre tiré au hasard et une échéance, sans lien avec la demande.
CREATE TABLE public.contact_form_challenges (
  nonce      bytea PRIMARY KEY CHECK (octet_length(nonce) = 16),
  expires_at timestamptz NOT NULL
);
CREATE INDEX contact_form_challenges_expires_at_idx ON public.contact_form_challenges (expires_at);

ALTER TABLE public.contact_form_challenges OWNER TO migrator;

-- app_rw : inscrire, et oublier les défis échus depuis longtemps (`limits::WIDGET_SPENT_GRACE`) ; jamais modifier.
-- Rien pour app_ro.
GRANT SELECT, INSERT, DELETE ON public.contact_form_challenges TO app_rw;
