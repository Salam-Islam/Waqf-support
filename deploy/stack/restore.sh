#!/usr/bin/env bash
# Restaurer une sauvegarde en une commande (P2-T54b, OPERATIONS §3). Lancé en root par « waqf restore » :
#   restore.sh                          montre les sauvegardes de ce serveur, demande laquelle
#   restore.sh <nom>.dump               celle-là, dans le dossier des sauvegardes
#   restore.sh --from <dossier>         machine neuve : copie ouverte par offsite-open.sh (backups/ et blobs/), et dans secrets/, si on
#                                       les a gardés, reply_key, ip_hash_key, mailbox-support, mailbox-send et le dossier mailboxes/ de l'ancien serveur
# La sauvegarde est d'abord chargée et vérifiée À CÔTÉ de la base en service, qui continue de tourner. Ensuite seulement l'application
# s'arrête, la base en service est sauvegardée puis remplacée d'un seul geste. Si l'application ne redémarre pas, tout est remis.
# Aucune réponse ne part d'une base restaurée : sa file contient des réponses peut-être déjà parties. Elles sont retenues, et l'envoi
# attend « waqf resume ». Les personnes effacées depuis la sauvegarde le sont de nouveau (liste `erasures.list`, gardée hors de la base).
# WAQF_BACK_FROM, WAQF_BACK_FILES, WAQF_BACK_DIGEST, WAQF_BACK_COPY (waqf rollback seulement) : image en service, fichiers et image de la version d'avant à remettre avec sa
# sauvegarde, et dossier où copier ceux en service pour revenir ; `lay`, `place` et HOOK viennent de cette commande.
# WAQF_PREFIX (tests seulement) : dossier mis devant les chemins du serveur.
set -euo pipefail
umask 077

readonly PREFIX=${WAQF_PREFIX:-}
readonly ROOT=$PREFIX/srv/waqf
readonly TARGET=$ROOT/stack
readonly BACKUPS=$ROOT/backups
readonly LOADED=waqf_restauration # base où la sauvegarde est chargée
readonly BEFORE=waqf_avant        # base en service, gardée jusqu'à ce que la restaurée ait démarré
readonly NAME='(waqf|avant-migration|avant-restauration)-([0-9]{4})([0-9]{2})([0-9]{2})T([0-9]{2})([0-9]{2})[0-9]{2}Z\.dump'
CARRIED=(reply_key ip_hash_key mailbox-support mailbox-send) # et chaque mailboxes/mailbox-…, plus bas
readonly LISTED=20
readonly MARGIN_KIB=$((2 * 1024 * 1024))
readonly SPREAD=8 # une sauvegarde est compressée : place comptée pour la base qu'elle rend
readonly SMOKE_ATTEMPTS=30

die() {
	echo "waqf restore : $*" >&2
	exit 1
}
as_deploy() { runuser -u deploy -- env HOME="$PREFIX/home/deploy" "$@"; }
# setsid : un Ctrl-C arrêterait Docker au milieu de l'échange, malgré le trap.
compose() { as_deploy setsid --wait "$TARGET/waqf-compose" "$@"; }
# base : conteneur de PostgreSQL, relu à chaque fois : un retour arrière peut le recréer en chemin.
base() { docker ps --quiet --filter label=com.docker.compose.project=waqf --filter label=com.docker.compose.service=postgres; }
# sql <base> : requête lue sur l'entrée standard, mot de passe lu par le conteneur seul (comme restore-check.sh).
sql() {
	docker exec -i "$(base)" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) PGOPTIONS="-c client_min_messages=warning" exec psql -h /run/waqf-pg -U postgres -X -q -At -v ON_ERROR_STOP=1 -d "$1"' sh "$1"
}
# taken <nom> : date lisible d'une sauvegarde.
taken() {
	[[ $1 =~ ^$NAME$ ]] || return 1
	echo "${BASH_REMATCH[4]}/${BASH_REMATCH[3]}/${BASH_REMATCH[2]} à ${BASH_REMATCH[5]} h ${BASH_REMATCH[6]} UTC"
}
smoke() {
	local attempt
	for ((attempt = 0; attempt < SMOKE_ATTEMPTS; attempt++)); do
		if [[ $(compose exec -T caddy wget -q -T 2 -O- http://app:8080/readyz 2>/dev/null </dev/null) == ready &&
			$(curl --silent --max-time 2 --resolve "$WAQF_DOMAIN:${WAQF_HTTPS_PORT:-443}:127.0.0.1" "https://$WAQF_DOMAIN/healthz") == ok ]]; then
			return 0
		fi
		sleep 2
	done
	return 1
}

from=""
if [[ ${1:-} == --from ]]; then
	[[ $# -eq 2 ]] || die "usage : sudo waqf restore --from <dossier ouvert par offsite-open.sh>"
	from=$(cd "$2" 2>/dev/null && pwd) || die "dossier introuvable : $2"
	shift 2
fi
[[ $# -le 1 ]] || die "usage : sudo waqf restore [<sauvegarde> | --from <dossier>]"
set -a
# shellcheck source=/dev/null
. "$TARGET/waqf.env"
set +a
exec 8>"$TARGET.lock"
flock --nonblock 8 || die "une livraison ou une restauration est en cours"
exec 9>>"$WAQF_STATE/deploy.lock"
flock --nonblock 9 || die "une livraison est en cours"
readonly BACK=${WAQF_BACK_FILES:-} FROM=${WAQF_BACK_FROM:-}
[[ -z $BACK || $(<"$WAQF_STATE/current-digest") == "$FROM" ]] || die "la version en service vient de changer ; rien n'a été changé"
cid=$(base) || die "Docker ne répond pas"
[[ -n $cid && $cid != *$'\n'* ]] || die "la base ne tourne pas : sudo waqf status"

folder=$BACKUPS
if [[ -n $from ]]; then
	folder=$from/backups
	[[ -d $from/blobs/sha256 ]] || die "$from ne contient pas blobs/ : l'ouvrir d'abord avec offsite-open.sh (docs/OPERATIONS.md §3)"
	[[ -z $(find "$from/blobs" ! -type f ! -type d -print -quit) ]] || die "$from/blobs contient autre chose que des fichiers"
fi
mapfile -t found < <(find "$folder" -maxdepth 1 -type f -regextype posix-extended -regex ".*/$NAME" -printf '%f\n' |
	awk '{ stamp = $0; sub(/^[a-z-]*-/, "", stamp); print stamp, $0 }' | sort -r | cut -d' ' -f2)
((${#found[@]} > 0)) || die "aucune sauvegarde dans $folder"
dump=${1:-}
dump=${dump#"$folder/"} # le chemin complet est accepté, celui d'un autre dossier non
if [[ -z $dump && ${#found[@]} -eq 1 ]]; then
	dump=${found[0]}
elif [[ -z $dump ]]; then
	echo "Sauvegardes, de la plus récente à la plus ancienne :"
	for ((i = 0; i < ${#found[@]} && i < LISTED; i++)); do
		kind=""
		[[ ${found[i]} != avant-* ]] || kind=" (juste avant une mise à jour)"
		[[ ${found[i]} != avant-restauration-* ]] || kind=" (juste avant une restauration)"
		echo "  $((i + 1)). $(taken "${found[i]}")$kind"
	done
	read -r -p "Laquelle ? (son numéro) " answer || answer=""
	[[ $answer =~ ^[1-9][0-9]?$ ]] && ((answer <= i)) || die "rien n'a été changé"
	dump=${found[answer - 1]}
fi
when=$(taken "$dump") && [[ -s $folder/$dump ]] || die "sauvegarde introuvable : $dump"

dump_kib=$(du -k "$folder/$dump" | cut -f1)
blobs_kib=0
[[ -z $from ]] || blobs_kib=$(du -sk "$from/blobs" | cut -f1)
free=$(df --output=avail -k "$ROOT" | tail -1)
((free > SPREAD * dump_kib + blobs_kib + MARGIN_KIB)) || die "pas assez de place libre sur le disque ; rien n'a été changé"

now=$(sql waqf <<<"SELECT count(*) || ' demande(s), la dernière du ' || coalesce(to_char(max(created_at) AT TIME ZONE 'UTC', 'DD/MM/YYYY'), '(aucune)') FROM public.conversations") ||
	die "base en service illisible"
cat <<TXT

Base en service  : $now
Sauvegarde       : $when
Tout ce qui a été fait depuis la sauvegarde disparaît de l'application : demandes, réponses, réglages, comptes.
Les emails restent dans la boîte mail. Une sauvegarde de la base en service est faite d'abord. Aucune réponse ne partira avant « sudo waqf resume ».
TXT
if [[ -n $from ]]; then
	# Charger une sauvegarde exécute ce qu'elle contient, en maître de la base : rien ne prouve l'origine d'une copie (offsite-open.sh).
	echo "ATTENTION : ne continuer que si cette copie vient de vous. Après un piratage, prendre l'état du stockage d'avant (docs/OPERATIONS.md §3)."
	[[ -s $from/secrets/reply_key ]] ||
		echo "ATTENTION : $from/secrets/reply_key absent : une réponse à un ancien email ouvrira une nouvelle demande."
	[[ -s $from/secrets/ip_hash_key ]] ||
		echo "ATTENTION : $from/secrets/ip_hash_key absent : une personne effacée après cette sauvegarde reviendrait."
fi
read -r -p "Pour continuer, écrivez l'adresse du site ($WAQF_DOMAIN) : " answer || answer=""
[[ $answer == "$WAQF_DOMAIN" ]] || die "rien n'a été changé"

# Une connexion coupée n'arrête pas une restauration en chemin (comme release.sh).
trap '' HUP PIPE INT TERM
exec > >(exec 8>&- 9>&- && exec tee -p -a "$TARGET.log") 2>&1

echo "== 1/4 Chargement et vérification, à côté de la base en service"
drop() { sql postgres <<<"DROP DATABASE IF EXISTS $1 WITH (FORCE)"; }
# Restes d'un passage interrompu : la base remplacée avait été sauvegardée avant l'échange.
drop "$LOADED" && drop "$BEFORE" || die "base d'un passage précédent impossible à supprimer ; rien n'a été changé"
trap 'drop "$LOADED" >/dev/null 2>&1 || true' EXIT
# Mots de passe des boîtes (mailbox-secret.sh), même forme de nom : ceux de la copie, et ceux d'ici qu'un passage interrompu a mis de côté.
mapfile -t -O "${#CARRIED[@]}" CARRIED < <(find ${from:+"$from/secrets/mailboxes"} "$WAQF_SECRETS/mailboxes" -maxdepth 1 -type f -printf 'mailboxes/%f\n' 2>/dev/null |
	sed 's/\.avant$//' | grep -E '^mailboxes/mailbox-[a-z0-9_-][a-z0-9_.-]{0,55}$' | sort -u)
readonly CARRIED
for name in "${CARRIED[@]}"; do
	# Secret d'ici mis de côté par un passage interrompu : il revient avant tout, sinon il serait perdu.
	[[ ! -e $WAQF_SECRETS/$name.avant ]] || mv -f "$WAQF_SECRETS/$name.avant" "$WAQF_SECRETS/$name" || die "secret $name impossible à remettre ; rien n'a été changé"
done
# Comme initdb/10-waqf.sql : l'export ne contient pas ce qui touche la base elle-même.
sql postgres <<SQL || die "base impossible à créer ; rien n'a été changé"
CREATE DATABASE $LOADED OWNER migrator TEMPLATE template0 ENCODING 'UTF8' LOCALE_PROVIDER builtin BUILTIN_LOCALE 'PG_UNICODE_FAST' LOCALE 'C.UTF-8';
REVOKE TEMPORARY ON DATABASE $LOADED FROM PUBLIC;
ALTER DATABASE $LOADED SET jit = off;
SQL
docker exec -i "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec pg_restore -h /run/waqf-pg -U postgres --exit-on-error -d "$1"' sh "$LOADED" <"$folder/$dump" ||
	die "sauvegarde illisible ou incomplète ; rien n'a été changé"
readonly NEWEST='SELECT coalesce(max(version), 0) FROM public._sqlx_migrations WHERE success'
loaded=$(sql "$LOADED" <<<"$NEWEST") && serving=$(sql waqf <<<"$NEWEST") || die "schéma illisible ; rien n'a été changé"
[[ $loaded =~ ^[1-9][0-9]*$ && $serving =~ ^[0-9]+$ ]] || die "sauvegarde sans schéma ; rien n'a été changé"
((loaded <= serving)) || die "cette sauvegarde vient d'une version plus récente que celle en service : sudo waqf update d'abord ; rien n'a été changé"
chain=$(sql "$LOADED" <<<"SELECT coalesce(audit.verify_chain()::text, 'intact')") || die "journal d'audit illisible ; rien n'a été changé"
[[ $chain == intact ]] || die "journal d'audit rompu dans cette sauvegarde (ligne $chain) : en choisir une autre ; rien n'a été changé"
# Envoi coupé dès maintenant, avant que cette base puisse servir : même une coupure de courant après l'échange ne laisse rien partir.
# L'application retient ensuite elle-même la file d'une boîte coupée (store::send), et « waqf resume » ce qu'il en reste.
live=$(sql "$LOADED" <<<"UPDATE public.mailboxes SET send_mode = 'parallel' WHERE send_mode = 'live' RETURNING address") || die "envoi impossible à couper dans cette sauvegarde ; rien n'a été changé"

echo "== 2/4 Arrêt de l'application et sauvegarde de la base en service (jusqu'à 4 min 30)"
swapped=0
kept=()
added=()
held_before=$(cat "$WAQF_STATE/send-held" 2>/dev/null) || held_before=""
# hold <adresses> : la liste des boîtes que « waqf resume » rallumera ; vide, pas de fichier.
hold() {
	if [[ -n $1 ]]; then
		as_deploy tee "$WAQF_STATE/send-held" <<<"$1" >/dev/null
	else
		as_deploy rm -f "$WAQF_STATE/send-held"
	fi
}
# files <lay ou place> <dossier> : lisibles par deploy et par les conteneurs, comme release.sh.
files() (umask 022 && "$1" "$2")
# chosen <digest> : à côté puis renommé, jamais vide après une coupure.
chosen() { as_deploy tee "$WAQF_STATE/current-digest.tmp" <<<"$1" >/dev/null && as_deploy mv -f "$WAQF_STATE/current-digest.tmp" "$WAQF_STATE/current-digest"; }
laid=0
start() {
	compose up --detach --wait --force-recreate app </dev/null || return 1
	((laid == 0)) || compose up --detach --wait caddy render </dev/null || return 1
	smoke
}
undo() {
	trap - EXIT
	echo "waqf restore : $1 ; la base d'avant est remise" >&2
	compose stop app </dev/null || true
	local name broken=0
	for name in "${kept[@]}"; do mv -f "${WAQF_SECRETS:?}/${name:?}.avant" "${WAQF_SECRETS:?}/${name:?}"; done
	for name in "${added[@]}"; do rm -f -- "${WAQF_SECRETS:?}/${name:?}"; done
	if ((swapped == 1)); then
		compose up --detach --wait --no-recreate postgres </dev/null || true
		sql postgres <<<"BEGIN; ALTER DATABASE waqf RENAME TO $LOADED; ALTER DATABASE $BEFORE RENAME TO waqf; COMMIT;" ||
			die "remise en échec : la base d'avant s'appelle $BEFORE, et sa sauvegarde est la plus récente « avant-restauration » (docs/OPERATIONS.md §3)"
	fi
	drop "$LOADED" || true # d'abord : rend la place dont la suite peut avoir besoin
	if ((laid == 1)); then
		files lay "$WAQF_BACK_COPY" || broken=1
		chosen "$FROM" || broken=1
		as_deploy tee "$WAQF_STATE/previous" <<<"$return_before" >/dev/null || broken=1
	fi
	hold "$held_before" || true
	((broken == 0)) || die "base remise, mais des fichiers de la pile sont à remettre à la main depuis $WAQF_BACK_COPY, puis : sudo waqf status"
	start || die "application pas relancée : sudo waqf status"
	die "restauration annulée, rien n'a changé dans l'application"
}
trap 'undo "arrêt inattendu"' EXIT
[[ -z $BACK ]] || { [[ ! -e $WAQF_BACK_COPY ]] && cp -a "$TARGET" "$WAQF_BACK_COPY"; } || undo "copie des fichiers en service impossible"
compose stop app </dev/null || undo "arrêt en échec"
as_deploy env WAQF_BACKUPS="$BACKUPS" "$TARGET/backup.sh" --before-restore || undo "sauvegarde de la base en service en échec"

echo "== 3/4 Remplacement"
if [[ -n $from ]]; then
	# Écrits par l'utilisateur de l'application (65532), jamais par root : ce dossier est à elle, un lien posé là ne mène pas plus loin
	# que ses droits. Un fichier présent est réécrit : son nom est l'empreinte du contenu, et une copie coupée l'aurait tronqué.
	as_app() { setpriv --reuid 65532 --regid 65532 --clear-groups "$@"; }
	tar --create --mode u=rwX,go= --directory "$from/blobs" sha256 | as_app tar --extract --directory "$WAQF_BLOBS" || undo "copie des fichiers en échec"
	if [[ -s $from/blobs/erasures.list ]]; then
		# shellcheck disable=SC2016 # développé sous l'autre compte
		as_app bash -c 'set -e; cd "$1"; touch erasures.list; new=$(grep -vxFf erasures.list) || [[ $? -eq 1 ]]; [[ -z $new ]] || printf "%s\n" "$new" >>erasures.list' bash "$WAQF_BLOBS" <"$from/blobs/erasures.list" ||
			undo "liste des personnes effacées en échec"
	fi
	install -d -m 0750 -o root -g waqf-secrets "$WAQF_SECRETS/mailboxes" || undo "dossier des mots de passe des boîtes impossible à créer"
	for name in "${CARRIED[@]}"; do
		[[ -s $from/secrets/$name ]] || continue
		if [[ -e $WAQF_SECRETS/$name ]]; then
			cp -a "$WAQF_SECRETS/$name" "$WAQF_SECRETS/$name.avant" || undo "copie des secrets en échec"
			kept+=("$name")
		else
			added+=("$name")
		fi
		install -m 0440 -o root -g waqf-secrets "$from/secrets/$name" "$WAQF_SECRETS/$name" || undo "copie des secrets en échec"
	done
fi
# Avant l'échange : une coupure juste après laisse la liste, donc l'alerte de « waqf status » et « waqf resume ». Ajoutées à celles
# qu'une restauration précédente aurait laissées coupées.
hold "$(printf '%s\n' "$held_before" "$live" | sed '/^$/d' | sort -u)" || undo "liste des boîtes coupées en échec"
sql postgres <<<"BEGIN; ALTER DATABASE waqf RENAME TO $BEFORE; ALTER DATABASE $LOADED RENAME TO waqf; COMMIT;" || undo "échange des bases en échec"
swapped=1
if [[ -n $BACK ]]; then
	return_before=$(<"$WAQF_STATE/previous")
	laid=1
	# Le chemin inverse est noté en même temps : une coupure de courant ici laisse un serveur que « waqf rollback » sait reprendre.
	files place "$BACK" && as_deploy tee "$WAQF_STATE/previous" <<<"$FROM $(basename "$WAQF_BACK_COPY") $WAQF_BACK_DIGEST -" >/dev/null &&
		chosen "$WAQF_BACK_DIGEST" && as_deploy rm -f "$WAQF_STATE/leaving" || undo "fichiers de la version d'avant pas posés"
fi
compose run --rm migrate </dev/null || undo "migrations en échec"

echo "== 4/4 Redémarrage"
start || undo "l'application ne répond pas sur la base restaurée"
trap - EXIT
# Lignes d'audit relevées par restore-check.sh avant la restauration : la base restaurée ne les a pas toutes, et l'exercice du dimanche
# crierait au journal tronqué chaque semaine. Relevé mis de côté, pas effacé ; il repart de cette base.
[[ ! -e $BACKUPS/audit-heads.log ]] || as_deploy mv "$BACKUPS/audit-heads.log" "$BACKUPS/audit-heads.avant-$(date -u +%Y%m%dT%H%M%SZ).log" ||
	echo "waqf restore : mettre de côté $BACKUPS/audit-heads.log, sinon l'exercice du dimanche échouera" >&2
drop "$BEFORE" || echo "waqf restore : ancienne base $BEFORE pas supprimée, elle prend de la place" >&2
for name in "${kept[@]}"; do rm -f -- "${WAQF_SECRETS:?}/${name:?}.avant"; done
cat <<TXT

RESTAURÉ : la base est celle du $when.
TXT
if [[ ! -s $WAQF_STATE/send-held ]]; then
	echo "Aucune boîte n'envoyait : rien à rallumer. Le bot public s'est peut-être arrêté : le relancer depuis sa page."
	exit 0
fi
cat <<TXT
Avant de rallumer l'envoi : ouvrir le site, relire les dernières demandes et refaire les réponses qui manquent. Le bot public s'est
peut-être arrêté : le relancer depuis sa page. Puis : sudo waqf resume
TXT
