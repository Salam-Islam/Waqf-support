#!/usr/bin/env bash
# Contrôle de restauration et de la chaîne d'audit du staging (audit du 9 déc. 2026, M8 et M11 ; OPERATIONS §3).
# Lancé chaque dimanche par waqf-restore-check.timer, sous l'utilisateur deploy ; peut aussi l'être à la main.
# Environnement : WAQF_BACKUPS (dossier des sauvegardes).
# Une sauvegarde qu'on n'a jamais restaurée n'est pas une sauvegarde. Ce script :
#   1. restaure la dernière sauvegarde nocturne dans une base jetable du même serveur PostgreSQL (jamais dans la base
#      en service), et échoue à la première erreur de restauration ;
#   2. y vérifie que le schéma est là et que la chaîne d'audit est intacte ;
#   3. vérifie la chaîne d'audit de la base en service ;
#   4. vérifie que la dernière ligne d'audit de la sauvegarde existe encore à l'identique en service : un journal
#      réécrit ou amputé de ses dernières lignes depuis la sauvegarde se voit ici ;
#   5. supprime la base jetable, quoi qu'il arrive.
# Le résultat est consigné dans `restore-check.last` ; un échec se voit dans `systemctl --failed`.
# Limites : la restauration se fait sur le même serveur (elle ne prouve pas la reprise après perte du serveur), et un
# attaquant qui réécrit aussi les sauvegardes locales n'est pas vu (copie hors serveur : OPERATIONS §3).
set -euo pipefail

readonly BACKUPS=${WAQF_BACKUPS:?dossier WAQF_BACKUPS exigé}
readonly SCRATCH=waqf_restore_check
readonly RESULT="$BACKUPS/restore-check.last"

cid=
cleaned=0
cleanup() {
	((cleaned == 0)) || return 0
	cleaned=1
	[[ -z $cid ]] || sql postgres <<<"DROP DATABASE IF EXISTS $SCRATCH" >/dev/null 2>&1 || true
}
trap cleanup EXIT

die() {
	echo "restore-check.sh : $*" >&2
	cleanup
	[[ ! -d $BACKUPS ]] || echo "ECHEC $(date -u +%Y-%m-%dT%H:%M:%SZ) $*" >"$RESULT"
	exit 1
}

# sql <base> [options psql…] : la requête est lue sur l'entrée standard. Le mot de passe est lu par le conteneur.
sql() {
	docker exec -i "$cid" sh -c 'db=$1; shift; PGPASSWORD=$(cat /run/secrets/superuser_password) exec psql -h /run/waqf-pg -U postgres -X -At -v ON_ERROR_STOP=1 -d "$db" "$@"' sh "$@"
}

umask 077
[[ -d $BACKUPS ]] || die "dossier des sauvegardes absent : $BACKUPS"
latest=$(find "$BACKUPS" -maxdepth 1 -name 'waqf-*.dump' -printf '%f\n' | sort | tail -n 1)
[[ -n $latest ]] || die "aucune sauvegarde à restaurer dans $BACKUPS"
[[ -s $BACKUPS/${latest%.dump}.roles.sql ]] || die "fichier des rôles absent ou vide pour $latest"

found=$(docker ps --quiet --filter label=com.docker.compose.project=waqf-staging --filter label=com.docker.compose.service=postgres)
[[ -n $found && $found != *$'\n'* ]] || die "conteneur postgres de la pile waqf-staging introuvable (ou plusieurs)"
cid=$found

sql postgres <<<"DROP DATABASE IF EXISTS $SCRATCH" >/dev/null || die "base jetable précédente impossible à supprimer"
# Même propriétaire et même collation que la base en service (initdb/10-waqf.sql, ADR 0013).
sql postgres <<<"CREATE DATABASE $SCRATCH OWNER migrator TEMPLATE template0 ENCODING 'UTF8' LOCALE_PROVIDER builtin BUILTIN_LOCALE 'PG_UNICODE_FAST' LOCALE 'C.UTF-8'" >/dev/null ||
	die "base jetable impossible à créer"
docker exec -i "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec pg_restore -h /run/waqf-pg -U postgres --exit-on-error -d waqf_restore_check' <"$BACKUPS/$latest" ||
	die "restauration de $latest en échec"

migrations=$(sql "$SCRATCH" <<<'SELECT count(*) FROM public._sqlx_migrations WHERE success') || die "schéma restauré illisible"
[[ $migrations =~ ^[1-9][0-9]*$ ]] || die "sauvegarde sans schéma (aucune migration inscrite)"

readonly CHAIN="SELECT coalesce(audit.verify_chain()::text, 'intact')"
restored=$(sql "$SCRATCH" <<<"$CHAIN") || die "chaîne d'audit restaurée invérifiable"
[[ $restored == intact ]] || die "chaîne d'audit rompue dans la sauvegarde $latest (ligne $restored)"
live=$(sql waqf <<<"$CHAIN") || die "chaîne d'audit en service invérifiable"
[[ $live == intact ]] || die "chaîne d'audit rompue en service (ligne $live)"

head=$(sql "$SCRATCH" <<<"SELECT seq || ' ' || encode(hash, 'hex') FROM audit.audit_log ORDER BY seq DESC LIMIT 1") ||
	die "tête de la chaîne restaurée illisible"
if [[ -n $head ]]; then
	[[ $head =~ ^([0-9]+)\ ([0-9a-f]{64})$ ]] || die "tête de la chaîne restaurée illisible"
	kept=$(sql waqf -v "seq=${BASH_REMATCH[1]}" -v "hash=${BASH_REMATCH[2]}" \
		<<<"SELECT count(*) FROM audit.audit_log WHERE seq = :'seq'::bigint AND hash = decode(:'hash', 'hex')") ||
		die "recherche de la tête sauvegardée en échec"
	[[ $kept == 1 ]] || die "la dernière ligne d'audit de $latest n'existe plus à l'identique en service (journal réécrit ou tronqué)"
fi

cleanup
echo "OK $(date -u +%Y-%m-%dT%H:%M:%SZ) $latest migrations=$migrations" >"$RESULT"
echo "restauration vérifiée : $latest (migrations : $migrations, chaîne d'audit intacte)"
