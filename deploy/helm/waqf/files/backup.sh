#!/usr/bin/env bash
# Sauvegarde de la base dans le cluster (P2-T53), mêmes règles que deploy/stack/backup.sh : export vérifié avant d'être gardé,
# rôles à côté sans mot de passe, 14 sauvegardes de nuit, 5 d'avant un changement de version et 5 d'avant une restauration, âge annoncé par la politique
# de confidentialité respecté (plancher 15 jours). Un échec ne touche aucune sauvegarde.
#   backup.sh now              une sauvegarde tout de suite
#   backup.sh before-change    avant les migrations, une fois par changement d'image ($WAQF_IMAGE)
#   backup.sh before-restore   avant qu'une restauration remplace la base (restore.sh)
#   backup.sh watch            une par jour, après $WAQF_BACKUP_HOUR (UTC) ; un échec se réessaie, sans jamais arrêter le pod. Une fois
#                              par semaine, l'exercice de restauration (restore.sh check) ; en échec, réessayé chaque jour
#   backup.sh check            échoue si la dernière a plus de 36 h
# Attention : ces fichiers sont dans le même cluster, et les pièces jointes n'y sont pas (docs/KUBERNETES.md).
set -euo pipefail

readonly KEEP=14
readonly KEEP_BEFORE=5
readonly LOCK_SECONDS=600
readonly DRILL_DAYS=7
readonly MAX_AGE_MINUTES=2160 # 36 h
readonly BACKUP_DAYS_MAX=3650 # domain::limits::BACKUP_DAYS_MAX
readonly BACKUP_DAYS_FLOOR=15
readonly WATCH_SECONDS=${WAQF_WATCH_SECONDS:-600}
readonly DIR=${WAQF_BACKUPS:-/backups/waqf}
readonly SECRET=${WAQF_SUPERUSER_SECRET:-/run/secrets/superuser_password}
export PGHOST=/run/waqf-pg PGUSER=postgres

die() {
	echo "backup.sh : $*" >&2
	exit 1
}

# forget <nom de l'export> : l'export, ses rôles et ses boîtes coupées.
forget() { rm -f -- "${DIR:?}/${1:?}" "${DIR:?}/${1%.dump}.roles.sql" "${DIR:?}/${1%.dump}.held"; }

# written <préfixe> : les exports écrits par ce script, du plus ancien au plus récent (le nom porte la date). Une copie renommée
# à la main n'en est pas une : ni comptée, ni effacée.
written() {
	local name
	while IFS= read -r name; do
		[[ ! $name =~ ^$1-[0-9]{8}T[0-9]{6}Z\.dump$ ]] || echo "$name"
	done < <(find "$DIR" -maxdepth 1 -name '*.dump' -printf '%f\n' | sort)
}

# save <préfixe> <nombre gardé>
save() {
	local prefix=$1 keep=$2 final days cutoff old taken held
	final=$DIR/$prefix-$(date -u +%Y%m%dT%H%M%SZ)
	# Une sauvegarde n'en écrase jamais une autre : le nom est à la seconde près.
	if [[ -e $final.dump ]]; then
		sleep 1
		final=$DIR/$prefix-$(date -u +%Y%m%dT%H%M%SZ)
	fi
	# Restes d'une sauvegarde coupée : réécrits à chaque passage.
	pg_dump -d waqf --format=custom >"$DIR/.part.dump" || die "export en échec"
	[[ -s $DIR/.part.dump ]] || die "export vide"
	pg_restore --list "$DIR/.part.dump" >/dev/null || die "export illisible, sauvegarde refusée"
	pg_dumpall --roles-only --no-role-passwords >"$DIR/.part.roles.sql" || die "export des rôles en échec"
	[[ -s $DIR/.part.roles.sql ]] || die "export des rôles vide"
	# Boîtes qu'une restauration a coupées et pas encore rallumées : l'export dit « coupée », pas pourquoi (restore.sh).
	held=$(psql -d waqf -v ON_ERROR_STOP=1 -tAXc "SELECT shobj_description(oid, 'pg_database') FROM pg_database WHERE datname = 'waqf'") || {
		echo "backup.sh : boîtes coupées par une restauration illisibles, pas notées avec cette sauvegarde" >&2
		held=""
	}
	held=$(sed 1d <<<"$held")
	sync "$DIR/.part.dump" "$DIR/.part.roles.sql"
	[[ -z $held ]] || printf '%s\n' "$held" >"$final.held"
	mv "$DIR/.part.dump" "$final.dump"
	mv "$DIR/.part.roles.sql" "$final.roles.sql"
	while IFS= read -r old; do
		forget "$old"
	done < <(written "$prefix" | head -n "-$keep")
	# Âge annoncé, toutes les sortes, avec un jour de marge ; illisible ou hors bornes : rien ne part par âge.
	if ! days=$(psql -d waqf -v ON_ERROR_STOP=1 -tAXc "SELECT org_backup_days FROM public.service_settings"); then
		echo "backup.sh : âge maximal illisible, rien n'est effacé par âge" >&2
	elif [[ $days =~ ^[1-9][0-9]{0,3}$ ]] && ((days <= BACKUP_DAYS_MAX)); then
		((days >= BACKUP_DAYS_FLOOR)) || days=$BACKUP_DAYS_FLOOR
		cutoff=$(date -u -d "$((days - 1)) days ago" +%Y%m%dT%H%M%SZ)
		while IFS= read -r old; do
			taken=${old%.dump}
			[[ $DIR/$old == "$final.dump" || ${taken##*-} > $cutoff ]] || forget "$old"
		done < <(written '(waqf|avant-changement|avant-restauration)')
	elif [[ -n $days ]]; then
		echo "backup.sh : âge maximal hors bornes, rien n'est effacé par âge" >&2
	fi
	echo "sauvegarde : $final.dump"
}

# Une par jour UTC, à partir de l'heure réglée ; la toute première sans attendre.
due() {
	local last today
	last=$(written waqf | tail -n 1)
	[[ -n $last ]] || return 0
	today=$(date -u +%Y%m%d)
	[[ ${last:5:8} < $today ]] && ((10#$(date -u +%H) >= WAQF_BACKUP_HOUR))
}

# L'application écoute : ses migrations sont finies, une sauvegarde ne les gêne pas (ce conteneur démarre avant elles).
app_up() { (exec 3<>"/dev/tcp/127.0.0.1/${WAQF_APP_PORT:-8080}") 2>/dev/null; }

drill_due() {
	local days=$DRILL_DAYS
	[[ -n $(written waqf) ]] || return 1
	[[ $(head -c 3 "$DIR/restore-check.last" 2>/dev/null) == "OK " ]] || days=1
	[[ -z $(find "$DIR" -maxdepth 1 -name restore-check.last -mmin "-$((days * 24 * 60))") ]]
}

umask 077
mkdir -p "$DIR"
case ${1:-} in
check)
	[[ -n $(find "$DIR" -maxdepth 1 -name 'waqf-*.dump' -mmin "-$MAX_AGE_MINUTES" -print -quit) ]] || die "aucune sauvegarde de moins de 36 h"
	exit 0
	;;
now | before-change | before-restore | watch) ;;
*) die "usage : backup.sh now | before-change | before-restore | watch | check" ;;
esac
PGPASSWORD=$(<"$SECRET")
export PGPASSWORD

# Une à la fois : deux sauvegardes écriraient le même fichier.
[[ $1 == watch ]] || exec 9>"$DIR/.lock"
case $1 in
now)
	flock --nonblock 9 || die "une autre sauvegarde est en cours"
	save waqf "$KEEP"
	;;
before-restore)
	flock --timeout "$LOCK_SECONDS" 9 || die "une autre sauvegarde est en cours"
	save avant-restauration "$KEEP_BEFORE"
	;;
before-change)
	# Une question sans réponse n'est pas une base neuve.
	tables=$(psql -d waqf -v ON_ERROR_STOP=1 -tAXc "SELECT to_regclass('public._sqlx_migrations') IS NOT NULL") || die "état de la base illisible"
	if [[ $tables == f ]]; then
		# Base neuve : rien à sauvegarder. Avec des sauvegardes à côté, c'est que la vraie base n'est pas là (mauvais disque, disque
		# perdu) : démarrer à vide ferait effacer ses sauvegardes une à une.
		[[ -z $(written '(waqf|avant-changement|avant-restauration)') || ${WAQF_ACCEPT_EMPTY:-} == true ]] ||
			die "base vide alors que des sauvegardes existent : vérifier le disque de la base (acceptEmptyDatabase, docs/KUBERNETES.md)"
		exit 0
	fi
	[[ ! -f $DIR/image || $(<"$DIR/image") != "$WAQF_IMAGE" ]] || exit 0
	flock --timeout "$LOCK_SECONDS" 9 || die "une autre sauvegarde est en cours"
	save avant-changement "$KEEP_BEFORE"
	# Noté tout de suite : une migration qui échoue et se relance en boucle n'efface pas les sauvegardes d'avant.
	printf '%s\n' "$WAQF_IMAGE" >"$DIR/image.part"
	mv "$DIR/image.part" "$DIR/image"
	;;
watch)
	# L'arrêt du pod n'attend pas la fin d'un export.
	child=
	trap '[[ -z $child ]] || kill "$child" 2>/dev/null || true; exit 0' TERM INT
	while true; do
		# Processus à part : son échec se dit et se réessaie.
		if app_up && due; then
			bash "$0" now &
			child=$!
			wait "$child" || echo "backup.sh : ECHEC de la sauvegarde du jour, nouvel essai dans $WATCH_SECONDS s" >&2
		fi
		if app_up && drill_due; then
			bash "${0%/*}/restore.sh" check &
			child=$!
			wait "$child" || echo "backup.sh : ECHEC de l'exercice de restauration, nouvel essai demain" >&2
		fi
		sleep "$WATCH_SECONDS" &
		child=$!
		wait "$child"
	done
	;;
esac
