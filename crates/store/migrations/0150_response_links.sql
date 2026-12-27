-- P5-T9a — Une réponse du bot cite jusqu'à dix liens (BOT §4), au lieu de trois : une réponse qui guide vers plusieurs
-- vidéos se coupait en parties. Le texte d'email reste à trois. Mêmes nombres que `RESPONSE_LINKS_MAX` et
-- `RESPONSE_EMAIL_LINKS_MAX` de `domain::limits`. Les lignes déjà écrites, à trois liens au plus, respectent les deux.
CREATE OR REPLACE FUNCTION public.response_links_ok(links jsonb) RETURNS boolean
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
  RETURN CASE WHEN jsonb_typeof(links) = 'array' THEN jsonb_array_length(links) <= 10 AND NOT EXISTS (
    SELECT 1 FROM jsonb_array_elements(links) e
    WHERE CASE WHEN jsonb_typeof(e) = 'object' THEN e - 'host' - 'path' <> '{}'::jsonb
      OR jsonb_typeof(e->'host') IS DISTINCT FROM 'string' OR jsonb_typeof(e->'path') IS DISTINCT FROM 'string'
      ELSE true END) ELSE false END;

ALTER TABLE public.response_revisions ADD CONSTRAINT response_revisions_email_links_max
  CHECK (CASE WHEN jsonb_typeof(email_links) = 'array' THEN jsonb_array_length(email_links) <= 3 ELSE email_links IS NULL END);
