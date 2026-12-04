#!/usr/bin/env bash
# Sauvegarde locale de la base de staging (P0-T9c1, OPERATIONS §3). Lancée chaque nuit par waqf-backup.timer, sous
# l'utilisateur deploy ; peut aussi l'être à la main. Environnement : WAQF_BACKUPS (dossier des sauvegardes).
# L'export (`pg_dump`, format personnalisé) est fait dans le conteneur PostgreSQL, qui lit lui-même le mot de passe du
# superutilisateur : rien de secret ne passe par l'hôte. Il est vérifié (`pg_restore --list`) avant d'être gardé ;
# en cas d'échec, aucun fichier partiel et aucune ancienne sauvegarde n'est touchée. On garde les 14 dernières.
# `backup.sh --check` (minuterie waqf-backup-check) échoue sans toucher à Docker si la dernière sauvegarde a plus de 36 h
# ou n'existe pas : l'échec se voit dans `systemctl --failed` (alerte par Uptime Kuma, OPERATIONS §4).
# Attention : cette copie est sur le même disque que la base. Elle protège d'une erreur, pas de la perte du serveur
# (copie hors serveur chiffrée : OPERATIONS §3, décision du propriétaire).
set -euo pipefail

readonly KEEP=14
readonly MAX_AGE_MINUTES=2160 # 36 h
readonly BACKUPS=${WAQF_BACKUPS:?dossier WAQF_BACKUPS exigé}

die() {
	echo "backup.sh : $*" >&2
	exit 1
}

if [[ ${1:-} == --check ]]; then
	[[ -d $BACKUPS ]] || die "dossier des sauvegardes absent : $BACKUPS"
	recent=$(find "$BACKUPS" -maxdepth 1 -name 'waqf-*.dump' -mmin "-$MAX_AGE_MINUTES" -print -quit)
	[[ -n $recent ]] || die "aucune sauvegarde de moins de 36 h dans $BACKUPS"
	exit 0
fi
[[ $# -eq 0 ]] || die "usage : backup.sh [--check]"

umask 077
install -d -m 700 "$BACKUPS"

# Conteneur du service postgres de la pile de staging, retrouvé par ses étiquettes compose (pas besoin des variables de la pile).
cid=$(docker ps --quiet --filter label=com.docker.compose.project=waqf-staging --filter label=com.docker.compose.service=postgres)
[[ -n $cid && $cid != *$'\n'* ]] || die "conteneur postgres de la pile waqf-staging introuvable (ou plusieurs)"

stamp=$(date -u +%Y%m%dT%H%M%SZ)
tmp="$BACKUPS/.waqf-$stamp.dump.tmp"
final="$BACKUPS/waqf-$stamp.dump"
trap 'rm -f "$tmp"' EXIT

docker exec "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec pg_dump -h /run/waqf-pg -U postgres -d waqf --format=custom' >"$tmp" ||
	die "export en échec"
[[ -s $tmp ]] || die "export vide"
docker exec -i "$cid" pg_restore --list <"$tmp" >/dev/null || die "export illisible, sauvegarde refusée"
mv "$tmp" "$final"

# Rotation : noms à date fixe, l'ordre alphabétique est l'ordre chronologique.
mapfile -t all < <(find "$BACKUPS" -maxdepth 1 -name 'waqf-*.dump' -printf '%f\n' | sort)
if ((${#all[@]} > KEEP)); then
	for old in "${all[@]:0:${#all[@]}-KEEP}"; do
		rm -f -- "$BACKUPS/$old"
	done
fi
echo "sauvegarde : $final"
