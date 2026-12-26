-- P5-T5d — Signalements d'un texte du bot (SPEC F-BOT-8, BOT §13) : un membre de l'équipe dit ce qui ne va pas dans un bloc, un
-- rédacteur dit ce qu'il en a fait. Le numéro d'un bloc ne sert jamais deux fois : il suffit à le retrouver, même déplacé.
-- Nombre de signalements ouverts : `domain::limits`, vérifié sous verrou par le code.
CREATE TABLE public.bot_reports (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  block      bigint NOT NULL CHECK (block BETWEEN 1 AND 4294967295),
  -- Version que la personne avait sous les yeux ; vide : les changements en attente.
  version    bigint REFERENCES public.bot_versions(number),
  reason     text NOT NULL CHECK (reason IN ('outdated', 'no_answer', 'translation')),
  lang       text CHECK (lang ~ '^[a-z]{2,3}$'),
  comment    text CHECK (comment <> '' AND char_length(comment) <= 500),
  author_id  uuid NOT NULL REFERENCES public.agents(id),
  created_at timestamptz NOT NULL,
  outcome    text CHECK (outcome IN ('fixed', 'up_to_date', 'duplicate', 'intended')),
  settled_by uuid REFERENCES public.agents(id),
  settled_at timestamptz,
  CHECK ((reason = 'translation') = (lang IS NOT NULL)),
  CHECK (num_nulls(outcome, settled_by, settled_at) IN (0, 3))
);
-- La même personne ne signale pas deux fois la même chose tant que personne n'y a répondu (double clic compris).
CREATE UNIQUE INDEX bot_reports_once ON public.bot_reports (block, author_id, reason, lang) NULLS NOT DISTINCT WHERE outcome IS NULL;
CREATE INDEX bot_reports_settled ON public.bot_reports (settled_at) WHERE outcome IS NOT NULL;
ALTER TABLE public.bot_reports OWNER TO migrator;
-- app_ro : aucun droit, un commentaire est un texte libre.
GRANT SELECT, INSERT, DELETE, UPDATE (outcome, settled_by, settled_at) ON public.bot_reports TO app_rw;
