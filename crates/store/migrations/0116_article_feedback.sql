-- P4-T2c — « Cette page vous a-t-elle aidé ? » (SPEC F-HC-3) : avis anonymes. Ni IP, ni empreinte, ni navigateur, ni
-- référent. Le commentaire, en clair comme les notes et les messages, peut nommer quelqu'un : effacé après 180 jours, et
-- au-delà de 100 000 avis le plus ancien part (`domain::limits::ARTICLE_FEEDBACK_*`). L'identifiant croît : il sert au
-- plafond et à l'ordre.
CREATE TABLE public.article_feedback (
  id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  article_id      uuid NOT NULL,
  version_number  integer NOT NULL,
  locale          text NOT NULL,
  useful          boolean NOT NULL,
  comment         text CHECK (char_length(comment) BETWEEN 1 AND 500),
  created_at      timestamptz NOT NULL,
  FOREIGN KEY (article_id, version_number) REFERENCES public.article_versions (article_id, number)
);
CREATE INDEX article_feedback_article ON public.article_feedback (article_id, id);
CREATE INDEX article_feedback_created ON public.article_feedback (created_at);

ALTER TABLE public.article_feedback OWNER TO migrator;

-- app_rw : un avis s'ajoute, se lit et s'efface, jamais ne se modifie. app_ro : rien.
GRANT SELECT, INSERT, DELETE ON public.article_feedback TO app_rw;
