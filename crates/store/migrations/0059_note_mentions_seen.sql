-- P1-T10c — Ouvrir une demande marque lues les mentions qui nomment l'agent (SPEC F-NOTIF-1) : seule `seen_at` change.
GRANT UPDATE (seen_at) ON public.note_mentions TO app_rw;
-- Vue « Mentions » : les demandes où l'agent est nommé, lu ou non.
CREATE INDEX note_mentions_agent_idx ON public.note_mentions (agent_id, conversation_id);
