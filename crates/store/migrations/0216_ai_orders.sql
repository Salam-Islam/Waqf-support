-- P1-T25b (F-INBOX-11) — Phrases de « Demander » lues par le modèle local : la dépense seulement, comptée dans le même budget du jour que
-- les brouillons. Ni la phrase, ni qui l'a tapée, ni ce que le modèle a choisi.
CREATE TABLE public.ai_orders (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  started_at    timestamptz NOT NULL,
  model         text NOT NULL CHECK (char_length(model) BETWEEN 1 AND 200),
  -- Comme `ai_runs` : le pire au départ, puis la dépense réelle ; une lecture coupée garde le pire.
  calls         integer NOT NULL CHECK (calls >= 0),
  input_used    bigint NOT NULL CHECK (input_used >= 0),
  output_used   bigint NOT NULL CHECK (output_used >= 0)
);
CREATE INDEX ai_orders_started ON public.ai_orders (started_at);
ALTER TABLE public.ai_orders OWNER TO migrator;
-- app_ro : aucun droit.
GRANT SELECT, INSERT, DELETE, UPDATE (calls, input_used, output_used) ON public.ai_orders TO app_rw;
