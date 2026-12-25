-- P4-T4c — Réponse groupée d'un bulletin (SPEC F-BULLETIN-3) : un message public dit de quel bulletin il vient. L'index
-- unique garantit une seule réponse en file ou partie par demande et par bulletin (double clic, deux agents).
ALTER TABLE public.messages
  ADD COLUMN bulletin_id uuid REFERENCES public.bulletins(id),
  ADD CONSTRAINT messages_bulletin_reply CHECK (bulletin_id IS NULL OR kind = 'public_reply');
CREATE UNIQUE INDEX messages_one_bulletin_reply ON public.messages (bulletin_id, conversation_id)
  WHERE bulletin_id IS NOT NULL AND delivery IN ('queued', 'sent');

-- Demandes à qui la réponse de leur bulletin a été donnée. Comme `store::reply::answered` : en file, partie, ou en échec au
-- résultat inconnu (peut-être arrivée). Annulée, retenue (marche parallèle) ou en échec certain : rien n'est arrivé.
CREATE VIEW public.bulletin_answered AS
  SELECT m.bulletin_id, m.conversation_id, c.contact_id
  FROM public.messages m JOIN public.conversations c ON c.id = m.conversation_id
  WHERE m.bulletin_id IS NOT NULL
    AND (m.delivery IN ('queued', 'sent')
      OR m.delivery = 'failed' AND EXISTS (SELECT 1 FROM public.outbox o
           WHERE o.kind = 'send_email' AND o.message_id = m.id AND o.send_error = 'unknown_result'));

-- Demandes liées qui attendent encore. `email` : la règle de `store::recipient::primary`. `ready` : la réponse peut partir
-- (demande ni fermée ni indésirable, une adresse, une boîte qui envoie).
CREATE VIEW public.bulletin_waiting AS
  SELECT w.*, w.email IS NOT NULL AND w.status NOT IN ('spam', 'closed')
           AND EXISTS (SELECT 1 FROM public.mailboxes b WHERE b.id = w.mailbox_id AND b.send_mode = 'live') AS ready
  FROM (SELECT c.id, c.bulletin_id, c.contact_id, c.mailbox_id, c.status,
               coalesce((SELECT ce.email::text FROM public.contact_emails ce
                         WHERE ce.contact_id = c.contact_id AND ce.status <> 'bouncing'
                         ORDER BY ce.email = c.confirmed_email DESC NULLS LAST, ce.created_at, ce.email LIMIT 1),
                        CASE WHEN c.channel = 'widget' THEN k.unverified_email::text END) AS email
        FROM public.conversations c JOIN public.contacts k ON k.id = c.contact_id
        WHERE c.bulletin_id IS NOT NULL
          AND NOT EXISTS (SELECT 1 FROM public.bulletin_answered a
                          WHERE a.bulletin_id = c.bulletin_id AND a.conversation_id = c.id)) w;

ALTER VIEW public.bulletin_answered OWNER TO migrator;
ALTER VIEW public.bulletin_waiting OWNER TO migrator;
GRANT SELECT ON public.bulletin_answered, public.bulletin_waiting TO app_rw;
