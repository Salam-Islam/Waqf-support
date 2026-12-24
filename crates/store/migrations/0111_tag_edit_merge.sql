-- P2-T26a — Étiquettes modifiées et fusionnées (F-COLLAB-3, D6). `version` refuse une modification partie d'une page
-- périmée ; `merged_into` désigne l'étiquette qui a reçu les demandes d'une étiquette fusionnée (elle reste archivée et
-- garde son nom dans les fils). Le slug et l'identifiant ne changent toujours jamais.
ALTER TABLE public.tags
  ADD COLUMN description text NOT NULL DEFAULT '' CHECK (char_length(description) <= 300 AND description !~ '[[:cntrl:]]'),
  ADD COLUMN version bigint NOT NULL DEFAULT 1,
  ADD COLUMN merged_into uuid REFERENCES public.tags(id),
  ADD CONSTRAINT tags_merged_archived CHECK (merged_into IS NULL OR (archived_at IS NOT NULL AND merged_into <> id));

GRANT UPDATE (label, color, description, version, merged_into) ON public.tags TO app_rw;
