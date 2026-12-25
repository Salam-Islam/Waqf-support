-- P5-T3d — Import du bot (BOT §8) : le geste d'import garde l'empreinte SHA-256 du fichier. Renvoyé avec le même
-- identifiant, le même fichier est un rejeu sans second effet ; un autre fichier est refusé, jamais tu.
ALTER TABLE public.bot_draft_ops
  ADD COLUMN file_digest bytea CHECK (octet_length(file_digest) = 32),
  ADD CONSTRAINT bot_draft_ops_file CHECK ((gesture = 'import') = (file_digest IS NOT NULL));
