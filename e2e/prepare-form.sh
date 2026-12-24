#!/usr/bin/env bash
# Base et secrets jetables du serveur de formulaire.spec.ts (e2e/formulaire.toml), depuis la racine du dépôt : une boîte
# inventée, activée, que rien n'écoute (127.0.0.1, port 1), et des clés tirées au hasard à chaque lancement.
# $1 : dossier des secrets (`$CREDENTIALS_DIRECTORY` du serveur), vidé et recréé.
set -euo pipefail
bash e2e/prepare-db.sh waqf_e2e_formulaire e2e/formulaire.toml
docker compose -f deploy/dev/compose.yaml exec -T postgres psql -q -X -v ON_ERROR_STOP=1 -U postgres -d waqf_e2e_formulaire -c \
  "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, sent_copy)
   VALUES ('aide@example.org', 'reply.example.org', '127.0.0.1', 1, '127.0.0.1', 1, 'mailbox-e2e', 'server')"
rm -rf "$1" && install -d -m 700 "$1"
umask 077
for secret in csrf_key ip_hash_key reply_key mailbox-e2e; do
  od -An -N32 -tx1 /dev/urandom | tr -d ' \n' > "$1/$secret"
done
