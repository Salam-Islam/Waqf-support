-- P2-T10b — Rapprochement permanent de chaque boîte avec le registre des emails reçus (EMAIL §4.7, OPERATIONS §3).
-- Une fois par jour et par boîte, la tâche `rapprochement` liste la boîte IMAP (réception et indésirables) et compare
-- au registre `inbound_emails` ; elle écrit ici un rapport, et une ligne par écart. Aucune donnée personnelle : ni
-- adresse, ni sujet, ni Message-ID, ni contenu ; seulement des nombres, des UID IMAP et des identifiants internes.

CREATE TABLE public.reconcile_reports (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  mailbox_id   uuid NOT NULL REFERENCES public.mailboxes(id),
  ran_at       timestamptz NOT NULL,
  -- `failed` : rapport impossible (boîte injoignable, secret illisible, trop d'emails…), avec un code court.
  outcome      text NOT NULL CHECK (outcome IN ('done', 'failed')),
  failure      text CHECK (failure IN ('unavailable', 'auth_failed', 'folder_missing', 'protocol', 'secret_unavailable',
                                       'too_many')),
  -- Emails listés dans la boîte, et pas encore relevés (normal) ; puis les trois sortes d'écart.
  listed       integer NOT NULL DEFAULT 0 CHECK (listed >= 0),
  pending      integer NOT NULL DEFAULT 0 CHECK (pending >= 0),
  missing      integer NOT NULL DEFAULT 0 CHECK (missing >= 0),
  unprocessed  integer NOT NULL DEFAULT 0 CHECK (unprocessed >= 0),
  refused      integer NOT NULL DEFAULT 0 CHECK (refused >= 0),
  CHECK ((outcome = 'failed') = (failure IS NOT NULL)),
  CHECK (outcome = 'done' OR listed + pending + missing + unprocessed + refused = 0)
);
ALTER TABLE public.reconcile_reports OWNER TO migrator;
CREATE INDEX ON public.reconcile_reports (mailbox_id, ran_at);

-- Un écart : un email de la boîte absent du registre (`missing` : dossier et UID), ou une ligne du registre stockée
-- sans issue (`unprocessed`) ou refusée (`refused` : rejet à la relève ou refus au traitement).
CREATE TABLE public.reconcile_gaps (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  report_id     uuid NOT NULL REFERENCES public.reconcile_reports(id) ON DELETE CASCADE,
  kind          text NOT NULL CHECK (kind IN ('missing', 'unprocessed', 'refused')),
  folder        text CHECK (folder IN ('inbox', 'junk')),
  uid_validity  bigint CHECK (uid_validity BETWEEN 1 AND 4294967295),
  uid           bigint CHECK (uid BETWEEN 1 AND 4294967295),
  inbound_id    uuid REFERENCES public.inbound_emails(id),
  CHECK ((kind = 'missing') = (folder IS NOT NULL AND uid_validity IS NOT NULL AND uid IS NOT NULL)),
  CHECK ((kind = 'missing') = (inbound_id IS NULL))
);
ALTER TABLE public.reconcile_gaps OWNER TO migrator;
CREATE INDEX ON public.reconcile_gaps (report_id);

-- app_rw écrit un rapport et ses écarts une fois, lit, et supprime les vieux rapports (table bornée ; les écarts
-- suivent par la cascade). Jamais de modification.
GRANT SELECT, INSERT, DELETE ON public.reconcile_reports TO app_rw;
GRANT SELECT, INSERT ON public.reconcile_gaps TO app_rw;
-- Rapports : tout, il n'y a rien de personnel.
GRANT SELECT ON public.reconcile_reports, public.reconcile_gaps TO app_ro;
