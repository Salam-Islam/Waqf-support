#!/usr/bin/env bash
# Version du commit présent (P2-T51), lue dans docs/VERSIONS.md. Lancé par la CI, job `publish` puis `release`.
#   version.sh name    « 1.2.3 » si ce commit écrit ce numéro en tête du fichier, sinon « 1.2.3+<code> » : entre deux versions
#                      (aucune version encore écrite : « 0.0.0+<code> »)
#   version.sh notes   les quatre lignes de la version en tête
# Refuse dans le doute (fichier mal écrit, numéro qui recule, commit précédent inconnu) : pas d'image au mauvais numéro.
set -euo pipefail

readonly FILE=docs/VERSIONS.md
readonly TITLE='^## ((0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})) \(.+\)$'

die() {
	echo "version.sh : $*" >&2
	exit 1
}

# Numéro en tête du texte lu sur l'entrée ; vide si le premier titre n'a pas la forme attendue.
top() { awk '/^## / { print; exit }' | sed -nE "s/$TITLE/\1/p"; }
# Lignes de la version en tête, sans ligne vide.
notes() { awk '/^## / { if (seen++) exit; next } seen && NF' "$FILE"; }

[[ $# -eq 1 && ($1 == name || $1 == notes) ]] || die "usage : version.sh name|notes"
cd "$(dirname "${BASH_SOURCE[0]}")/.."

[[ -r $FILE ]] || die "$FILE illisible"
if [[ $1 == name ]] && ! grep -q '^## ' "$FILE"; then
	echo "0.0.0+$(git rev-parse HEAD | cut -c1-12)"
	exit 0
fi
version=$(top <"$FILE")
[[ -n $version ]] || die "numéro illisible en tête de $FILE (attendu : « ## 1.2.3 (date) »)"
lines=$(notes)
for expected in 'Ce qui change\*\* : .' 'À faire avant\*\* : .' 'Retour arrière\*\* : (im)?possible\b' 'Sécurité\*\* : (oui|non)\b'; do
	grep -qE "^- \*\*$expected" <<<"$lines" || die "version $version : ligne « ${expected%%\\*} » absente ou mal écrite"
done
if [[ $1 == notes ]]; then
	echo "$lines"
	exit 0
fi

git rev-parse --quiet --verify 'HEAD^' >/dev/null || die "commit précédent inconnu : impossible de dire si $version est nouvelle"
previous=""
if git cat-file -e "HEAD^:$FILE" 2>/dev/null; then
	before=$(git show "HEAD^:$FILE")
	previous=$(top <<<"$before")
	[[ -n $previous ]] || ! grep -q '^## ' <<<"$before" || die "numéro illisible dans $FILE au commit précédent"
fi
if [[ $version == "$previous" ]]; then
	echo "$version+$(git rev-parse HEAD | cut -c1-12)"
	exit 0
fi
[[ $(printf '%s\n' "$previous" "$version" | sort -V | tail -1) == "$version" ]] || die "$version ne suit pas $previous"
echo "$version"
