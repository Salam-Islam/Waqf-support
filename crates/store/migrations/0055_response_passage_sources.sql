-- P1-T21f4 (ADR 0022 point 4) — Source de chaque passage d'une traduction : le texte du passage de l'original qu'il
-- traduit, tel qu'il était quand une personne l'a validé ou écrit (geste sur un passage de la fiche). Absent (NULL) :
-- chaque passage traduit celui de même place dans la révision de l'original citée (révisions écrites d'un bloc, et
-- toutes celles d'avant cette migration). Migration « expand » : rien n'est réécrit.
-- Une chaîne vide : source inconnue (jamais à jour). Le nombre de sources égale celui des passages de la traduction,
-- vérifié par `store::responses` (le découpage est dans `domain`).
ALTER TABLE public.response_revisions
  ADD COLUMN body_sources text[],
  ADD COLUMN email_sources text[],
  ADD CONSTRAINT response_revisions_passage_sources_check
    CHECK ((body_sources IS NULL) = (email_sources IS NULL)
           AND (body_sources IS NULL OR origin_revision IS NOT NULL OR source_fr_revision IS NOT NULL)
           AND coalesce(cardinality(body_sources), 0) <= 20 AND coalesce(cardinality(email_sources), 0) <= 20
           AND array_position(body_sources, NULL) IS NULL AND array_position(email_sources, NULL) IS NULL);
