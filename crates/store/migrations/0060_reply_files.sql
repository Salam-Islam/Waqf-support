-- P1-T7d1 — Fichiers joints à une réponse (SPEC F-MAIL-OUT-7). Un fichier appartient à un agent et à une demande tant
-- que la réponse n'est pas partie (`message_id` NULL) ; le contenu est rangé dans le stockage des blobs sous son
-- empreinte, comme les pièces jointes reçues, et n'est supprimé que si plus rien ne l'utilise (verrou de l'empreinte).
-- Bornes de `domain::limits` : `REPLY_FILES_MAX` fichiers, `REPLY_FILE_MAX_BYTES` chacun, vérifiées sous verrou.
CREATE TABLE public.reply_files (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  conversation_id uuid NOT NULL REFERENCES public.conversations(id) ON DELETE CASCADE,
  agent_id        uuid NOT NULL REFERENCES public.agents(id) ON DELETE CASCADE,
  -- Réponse qui l'a envoyé (P1-T7d2) ; NULL tant que la réponse n'est pas partie.
  message_id      uuid REFERENCES public.messages(id) ON DELETE CASCADE,
  blob_sha256     bytea NOT NULL CHECK (length(blob_sha256) = 32),
  filename        text NOT NULL CHECK (length(filename) BETWEEN 1 AND 200),  -- caractères ; nettoyé et borné à 200 octets par `domain::attachment::FileName`
  -- Lu dans le contenu ; liste fermée des envois (`domain::attachment::outgoing_kind`).
  sniffed_mime    text NOT NULL CHECK (sniffed_mime IN ('image/jpeg', 'image/png', 'image/gif', 'image/webp',
                                                        'application/pdf')),
  size_bytes      bigint NOT NULL CHECK (size_bytes BETWEEN 1 AND 10485760),  -- limits::REPLY_FILE_MAX_BYTES
  created_at      timestamptz NOT NULL
);
CREATE INDEX reply_files_draft ON public.reply_files (conversation_id, agent_id) WHERE message_id IS NULL;
CREATE INDEX reply_files_blob ON public.reply_files (blob_sha256);

ALTER TABLE public.reply_files OWNER TO migrator;

-- app_rw : un fichier se joint, se lit et se retire. app_ro : rien (contenu en cours d'écriture).
GRANT SELECT, DELETE ON public.reply_files TO app_rw;
GRANT INSERT (conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at)
  ON public.reply_files TO app_rw;
