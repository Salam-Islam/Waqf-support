#!/usr/bin/env bash
# Sauvegarde locale de la base de staging (P0-T9c1, OPERATIONS §3). Lancée chaque nuit par waqf-backup.timer, sous
# l'utilisateur deploy ; peut aussi l'être à la main. Environnement : WAQF_BACKUPS (dossier des sauvegardes).
# L'export (`pg_dump`, format personnalisé) est fait dans le conteneur PostgreSQL, qui lit lui-même le mot de passe du
# superutilisateur : rien de secret ne passe par l'hôte. Il est vérifié (`pg_restore --list`) avant d'être gardé ;
# en cas d'échec, aucun fichier partiel et aucune ancienne sauvegarde n'est touchée. Les rôles SQL (app_rw, migrator…),
# que l'export d'une base ne contient pas, sont écrits à côté dans `<nom>.roles.sql`, sans leurs mots de passe : après
# une restauration sur un serveur neuf, les mots de passe sont remis depuis les secrets. On garde les 14 dernières, et à part
# les 5 dernières faites avant une migration (`backup.sh --before-migration`, lancé par deploy.sh).
# `backup.sh --check` (minuterie waqf-backup-check) échoue sans toucher à Docker si la dernière sauvegarde a plus de 36 h
# ou n'existe pas : l'échec se voit dans `systemctl --failed` (alerte par Uptime Kuma, OPERATIONS §4).
# Attention : cette copie est sur le même disque que la base. Elle protège d'une erreur, pas de la perte du serveur
# (copie hors serveur chiffrée : OPERATIONS §3, décision du propriétaire).
set -euo pipefail

readonly KEEP=14
readonly KEEP_BEFORE_MIGRATION=5
readonly MAX_AGE_MINUTES=2160 # 36 h
readonly BACKUPS=${WAQF_BACKUPS:?dossier WAQF_BACKUPS exigé}

die() {
	echo "backup.sh : $*" >&2
	exit 1
}

# `--before-migration` (deploy.sh, juste avant une migration) : nom et rotation à part, pour que des livraisons
# répétées n'effacent jamais les sauvegardes nocturnes.
prefix=waqf
keep=$KEEP
if [[ ${1:-} == --before-migration ]]; then
	prefix=avant-migration
	keep=$KEEP_BEFORE_MIGRATION
	shift
fi

if [[ ${1:-} == --check ]]; then
	[[ -d $BACKUPS ]] || die "dossier des sauvegardes absent : $BACKUPS"
	recent=$(find "$BACKUPS" -maxdepth 1 -name 'waqf-*.dump' -mmin "-$MAX_AGE_MINUTES" -print -quit)
	[[ -n $recent ]] || die "aucune sauvegarde de moins de 36 h dans $BACKUPS"
	exit 0
fi
[[ $# -eq 0 ]] || die "usage : backup.sh [--check | --before-migration]"

umask 077
install -d -m 700 "$BACKUPS"

# Conteneur du service postgres de la pile de staging, retrouvé par ses étiquettes compose (pas besoin des variables de la pile).
cid=$(docker ps --quiet --filter label=com.docker.compose.project=waqf-staging --filter label=com.docker.compose.service=postgres)
[[ -n $cid && $cid != *$'\n'* ]] || die "conteneur postgres de la pile waqf-staging introuvable (ou plusieurs)"

stamp=$(date -u +%Y%m%dT%H%M%SZ)
tmp="$BACKUPS/.$prefix-$stamp.dump.tmp"
final="$BACKUPS/$prefix-$stamp.dump"
roles_tmp="$BACKUPS/.$prefix-$stamp.roles.sql.tmp"
trap 'rm -f "$tmp" "$roles_tmp"' EXIT

docker exec "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec pg_dump -h /run/waqf-pg -U postgres -d waqf --format=custom' >"$tmp" ||
	die "export en échec"
[[ -s $tmp ]] || die "export vide"
docker exec -i "$cid" pg_restore --list <"$tmp" >/dev/null || die "export illisible, sauvegarde refusée"
docker exec "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec pg_dumpall -h /run/waqf-pg -U postgres --roles-only --no-role-passwords' >"$roles_tmp" ||
	die "export des rôles en échec"
[[ -s $roles_tmp ]] || die "export des rôles vide"
# L'export d'abord : s'il manquait ses rôles, restore-check.sh le signalerait, et la rotation part des exports.
mv "$tmp" "$final"
mv "$roles_tmp" "${final%.dump}.roles.sql"

# Rotation : noms à date fixe, l'ordre alphabétique est l'ordre chronologique.
mapfile -t all < <(find "$BACKUPS" -maxdepth 1 -name "$prefix-*.dump" -printf '%f\n' | sort)
if ((${#all[@]} > keep)); then
	for old in "${all[@]:0:${#all[@]}-keep}"; do
		rm -f -- "$BACKUPS/$old" "$BACKUPS/${old%.dump}.roles.sql"
	done
fi
echo "sauvegarde : $final"
