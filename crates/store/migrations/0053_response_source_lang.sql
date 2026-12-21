-- P1-T21f2 (ADR 0022) — Langue d'origine par réponse : l'original n'est plus forcément le français.
-- Migration « expand » (OPERATIONS §2) : rien n'est renommé, retiré ni réécrit ; l'image précédente continue de lire et
-- d'écrire `source_fr_revision`. Les réponses existantes gardent le français.
ALTER TABLE public.responses
  ADD COLUMN source_lang text NOT NULL DEFAULT 'fr' CHECK (source_lang ~ '^[a-z]{2,3}$');

-- Une traduction écrite à partir de cette version nomme la langue et la révision de l'original qu'elle traduit
-- (`origin_lang`, `origin_revision`, ensemble, jamais la langue de la révision elle-même) ; une révision plus ancienne
-- garde `source_fr_revision` (original français), lue comme (`fr`, `source_fr_revision`). Jamais les deux à la fois.
-- Que la langue citée soit l'original en vigueur et la révision sa dernière est vérifié par `store::responses`, sous le
-- verrou de la réponse.
ALTER TABLE public.response_revisions
  ADD COLUMN origin_lang text,
  ADD COLUMN origin_revision integer,
  ADD CONSTRAINT response_revisions_origin_check
    CHECK ((origin_lang IS NULL) = (origin_revision IS NULL) AND origin_lang IS DISTINCT FROM lang
           AND (origin_revision IS NULL OR source_fr_revision IS NULL)),
  ADD CONSTRAINT response_revisions_origin_fkey FOREIGN KEY (response_id, origin_lang, origin_revision)
    REFERENCES public.response_revisions (response_id, lang, revision);

-- L'original peut être dans une autre langue que le français : seule la partie « le français ne cite pas le français »
-- de l'ancienne règle reste.
ALTER TABLE public.response_revisions DROP CONSTRAINT response_revisions_check1;
ALTER TABLE public.response_revisions
  ADD CONSTRAINT response_revisions_fr_source_check CHECK (lang <> 'fr' OR source_fr_revision IS NULL);
