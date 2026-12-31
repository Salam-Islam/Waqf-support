#!/usr/bin/env bash
# Fichiers des emails dans le cluster (P2-T53b3). Conteneur à part (`files`) : le dossier est fermé à tout autre utilisateur que celui de
# l'application, dont l'image n'a pas de shell. Ni secret, ni base. Les empreintes et les fichiers arrivent par l'entrée standard.
#   watch           répond à l'exercice de restauration (restore.sh check) : il écrit `ask.<numéro>` dans le dossier d'échange, `answer.<numéro>` lui revient
#   missing         parmi ces empreintes, celles dont le fichier est absent ou abîmé ; dernière ligne : « fin <vues> <relues> »
#   room <Kio>      échoue s'il n'y a pas cette place, plus une marge
#   receive         archive tar : ne range que les fichiers dont le contenu a l'empreinte qui leur sert de nom
#   erasures <empreinte>  ajoute ces lignes à la liste des personnes effacées, si elles sont arrivées entières
set -euo pipefail
umask 077

readonly BLOBS=${WAQF_BLOBS:-/files/blobs}
readonly DESK=${WAQF_DESK:-/desk}
readonly INBOX=${BLOBS%/*}/.recu # même disque : un fichier vérifié est rangé d'un seul geste, jamais à moitié écrit
readonly MARGIN_KIB=$((2 * 1024 * 1024))
readonly LOCK_SECONDS=600
readonly DOT_SECONDS=20
readonly WATCH_SECONDS=${WAQF_WATCH_SECONDS:-5}
# Fichiers relus en entier à chaque exercice, comme deploy/stack/restore-check.sh ; la présence des autres est vérifiée.
readonly FILES_READ=2000
readonly FILES_READ_SECONDS=900

die() {
	echo "fichiers : $*" >&2
	exit 1
}
is_sha() { [[ $1 =~ ^[0-9a-f]{64}$ ]]; }
place() { echo "$BLOBS/sha256/${1:0:2}/${1:2:2}/$1"; }
genuine() { # genuine <fichier> <empreinte>
	local sum
	sum=$(sha256sum <"$1") && [[ ${sum%% *} == "$2" ]]
}
# Un signe de vie pendant un long travail : une connexion muette est coupée par certains hébergeurs.
said=0
alive() {
	((SECONDS - said < DOT_SECONDS)) || {
		printf . >&2
		said=$SECONDS
	}
}

# inspect <fichiers relus au plus> <secondes de lecture au plus>
inspect() {
	local sha file n=0 read=0 began=$SECONDS
	while IFS= read -r sha; do
		is_sha "$sha" || die "empreinte inattendue"
		file=$(place "$sha")
		if [[ ! -f $file || -L $file ]]; then
			echo "absent $sha"
		elif ((read < $1 && SECONDS - began < $2)); then
			read=$((read + 1))
			genuine "$file" "$sha" || echo "altere $sha"
		fi
		n=$((n + 1))
		alive
	done
	echo "fin $n $read"
}

# settle : range ce qui est arrivé entier. Un fichier coupé n'a pas la bonne empreinte : il est jeté, et sera redemandé.
settle() {
	local file sha to
	[[ -d $INBOX ]] || return 0
	while IFS= read -r -d '' file; do
		sha=${file##*/}
		alive
		is_sha "$sha" && genuine "$file" "$sha" || continue
		to=$(place "$sha")
		mkdir -p "${to%/*}" && mv -f "$file" "$to" || return 1
	done < <(find "$INBOX" -type f -print0)
	rm -rf "$INBOX"
}

[[ -d $BLOBS ]] || die "dossier $BLOBS absent"
case ${1:-}:$# in
missing:1) inspect 1000000000 1000000000 ;;
room:2)
	free=$(df -Pk "$BLOBS" | awk 'NR==2 {print $4}')
	((free > $2 + MARGIN_KIB)) || die "pas assez de place libre sur le disque des fichiers (persistence.files.size)"
	;;
receive:1)
	exec 9>"$INBOX.lock"
	flock --timeout "$LOCK_SECONDS" 9 || die "un autre envoi est en cours"
	settle || die "fichiers d'un envoi précédent impossibles à ranger"
	mkdir "$INBOX"
	cut=0
	tar --extract --directory "$INBOX" --no-same-owner --no-same-permissions || cut=1
	settle || die "fichiers reçus impossibles à ranger"
	# Forcé sur le disque : la présence d'un fichier est ce qui évite de le renvoyer.
	sync -f "$BLOBS"
	((cut == 0)) || die "envoi interrompu ; ce qui est arrivé entier est gardé"
	;;
erasures:2)
	list=$BLOBS/erasures.list
	trap 'rm -f -- "$INBOX.list"' EXIT
	cat >"$INBOX.list"
	genuine "$INBOX.list" "$2" || die "liste des personnes effacées arrivée incomplète"
	touch "$list"
	new=$(grep -vxFf "$list" "$INBOX.list") || [[ $? -eq 1 ]] || die "liste des personnes effacées illisible"
	[[ -z $new ]] || printf '%s\n' "$new" >>"$list"
	sync "$list"
	;;
watch:1)
	child=
	trap '[[ -z $child ]] || kill "$child" 2>/dev/null || true; exit 0' TERM INT
	while true; do
		for ask in "$DESK"/ask.*; do
			[[ -e $ask ]] || continue
			# Processus à part : son échec se dit, et l'arrêt du pod ne l'attend pas. Sans réponse, l'exercice échoue de lui-même.
			(
				mv "$ask" "$DESK/asked"
				inspect "$FILES_READ" "$FILES_READ_SECONDS" <"$DESK/asked" 2>/dev/null >"$DESK/.answer"
				chmod 640 "$DESK/.answer"
				mv "$DESK/.answer" "$DESK/answer.${ask##*.}"
			) &
			child=$!
			wait "$child" || echo "fichiers : ECHEC de la lecture pour l'exercice de restauration" >&2
		done
		sleep "$WATCH_SECONDS" &
		child=$!
		wait "$child"
	done
	;;
*) die "usage : voir l'en-tête de ce fichier" ;;
esac
