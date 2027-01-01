#!/usr/bin/env bash
# Sauvegarde de la base dans le cluster (P2-T53), mêmes règles que deploy/stack/backup.sh : export vérifié avant d'être gardé,
# rôles à côté sans mot de passe, 14 sauvegardes de nuit, 5 d'avant un changement de version et 5 d'avant une restauration, âge annoncé par la politique
# de confidentialité respecté (plancher 15 jours). Un échec ne touche aucune sauvegarde.
#   backup.sh now              une sauvegarde tout de suite
#   backup.sh before-change    avant les migrations, une fois par changement d'image ($WAQF_IMAGE)
#   backup.sh before-restore   avant qu'une restauration remplace la base (restore.sh)
#   backup.sh watch            une par jour, après $WAQF_BACKUP_HOUR (UTC) ; un échec se réessaie, sans jamais arrêter le pod. Une fois
#                              par semaine, l'exercice de restauration (restore.sh check) ; en échec, réessayé chaque jour
#   backup.sh kept <base>      empreintes des fichiers que cette base garde (restore.sh)
#   backup.sh check            échoue si la dernière a plus de 36 h ; copie hors du cluster réglée : elle aussi
# Attention : ces fichiers sont dans le même cluster, et les pièces jointes n'y sont pas (docs/KUBERNETES.md).
# Copie hors du cluster (WAQF_OFFSITE=true, P2-T53b2) : le pod qui l'envoie ne joint pas la base. `watch` lui ouvre en lecture la dernière
# sauvegarde de nuit et lui écrit la liste des fichiers que la base garde (`kept.list`), chaque fois qu'il touche `offsite/ask`.
set -euo pipefail

readonly KEEP=14
readonly KEEP_BEFORE=5
readonly LOCK_SECONDS=600
readonly DRILL_DAYS=7
readonly DRILL_SECONDS=7200
readonly MAX_AGE_MINUTES=2160 # 36 h
readonly BACKUP_DAYS_MAX=3650 # domain::limits::BACKUP_DAYS_MAX
readonly BACKUP_DAYS_FLOOR=15
readonly WATCH_SECONDS=${WAQF_WATCH_SECONDS:-600}
readonly DIR=${WAQF_BACKUPS:-/backups/waqf}
readonly ANSWER_SECONDS=5 # délai de réponse à la copie hors du cluster
readonly OFFSITE=$DIR/offsite
# Fichiers encore gardés : même règle que deploy/stack/offsite.sh (comparés par un test).
readonly KEPT="SELECT blob_sha256 FROM public.attachments WHERE purged_at IS NULL
	UNION SELECT rendered_sha256 FROM public.attachments WHERE purged_at IS NULL AND rendered_sha256 IS NOT NULL
	UNION SELECT blob_sha256 FROM public.reply_files WHERE purged_at IS NULL
	UNION SELECT raw_sha256 FROM public.inbound_emails i WHERE raw_sha256 IS NOT NULL
		AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id)
		AND (NOT EXISTS (SELECT 1 FROM public.erased_raws e WHERE e.raw_sha256 = i.raw_sha256)
			OR EXISTS (SELECT 1 FROM public.messages m WHERE m.raw_blob_sha256 = i.raw_sha256 AND NOT public.message_of_erased(m.id)))
	UNION SELECT raw_blob_sha256 FROM public.messages m WHERE raw_blob_sha256 IS NOT NULL AND NOT public.message_of_erased(m.id)
		AND NOT EXISTS (SELECT 1 FROM public.inbound_emails i WHERE i.raw_sha256 = m.raw_blob_sha256)"
# Personnes effacées à la demande, notées depuis plus d'une heure : `erasures.list` doit toutes les nommer. Une personne rendue anonyme
# n'y est pas (même date dans les deux colonnes, store::anonymise).
readonly ERASED="SELECT contact_id FROM public.contact_erasures WHERE listed_at IS DISTINCT FROM erased_at AND erased_at < now() - interval '1 hour'"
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

# kept <base> : empreintes des fichiers qu'elle garde.
kept() { psql -d "$1" -v ON_ERROR_STOP=1 -tAX <<<"SELECT encode(blob_sha256, 'hex') FROM ($KEPT) k ORDER BY 1"; }

# answer : ce que la copie hors du cluster demande. Rien n'est écrit dans `offsite/`, le seul dossier où l'autre pod peut écrire.
answer() {
	local latest state
	[[ ${WAQF_OFFSITE:-} == true && $OFFSITE/ask -nt $DIR/kept.list ]] || return 0
	# La copie attend : sauvegarde du jour pas encore faite, ou restauration pas confirmée (la dernière sauvegarde est celle d'une autre base).
	! due || return 0
	state=$(psql -d waqf -v ON_ERROR_STOP=1 -tAXc "SELECT shobj_description(oid, 'pg_database') FROM pg_database WHERE datname = 'waqf'") || return 1
	[[ ! $state =~ ^waqf-restauration\ (essai|annulee)\  ]] || return 0
	latest=$(written waqf | tail -n 1)
	[[ -z $latest ]] || chmod 640 "$DIR/$latest" "$DIR/${latest%.dump}.roles.sql" || return 1
	echo "dump $latest" >"$DIR/.part.list"
	psql -d waqf -v ON_ERROR_STOP=1 -tAX >>"$DIR/.part.list" <<<"SELECT 'days ' || org_backup_days FROM public.service_settings WHERE org_backup_days IS NOT NULL;
SELECT 'file ' || encode(blob_sha256, 'hex') FROM ($KEPT) k;
SELECT 'contact ' || contact_id FROM ($ERASED) e;
SELECT 'fin';" || return 1
	chmod 640 "$DIR/.part.list" && mv "$DIR/.part.list" "$DIR/kept.list"
}

drill_due() {
	local days=$DRILL_DAYS
	[[ -n $(written waqf) ]] || return 1
	[[ $(head -c 3 "$DIR/restore-check.last" 2>/dev/null) == "OK " ]] || days=1
	[[ -z $(find "$DIR" -maxdepth 1 -name restore-check.last -mmin "-$((days * 24 * 60))") ]]
}

umask 077
mkdir -p "$DIR"
if [[ ${WAQF_OFFSITE:-} == true ]]; then
	# Le groupe est celui des seuls conteneurs de l'application et de la copie. Chaque sauvegarde reste en 0600 jusqu'à ce qu'elle parte.
	# Un job parti avant ce conteneur l'a fait créer par Kubernetes, à root : remplacé. Rien de tout cela n'arrête les sauvegardes.
	[[ ! -e $OFFSITE || -O $OFFSITE ]] || rmdir "$OFFSITE" 2>/dev/null || mv "$OFFSITE" "$DIR/.offsite-$(date +%s)" || true
	{ mkdir -p "$OFFSITE" && chmod 750 "$DIR" && chmod 770 "$OFFSITE"; } ||
		echo "backup.sh : dossier de la copie hors du cluster impossible à préparer, elle échouera" >&2
fi
case ${1:-} in
check)
	[[ -n $(find "$DIR" -maxdepth 1 -name 'waqf-*.dump' -mmin "-$MAX_AGE_MINUTES" -print -quit) ]] || die "aucune sauvegarde de moins de 36 h"
	[[ ${WAQF_OFFSITE:-} != true || -n $(find "$OFFSITE" -maxdepth 1 -name last-ok -mmin "-$MAX_AGE_MINUTES") ]] ||
		die "aucune copie hors du cluster réussie depuis 36 h"
	exit 0
	;;
now | before-change | before-restore | watch | kept) ;;
*) die "usage : backup.sh now | before-change | before-restore | watch | kept <base> | check" ;;
esac
PGPASSWORD=$(<"$SECRET")
export PGPASSWORD

if [[ $1 == kept ]]; then
	kept "${2:?base exigée}"
	exit
fi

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
	child= pause=$WATCH_SECONDS
	[[ ${WAQF_OFFSITE:-} != true ]] || pause=$ANSWER_SECONDS
	trap '[[ -z $child ]] || kill "$child" 2>/dev/null || true; exit 0' TERM INT
	while true; do
		# PostgreSQL pas encore prêt : au prochain passage.
		! pg_isready -q || bash "${0%/*}/restore.sh" expire ||
			echo "backup.sh : sauvegarde chargée puis abandonnée pas vérifiée, nouvel essai dans $WATCH_SECONDS s" >&2
		# Processus à part : son échec se dit et se réessaie.
		if app_up && due; then
			bash "$0" now &
			child=$!
			wait "$child" || echo "backup.sh : ECHEC de la sauvegarde du jour, nouvel essai dans $WATCH_SECONDS s" >&2
		fi
		if app_up && drill_due; then
			# Borné : un exercice qui se fige arrêterait aussi les sauvegardes.
			timeout "$DRILL_SECONDS" bash "${0%/*}/restore.sh" check &
			child=$!
			wait "$child" || echo "backup.sh : ECHEC de l'exercice de restauration, nouvel essai demain" >&2
		fi
		# Entre deux contrôles, répondre à la copie hors du cluster. Une panne se dit une fois par contrôle.
		left=$WATCH_SECONDS said=
		while ((left > 0)); do
			began=$SECONDS
			if ! answer && [[ -z $said ]]; then
				echo "backup.sh : ECHEC de la liste des fichiers pour la copie hors du cluster, nouvel essai" >&2
				said=1
			fi
			sleep "$pause" &
			child=$!
			wait "$child"
			left=$((left - (SECONDS - began > pause ? SECONDS - began : pause)))
		done
	done
	;;
esac
