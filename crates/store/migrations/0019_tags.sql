-- P1-T11b — Catalogue de tags et tags d'une conversation (DATA_MODEL « Tags », F-COLLAB-3).
-- Le catalogue est géré par les admins (la base ne distingue pas les rôles : la capacité `CanAdmin` est exigée par le code
-- et prouvée par la matrice de `domain::authz`). Un tag n'est jamais supprimé : il s'archive, et reste affiché sur les
-- conversations qui l'ont déjà. L'identifiant et le slug ne changent jamais.
CREATE TABLE public.tags (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  slug         text NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$'),
  -- Un libellé par langue, les trois obligatoires : 1 à 60 caractères, sans caractère de contrôle.
  label        jsonb NOT NULL CHECK (
    jsonb_typeof(label) = 'object'
    AND jsonb_exists_all(label, ARRAY['ar', 'en', 'fr']) AND label - 'ar' - 'en' - 'fr' = '{}'::jsonb
    AND label->>'fr' ~ '^[^[:cntrl:]]{1,60}$' AND label->>'ar' ~ '^[^[:cntrl:]]{1,60}$' AND label->>'en' ~ '^[^[:cntrl:]]{1,60}$'),
  color        text NOT NULL CHECK (color ~ '^#[0-9a-f]{6}$'),
  archived_at  timestamptz,
  created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE public.conversation_tags (
  conversation_id uuid NOT NULL REFERENCES public.conversations(id) ON DELETE CASCADE,
  tag_id          uuid NOT NULL REFERENCES public.tags(id),
  PRIMARY KEY (conversation_id, tag_id)  -- dernier rempart contre le doublon en cas de course
);

ALTER TABLE public.tags OWNER TO migrator;
ALTER TABLE public.conversation_tags OWNER TO migrator;

-- app_rw : le catalogue se lit, s'ajoute et s'archive (jamais de DELETE, ni changement d'identifiant ou de slug) ;
-- les tags d'une conversation s'ajoutent et se retirent. app_ro : lecture seule.
GRANT SELECT, INSERT ON public.tags TO app_rw;
GRANT UPDATE (archived_at) ON public.tags TO app_rw;
GRANT SELECT, INSERT, DELETE ON public.conversation_tags TO app_rw;
GRANT SELECT ON public.tags, public.conversation_tags TO app_ro;
