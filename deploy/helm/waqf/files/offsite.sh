#!/usr/bin/env bash
# Copie chiffrée hors du serveur (P2-T7b, OPERATIONS §3). Lancée chaque nuit par waqf-offsite.timer, après backup.sh,
# sous l'utilisateur deploy. Environnement : WAQF_BACKUPS (dossier des sauvegardes), WAQF_OFFSITE (fichier de réglages,
# 0600). Sans ce fichier, la copie n'est pas réglée : le script le dit et ne fait rien.
# Ce qui part : la dernière sauvegarde nocturne et ses rôles, puis les fichiers que la base garde encore (brut des emails,
# pièces jointes, fichiers des réponses), par paquets, et en dernier l'inventaire de la nuit : la sauvegarde, les fichiers
# qui vont avec et la liste des personnes effacées. Une copie sans inventaire est incomplète (offsite-open.sh la refuse).
# Protections :
#   - tout est chiffré ICI, avant l'envoi, avec la clé PUBLIQUE du propriétaire (age). La clé qui déchiffre n'est jamais
#     sur le serveur : ni l'hébergeur de la copie, ni un pirate du serveur ne peut relire les copies ;
#   - la clé d'accès au stockage sait seulement déposer, et le stockage verrouille chaque dépôt 30 jours : un serveur
#     piraté ne peut pas effacer les copies déjà faites. `offsite.sh --probe` essaie la clé ;
#   - chez AWS, `AUTH=instance` remplace la clé : le rôle de la machine donne des accès de quelques heures (P2-T54c) ;
#   - le script n'efface rien au loin : le stockage efface lui-même au-delà de 31 jours (règle posée à l'installation).
#     Les fichiers sont donc renvoyés tous les SLOT_DAYS jours. Une personne effacée disparaît des copies en 35 jours.
# Dans un cluster (P2-T53b2), le chart lance ce même script avec WAQF_KEPT_LIST et WAQF_BLOBS, à la place de Docker et de la base que ce pod ne
# joint pas : le dossier des fichiers, et la liste de ceux que la base garde, écrite par deploy/helm/waqf/files/backup.sh dès que `offsite/ask` est plus récent qu'elle.
# `offsite.sh --check` (waqf-backup-check) échoue si la copie est réglée et que la dernière réussie a plus de 36 h.
set -euo pipefail

readonly BACKUPS=${WAQF_BACKUPS:?dossier WAQF_BACKUPS exigé}
readonly CONFIG=${WAQF_OFFSITE:?fichier WAQF_OFFSITE exigé}
readonly STATE="$BACKUPS/offsite"
readonly MAX_AGE_MINUTES=2160 # 36 h
# Renvoi complet des fichiers. Écart avec le verrou de 30 jours = temps pour s'apercevoir d'un piratage (20 jours).
readonly SLOT_DAYS=10
readonly BUNDLE_BYTES=${WAQF_BUNDLE_BYTES:-536870912} # 512 Mio de fichiers par paquet (réduit par les tests)
readonly OBJECT_MAX_BYTES=5000000000                 # un dépôt simple S3 s'arrête à 5 Go
readonly DISK_MARGIN_BYTES=2147483648                # 2 Gio laissés libres pour la base
readonly LIST_WAIT_SECONDS=${WAQF_LIST_WAIT_SECONDS:-7200} # cluster : une sauvegarde ou un exercice en cours finit d'abord
readonly LIST_POLL_SECONDS=2
readonly BLOB_DIR=/var/lib/waqf/blobs                # `blob_dir` de config.toml, dans le conteneur app
# Fichiers encore gardés : même règle que l'export complet (`KEPT` de store::full_export, comparés par un test).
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

die() {
	echo "offsite.sh : $*" >&2
	exit 1
}

[[ $# -eq 0 || ($# -eq 1 && $1 =~ ^--(check|probe)$) ]] || die "usage : offsite.sh [--check | --probe]"
if [[ ! -e $CONFIG ]]; then
	# Un fichier perdu ne doit pas éteindre l'alerte en silence.
	# `target` n'est écrit que par une vraie copie : un premier essai raté (`waqf offsite`) ne laisse pas d'alerte.
	[[ ! -e $STATE/target ]] || die "$CONFIG a disparu alors que des copies ont été faites (pour arrêter la copie : supprimer aussi $STATE)"
	[[ ${1:-} != --probe ]] || die "copie hors du serveur pas réglée ($CONFIG absent)"
	echo "copie hors du serveur : pas réglée ($CONFIG absent)"
	exit 0
fi
if [[ ${1:-} == --check ]]; then
	recent=$(find "$STATE" -maxdepth 1 -name last-ok -mmin "-$MAX_AGE_MINUTES" 2>/dev/null) || true
	[[ -n $recent ]] || die "aucune copie hors du serveur réussie depuis 36 h"
	exit 0
fi

# Réglages : lus ligne à ligne, jamais exécutés. Chaque valeur a un format fermé (elles vont dans une commande curl).
[[ $(stat -c %a "$CONFIG") == 600 ]] || die "$CONFIG doit être en 0600"
declare -A conf=()
while IFS= read -r line || [[ -n $line ]]; do
	[[ -z $line || $line == \#* ]] && continue
	[[ $line =~ ^(URL|REGION|RECIPIENT|AUTH|ACCESS_KEY|SECRET_KEY)=(.*)$ ]] || die "ligne inconnue dans $CONFIG"
	conf[${BASH_REMATCH[1]}]=${BASH_REMATCH[2]}
done <"$CONFIG"
[[ ${conf[URL]:-} =~ ^https://[a-z0-9.:-]+(/[a-z0-9.-]+)?$ ]] || die "URL absente ou invalide (https://<serveur>/<espace>, sans / final)"
[[ ${conf[REGION]:-} =~ ^[a-z0-9-]+$ ]] || die "REGION absente ou invalide"
[[ ${conf[RECIPIENT]:-} =~ ^age1[a-z0-9]{58}$ ]] || die "RECIPIENT absent ou invalide (clé publique age1…)"
case ${conf[AUTH]:-key} in
key) ;;
instance)
	[[ -z ${conf[ACCESS_KEY]:-}${conf[SECRET_KEY]:-} ]] || die "AUTH=instance remplace ACCESS_KEY et SECRET_KEY : les retirer de $CONFIG"
	# Un accès temporaire d'AWS n'est présenté qu'à AWS.
	[[ ${conf[URL]} =~ ^https://([a-z0-9.-]+\.)?s3\.[a-z0-9-]+\.amazonaws\.com(\.cn)?(/[a-z0-9.-]+)?$ ]] || die "AUTH=instance n'existe que chez AWS (URL en amazonaws.com)"
	;;
*) die "AUTH inconnu dans $CONFIG (« instance », ou pas de ligne AUTH)" ;;
esac
# keys : clé valable maintenant, du fichier ou du rôle de la machine.
keys() {
	[[ ${conf[AUTH]:-key} == key ]] || role
	[[ ${conf[ACCESS_KEY]:-} =~ ^[A-Za-z0-9]+$ ]] || die "ACCESS_KEY absente ou invalide"
	[[ ${conf[SECRET_KEY]:-} =~ ^[A-Za-z0-9/+=-]+$ ]] || die "SECRET_KEY absente ou invalide"
}
# role : accès temporaire donné par le service de la machine (AWS, IMDSv2), sur une adresse qui ne sort pas de la machine. Relu avant
# chaque dépôt : il expire en quelques heures, et la première copie peut durer plus.
readonly METADATA=http://169.254.169.254/latest
imds() { curl --disable --config - --silent --show-error --fail --proto =http --noproxy '*' --connect-timeout 5 --max-time 20 --retry 2 "$@"; }
role() {
	local token name json
	token=$(imds --request PUT --header 'X-aws-ec2-metadata-token-ttl-seconds: 60' "$METADATA/api/token" </dev/null) && [[ $token =~ ^[A-Za-z0-9_=+/-]+$ ]] ||
		die "cette machine ne donne pas d'accès AWS (service de métadonnées muet)"
	token="header = \"X-aws-ec2-metadata-token: $token\""
	name=$(imds "$METADATA/meta-data/iam/security-credentials/" <<<"$token") && [[ $name =~ ^[A-Za-z0-9_+=,.@-]+$ ]] || die "aucun rôle attaché à cette machine"
	json=$(imds "$METADATA/meta-data/iam/security-credentials/$name" <<<"$token") || die "accès du rôle $name illisible"
	field() { grep -oE "\"$1\" *: *\"[^\"]*\"" <<<"$json" | sed -E 's/^.*: *"([^"]*)"$/\1/'; }
	conf[ACCESS_KEY]=$(field AccessKeyId) || true
	conf[SECRET_KEY]=$(field SecretAccessKey) || true
	conf[SESSION]=$(field Token) || true
	[[ ${conf[SESSION]} =~ ^[A-Za-z0-9/+=_-]+$ ]] || die "accès du rôle $name inattendu"
}
[[ ${conf[AUTH]:-key} != key ]] || keys

umask 077
[[ -n ${WAQF_KEPT_LIST:-} ]] || install -d -m 700 "$STATE"
exec 9>"$STATE/.lock"
flock --nonblock 9 || die "une autre copie est en cours"
tmp=$(mktemp -d "$STATE/.tmp-XXXXXX")
trap 'rm -rf "$tmp"' EXIT
find "$STATE" -maxdepth 1 -name '.tmp-*' ! -path "$tmp" -exec rm -rf -- {} +

# s3 <options curl…> : la clé passe par l'entrée standard, jamais par les arguments (visibles de tous dans `ps`).
s3() {
	keys
	{
		printf 'user = "%s:%s"\naws-sigv4 = "aws:amz:%s:s3"\n' "${conf[ACCESS_KEY]}" "${conf[SECRET_KEY]}" "${conf[REGION]}"
		[[ -z ${conf[SESSION]:-} ]] || printf 'header = "x-amz-security-token: %s"\n' "${conf[SESSION]}"
	} |
		curl --disable --config - --silent --show-error --proto =https --connect-timeout 30 --speed-limit 1024 --speed-time 60 "$@"
}

# put <fichier chiffré> <nom au loin> : le stockage vérifie l'empreinte MD5, et doit rendre un numéro de version (sans
# versions, il n'y a pas de verrou).
put() {
	local size sha md5
	size=$(stat -c %s "$1")
	((size <= OBJECT_MAX_BYTES)) || die "$2 dépasse 5 Go : dépôt en plusieurs parties à prévoir (P2-T7b)"
	[[ $(head -c 21 "$1") == age-encryption.org/v1 ]] || die "$2 n'est pas chiffré, envoi refusé"
	sha=$(sha256sum "$1")
	md5=$(openssl dgst -md5 -binary "$1" | base64)
	s3 --fail --retry 3 --retry-delay 10 --output /dev/null --dump-header "$tmp/headers" --upload-file "$1" \
		--header "x-amz-content-sha256: ${sha%% *}" --header "Content-MD5: $md5" "${conf[URL]}/$2" || die "envoi de $2 en échec"
	grep -qiE '^x-amz-version-id: *[^[:space:]]' "$tmp/headers" || die "le stockage ne garde pas les versions : aucun verrou possible"
}
seal() { age --encrypt --recipient "${conf[RECIPIENT]}" --output "$1"; }

if [[ ${1:-} == --probe ]]; then
	name=probe/$(date -u +%Y%m%dT%H%M%SZ).age
	echo "essai" | seal "$tmp/probe" || die "chiffrement en échec"
	put "$tmp/probe" "$name"
	empty=$(sha256sum </dev/null)
	for method in GET DELETE; do
		code=$(s3 --output /dev/null --write-out '%{http_code}' --request "$method" --header "x-amz-content-sha256: ${empty%% *}" "${conf[URL]}/$name") ||
			die "essai $method sans réponse"
		[[ $code == 403 ]] || die "la clé du serveur a trop de droits : $method répond $code au lieu de 403"
	done
	echo "essai réussi : la clé dépose, ne lit pas et n'efface pas. Le verrou de 30 jours se vérifie depuis le compte (OPERATIONS §3)"
	exit 0
fi

room() {
	local free
	free=$(df -PB1 "$STATE" | awk 'NR==2 {print $4}')
	((free > $1 + DISK_MARGIN_BYTES)) || die "pas assez de place libre pour préparer la copie"
}
# Autre espace ou autre clé : ce qui est noté comme envoyé ne l'est pas là-bas, tout repart.
target=$(printf '%s\n' "${conf[URL]}" "${conf[RECIPIENT]}" | sha256sum)
if [[ $(cat "$STATE/target" 2>/dev/null) != "$target" ]]; then
	find "$STATE" -maxdepth 1 \( -name 'sent-*' -o -name last-dump -o -name last-ok \) -delete
	echo "$target" >"$STATE/target"
fi

named=
if [[ -n ${WAQF_KEPT_LIST:-} ]]; then
	in_blobs() { bash -c "${1//\/blobs/$WAQF_BLOBS}"; }
	# Redemandée à chaque appel : elle doit dire ce que la base garde maintenant.
	kept() {
		local waited=0
		touch "$STATE/ask" || return 1
		until [[ $WAQF_KEPT_LIST -nt $STATE/ask ]]; do
			((waited < LIST_WAIT_SECONDS)) || return 1
			sleep "$LIST_POLL_SECONDS"
			waited=$((waited + LIST_POLL_SECONDS))
		done
		[[ $(tail -n 1 "$WAQF_KEPT_LIST") == fin ]] || return 1
		sed -n 's/^file //p' "$WAQF_KEPT_LIST" | LC_ALL=C sort -u
	}
	# La sauvegarde est celle que nomme la liste : celle de cette nuit, une fois finie.
	kept >"$tmp/kept" || die "liste des fichiers pas reçue : le conteneur backup de l'application ne répond pas (voir son journal)"
	days=$(sed -n 's/^days //p' "$WAQF_KEPT_LIST")
	named=$(sed -n 's/^dump //p' "$WAQF_KEPT_LIST")
	erased() { sed -n 's/^contact //p' "$WAQF_KEPT_LIST"; }
fi

# 1. La base : la dernière sauvegarde nocturne, si elle n'est pas déjà partie.
latest=$(find "$BACKUPS" -maxdepth 1 -name "${named:-waqf-*.dump}" -mmin "-$MAX_AGE_MINUTES" -printf '%f\n' | sort | tail -n 1)
[[ -n $latest ]] || die "aucune sauvegarde de moins de 36 h à copier"
[[ $latest =~ ^waqf-[0-9]{8}T[0-9]{6}Z\.dump$ ]] || die "nom de sauvegarde inattendu : $latest"
if [[ $(cat "$STATE/last-dump" 2>/dev/null) != "$latest" ]]; then
	room "$(stat -c %s "$BACKUPS/$latest")"
	for file in "$latest" "${latest%.dump}.roles.sql"; do
		seal "$tmp/object" <"$BACKUPS/$file" || die "chiffrement de $file en échec"
		put "$tmp/object" "db/$file.age"
		rm -f "$tmp/object"
	done
	echo "$latest" >"$STATE/last-dump"
fi

# 2. Les fichiers. Le dossier est fermé à deploy : un conteneur sans réseau, sans droit et en lecture seule les lit, à
# l'utilisateur des fichiers (comme restore-check.sh).
if [[ -z ${WAQF_KEPT_LIST:-} ]]; then
	only() { [[ -n $1 && $1 != *$'\n'* ]]; }
	cid=$(docker ps --quiet --filter label=com.docker.compose.project=waqf --filter label=com.docker.compose.service=postgres) || die "Docker ne répond pas"
	only "$cid" || die "conteneur postgres de la pile waqf introuvable (ou plusieurs)"
	app=$(docker ps --all --quiet --filter label=com.docker.compose.project=waqf --filter label=com.docker.compose.service=app --filter label=com.docker.compose.oneoff=False) || die "Docker ne répond pas"
	only "$app" || die "conteneur app de la pile waqf introuvable (ou plusieurs)"
	blobs=$(docker inspect --format "{{range .Mounts}}{{if eq .Destination \"$BLOB_DIR\"}}{{if eq .Type \"volume\"}}type=volume,source={{.Name}}{{else}}type=bind,source={{.Source}}{{end}}{{end}}{{end}}" "$app") ||
		die "dossier des fichiers illisible"
	[[ -n $blobs ]] || die "dossier des fichiers introuvable dans le conteneur app"
	image=$(docker inspect --format '{{.Image}}' "$cid") || die "image de PostgreSQL illisible"
	# in_blobs <script> : le lance dans ce conteneur, l'entrée et la sortie standard reliées aux nôtres.
	in_blobs() {
		docker run --rm --init --interactive --pull never --network none --read-only --cap-drop ALL --security-opt no-new-privileges \
			--user 65532:65532 --memory 256m --pids-limit 32 --mount "$blobs,target=/blobs,readonly" --entrypoint bash "$image" -c "$1"
	}
	sql() {
		docker exec -i "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec psql -h /run/waqf-pg -U postgres -X -q -At -v ON_ERROR_STOP=1 -d waqf'
	}
	kept() { sql <<<"SELECT encode(blob_sha256, 'hex') FROM ($KEPT) k" | LC_ALL=C sort -u; }
	erased() { sql <<<"$ERASED"; }
	days=$(sql <<<"SELECT org_backup_days FROM public.service_settings") || die "réglages illisibles"
	kept >"$tmp/kept" || die "liste des fichiers illisible"
fi

stamp=$(date -u +%Y%m%dT%H%M%SZ)
if [[ -n $days ]] && ((days < 35)); then
	echo "offsite.sh : la politique de confidentialité annonce $days jours de sauvegarde, la copie hors du serveur en garde 35" >&2
fi

slot=$(($(date -u +%s) / 86400 / SLOT_DAYS))
sent="$STATE/sent-$slot"
touch "$sent"
find "$STATE" -maxdepth 1 -name 'sent-*' ! -name "sent-$slot" -delete
LC_ALL=C comm -23 "$tmp/kept" <(LC_ALL=C sort -u "$sent") >"$tmp/todo"
# shellcheck disable=SC2016 # développé dans le conteneur
in_blobs 'while read -r sha; do
	file=/blobs/sha256/${sha:0:2}/${sha:2:2}/$sha
	if [[ -f $file && ! -L $file ]]; then echo "$sha $(stat -c %s "$file")"; else echo "$sha absent"; fi
done
echo fin' <"$tmp/todo" >"$tmp/sizes" || die "lecture des fichiers en échec"
[[ $(tail -n 1 "$tmp/sizes") == fin ]] || die "lecture des fichiers interrompue"

count=0
bundle=0
weight=0
batch=()
flush() {
	((${#batch[@]} > 0)) || return 0
	bundle=$((bundle + 1))
	printf '%s\n' "${batch[@]}" >"$tmp/batch"
	# Un fichier purgé depuis le relevé des tailles est sauté : il n'arrête pas le paquet.
	# shellcheck disable=SC2016 # développé dans le conteneur
	sed -E 's#^(..)(..)(.*)$#\1/\2/\1\2\3#' "$tmp/batch" | in_blobs 'cd /blobs/sha256 && while read -r path; do
		if [[ -f $path ]]; then echo "$path"; fi
	done | tar --create --verbatim-files-from --files-from -' |
		seal "$tmp/object" || die "paquet de fichiers en échec"
	put "$tmp/object" "files/$slot/$stamp-$(printf %05d "$bundle").tar.age"
	rm -f "$tmp/object"
	cat "$tmp/batch" >>"$sent"
	count=$((count + ${#batch[@]}))
	batch=()
	weight=0
}
: >"$tmp/absent"
while read -r sha size; do
	[[ $sha != fin ]] || break
	[[ $sha =~ ^[0-9a-f]{64}$ ]] || die "empreinte inattendue"
	if [[ $size == absent ]]; then
		echo "$sha" >>"$tmp/absent"
		continue
	fi
	((weight == 0 || weight + size <= BUNDLE_BYTES)) || flush
	((weight > 0)) || room "$BUNDLE_BYTES"
	batch+=("$sha")
	weight=$((weight + size))
done <"$tmp/sizes"
flush

# 3. L'inventaire de la nuit, en dernier : seulement ce que la base garde encore maintenant (un fichier purgé pendant la
# copie n'y est pas). Un fichier perdu y reste, pour que l'ouverture de la copie le dise.
kept | LC_ALL=C comm -12 - "$tmp/kept" >"$tmp/now" || die "liste des fichiers illisible"
# À gauche de `||`, `set -e` ne vaut plus : sans la liste des effacements, pas de `fin`, donc pas d'envoi.
{
	echo "dump $latest"
	sed 's/^/file /' "$tmp/now"
	in_blobs 'if [[ -f /blobs/erasures.list ]]; then sed "s/^/erased /" /blobs/erasures.list; fi' </dev/null && echo fin
} >"$tmp/inventory" || die "inventaire en échec"
[[ $(tail -n 1 "$tmp/inventory") == fin ]] || die "inventaire en échec"
# Une liste perdue ou coupée se lit comme une liste vide : sans ce contrôle, la copie ferait revenir les personnes effacées.
erased >"$tmp/erased" || die "personnes effacées illisibles dans la base"
sed -n 's/^erased contact \([0-9a-f-]*\).*/\1/p' "$tmp/inventory" | LC_ALL=C sort -u >"$tmp/listed"
forgotten=$(LC_ALL=C sort -u "$tmp/erased" | LC_ALL=C comm -23 - "$tmp/listed" | wc -l)
((forgotten == 0)) || die "$forgotten personne(s) effacée(s) absente(s) de la liste des effacements : copie pas finie (l'application refait la liste, voir OPERATIONS §3)"
seal "$tmp/object" <"$tmp/inventory" || die "chiffrement de l'inventaire en échec"
put "$tmp/object" "inventory/$stamp.txt.age"

# Les autres sont partis : l'échec vient en dernier (même règle que restore-check.sh, qui dit lesquels).
lost=$(LC_ALL=C sort "$tmp/absent" | LC_ALL=C comm -12 - "$tmp/now" | wc -l)
((lost == 0)) || die "copie faite, mais $lost fichier(s) que la base garde encore sont absents du disque"
touch "$STATE/last-ok"
echo "copie hors du serveur : $latest, $count fichier(s) en $bundle paquet(s)"
