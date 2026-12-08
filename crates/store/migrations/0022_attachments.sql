-- P1-T7a (partie 2) — Pièces jointes des emails reçus (DATA_MODEL `attachments`, EMAIL §2 étape 8).
-- Le contenu est rangé dans le stockage des blobs ; la ligne garde le nom et la taille après la purge (90 jours après
-- la réception, décision de Bello du 8 déc. 2026), pour afficher « pièce jointe expirée ». La copie brute de l'email
-- n'est pas concernée.
CREATE TYPE public.scan_status AS ENUM ('pending', 'clean', 'infected', 'rejected', 'error');

CREATE TABLE public.attachments (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  message_id    uuid NOT NULL REFERENCES public.messages(id) ON DELETE CASCADE,
  -- Pas unique : un même fichier peut arriver dans deux messages ; le contenu n'est supprimé que si plus aucune ligne
  -- non expirée ne le référence.
  blob_sha256   bytea NOT NULL CHECK (length(blob_sha256) = 32),
  filename      text NOT NULL CHECK (length(filename) BETWEEN 1 AND 200),  -- nettoyé : `domain::attachment::FileName`
  declared_mime text CHECK (length(declared_mime) <= 255),
  sniffed_mime  text NOT NULL,                                          -- lu dans le contenu, jamais celui de l'expéditeur
  size_bytes    bigint NOT NULL CHECK (size_bytes BETWEEN 0 AND 26214400),  -- limits::MAX_RAW_EMAIL_BYTES
  scan          public.scan_status NOT NULL DEFAULT 'pending',          -- `rejected` : format hors liste fermée
  expires_at    timestamptz NOT NULL,                                   -- réception + 90 jours
  purged_at     timestamptz
);
CREATE INDEX ON public.attachments (message_id);
CREATE INDEX ON public.attachments (blob_sha256);
CREATE INDEX ON public.attachments (expires_at) WHERE purged_at IS NULL;

ALTER TABLE public.attachments OWNER TO migrator;

-- app_rw : range (INSERT), lit, et marque la purge ; ni autre modification ni suppression (l'effacement RGPD de P2 passe
-- par sa propre migration). app_ro : rien (les noms de fichier sont des données de l'email).
GRANT SELECT ON public.attachments TO app_rw;
GRANT INSERT (message_id, blob_sha256, filename, declared_mime, sniffed_mime, size_bytes, scan, expires_at)
  ON public.attachments TO app_rw;
GRANT UPDATE (purged_at) ON public.attachments TO app_rw;
