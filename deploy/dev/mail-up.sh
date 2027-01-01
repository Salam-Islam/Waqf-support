#!/usr/bin/env bash
# Serveur IMAP de test (Dovecot) et son autorité de test, depuis la racine du dépôt : `just mail-up` et les essais du navigateur.
set -euo pipefail
# Régénérée à chaque fois : jamais une autorité ou un certificat périmés ou restaurés d'un cache (target/ en CI).
tls=target/dev-mail/tls
rm -rf "$tls" && mkdir -p "$tls"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 -subj "/CN=Waqf test CA" \
    -keyout "$tls/ca.key" -out "$tls/ca.crt" 2>/dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=localhost" \
    -keyout "$tls/tls.key" -out "$tls/tls.csr" 2>/dev/null
openssl x509 -req -in "$tls/tls.csr" -CA "$tls/ca.crt" -CAkey "$tls/ca.key" -CAcreateserial -days 30 \
    -extfile <(printf 'subjectAltName=DNS:localhost') -out "$tls/tls.crt" 2>/dev/null
# Lisible par l'utilisateur du conteneur ; clé de test sans valeur hors de cette machine.
chmod 0644 "$tls/tls.key"
docker compose -f deploy/dev/compose.mail.yaml up -d --wait --force-recreate
