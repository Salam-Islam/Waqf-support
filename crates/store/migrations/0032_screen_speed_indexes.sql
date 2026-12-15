-- P2-T20 — Budget de vitesse des écrans : deux index que la mesure sur une année d'activité a montrés manquants.
--
-- 1. L'adresse d'un contact (liste, page d'une demande, envoi d'une réponse) se lit par `contact_id`. Sans index, chaque
--    ligne affichée relisait toute la table des adresses : le temps de tous les écrans grandissait avec le nombre de contacts.
-- 2. Le tri « récentes » de la liste suit `(updated_at DESC, id DESC)` dans un statut. Sans index, la vue *Résolues*
--    triait toutes les demandes résolues à chaque page.

CREATE INDEX contact_emails_contact_id_idx ON public.contact_emails (contact_id);
CREATE INDEX conversations_status_updated_at_id_idx ON public.conversations (status, updated_at DESC, id DESC);
