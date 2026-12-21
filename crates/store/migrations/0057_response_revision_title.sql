-- P1-T21f5 (ADR 0022 point 7) — Titre par langue, facultatif : NULL = le titre de l'original (`responses.title`).
-- Mêmes règles que `responses.title`. Migration « expand » : rien n'est réécrit.
ALTER TABLE public.response_revisions
  ADD COLUMN title text CHECK (title IS NULL OR (char_length(title) BETWEEN 1 AND 80 AND title = btrim(title)
                                                 AND title !~ '[[:cntrl:]]'));
