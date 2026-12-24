#!/usr/bin/env bash
# Avant le serveur des tests bout en bout : recrée la base jetable `waqf_e2e` sur le PostgreSQL de dev, comme en
# production (deploy/staging/initdb) : base propriété de `migrator`, en collation intégrée, puis
# `app migrate --bootstrap postgres` et `app migrate`. L'application s'y connecte ensuite en `app_rw` (e2e/config.toml).
# La base de dev `waqf` n'est jamais touchée. À lancer depuis la racine du dépôt.
# Arguments facultatifs : une autre base jetable et sa configuration (prepare-form.sh).
set -euo pipefail
db=${1:-waqf_e2e}
config=${2:-e2e/config.toml}
compose=(docker compose -f deploy/dev/compose.yaml)
psql() { "${compose[@]}" exec -T postgres psql -q -X -v ON_ERROR_STOP=1 -U postgres -d postgres -c "$1"; }

"${compose[@]}" up -d --wait
# Stockage des pièces jointes (`blob_dir` de la configuration) : vide, lisible par le seul utilisateur, comme l'exige `app`.
rm -rf "/tmp/$db-blobs" && install -d -m 700 "/tmp/$db-blobs"
psql "DROP DATABASE IF EXISTS $db WITH (FORCE)"
# Rôles de connexion sans mot de passe (authentification « trust » de la base de dev), créés s'ils manquent.
for role in migrator app_rw; do
  psql "DO \$\$ BEGIN CREATE ROLE $role LOGIN; EXCEPTION WHEN duplicate_object THEN NULL; END \$\$"
done
psql "CREATE DATABASE $db OWNER migrator TEMPLATE template0 ENCODING 'UTF8'
      LOCALE_PROVIDER builtin BUILTIN_LOCALE 'PG_UNICODE_FAST' LOCALE 'C.UTF-8'"
cargo run --locked -q -p app -- migrate --bootstrap postgres "$config"
cargo run --locked -q -p app -- migrate "$config"
