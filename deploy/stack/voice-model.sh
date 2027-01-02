#!/usr/bin/env bash
# Pose le modèle de voix conseillé (P1-T25e, OPERATIONS §2) : whisper small, 181 Mio, licence MIT. Lancé par l'utilisateur deploy, une
# fois, avant d'ajouter `[voice]` à la configuration. Le fichier est celui d'une révision fixe, et son empreinte est vérifiée avant qu'il
# serve. Il reste dans WAQF_STATE/voice d'une version à l'autre. Un autre modèle au format GGML se pose à la main dans ce dossier, avec
# WAQF_VOICE_FILE=<nom du fichier> dans waqf.env ; de même pour une machine qui n'atteint pas huggingface.co.
# Usage : voice-model.sh
set -euo pipefail

readonly NAME=ggml-small-q5_1.bin
readonly SHA=ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb
readonly URL=https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/$NAME

die() {
	echo "voice-model.sh : $*" >&2
	exit 1
}

[[ $# -eq 0 ]] || die "aucun argument attendu"
readonly DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
[[ -r $DIR/waqf.env ]] || die "waqf.env illisible dans $DIR (écrit par first-deploy.sh)"
set -a
# shellcheck source=/dev/null
. "$DIR/waqf.env"
set +a
readonly TARGET=${WAQF_STATE:?dossier WAQF_STATE exigé (waqf.env)}/voice

intact() { [[ $(sha256sum <"$1") == "$SHA  -" ]]; }

# Lisible par le conteneur, qui tourne sous un autre utilisateur ; rien de secret ici.
umask 022
mkdir -p "$TARGET"
if [[ -f $TARGET/$NAME ]] && intact "$TARGET/$NAME"; then
	echo "modèle de voix déjà en place : $TARGET/$NAME"
	exit 0
fi
part=$(mktemp "$TARGET/.$NAME.XXXXXX")
trap 'rm -f "$part"' EXIT
curl --fail --silent --show-error --location --proto '=https' --max-time 1800 --max-filesize 200000000 --output "$part" "$URL" || die "téléchargement en échec, rien n'est changé"
intact "$part" || die "empreinte du fichier reçu inattendue, rien n'est changé"
chmod 644 "$part"
mv "$part" "$TARGET/$NAME"
echo "modèle de voix en place : $TARGET/$NAME"
