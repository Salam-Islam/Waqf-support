-- P2-T10b, suite de la relecture de 0066 (EMAIL §4.7) : période couverte par chaque rapport, copies déjà connues
-- relevées sous un autre UID, et UID des écarts cachés au rôle de lecture seule.

-- Début de la période comparée (le rapport abouti précédent moins une marge, plafonné) ; `partial` : période
-- raccourcie par le plafond, ou dossier sauté parce qu'il avait trop d'emails. Vide pour un rapport impossible, et pour
-- ceux d'avant cette migration (24 h) ; aucune obligation de plus, pour que l'image précédente écrive encore ses rapports.
-- `open_since` : plus ancien instant pas encore vérifié (arrivée du plus ancien email pas encore relevé, ou début de
-- la période d'un dossier sauté) ; le rapport suivant ne commence pas après.
ALTER TABLE public.reconcile_reports
  ADD COLUMN covered_from timestamptz,
  ADD COLUMN partial boolean NOT NULL DEFAULT false,
  ADD COLUMN open_since timestamptz,
  ADD CHECK (outcome = 'done' OR (covered_from IS NULL AND NOT partial AND open_since IS NULL));

-- Copie déjà connue (brut identique à une ligne du registre) relevée sous un autre UID : après une renumérotation du
-- dossier, ou copiée dans l'autre dossier. La relève l'ignore (`raw_sha256` unique) mais l'inscrit ici, pour que le
-- rapprochement ne la prenne pas pour un email perdu. Aucune donnée personnelle ; une ligne par email, par dossier et
-- par renumérotation (la clé est l'UID sous son UIDVALIDITY). La copie ne vaut que pour la même boîte.
CREATE TABLE public.inbound_copies (
  mailbox_id    uuid NOT NULL REFERENCES public.mailboxes(id),
  folder        text NOT NULL CHECK (folder IN ('inbox', 'junk')),
  uid_validity  bigint NOT NULL CHECK (uid_validity BETWEEN 1 AND 4294967295),
  uid           bigint NOT NULL CHECK (uid BETWEEN 1 AND 4294967295),
  inbound_id    uuid NOT NULL REFERENCES public.inbound_emails(id),
  PRIMARY KEY (mailbox_id, folder, uid_validity, uid)
);
ALTER TABLE public.inbound_copies OWNER TO migrator;
GRANT SELECT, INSERT ON public.inbound_copies TO app_rw;

-- Lecture seule : les écarts sans UID ni ligne du registre, cachés à app_ro comme dans le registre (0013).
REVOKE SELECT ON public.reconcile_gaps FROM app_ro;
GRANT SELECT (id, report_id, kind, folder) ON public.reconcile_gaps TO app_ro;

-- Repère, par dossier, des emails pas encore relevés au moment d'un rapport abouti : UIDVALIDITY, plus grand UID et
-- arrivée du plus ancien. Le rapport suivant le garde tant que la relève ne l'a pas dépassé, même si ces emails sont
-- sortis de sa recherche ; l'alerte `rapprochement_en_attente` en vient. Aucune donnée personnelle ; au plus une ligne
-- par dossier et par rapport, supprimée avec son rapport.
CREATE TABLE public.reconcile_pending (
  report_id     uuid NOT NULL REFERENCES public.reconcile_reports(id) ON DELETE CASCADE,
  folder        text NOT NULL CHECK (folder IN ('inbox', 'junk')),
  uid_validity  bigint NOT NULL CHECK (uid_validity BETWEEN 1 AND 4294967295),
  uid           bigint NOT NULL CHECK (uid BETWEEN 1 AND 4294967295),
  arrived       timestamptz NOT NULL,
  PRIMARY KEY (report_id, folder)
);
ALTER TABLE public.reconcile_pending OWNER TO migrator;
GRANT SELECT, INSERT ON public.reconcile_pending TO app_rw;
-- Lecture seule : sans les UID, comme les écarts.
GRANT SELECT (report_id, folder, arrived) ON public.reconcile_pending TO app_ro;
