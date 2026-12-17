-- P5-T3b3b — Première version du bot (BOT §6) : elle seule a l'origine `first` (sans auteur, CHECK de 0040), elle seule
-- porte le numéro 1 ; la commande du serveur (`app bot-first-version`) la crée. Ce CHECK n'empêche que les versions sans
-- auteur : `app_rw` peut toujours écrire une version et déplacer le pointeur (fonction réservée prévue en P5-T3c).
ALTER TABLE public.bot_versions ADD CHECK ((origin = 'first') = (number = 1));
