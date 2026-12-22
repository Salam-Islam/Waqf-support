-- P2-T6a — Chiffres de l'équipe (F-REPORT-1) : trois index pour que le calcul ne relise pas toute l'histoire.
--
-- Le calcul lit les demandes ouvertes dans la période ou depuis le début de la tendance (`created_at`), celles dont le
-- statut a changé depuis le début de la période (`status_since`), et les demandes liées à une demande résolue
-- (`previous_conversation_id`). Sans index, chacune de ces lectures parcourait toute la table : le temps du calcul
-- grandissait avec l'ancienneté de la base, pas avec la période montrée (AC-REPORT-7).

CREATE INDEX conversations_created_at_idx ON public.conversations (created_at);
CREATE INDEX conversations_status_since_idx ON public.conversations (status_since);
CREATE INDEX conversations_previous_idx ON public.conversations (previous_conversation_id)
  WHERE previous_conversation_id IS NOT NULL;
