-- P2-T38c (SPEC AC-ADMIN-5-2, SECURITY §8) — Une boîte s'ajoute et se modifie à l'écran, par un propriétaire avec sa clé.
-- La migration 0020 l'interdisait : un web compromis aurait pu rediriger une boîte vers son serveur, et recevoir son mot de
-- passe. Cette protection reste, dans la base : un secret ne sert qu'aux serveurs avec lesquels il a servi la première fois.

-- Le premier serveur de chaque secret. `imap_host` ou `smtp_host` NULL : le secret n'a jamais servi à cet usage, et n'y
-- servira pas. L'application ajoute une ligne, n'en change et n'en supprime aucune.
CREATE TABLE public.mailbox_servers (
  name       text PRIMARY KEY CHECK (name ~ '^mailbox-[a-z0-9_-][a-z0-9_.-]{0,55}$'),
  imap_host  text,
  smtp_host  text,
  CHECK (imap_host IS NOT NULL OR smtp_host IS NOT NULL)
);
ALTER TABLE public.mailbox_servers OWNER TO migrator;
GRANT SELECT, INSERT ON public.mailbox_servers TO app_rw;

-- Les boîtes déjà réglées : la plus ancienne décide pour son secret.
INSERT INTO public.mailbox_servers (name, imap_host, smtp_host)
SELECT DISTINCT ON (secret_ref) secret_ref, lower(imap_host), CASE WHEN smtp_secret_ref IS NULL THEN lower(smtp_host) END
FROM public.mailboxes ORDER BY secret_ref, id;
INSERT INTO public.mailbox_servers (name, smtp_host)
SELECT DISTINCT ON (smtp_secret_ref) smtp_secret_ref, lower(smtp_host)
FROM public.mailboxes WHERE smtp_secret_ref IS NOT NULL ORDER BY smtp_secret_ref, id
ON CONFLICT (name) DO NOTHING;

-- Droits de l'appelant (pas de SECURITY DEFINER). Le propriétaire de la table (commande sur le serveur, OPERATIONS §2) décide
-- à nouveau des serveurs d'un secret ; tout autre rôle est tenu par la première fois.
CREATE FUNCTION public.mailbox_servers_pinned() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  own    boolean := NEW.smtp_secret_ref IS NULL;
  server boolean := pg_has_role((SELECT relowner FROM pg_class WHERE oid = TG_RELID), 'USAGE');
  used   record;
BEGIN
  -- Rien ne change de ce côté : la boîte garde ses serveurs, même si son secret est tenu à d'autres (deux boîtes d'avant la 0193
  -- qui partagent un secret). Elle doit pouvoir être mise hors service.
  IF TG_OP = 'UPDATE' AND (NEW.secret_ref, NEW.smtp_secret_ref, lower(NEW.imap_host), lower(NEW.smtp_host))
     IS NOT DISTINCT FROM (OLD.secret_ref, OLD.smtp_secret_ref, lower(OLD.imap_host), lower(OLD.smtp_host)) THEN
    RETURN NEW;
  END IF;
  FOR used IN
    SELECT NEW.secret_ref AS name, lower(NEW.imap_host) AS imap_host, CASE WHEN own THEN lower(NEW.smtp_host) END AS smtp_host
    UNION ALL
    SELECT NEW.smtp_secret_ref, NULL, lower(NEW.smtp_host) WHERE NOT own
  LOOP
    IF server THEN
      INSERT INTO public.mailbox_servers (name, imap_host, smtp_host) VALUES (used.name, used.imap_host, used.smtp_host)
      ON CONFLICT (name) DO UPDATE SET imap_host = EXCLUDED.imap_host, smtp_host = EXCLUDED.smtp_host;
      CONTINUE;
    END IF;
    INSERT INTO public.mailbox_servers (name, imap_host, smtp_host) VALUES (used.name, used.imap_host, used.smtp_host)
    ON CONFLICT (name) DO NOTHING;
    PERFORM 1 FROM public.mailbox_servers p
    WHERE p.name = used.name AND (used.imap_host IS NULL OR p.imap_host = used.imap_host)
      AND (used.smtp_host IS NULL OR p.smtp_host = used.smtp_host);
    IF NOT FOUND THEN
      RAISE EXCEPTION 'secret déjà lié à un autre serveur' USING ERRCODE = 'check_violation', CONSTRAINT = 'mailbox_servers_pinned';
    END IF;
  END LOOP;
  RETURN NEW;
END
$$;
ALTER FUNCTION public.mailbox_servers_pinned() OWNER TO migrator;
CREATE TRIGGER mailbox_servers_pinned
  BEFORE INSERT OR UPDATE OF secret_ref, smtp_secret_ref, imap_host, smtp_host ON public.mailboxes
  FOR EACH ROW EXECUTE FUNCTION public.mailbox_servers_pinned();

-- Version des réglages d'une boîte : une page ouverte avant le changement d'un collègue est refusée.
ALTER TABLE public.mailboxes ADD COLUMN setup_version bigint NOT NULL DEFAULT 1;

-- L'adresse et le domaine de réponse ne changent jamais : une autre adresse est une autre boîte (0012). Toujours aucun DELETE.
GRANT INSERT (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, smtp_user, smtp_secret_ref,
              enabled, junk_folder, sent_folder, sent_copy, plus_addressing, authserv_id) ON public.mailboxes TO app_rw;
GRANT UPDATE (imap_host, imap_port, smtp_host, smtp_port, secret_ref, smtp_user, smtp_secret_ref, enabled, junk_folder,
              sent_folder, sent_copy, plus_addressing, authserv_id, setup_version) ON public.mailboxes TO app_rw;
