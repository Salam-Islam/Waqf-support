-- P4-T4c — Lier une demande à un bulletin (SPEC F-BULLETIN-3) : la colonne de 0002, jamais écrite jusqu'ici, devient une clé
-- étrangère. Aucune donnée d'un contact.
ALTER TABLE public.conversations
  ADD CONSTRAINT conversations_bulletin_id_fkey FOREIGN KEY (bulletin_id) REFERENCES public.bulletins(id);
CREATE INDEX conversations_bulletin_id_idx ON public.conversations (bulletin_id) WHERE bulletin_id IS NOT NULL;
