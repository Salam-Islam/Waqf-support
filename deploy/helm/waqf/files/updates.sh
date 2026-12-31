#!/usr/bin/env bash
# Vérification quotidienne des versions dans un cluster (P2-T53e). Tourne dans un pod à part (templates/updates.yaml), qui ne voit ni la
# base, ni un secret, ni un email : celui de l'application ne sort toujours pas vers le Web. Dépose la liste des versions dans un dossier
# que l'application relit ; c'est elle qui prévient. N'installe rien : la liste informe, la confiance vient de la signature de l'image.
# Environnement : SOURCE (« organisation/dépôt »), OUT (dossier partagé avec l'application).
set -euo pipefail
umask 077

readonly SITE=https://raw.githubusercontent.com/$SOURCE
# Mêmes titres que deploy/stack/update.sh (comparés par un test).
readonly TITLE='^## ((0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})) \(.+\)$'
readonly LIST_MAX_BYTES=$((1024 * 1024))

die() {
	echo "versions : $*" >&2
	exit 1
}
fetch() {
	curl --disable --silent --show-error --location --proto =https --proto-redir =https --connect-timeout 30 --max-time 120 --retry 3 \
		--max-filesize "$LIST_MAX_BYTES" "$@"
}

[[ -w $OUT ]] || die "dossier $OUT fermé : l'application n'a pas encore démarré avec ce réglage ; nouvel essai demain"
list=$OUT/.liste
fetch --fail --output "$list" "$SITE/main/docs/VERSIONS.md" || die "liste des versions illisible (accès à raw.githubusercontent.com ? dépôt $SOURCE public ?)"
numbers=$(sed -nE "s/$TITLE/\1/p" "$list" | sort -rV)
[[ -n $numbers ]] || die "aucune version lisible dans la liste"

# La plus récente dont l'étiquette existe : une version tout juste écrite n'est pas encore publiée.
published=""
while IFS= read -r candidate; do
	status=$(fetch --output /dev/null --write-out '%{http_code}' "$SITE/v$candidate/docs/VERSIONS.md") || die "GitHub ne répond pas"
	case $status in
	200)
		published=$candidate
		break
		;;
	404) echo "version $candidate pas encore publiée" ;;
	*) die "GitHub répond $status" ;;
	esac
done <<<"$numbers"
[[ -n $published ]] || die "aucune version publiée"
{
	echo "publiee $published"
	cat "$list"
} >"$OUT/.part"
mv -f "$OUT/.part" "$OUT/versions"
rm -f "$list"
echo "dernière version publiée : $published"
