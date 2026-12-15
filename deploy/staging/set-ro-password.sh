#!/usr/bin/env bash
# Pose le mot de passe du rôle de lecture seule `app_ro` (P2-T18, OPERATIONS §2) : celui du secret `db_ro_password`,
# créé par setup-server.sh. Lancé par root sur le serveur, une fois avant d'activer l'empreinte d'audit, puis après
# tout changement de ce secret. Sans danger à relancer.
# Le mot de passe ne passe par aucun argument de commande (visible dans la liste des processus) et n'est jamais
# affiché : il est écrit sur l'entrée standard de psql, dans le conteneur postgres.
# Ne jamais le lancer avec `bash -x` : la trace afficherait le mot de passe.
# Environnement : WAQF_SECRETS (dossier des secrets ; /srv/waqf/secrets par défaut).
set -euo pipefail

die() {
	echo "set-ro-password.sh : $*" >&2
	exit 1
}

readonly SECRETS=${WAQF_SECRETS:-/srv/waqf/secrets}
secret=$(cat "$SECRETS/db_ro_password" 2>/dev/null) || die "secret db_ro_password illisible : relancer setup-server.sh (en root)"
# Soixante-quatre chiffres hexadécimaux, comme setup-server.sh les tire : rien d'autre n'entre dans la commande SQL.
[[ $secret =~ ^[0-9a-f]{64}$ ]] || die "secret db_ro_password mal formé (64 chiffres hexadécimaux attendus) : le supprimer, puis relancer setup-server.sh"

cid=$(docker ps --quiet --filter label=com.docker.compose.project=waqf-staging --filter label=com.docker.compose.service=postgres) ||
	die "état de la base illisible (docker ps)"
[[ -n $cid && $cid != *$'\n'* ]] || die "conteneur postgres de la pile waqf-staging introuvable (ou plusieurs)"

psql_in_container() {
	docker exec -i "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec psql --quiet --no-psqlrc -v ON_ERROR_STOP=1 -h /run/waqf-pg -U postgres -d postgres "$@"' sh "$@"
}

# Le rôle vient des migrations : sans lui, la commande échouerait et PostgreSQL recopierait son texte dans son journal.
found=$(psql_in_container --tuples-only --no-align -c "SELECT 1 FROM pg_roles WHERE rolname = 'app_ro'" </dev/null) ||
	die "base injoignable"
[[ $found == 1 ]] || die "rôle app_ro absent : jouer d'abord les migrations (deploy.sh)"

# Une commande qui échoue est recopiée par PostgreSQL dans son journal : pour cette session seulement, plus aucune
# commande n'y est recopiée, quelle que soit l'erreur.
printf "SET log_min_error_statement = 'panic'; SET log_statement = 'none'; SET log_min_duration_statement = -1;\nALTER ROLE app_ro PASSWORD '%s';\n" "$secret" |
	psql_in_container >/dev/null || die "mot de passe non posé"
echo "set-ro-password.sh : mot de passe du rôle app_ro posé (redémarrer app s'il tournait déjà avec l'ancien)"
