-- P1-T21f6 — Captures d'écran d'une réponse type (SPEC F-MACRO-7), dans la bibliothèque d'images commune au centre d'aide
-- et au bot (0107) : seule la copie PNG faite par `render` est gardée. La clé étrangère interdit d'effacer une image tant
-- qu'une réponse la porte. Bornes de `domain::limits` : `RESPONSE_IMAGES_MAX`, `REPLY_FILES_TOTAL_MAX_BYTES`, vérifiées
-- sous le verrou de la réponse.
CREATE TABLE public.response_images (
  response_id uuid NOT NULL REFERENCES public.responses(id),
  image_id    uuid NOT NULL REFERENCES public.article_images(id),
  filename    text NOT NULL CHECK (length(filename) BETWEEN 1 AND 200),  -- nettoyé par `domain::attachment::FileName`
  PRIMARY KEY (response_id, image_id)
);
CREATE INDEX response_images_image ON public.response_images (image_id);
ALTER TABLE public.response_images OWNER TO migrator;
-- app_ro : rien, comme pour les images.
GRANT SELECT, INSERT, DELETE ON public.response_images TO app_rw;
