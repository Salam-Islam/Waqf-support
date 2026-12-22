-- P2-T10a — Marche parallèle : envoi coupé par boîte (EMAIL §4.6, OPERATIONS §2).
--
-- `mailboxes.send_mode` : `live` (les réponses partent, valeur de toute boîte existante) ou `parallel` (la boîte reçoit
-- et traite tout, l'équipe répond, mais aucune réponse ne part au public). Il se change par la commande du serveur
-- `app mailbox-send-mode`, qui écrit l'audit dans la même transaction : le rôle de l'application reçoit le droit sur
-- cette seule colonne (comme `agents.role` pour `app owner-add`, la règle tient au code : aucune route ne l'écrit). Les
-- serveurs, le secret et l'activation restent hors de sa portée (migration 0020).
ALTER TABLE public.mailboxes ADD COLUMN send_mode text NOT NULL DEFAULT 'live'
  CHECK (send_mode IN ('live', 'parallel'));
GRANT UPDATE (send_mode) ON public.mailboxes TO app_rw;

-- Réponse retenue : ni envoyée ni en échec. Le message passe en `held` ; sa ligne d'outbox est arrêtée sans envoi
-- (`cancelled_at`, donc jamais reprise par aucun chemin) et marquée `held_at` au même instant, pour la distinguer
-- d'une annulation par son auteur. Rien ne la remet en file : elle ne part jamais plus tard.
ALTER TYPE public.message_delivery ADD VALUE 'held';
ALTER TABLE public.outbox ADD COLUMN held_at timestamptz;
ALTER TABLE public.outbox ADD CONSTRAINT outbox_held_check
  CHECK (held_at IS NULL OR (cancelled_at IS NOT DISTINCT FROM held_at AND sent_at IS NULL AND dead_at IS NULL));
