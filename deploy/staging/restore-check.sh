#!/usr/bin/env bash
# Contrôle de restauration et de la chaîne d'audit du staging (audit du 9 déc. 2026, M8 et M11 ; OPERATIONS §3).
# Lancé chaque dimanche par waqf-restore-check.timer, sous l'utilisateur deploy ; peut aussi l'être à la main.
# Environnement : WAQF_BACKUPS (dossier des sauvegardes).
# Une sauvegarde qu'on n'a jamais restaurée n'est pas une sauvegarde. Ce script :
#   1. restaure la dernière sauvegarde nocturne dans une base jetable du même serveur PostgreSQL (jamais dans la base
#      en service), fermée aux autres rôles, et échoue à la première erreur de restauration ;
#   2. y vérifie que le schéma est là et que la chaîne d'audit est intacte ;
#   3. vérifie la chaîne d'audit de la base en service ;
#   4. vérifie que la dernière ligne d'audit de la sauvegarde, et celles relevées par les contrôles précédents
#      (`audit-heads.log`, les 60 dernières), existent encore à l'identique en service ;
#   5. supprime la base jetable, puis relève la dernière ligne d'audit en service pour les contrôles suivants.
# Le résultat est consigné dans `restore-check.last` (`OK …` ou `ECHEC …`) ; un échec se voit dans `systemctl --failed`.
# Limites, à connaître :
#   - même serveur et même disque : ce contrôle ne prouve pas la reprise après la perte du serveur ;
#   - des lignes d'audit ajoutées PUIS supprimées entre deux relevés (sauvegarde ou contrôle) ne sont pas vues ;
#   - qui peut écrire dans le dossier des sauvegardes (utilisateur deploy ou root) peut fausser les relevés, et un
#     export falsifié serait exécuté en superutilisateur par `pg_restore` : la copie hors serveur (OPERATIONS §3)
#     reste nécessaire avant la production.
set -euo pipefail

readonly BACKUPS=${WAQF_BACKUPS:?dossier WAQF_BACKUPS exigé}
readonly SCRATCH=waqf_restore_check
readonly RESULT="$BACKUPS/restore-check.last"
readonly HEADS="$BACKUPS/audit-heads.log"
readonly KEEP_HEADS=60
readonly HEAD_RE='^[0-9]+ [0-9a-f]{64}$'

cid=
reason="arrêt inattendu"
verdict=
finish() {
	local code=$?
	[[ -z $cid ]] || sql postgres <<<"DROP DATABASE IF EXISTS $SCRATCH WITH (FORCE)" >/dev/null 2>&1 || true
	if [[ -d $BACKUPS ]]; then
		if ((code == 0)) && [[ -n $verdict ]]; then
			echo "OK $(date -u +%Y-%m-%dT%H:%M:%SZ) $verdict" >"$RESULT"
		else
			echo "ECHEC $(date -u +%Y-%m-%dT%H:%M:%SZ) $reason" >"$RESULT"
		fi
	fi
}
trap finish EXIT

die() {
	reason=$*
	echo "restore-check.sh : $reason" >&2
	exit 1
}

# sql <base> : la requête est lue sur l'entrée standard. Le mot de passe est lu par le conteneur, jamais par l'hôte.
sql() {
	docker exec -i "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) PGOPTIONS="-c client_min_messages=warning" exec psql -h /run/waqf-pg -U postgres -X -q -At -v ON_ERROR_STOP=1 -d "$1"' sh "$1"
}

umask 077
[[ -d $BACKUPS ]] || die "dossier des sauvegardes absent : $BACKUPS"
exec 9>"$BACKUPS/.restore-check.lock"
flock --nonblock 9 || die "un autre contrôle de restauration est en cours"

latest=$(find "$BACKUPS" -maxdepth 1 -name 'waqf-*.dump' -printf '%f\n' | sort | tail -n 1) || die "dossier des sauvegardes illisible"
[[ -n $latest ]] || die "aucune sauvegarde à restaurer dans $BACKUPS"
[[ -s $BACKUPS/${latest%.dump}.roles.sql ]] || die "fichier des rôles absent ou vide pour $latest"
grep -q '^CREATE ROLE app_rw' "$BACKUPS/${latest%.dump}.roles.sql" || die "fichier des rôles sans le rôle app_rw pour $latest"

found=$(docker ps --quiet --filter label=com.docker.compose.project=waqf-staging --filter label=com.docker.compose.service=postgres) ||
	die "Docker ne répond pas"
[[ -n $found && $found != *$'\n'* ]] || die "conteneur postgres de la pile waqf-staging introuvable (ou plusieurs)"
cid=$found

# La restauration écrit une seconde copie de la base sur le disque du serveur en service : refus sans marge large.
size_kb=$(sql waqf <<<"SELECT pg_database_size('waqf') / 1024") || die "taille de la base illisible"
free_kb=$(docker exec "$cid" sh -c 'df -Pk "${PGDATA:-/var/lib/postgresql}" | tail -n 1 | tr -s " " | cut -d " " -f 4') ||
	die "place libre illisible"
[[ $size_kb =~ ^[0-9]+$ && $free_kb =~ ^[0-9]+$ ]] || die "taille de la base ou place libre illisible"
((free_kb > 3 * size_kb)) || die "pas assez de place libre pour restaurer sans risque (moins de 3 fois la base)"

sql postgres <<<"DROP DATABASE IF EXISTS $SCRATCH WITH (FORCE)" || die "base jetable précédente impossible à supprimer"
# Même propriétaire et même collation que la base en service (initdb/10-waqf.sql, ADR 0013), fermée aux autres rôles.
sql postgres <<<"CREATE DATABASE $SCRATCH OWNER migrator TEMPLATE template0 ENCODING 'UTF8' LOCALE_PROVIDER builtin BUILTIN_LOCALE 'PG_UNICODE_FAST' LOCALE 'C.UTF-8';
REVOKE ALL ON DATABASE $SCRATCH FROM PUBLIC;" || die "base jetable impossible à créer"
docker exec -i "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec pg_restore -h /run/waqf-pg -U postgres --exit-on-error -d waqf_restore_check' <"$BACKUPS/$latest" ||
	die "restauration de $latest en échec"

migrations=$(sql "$SCRATCH" <<<'SELECT count(*) FROM public._sqlx_migrations WHERE success') || die "schéma restauré illisible"
[[ $migrations =~ ^[1-9][0-9]*$ ]] || die "sauvegarde sans schéma (aucune migration inscrite)"

readonly CHAIN="SELECT coalesce(audit.verify_chain()::text, 'intact')"
readonly HEAD="SELECT seq || ' ' || encode(hash, 'hex') FROM audit.audit_log ORDER BY seq DESC LIMIT 1"
restored=$(sql "$SCRATCH" <<<"$CHAIN") || die "chaîne d'audit restaurée invérifiable"
[[ $restored == intact ]] || die "chaîne d'audit rompue dans la sauvegarde $latest (ligne $restored)"
live=$(sql waqf <<<"$CHAIN") || die "chaîne d'audit en service invérifiable"
[[ $live == intact ]] || die "chaîne d'audit rompue en service (ligne $live)"

# Têtes à retrouver en service : celle de la sauvegarde et celles des contrôles précédents. Chaque ligne est validée
# (un numéro, une empreinte) puis donnée à PostgreSQL comme des données (COPY), jamais collée dans une requête.
kept=()
[[ ! -e $HEADS ]] || mapfile -t kept < <(tail -n "$KEEP_HEADS" "$HEADS")
head=$(sql "$SCRATCH" <<<"$HEAD") || die "tête de la chaîne restaurée illisible"
[[ -z $head ]] || kept+=("$head")
for line in "${kept[@]}"; do
	[[ $line =~ $HEAD_RE ]] || die "relevé de tête d'audit illisible (sauvegarde ou audit-heads.log)"
done
if ((${#kept[@]} > 0)); then
	missing=$({
		echo "CREATE TEMP TABLE kept (seq bigint NOT NULL, hash text NOT NULL);"
		echo "COPY kept FROM STDIN (DELIMITER ' ');"
		printf '%s\n' "${kept[@]}"
		echo '\.'
		echo "SELECT count(*) FROM kept k WHERE NOT EXISTS (SELECT 1 FROM audit.audit_log a WHERE a.seq = k.seq AND a.hash = decode(k.hash, 'hex'));"
	} | sql waqf) || die "recherche des têtes relevées en échec"
	[[ $missing == 0 ]] || die "$missing ligne(s) d'audit relevée(s) plus tôt n'existent plus à l'identique en service (journal réécrit ou tronqué)"
fi

sql postgres <<<"DROP DATABASE IF EXISTS $SCRATCH WITH (FORCE)" || die "base jetable impossible à supprimer"

now_head=$(sql waqf <<<"$HEAD") || die "tête de la chaîne en service illisible"
if [[ -n $now_head ]]; then
	[[ $now_head =~ $HEAD_RE ]] || die "tête de la chaîne en service illisible"
	{
		[[ ! -e $HEADS ]] || tail -n "$((KEEP_HEADS - 1))" "$HEADS" | grep -vxF -- "$now_head" || true
		echo "$now_head"
	} >"$HEADS.tmp"
	mv "$HEADS.tmp" "$HEADS"
fi

verdict="$latest migrations=$migrations têtes=${#kept[@]}"
echo "restauration vérifiée : $latest (migrations : $migrations, chaîne d'audit intacte, ${#kept[@]} relevé(s) retrouvé(s))"
