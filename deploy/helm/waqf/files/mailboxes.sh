#!/usr/bin/env bash
# Mots de passe des boîtes mail dans le cluster (P2-T53d). Kubernetes met à jour un Secret monté en dossier sans redémarrer le pod, mais y
# range des liens symboliques, que l'application refuse. Ce conteneur (`mailboxes`) les recopie en vrais fichiers dans un dossier en
# mémoire, qu'elle lit à chaque connexion. Il ne voit que ce Secret : ni les autres, ni la base, ni les emails.
#   mailboxes.sh   recopie, puis recommence toutes les cinq secondes ; `.ready` dit que la première copie est faite
set -euo pipefail
umask 077

readonly FROM=${WAQF_FROM:-/from}
readonly TO=${WAQF_TO:-/mailboxes}
readonly WATCH_SECONDS=${WAQF_WATCH_SECONDS:-5}
readonly MAX_BYTES=4096 # domain::limits::SECRET_FILE_MAX_BYTES
# Même forme que dans l'application (SecretName) : tout autre nom est laissé de côté.
readonly NAME='^mailbox-[a-z0-9_-][a-z0-9_.-]{0,55}$'

# copy : rend le dossier identique au Secret. Chaque fichier est écrit à côté puis renommé : jamais lu à moitié écrit.
copy() {
	local dir path name
	# Kubernetes change tout le Secret d'un coup, par ce lien : suivi une seule fois, sinon deux versions se mélangeraient.
	dir=$(readlink -f "$FROM/..data") && [[ -d $dir ]] || dir=$FROM
	for path in "$dir"/*; do
		name=${path##*/}
		[[ $name =~ $NAME && -f $path ]] || continue
		! cmp -s "$path" "$TO/$name" || continue
		# Relu au passage suivant s'il disparaît en chemin.
		head -c "$((MAX_BYTES + 1))" "$path" >"$TO/.part" && mv -f "$TO/.part" "$TO/$name" || return 1
	done
	for path in "$TO"/*; do
		[[ -f $path && ! -e $dir/${path##*/} ]] || continue
		# Absent parce que le Secret vient de changer, et que Kubernetes efface l'ancienne version : au passage suivant.
		[[ $dir == "$FROM" || $(readlink -f "$FROM/..data") == "$dir" ]] || return 0
		rm -f -- "$path"
	done
}

trap 'exit 0' TERM INT
said=
while true; do
	if copy; then
		said=
		: >"$TO/.ready"
	elif [[ -z $said ]]; then
		echo "mots de passe des boîtes pas recopiés, nouvel essai toutes les $WATCH_SECONDS s" >&2
		said=1
	fi
	sleep "$WATCH_SECONDS" &
	wait $!
done
