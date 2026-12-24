-- P2-T26b (F-COLLAB-3) — Propositions d'étiquettes EN ATTENTE : accepter, refuser ou retirer supprime la ligne, l'audit
-- garde qui a fait quoi. Un agent n'est jamais supprimé (il se désactive) : la clé étrangère ne bloque rien. Mêmes
-- règles de libellé que `tags` (0019) ; les bornes de nombre sont `domain::limits`, vérifiées sous verrou par le code.
CREATE TABLE public.tag_proposals (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  proposed_by uuid NOT NULL REFERENCES public.agents(id),
  label_fr    text NOT NULL CHECK (label_fr ~ '^[^[:cntrl:]]{1,60}$'),
  label_ar    text NOT NULL CHECK (label_ar ~ '^[^[:cntrl:]]{1,60}$'),
  label_en    text NOT NULL CHECK (label_en ~ '^[^[:cntrl:]]{1,60}$'),
  created_at  timestamptz NOT NULL
);

ALTER TABLE public.tag_proposals OWNER TO migrator;

GRANT SELECT, INSERT, DELETE ON public.tag_proposals TO app_rw;
GRANT SELECT ON public.tag_proposals TO app_ro;
