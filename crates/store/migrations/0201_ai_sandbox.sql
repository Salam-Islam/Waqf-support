-- P6-T7 (F-AI-SANDBOX, AC-AI-1) — Essais de l'IA : un administrateur tape une question inventée, la tâche `brouillons_ia` y répond comme à
-- une demande, et la page montre comment. Aucun lien avec une demande, un message ou un contact. Une ligne est aussi la file d'attente.
CREATE TABLE public.ai_sandbox (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  requested_by  uuid NOT NULL REFERENCES public.agents(id),
  requested_at  timestamptz NOT NULL,
  lang          text NOT NULL CHECK (lang ~ '^[a-z]{2,3}$'),
  question      text NOT NULL CHECK (char_length(question) BETWEEN 1 AND 2000), -- limits::AI_SANDBOX_QUESTION_MAX_CHARS
  started_at    timestamptz,
  finished_at   timestamptz,
  -- Comme `ai_runs` : le pire au départ, puis la dépense réelle, dans le même budget du jour.
  calls         integer NOT NULL DEFAULT 0 CHECK (calls >= 0),
  input_used    bigint NOT NULL DEFAULT 0 CHECK (input_used >= 0),
  output_used   bigint NOT NULL DEFAULT 0 CHECK (output_used >= 0),
  model         text CHECK (char_length(model) BETWEEN 1 AND 200),
  rules_version integer CHECK (rules_version > 0),
  proposal      text CHECK (proposal IN ('answer', 'question')),
  reason        text CHECK (reason IN ('prayer_time', 'religious', 'mosque_account', 'not_covered', 'unclear', 'unreadable',
                                       'refused', 'budget', 'unavailable', 'interrupted')),
  failed_check  smallint CHECK (failed_check BETWEEN 1 AND 99),       -- vérification qui a refusé la réponse (AI §4)
  masked        text,                                                -- la question telle que le modèle l'a lue
  question_cut  boolean NOT NULL DEFAULT false,
  body          text,                                                -- la réponse proposée
  raw           text,                                                -- la réponse du modèle, si elle est refusée
  cards         jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(cards) = 'array'), -- fiches lues, la meilleure d'abord
  CHECK (started_at IS NOT NULL OR finished_at IS NULL),
  CHECK (num_nonnulls(proposal, reason) = CASE WHEN finished_at IS NULL THEN 0 ELSE 1 END),
  CHECK ((body IS NULL) = (proposal IS NULL)),
  CHECK (num_nulls(model, rules_version) = CASE WHEN started_at IS NULL THEN 2 ELSE 0 END)
);
-- Un essai à la fois par personne.
CREATE UNIQUE INDEX ai_sandbox_open ON public.ai_sandbox (requested_by) WHERE finished_at IS NULL;
CREATE INDEX ai_sandbox_latest ON public.ai_sandbox (requested_by, requested_at DESC);
ALTER TABLE public.ai_sandbox OWNER TO migrator;
-- app_ro : aucun droit, la question est un texte libre.
GRANT SELECT, INSERT, DELETE, UPDATE (started_at, finished_at, calls, input_used, output_used, model, rules_version, proposal, reason,
  failed_check, masked, question_cut, body, raw, cards) ON public.ai_sandbox TO app_rw;
