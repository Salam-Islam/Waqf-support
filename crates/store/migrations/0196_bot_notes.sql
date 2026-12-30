-- P5-T7 — Notes de l'équipe sur les blocs du bot en préparation (BOT §16 et §17, ADR 0019 §3), une par bloc. Hors du contenu, comme
-- `bot_layout` : ni dans l'empreinte signée, ni dans l'historique des gestes, ni dans une version ; jamais montrées à un visiteur. Le
-- numéro d'un bloc ne sert jamais deux fois, sauf import, qui vide la table.
CREATE TABLE public.bot_notes (
  block bigint PRIMARY KEY CHECK (block BETWEEN 1 AND 4294967295),
  text  text NOT NULL CHECK (char_length(text) BETWEEN 1 AND 500)
);
ALTER TABLE public.bot_notes OWNER TO migrator;
GRANT SELECT, INSERT, DELETE, UPDATE (text) ON public.bot_notes TO app_rw;

-- Annuler ou rétablir un import garde l'empreinte de son fichier : lui seul change les numéros des blocs, et vide donc notes et places.
ALTER TABLE public.bot_draft_ops
  DROP CONSTRAINT bot_draft_ops_file,
  ADD CONSTRAINT bot_draft_ops_file CHECK (
    CASE WHEN gesture IN ('undo', 'redo') THEN true ELSE (gesture = 'import') = (file_digest IS NOT NULL) END);
