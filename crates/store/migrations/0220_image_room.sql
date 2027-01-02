-- P2-T58 — Place des images gardées (centre d'aide, bot, réponses types, logo), réglable à l'écran : en tout, et par personne hors
-- articles et bot. Bornes de `domain::service_settings::ImageRoom`. Le poids total reste une protection, dans `domain::limits`.
ALTER TABLE public.service_settings
  ADD COLUMN images_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN library_images integer NOT NULL DEFAULT 1000 CHECK (library_images BETWEEN 100 AND 3000),
  ADD COLUMN person_images integer NOT NULL DEFAULT 100 CHECK (person_images BETWEEN 10 AND 3000);
GRANT UPDATE (images_version, library_images, person_images) ON public.service_settings TO app_rw;
