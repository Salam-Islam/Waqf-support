#!/usr/bin/env bash
# Restauration dans le cluster (P2-T53b), côté pod. Se lance depuis son poste par deploy/helm/restore.sh, qui pose les questions.
# Mêmes règles que deploy/stack/restore.sh : sauvegarde chargée et vérifiée à côté de la base en service, celle-ci sauvegardée puis
# remplacée d'un seul geste, gardée jusqu'au redémarrage réussi ; aucune réponse ne part d'une base restaurée.
# Un pod ne sait pas arrêter un seul de ses conteneurs : l'échange se fait donc au démarrage du pod, avant l'application (`apply`).
#   list                 une ligne par sauvegarde, de la plus récente à la plus ancienne
#   state                où en est la restauration (aucune, chargee, voulue, essai, annulee ou retenue) et sa sauvegarde
#   receive <nom> <empreinte>  range un fichier de sauvegarde venu d'ailleurs, lu sur l'entrée standard (restore.sh --from)
#   load <nom>.dump      charge et vérifie, sans rien changer au service
#   want <nom>.dump      demande l'échange, fait au prochain démarrage du pod s'il a lieu dans l'heure
#   undo <nom>.dump      demande la remise de la base d'avant, de même ; rien à remettre : oublie la sauvegarde chargée
#   apply                au démarrage du pod seulement : fait ce qui a été demandé
#   forget <nom>.dump    oublie la sauvegarde chargée, seulement si rien n'a été demandé (commande arrêtée)
#   expire               oublie une sauvegarde chargée puis abandonnée (au démarrage du pod, et par backup.sh watch)
#   confirm              l'application marche sur la base restaurée : l'ancienne est supprimée
#   held | release       boîtes dont l'envoi est coupé depuis la restauration ; oublie cette liste
#   check                exercice : dernière sauvegarde rejouée dans une base jetable (chaque semaine, par backup.sh watch)
# L'état est écrit en commentaire de la base qu'il décrit : il change avec elle, dans la même transaction, et la suit si elle est remise.
set -euo pipefail
umask 077

readonly DIR=${WAQF_BACKUPS:-/backups/waqf}
readonly SECRET=${WAQF_SUPERUSER_SECRET:-/run/secrets/superuser_password}
readonly HERE=${0%/*}
readonly LOADED=waqf_restauration  # base où la sauvegarde est chargée
readonly BEFORE=waqf_avant         # base remplacée, gardée jusqu'à `confirm`
readonly SCRATCH=waqf_restore_check # base jetable de l'exercice
readonly NAME='(waqf|avant-changement|avant-restauration)-([0-9]{4})([0-9]{2})([0-9]{2})T([0-9]{2})([0-9]{2})([0-9]{2})Z\.dump'
readonly SPREAD=8 # une sauvegarde est compressée : place comptée pour la base qu'elle rend
readonly MARGIN_KIB=$((2 * 1024 * 1024))
readonly DOT_SECONDS=20
readonly WANTED_SECONDS=${WAQF_WANTED_SECONDS:-3600} # au-delà, une demande que personne n'a menée au bout ne vaut plus
# Une sauvegarde chargée puis jamais échangée est une copie de la base, personnes effacées depuis comprises : elle ne reste pas. Un jour et
# non une heure : avec --from, les fichiers des emails partent entre le chargement et la demande.
readonly LOADED_SECONDS=${WAQF_LOADED_SECONDS:-86400}
readonly ASIDE=waqf-restauration-gardee # commentaire de la base quittée que rien n'a pu sauvegarder : `expire` la laisse
readonly RESULT=$DIR/restore-check.last
readonly HEADS=$DIR/audit-heads.log
readonly KEEP_HEADS=60
readonly DAMAGED=$DIR/files-damaged.log
readonly DESK=${WAQF_DESK:-/desk} # échange avec le conteneur `files` (files.sh), qui seul lit les fichiers des emails
readonly DRILL_LOCK=$DIR/.drill.lock
readonly DESK_SECONDS=${WAQF_DESK_SECONDS:-1800}
readonly RECHECK_SECONDS=${WAQF_RECHECK_SECONDS:-60}
readonly HEAD_RE='^[0-9]+ [0-9a-f]{64}$'
readonly CHAIN="SELECT coalesce(audit.verify_chain()::text, 'intact')"
readonly HEAD="SELECT seq || ' ' || encode(hash, 'hex') FROM audit.audit_log ORDER BY seq DESC LIMIT 1"
readonly NEWEST='SELECT coalesce(max(version), 0) FROM public._sqlx_migrations WHERE success'
export PGHOST=/run/waqf-pg PGUSER=postgres PGOPTIONS='-c client_min_messages=warning'

die() {
	reason=$*
	echo "restauration : $*" >&2
	exit 1
}
# sql <base> [options de psql] : requête lue sur l'entrée standard.
sql() { psql -X -q -At -v ON_ERROR_STOP=1 -d "$@"; }
drop() { sql postgres <<<"DROP DATABASE IF EXISTS $1 WITH (FORCE)"; }
# note <base> : première ligne « waqf-restauration <état> <sauvegarde> <heure> », puis une adresse de boîte par ligne.
note() { sql postgres <<<"SELECT coalesce(shobj_description(oid, 'pg_database'), '') FROM pg_database WHERE datname = '$1'"; }
# write <base> <état> <sauvegarde> <adresses>
write() { sql postgres -v note="waqf-restauration $2 $3 $(date +%s)${4:+$'\n'$4}" <<<"COMMENT ON DATABASE $1 IS :'note';"; }
# has_schema <base> : t ou f.
has_schema() { sql "$1" <<<"SELECT to_regclass('public._sqlx_migrations') IS NOT NULL"; }
# taken <nom> : date lisible d'une sauvegarde.
taken() {
	[[ $1 =~ ^$NAME$ ]] || return 1
	echo "${BASH_REMATCH[4]}/${BASH_REMATCH[3]}/${BASH_REMATCH[2]} à ${BASH_REMATCH[5]} h ${BASH_REMATCH[6]} UTC"
}
# read_state [base…] : remplit `state`, `dump` et `held`. Une demande en attente est sur la base chargée ; le reste, sur la base en service.
read_state() {
	local text base
	state=aucune dump="" held="" since=0
	(($# > 0)) || set -- "$LOADED" waqf
	for base in "$@"; do
		text=$(note "$base") || die "état illisible : PostgreSQL ne répond pas"
		if [[ ${text%%$'\n'*} =~ ^waqf-restauration\ (chargee|voulue|essai|annulee|retenue)\ ($NAME)\ ([0-9]+)$ ]]; then
			state=${BASH_REMATCH[1]} dump=${BASH_REMATCH[2]} since=${BASH_REMATCH[10]}
			[[ $text != *$'\n'* ]] || held=${text#*$'\n'}
			return 0
		fi
	done
}
# create <base> : comme 10-waqf.sql, l'export ne contient pas ce qui touche la base elle-même.
create() {
	sql postgres <<SQL
CREATE DATABASE $1 OWNER migrator TEMPLATE template0 ENCODING 'UTF8' LOCALE_PROVIDER builtin BUILTIN_LOCALE 'PG_UNICODE_FAST' LOCALE 'C.UTF-8';
REVOKE TEMPORARY ON DATABASE $1 FROM PUBLIC;
ALTER DATABASE $1 SET jit = off;
SQL
}
# room <Kio> : place libre sur le disque de la base, que ce conteneur ne monte pas : PostgreSQL la demande lui-même.
room() {
	local free
	free=$(sql postgres <<<"CREATE TEMP TABLE room (line text); COPY room FROM PROGRAM 'df -Pk /var/lib/postgresql | tail -n 1 | tr -s \" \" | cut -d \" \" -f 4'; SELECT line FROM room;") || return 1
	[[ $free =~ ^[0-9]+$ ]] && ((free > $1))
}
# Un signe de vie pendant un long travail : une connexion muette est coupée par certains hébergeurs.
dots=
talk() {
	(exec 9>&- 7>&-; while sleep "$DOT_SECONDS" >/dev/null 2>&1; do printf . >&2; done) &
	dots=$!
}
hush() {
	[[ -n $dots ]] || return 0
	kill "$dots" 2>/dev/null || true
	wait "$dots" 2>/dev/null || true
	dots=
}
one_at_a_time() {
	exec 9>"$DIR/.restore.lock"
	flock --nonblock 9 || die "une restauration ou un exercice est déjà en cours"
}

# receive <nom> <empreinte> : rangé seulement s'il est arrivé entier. Un nom déjà pris par un autre contenu n'est jamais remplacé.
receive() {
	local name=$1 part=$DIR/.recu sum
	[[ $name =~ ^$NAME$ || ${name%.roles.sql}.dump =~ ^$NAME$ ]] || die "nom de sauvegarde inattendu : $name"
	one_at_a_time
	trap 'rm -f -- "$DIR/.recu"' EXIT
	cat >"$part" || die "$name pas écrit : place libre sur le disque « backups » ? (persistence.backups.size)"
	sum=$(sha256sum <"$part")
	[[ ${sum%% *} == "$2" ]] || die "$name arrivé incomplet"
	[[ ! -e $DIR/$name ]] || cmp -s "$part" "$DIR/$name" || die "une autre sauvegarde s'appelle déjà $name dans ce cluster ; rien n'a été changé"
	sync "$part"
	mv "$part" "$DIR/$name"
}

load() {
	local name=$1 when schema loaded serving chain live now
	when=$(taken "$name") && [[ -s $DIR/$name ]] || die "sauvegarde introuvable : $name"
	one_at_a_time
	read_state
	[[ $state == aucune || $state == chargee || $state == retenue ]] || die "une restauration n'est pas finie ; relancer deploy/helm/restore.sh sans nom de sauvegarde"
	# Restes d'un passage interrompu ou d'une ancienne base que `confirm` n'a pas pu supprimer.
	drop "$LOADED" && drop "$BEFORE" || die "base d'un passage précédent impossible à supprimer ; rien n'a été changé"
	read_state waqf
	room $((SPREAD * $(du -k "$DIR/$name" | cut -f1) + MARGIN_KIB)) || die "pas assez de place libre sur le disque de la base (persistence.database.size) ; rien n'a été changé"
	trap 'drop "$LOADED" >/dev/null 2>&1 || true; hush' EXIT
	talk
	schema=$(has_schema waqf) || die "base en service illisible ; rien n'a été changé"
	if [[ $schema == f && -s $DIR/${name%.dump}.roles.sql ]]; then
		# Disque de la base perdu : la base neuve n'a pas encore les rôles que l'export cite. Ceux qui existent déjà donnent une erreur
		# sans effet ; un rôle qui manquerait encore arrête pg_restore juste après.
		psql -X -q -d postgres -f "$DIR/${name%.dump}.roles.sql" >/dev/null 2>&1 || true
	fi
	create "$LOADED" || die "base impossible à créer ; rien n'a été changé"
	pg_restore --exit-on-error -d "$LOADED" "$DIR/$name" || die "sauvegarde illisible ou incomplète ; rien n'a été changé"
	loaded=$(sql "$LOADED" <<<"$NEWEST") || die "schéma illisible ; rien n'a été changé"
	[[ $loaded =~ ^[1-9][0-9]*$ ]] || die "sauvegarde sans schéma ; rien n'a été changé"
	now="vide (disque neuf)"
	if [[ $schema == t ]]; then
		serving=$(sql waqf <<<"$NEWEST") || die "schéma illisible ; rien n'a été changé"
		((loaded <= serving)) || die "cette sauvegarde vient d'une version plus récente que celle en service : mettre à jour d'abord ; rien n'a été changé"
		now=$(sql waqf <<<"SELECT count(*) || ' demande(s), la dernière du ' || coalesce(to_char(max(created_at) AT TIME ZONE 'UTC', 'DD/MM/YYYY'), '(aucune)') FROM public.conversations") ||
			die "base en service illisible ; rien n'a été changé"
	fi
	chain=$(sql "$LOADED" <<<"$CHAIN") || die "journal d'audit illisible ; rien n'a été changé"
	[[ $chain == intact ]] || die "journal d'audit rompu dans cette sauvegarde (ligne $chain) : en choisir une autre ; rien n'a été changé"
	# Envoi coupé dès maintenant, avant que cette base puisse servir. L'application retient ensuite elle-même la file d'une boîte coupée
	# (store::send). Restent aussi à rallumer les boîtes qu'une restauration précédente avait coupées, ici ou dans cette sauvegarde (`.held`).
	live=$(sql "$LOADED" <<<"UPDATE public.mailboxes SET send_mode = 'parallel' WHERE send_mode = 'live' RETURNING address") ||
		die "envoi impossible à couper dans cette sauvegarde ; rien n'a été changé"
	write "$LOADED" chargee "$name" "$({
		printf '%s\n' "$held" "$live"
		cat "$DIR/${name%.dump}.held" 2>/dev/null || true
	} | sed '/^$/d' | sort -u)" || die "état impossible à écrire ; rien n'a été changé"
	hush
	trap - EXIT
	echo "Base en service  : $now"
	echo "Sauvegarde       : $when"
	[[ $schema == t ]] || echo "ATTENTION : version de la sauvegarde pas comparée. L'application installée doit être de la même version, ou plus récente."
}

# Le nom est exigé : quelqu'un d'autre a pu charger une autre sauvegarde entre la question et la réponse.
want() {
	one_at_a_time
	read_state
	[[ ($state == chargee || $state == voulue) && $dump == "$1" ]] || die "$1 n'est plus la sauvegarde chargée"
	write "$LOADED" voulue "$dump" "$held"
}

undo() {
	one_at_a_time
	read_state
	[[ $dump == "$1" ]] || die "aucune restauration de $1 à annuler"
	case $state in
	chargee | voulue) drop "$LOADED" ;;
	essai) write waqf annulee "$dump" "$held" ;;
	annulee) ;;
	*) die "restauration de $1 déjà confirmée" ;;
	esac
}

forget() {
	one_at_a_time
	read_state
	[[ $state != chargee || $dump != "$1" ]] || drop "$LOADED"
}

expire() {
	local orphan
	exec 9>"$DIR/.restore.lock"
	# Une restauration ou un exercice en cours : au prochain passage.
	flock --nonblock 9 || return 0
	# Sans commentaire : un chargement tué avant la fin (le verrou dit qu'aucun ne tourne).
	orphan=$(sql postgres <<<"SELECT 1 FROM pg_database WHERE datname = '$LOADED' AND shobj_description(oid, 'pg_database') IS NULL") ||
		die "état illisible : PostgreSQL ne répond pas"
	read_state
	[[ -n $orphan ]] || { [[ $state == chargee ]] && (($(date +%s) - since > LOADED_SECONDS)); } || return 0
	# Jamais d'arrêt ici : un ménage raté n'empêche pas l'application de démarrer.
	if drop "$LOADED"; then
		echo "restauration : sauvegarde chargée puis abandonnée, supprimée"
	else
		echo "restauration : sauvegarde chargée puis abandonnée pas supprimée, nouvel essai plus tard" >&2
	fi
}

apply() {
	local schema
	read_state
	case $state in
	voulue)
		if (($(date +%s) - since > WANTED_SECONDS)); then
			drop "$LOADED" || die "demande trop ancienne, base chargée impossible à supprimer"
			echo "restauration : ABANDONNÉE, demandée il y a trop longtemps ; rien n'a changé" >&2
			return 0
		fi
		# Un échec ici abandonne la restauration et laisse démarrer l'application sur sa base : personne n'est peut-être devant l'écran.
		schema=$(has_schema waqf) || die "base en service illisible"
		if [[ $schema == t ]] && ! bash "$HERE/backup.sh" before-restore; then
			drop "$LOADED" || die "restauration abandonnée, base chargée impossible à supprimer"
			echo "restauration : ABANDONNÉE, la base en service n'a pas pu être sauvegardée (raison plus haut) ; rien n'a changé" >&2
			return 0
		fi
		sql postgres -v note="waqf-restauration essai $dump $(date +%s)${held:+$'\n'$held}" >/dev/null <<SQL || die "échange des bases en échec, nouvel essai dans un instant"
SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE datname IN ('waqf', '$LOADED');
BEGIN;
ALTER DATABASE waqf RENAME TO $BEFORE;
ALTER DATABASE $LOADED RENAME TO waqf;
COMMENT ON DATABASE waqf IS :'note';
COMMIT;
SQL
		echo "restauration : la base est celle de $dump, l'ancienne est gardée jusqu'à la confirmation"
		;;
	annulee)
		# L'équipe a pu travailler sur la base restaurée : elle part avec une sauvegarde, ou elle reste.
		local saved=1 mark=NULL
		bash "$HERE/backup.sh" before-restore || saved=0
		((saved == 1)) || mark="'$ASIDE'"
		sql postgres >/dev/null <<SQL || die "remise de la base d'avant en échec : elle s'appelle $BEFORE, et sa sauvegarde est la plus récente « avant-restauration »"
SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE datname IN ('waqf', '$BEFORE');
BEGIN;
ALTER DATABASE waqf RENAME TO $LOADED;
ALTER DATABASE $BEFORE RENAME TO waqf;
COMMENT ON DATABASE $LOADED IS $mark;
COMMIT;
SQL
		if ((saved == 0)); then
			echo "restauration : la base quittée n'a pas pu être sauvegardée ; elle reste sous le nom $LOADED jusqu'à la prochaine restauration" >&2
		else
			drop "$LOADED" || echo "restauration : base $LOADED pas supprimée, elle prend de la place" >&2
		fi
		echo "restauration : ANNULÉE, la base d'avant est remise"
		# Sinon une sauvegarde de nuit faite pendant l'essai, de la base quittée, resterait la dernière. Sur un disque neuf, la base remise est
		# vide : elle ne prend la place d'aucune sauvegarde.
		[[ $(has_schema waqf) != t ]] || bash "$HERE/backup.sh" now >/dev/null ||
			echo "restauration : base remise pas encore sauvegardée, elle le sera cette nuit" >&2
		;;
	*) expire ;;
	esac
}

confirm() {
	read_state
	[[ $state == essai ]] || die "aucune restauration à confirmer"
	# Les lignes d'audit relevées par l'exercice avant la restauration n'existent plus toutes dans cette base : relevé mis de côté, pas effacé.
	[[ ! -e $HEADS ]] || mv "$HEADS" "${HEADS%.log}.avant-$(date -u +%Y%m%dT%H%M%SZ).log" || die "relevé des lignes d'audit impossible à mettre de côté"
	if [[ -n $held ]]; then
		write waqf retenue "$dump" "$held" || die "état impossible à écrire"
	else
		sql postgres <<<"COMMENT ON DATABASE waqf IS NULL" || die "état impossible à écrire"
	fi
	drop "$BEFORE" || echo "restauration : ancienne base $BEFORE pas supprimée, elle prend de la place" >&2
	# L'exercice et la prochaine nuit partent de cette base, pas de celle d'avant.
	talk
	bash "$HERE/backup.sh" now >/dev/null || echo "restauration : base restaurée pas encore sauvegardée, elle le sera cette nuit" >&2
	hush
}

# Boîtes encore coupées parmi celles de la liste : relancer la commande après une coupure ne rallume rien deux fois.
held_boxes() {
	read_state waqf
	[[ $state == retenue ]] || return 0
	sql waqf -v held="$held" <<<"SELECT address FROM public.mailboxes WHERE send_mode = 'parallel' AND address = ANY (string_to_array(:'held', E'\n')) ORDER BY address"
}

# needed_passwords : noms des mots de passe exigés par les boîtes en service de la base chargée. `to_jsonb` : une vieille sauvegarde peut ne
# pas avoir la seconde colonne.
needed_passwords() {
	sql "$LOADED" <<<"SELECT DISTINCT ref FROM public.mailboxes m, unnest(ARRAY[m.secret_ref, to_jsonb(m) ->> 'smtp_secret_ref']) AS ref WHERE m.enabled AND ref IS NOT NULL ORDER BY ref"
}

release() {
	local left
	left=$(held_boxes) || die "boîtes illisibles"
	[[ -z $left ]] || die "boîte(s) encore coupée(s) : ${left//$'\n'/ }"
	read_state waqf
	[[ $state != retenue ]] || sql postgres <<<"COMMENT ON DATABASE waqf IS NULL"
}

# read_files <empreintes> : les fait relire par le conteneur `files`. Réponse dans `answer` ; sa dernière ligne dit que tout a été vu.
read_files() {
	local waited=0 id=$RANDOM$RANDOM$RANDOM
	# Un numéro par demande : la réponse tardive à un exercice abandonné ne sert jamais au suivant.
	rm -f "$DESK"/ask.* "$DESK"/answer.*
	printf '%s\n' "$1" >"$DESK/.ask" && chmod 640 "$DESK/.ask" && mv "$DESK/.ask" "$DESK/ask.$id" || die "dossier d'échange $DESK inutilisable"
	until [[ -e $DESK/answer.$id ]]; do
		((waited < DESK_SECONDS)) || die "le conteneur « files » ne répond pas (voir son journal)"
		sleep 1
		waited=$((waited + 1))
	done
	answer=$(<"$DESK/answer.$id")
	[[ ${answer##*$'\n'} =~ ^fin\ ([0-9]+)\ ([0-9]+)$ && ${BASH_REMATCH[1]} == "$(wc -l <<<"$1")" ]] || die "lecture des fichiers interrompue"
}
# still_used <empreintes> : celles que la base en service garde encore.
still_used() {
	local now
	now=$(bash "$HERE/backup.sh" kept waqf) || return 1
	grep -xF -f <(printf '%s\n' "$1") <<<"$now" || [[ $? -eq 1 ]]
}

# Mêmes contrôles que deploy/stack/restore-check.sh (requêtes comparées par un test) : la base, puis les fichiers des emails sur leur
# disque. Ils ne sont pas dans la sauvegarde : c'est leur présence et leur contenu qui sont vérifiés, pas leur copie hors du cluster.
finish_check() {
	local code=$?
	hush
	drop "$SCRATCH" >/dev/null 2>&1 || true
	if ((code == 0)) && [[ -n $verdict ]]; then
		echo "OK $(date -u +%Y-%m-%dT%H:%M:%SZ) $verdict" >"$RESULT"
	else
		echo "ECHEC $(date -u +%Y-%m-%dT%H:%M:%SZ) $reason" >"$RESULT"
	fi
}
check() {
	local latest taken size migrations chain head missing expected accounts passkeys lost line kept=()
	# Tenu jusqu'au bout, à la différence de l'autre verrou.
	exec 7>"$DRILL_LOCK"
	flock --nonblock 7 || die "un exercice est déjà en cours"
	local files total=0 readable=0 answer bad used="" damaged=""
	one_at_a_time
	read_state
	# Le relevé des lignes d'audit est encore celui de la base d'avant : l'exercice crierait à tort.
	[[ $state != essai && $state != annulee ]] || die "exercice remis : une restauration n'est pas finie"
	reason="arrêt inattendu" verdict=
	trap finish_check EXIT
	latest=$(find "$DIR" -maxdepth 1 -type f -regextype posix-extended -regex ".*/waqf-[0-9]{8}T[0-9]{6}Z\.dump" -printf '%f\n' | sort | tail -n 1)
	[[ $latest =~ ^$NAME$ ]] || die "aucune sauvegarde à restaurer"
	taken="${BASH_REMATCH[2]}-${BASH_REMATCH[3]}-${BASH_REMATCH[4]} ${BASH_REMATCH[5]}:${BASH_REMATCH[6]}:${BASH_REMATCH[7]}+00"
	grep -q '^CREATE ROLE app_rw' "$DIR/${latest%.dump}.roles.sql" || die "fichier des rôles absent ou sans le rôle app_rw pour $latest"
	drop "$SCRATCH" || die "base jetable précédente impossible à supprimer"
	size=$(sql waqf <<<"SELECT pg_database_size('waqf') / 1024") || die "taille de la base illisible"
	room $((3 * size)) || die "pas assez de place libre pour restaurer sans risque (moins de 3 fois la base)"
	create "$SCRATCH" && sql postgres <<<"REVOKE ALL ON DATABASE $SCRATCH FROM PUBLIC" || die "base jetable impossible à créer"
	pg_restore --exit-on-error -d "$SCRATCH" "$DIR/$latest" || die "restauration de $latest en échec"
	migrations=$(sql "$SCRATCH" <<<'SELECT count(*) FROM public._sqlx_migrations WHERE success') || die "schéma restauré illisible"
	[[ $migrations =~ ^[1-9][0-9]*$ ]] || die "sauvegarde sans schéma (aucune migration inscrite)"
	chain=$(sql "$SCRATCH" <<<"$CHAIN") || die "chaîne d'audit restaurée invérifiable"
	[[ $chain == intact ]] || die "chaîne d'audit rompue dans la sauvegarde $latest (ligne $chain)"
	chain=$(sql waqf <<<"$CHAIN") || die "chaîne d'audit en service invérifiable"
	[[ $chain == intact ]] || die "chaîne d'audit rompue en service (ligne $chain)"

	# Dernière ligne d'audit de la sauvegarde et celles des exercices précédents : données (COPY), jamais collées dans une requête.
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

	# Comptes et clés d'accès. Dix minutes de marge : une création pas encore validée au moment de l'export.
	expected=$(sql waqf <<<"SELECT 'a ' || id FROM public.agents WHERE created_at < timestamptz '$taken' - interval '10 minutes'
UNION ALL SELECT 'p ' || encode(credential_id, 'hex') FROM public.agent_passkeys WHERE created_at < timestamptz '$taken' - interval '10 minutes'") ||
		die "comptes en service illisibles"
	accounts=$(grep -c '^a ' <<<"$expected") || true
	passkeys=$(grep -c '^p ' <<<"$expected") || true
	if [[ -n $expected ]]; then
		lost=$({
			echo "CREATE TEMP TABLE expected (kind text NOT NULL, id text NOT NULL);"
			echo "GRANT SELECT ON expected TO app_rw;"
			echo "COPY expected FROM STDIN (DELIMITER ' ');"
			printf '%s\n' "$expected"
			echo '\.'
			echo "SET ROLE app_rw;"
			echo "SELECT count(*) FROM expected e WHERE NOT EXISTS (SELECT 1 FROM public.agents a WHERE e.kind = 'a' AND a.id::text = e.id)
			AND NOT EXISTS (SELECT 1 FROM public.agent_passkeys p WHERE e.kind = 'p' AND encode(p.credential_id, 'hex') = e.id);"
		} | sql "$SCRATCH") || die "comparaison des comptes en échec"
		[[ $lost == 0 ]] || die "$lost compte(s) ou clé(s) d'accès en service absent(s) de la sauvegarde $latest"
	fi
	files=$(bash "$HERE/backup.sh" kept "$SCRATCH") || die "liste des fichiers attendus illisible"
	drop "$SCRATCH" || die "base jetable impossible à supprimer"
	head=$(sql waqf <<<"$HEAD") || die "tête de la chaîne en service illisible"
	if [[ -n $head ]]; then
		{
			[[ ! -e $HEADS ]] || tail -n "$((KEEP_HEADS - 1))" "$HEADS" | grep -vxF -- "$head" || true
			echo "$head"
		} >"$HEADS.tmp"
		mv "$HEADS.tmp" "$HEADS"
	fi

	# En dernier, et sans tenir le verrou : une lecture peut durer un quart d'heure, une restauration ne doit pas l'attendre.
	exec 9>&-
	if [[ -n $files ]]; then
		total=$(wc -l <<<"$files")
		# Tirés au hasard, sauf ceux déjà trouvés abîmés, relus d'abord : sinon le tirage suivant les raterait, et l'exercice redirait OK.
		talk
		read_files "$({
			[[ ! -s $DAMAGED ]] || grep -xF -f "$DAMAGED" <<<"$files" || true
			grep -vxF -f <(cat "$DAMAGED" 2>/dev/null || true) <<<"$files" | shuf || true
		})"
		hush
		readable=${answer##* }
		bad=$(sed '$d' <<<"$answer")
		! grep -qvE '^((absent|altere) [0-9a-f]{64})?$' <<<"$bad" || die "lecture des fichiers : réponse illisible"
		if [[ -n $bad ]]; then
			# Demandé après la lecture, puis une seconde fois : un fichier purgé ou effacé entre-temps n'est pas une perte.
			used=$(still_used "$(cut -d " " -f 2 <<<"$bad")") || die "recherche des fichiers manquants en échec"
			if [[ -n $used ]]; then
				sleep "$RECHECK_SECONDS"
				used=$(still_used "$used") || die "recherche des fichiers manquants en échec"
			fi
			[[ -z $used ]] || damaged=$(sed -n 's/^altere //p' <<<"$bad" | grep -xF -f <(printf '%s\n' "$used")) || true
		fi
	fi
	printf '%s' "${damaged:+$damaged$'\n'}" >"$DAMAGED"
	[[ -z $used ]] || die "$(wc -l <<<"$used") fichier(s) encore attendu(s) par la base, absent(s) du disque ou abîmé(s), dont : $(head -n 5 <<<"$used" | cut -c 1-12 | tr '\n' ' ')"
	verdict="$latest migrations=$migrations têtes=${#kept[@]} comptes=$accounts clés=$passkeys fichiers=$total lus=$readable"
	echo "exercice de restauration réussi : $verdict"
}

mkdir -p "$DIR"
PGPASSWORD=$(<"$SECRET")
export PGPASSWORD
case ${1:-}:$# in
list:1)
	find "$DIR" -maxdepth 1 -type f -regextype posix-extended -regex ".*/$NAME" -printf '%f\n' |
		awk '{ stamp = $0; sub(/^[a-z-]*-/, "", stamp); print stamp, $0 }' | sort -r | cut -d' ' -f2 |
		while IFS= read -r name; do
			kind=""
			[[ $name != avant-changement-* ]] || kind=" (juste avant un changement de version)"
			[[ $name != avant-restauration-* ]] || kind=" (juste avant une restauration)"
			echo "$name $(taken "$name")$kind"
		done
	;;
state:1)
	read_state
	echo "$state $dump"
	;;
receive:3) receive "$2" "$3" ;;
load:2 | want:2 | undo:2 | forget:2) "$1" "$2" ;;
apply:1 | expire:1 | confirm:1 | release:1 | check:1) "$1" ;;
held:1) held_boxes ;;
passwords:1) needed_passwords ;;
*) die "usage : voir l'en-tête de ce fichier" ;;
esac
