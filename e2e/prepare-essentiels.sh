#!/usr/bin/env bash
# Base, secrets et serveur IMAP jetables du serveur d'essentiels.spec.ts (e2e/essentiels.toml), depuis la racine du dépôt : une
# boîte inventée, relevée sur le Dovecot de test ; ses emails partent vers le serveur SMTP que l'essai ouvre (port 31587).
# $1 : dossier des secrets (`$CREDENTIALS_DIRECTORY` du serveur), vidé et recréé.
set -euo pipefail
bash deploy/dev/mail-up.sh
# La boîte survit au conteneur recréé : sans la vider, les emails d'un passage précédent seraient relevés de nouveau.
docker compose -f deploy/dev/compose.mail.yaml exec -T dovecot doveadm expunge -u aide@example.org mailbox '*' all
bash e2e/prepare-db.sh waqf_e2e_essentiels e2e/essentiels.toml
docker compose -f deploy/dev/compose.yaml exec -T postgres psql -q -X -v ON_ERROR_STOP=1 -U postgres -d waqf_e2e_essentiels -c \
  "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, sent_folder)
   VALUES ('aide@example.org', 'reply.example.org', 'localhost', 31993, 'localhost', 31587, 'mailbox-e2e', 'Sent')"
rm -rf "$1" && install -d -m 700 "$1"
umask 077
for secret in csrf_key ip_hash_key reply_key; do
  od -An -N32 -tx1 /dev/urandom | tr -d ' \n' > "$1/$secret"
done
# Mot de passe de test du Dovecot (deploy/dev/compose.mail.yaml), sans valeur secrète.
printf 'aaaa-bbbb' > "$1/mailbox-e2e"
