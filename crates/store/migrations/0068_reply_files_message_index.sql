-- P1-T7d3 — Fichiers envoyés affichés sous leur réponse (SPEC F-MAIL-OUT-7). La page d'une demande lit, à chaque
-- ouverture, les fichiers des messages affichés (`message_id = ANY(...)`, avec les pièces jointes reçues, en une seule
-- requête) : cet index évite de parcourir tous les fichiers jamais envoyés. Il sert aussi l'effacement en cascade d'un
-- message. Partiel : un fichier de brouillon (`message_id` NULL) est déjà servi par `reply_files_draft`.
-- Créé dans la transaction de la migration : bloque les écritures de la table le temps de sa construction, jamais les
-- lectures (OPERATIONS §2) ; la table est petite (5 fichiers au plus par réponse).
CREATE INDEX reply_files_message ON public.reply_files (message_id) WHERE message_id IS NOT NULL;
