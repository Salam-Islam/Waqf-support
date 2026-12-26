-- P5-T16c3 — « En faire une demande » (SPEC F-BOT-17, BOT §17) : la demande née d'une entrée ; une entrée n'en donne qu'une.
ALTER TABLE public.bot_list_entries
  ADD COLUMN conversation_id uuid REFERENCES public.conversations(id) ON DELETE SET NULL;
CREATE UNIQUE INDEX bot_list_entries_conversation ON public.bot_list_entries (conversation_id) WHERE conversation_id IS NOT NULL;
GRANT UPDATE (conversation_id) ON public.bot_list_entries TO app_rw;

-- Comme 0145, et l'entrée dont la demande est celle de ce contact, même si son email a déjà été effacé par la purge.
CREATE OR REPLACE FUNCTION public.delete_list_entries_of_erased() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  DELETE FROM public.bot_list_entries WHERE id IN (
    SELECT a.entry_id FROM public.bot_list_answers a JOIN (
        SELECT lower(email::text) AS address FROM public.contact_emails WHERE contact_id = NEW.id
        UNION
        SELECT lower(e.from_address::text) FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
         WHERE m.author_contact_id = NEW.id
           AND NOT EXISTS (SELECT 1 FROM public.contact_emails o
                            WHERE o.email OPERATOR(public.=) e.from_address AND o.contact_id <> NEW.id)
      ) AS his ON lower(a.value) = his.address
     WHERE a.is_email
    UNION
    SELECT e.id FROM public.bot_list_entries e JOIN public.conversations c ON c.id = e.conversation_id
     WHERE c.contact_id = NEW.id);
  RETURN NULL;
END $$;
