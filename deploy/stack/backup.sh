#!/usr/bin/env bash
# Sauvegarde locale de la base (P0-T9c1, OPERATIONS §3). Lancée chaque nuit par waqf-backup.timer, sous
# l'utilisateur deploy ; peut aussi l'être à la main. Environnement : WAQF_BACKUPS (dossier des sauvegardes).
# L'export (`pg_dump`, format personnalisé) est fait dans le conteneur PostgreSQL, qui lit lui-même le mot de passe du
# superutilisateur : rien de secret ne passe par l'hôte. Il est vérifié (`pg_restore --list`) avant d'être gardé ;
# en cas d'échec, aucun fichier partiel et aucune ancienne sauvegarde n'est touchée. Les rôles SQL (app_rw, migrator…),
# que l'export d'une base ne contient pas, sont écrits à côté dans `<nom>.roles.sql`, sans leurs mots de passe : après
# une restauration sur un serveur neuf, les mots de passe sont remis depuis les secrets. On garde les 14 derniers jours (la
# première et la dernière du jour : des sauvegardes répétées à la main n'effacent pas les nuits d'avant, P2-T54a), et à part
# les 5 dernières faites avant une migration (`backup.sh --before-migration`, lancé par deploy.sh) et les
# 5 dernières faites avant une restauration (`--before-restore`, lancé par restore.sh) : des essais ratés n'effacent pas les autres.
# Âge maximal (P2-T34) : la politique de confidentialité l'annonce (`/admin/organisation`, lu dans la base). Après une
# sauvegarde réussie, celles des deux sortes qui le dépasseraient avant le passage de la nuit suivante sont effacées,
# jamais la nouvelle. Âge non renseigné ou illisible : rien ne part par âge. Plancher : un âge annoncé sous 15 jours ne
# doit pas effacer l'historique (faute de frappe, réglage changé sans clé) ; 14 jours sont alors gardés, avec un avertissement.
# `backup.sh --check` (minuterie waqf-backup-check) échoue sans toucher à Docker si la dernière sauvegarde a plus de 36 h
# ou n'existe pas : l'échec se voit dans `systemctl --failed` (alerte par Uptime Kuma, OPERATIONS §4).
# Attention : cette copie est sur le même disque que la base. Elle protège d'une erreur, pas de la perte du serveur
# (copie hors serveur chiffrée : offsite.sh, OPERATIONS §3).
set -euo pipefail

readonly KEEP=14
readonly KEEP_BEFORE_MIGRATION=5
readonly MAX_AGE_MINUTES=2160 # 36 h
readonly BACKUP_DAYS_MAX=3650 # domain::limits::BACKUP_DAYS_MAX
readonly BACKUP_DAYS_FLOOR=15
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
elif [[ ${1:-} == --before-restore ]]; then
	prefix=avant-restauration
	keep=$KEEP_BEFORE_MIGRATION
	shift
fi

if [[ ${1:-} == --check ]]; then
	[[ -d $BACKUPS ]] || die "dossier des sauvegardes absent : $BACKUPS"
	recent=$(find "$BACKUPS" -maxdepth 1 -name 'waqf-*.dump' -mmin "-$MAX_AGE_MINUTES" -print -quit)
	[[ -n $recent ]] || die "aucune sauvegarde de moins de 36 h dans $BACKUPS"
	exit 0
fi
[[ $# -eq 0 ]] || die "usage : backup.sh [--check | --before-migration | --before-restore]"

umask 077
install -d -m 700 "$BACKUPS"

# Conteneur du service postgres de la pile, retrouvé par ses étiquettes compose (pas besoin des variables de la pile).
cid=$(docker ps --quiet --filter label=com.docker.compose.project=waqf --filter label=com.docker.compose.service=postgres)
[[ -n $cid && $cid != *$'\n'* ]] || die "conteneur postgres de la pile waqf introuvable (ou plusieurs)"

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
gone=()
if [[ $prefix == waqf ]]; then
	# Du plus récent au plus ancien : `day` est le jour en cours, `held` celle dont on ne sait pas encore si c'est la première du jour.
	days_seen=0 day="" held=""
	for ((i = ${#all[@]} - 1; i >= 0; i--)); do
		name=${all[i]}
		if [[ ${name:0:13} != "$day" ]]; then
			day=${name:0:13} held=""
			days_seen=$((days_seen + 1))
		else
			[[ -z $held ]] || gone+=("$held")
			held=$name
		fi
		((days_seen <= keep)) || gone+=("$name")
	done
elif ((${#all[@]} > keep)); then
	gone=("${all[@]:0:${#all[@]}-keep}")
fi
for old in "${gone[@]}"; do
	rm -f -- "$BACKUPS/$old" "$BACKUPS/${old%.dump}.roles.sql"
done
# Purge par âge, les trois préfixes : une livraison ou une nuit suffit à tenir l'âge annoncé. La base d'avant la
# migration 0122 n'a pas la colonne : la sauvegarde reste réussie.
if ! days=$(docker exec "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec psql -h /run/waqf-pg -U postgres -d waqf -v ON_ERROR_STOP=1 -tAXc "SELECT org_backup_days FROM public.service_settings"'); then
	echo "backup.sh : âge maximal illisible, rien n'est effacé par âge" >&2
elif [[ -n $days ]]; then
	if [[ $days =~ ^[1-9][0-9]{0,3}$ ]] && ((days <= BACKUP_DAYS_MAX)); then
		if ((days < BACKUP_DAYS_FLOOR)); then
			echo "backup.sh : âge maximal annoncé sous $BACKUP_DAYS_FLOOR jours, 14 jours de sauvegardes sont gardés" >&2
			days=$BACKUP_DAYS_FLOOR
		fi
		# Un jour de marge : le passage suivant a lieu 24 h plus tard.
		cutoff=$(date -u -d "$((days - 1)) days ago" +%Y%m%dT%H%M%SZ)
		mapfile -t dated < <(find "$BACKUPS" -maxdepth 1 \( -name 'waqf-*.dump' -o -name 'avant-*.dump' \) -printf '%f\n')
		for old in "${dated[@]}"; do
			# Seuls les noms écrits par ce script : une copie renommée à la main reste.
			[[ $old =~ ^(waqf|avant-migration|avant-restauration)-([0-9]{8}T[0-9]{6}Z)\.dump$ ]] || continue
			taken=${BASH_REMATCH[2]}
			if [[ $BACKUPS/$old != "$final" && ! $taken > $cutoff ]]; then
				rm -f -- "$BACKUPS/$old" "$BACKUPS/${old%.dump}.roles.sql"
			fi
		done
	else
		echo "backup.sh : âge maximal hors bornes, rien n'est effacé par âge" >&2
	fi
fi
echo "sauvegarde : $final"
