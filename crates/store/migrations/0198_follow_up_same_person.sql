-- P1-T24 (F-COLLAB-6, ADR 0028)
-- La suite d'une demande fermée revient à qui la suivait, s'il est présent ; décoché, elle se donne comme une demande nouvelle.
ALTER TABLE public.service_settings ADD COLUMN follow_up_same_person boolean NOT NULL DEFAULT true;
GRANT UPDATE (follow_up_same_person) ON public.service_settings TO app_rw;
