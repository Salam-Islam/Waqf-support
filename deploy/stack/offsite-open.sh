#!/usr/bin/env bash
# Ouvre une copie faite par offsite.sh (P2-T7b, OPERATIONS §3 « Relire la copie »). À lancer sur la machine qui a la clé
# privée, JAMAIS sur le serveur en service. Usage :
#   offsite-open.sh <clé privée age> <copie téléchargée> <dossier neuf> [inventaire]
# <copie téléchargée> contient db/, files/ et inventory/, tels que dans le stockage. Sans quatrième argument, l'inventaire
# le plus récent est pris. Le résultat contient `backups/` (la sauvegarde de cette nuit-là et ses rôles) et `blobs/` (à
# mettre à la place de `blob_dir`) : seulement les fichiers de cet inventaire, jamais un fichier purgé ou effacé depuis.
# N'importe qui a la clé publique peut fabriquer une copie : rien ici ne prouve l'origine. Après un piratage, télécharger
# l'état du stockage d'AVANT (OPERATIONS §3). Chaque fichier est comparé à l'empreinte qui lui sert de nom ; un fichier
# abîmé ou absent met le script en échec, après avoir ouvert tout le reste.
set -euo pipefail

die() {
	echo "offsite-open.sh : $*" >&2
	exit 1
}
[[ $# -eq 3 || $# -eq 4 ]] || die "usage : offsite-open.sh <clé privée> <copie téléchargée> <dossier neuf> [inventaire]"
readonly KEY=$1 FROM=$2 TO=$3
[[ -r $KEY ]] || die "clé illisible : $KEY"
[[ ! -e $TO ]] || die "$TO existe déjà"
inventory=${4:-$(find "$FROM/inventory" -type f -name '*.txt.age' 2>/dev/null | LC_ALL=C sort | tail -n 1)}
[[ -n $inventory && -f $inventory ]] || die "aucun inventaire dans $FROM/inventory : copie incomplète"

umask 077
mkdir -p "$TO/backups" "$TO/blobs/sha256" "$TO/.tmp"
trap 'chmod -R u+rwX "$TO/.tmp" 2>/dev/null; rm -rf "$TO/.tmp"' EXIT
unseal() { age --decrypt --identity "$KEY" "$1"; }

unseal "$inventory" >"$TO/.tmp/inventory" || die "inventaire illisible (mauvaise clé ou fichier abîmé)"
[[ $(tail -n 1 "$TO/.tmp/inventory") == fin ]] || die "inventaire incomplet"
dump=$(sed -n 's/^dump //p' "$TO/.tmp/inventory")
[[ $dump =~ ^waqf-[0-9]{8}T[0-9]{6}Z\.dump$ ]] || die "inventaire sans sauvegarde"
for name in "$dump" "${dump%.dump}.roles.sql"; do
	unseal "$FROM/db/$name.age" >"$TO/backups/$name" || die "$name absent ou illisible"
done

sed -n 's/^file //p' "$TO/.tmp/inventory" | LC_ALL=C sort -u >"$TO/.tmp/wanted"
declare -A wanted=()
while IFS= read -r sha; do
	[[ $sha =~ ^[0-9a-f]{64}$ ]] || die "empreinte inattendue dans l'inventaire"
	wanted[$sha]=1
done <"$TO/.tmp/wanted"
total=${#wanted[@]}

n=0
bad=0
while IFS= read -r -d '' sealed; do
	n=$((n + 1))
	box="$TO/.tmp/bundle-$n"
	mkdir "$box"
	if ! unseal "$sealed" | tar --extract --directory "$box" --no-same-owner --no-same-permissions; then
		printf 'paquet illisible : %q\n' "$sealed" >&2
		bad=$((bad + 1))
	fi
	chmod -R u+rwX "$box"
	while IFS= read -r -d '' file; do
		sha=$(basename "$file")
		[[ -n ${wanted[$sha]:-} ]] || continue
		sum=$(sha256sum <"$file")
		if [[ ${sum%% *} != "$sha" ]]; then
			echo "fichier abîmé, pas gardé : $sha" >&2
			continue
		fi
		mkdir -p "$TO/blobs/sha256/${sha:0:2}/${sha:2:2}"
		mv "$file" "$TO/blobs/sha256/${sha:0:2}/${sha:2:2}/$sha"
		unset "wanted[$sha]"
	done < <(find "$box" -type f -print0)
	rm -rf "$box"
done < <(find "$FROM/files" -type f -name '*.tar.age' -print0 2>/dev/null | LC_ALL=C sort -z)

# Rejouée au démarrage, cette liste empêche une personne effacée de revenir.
sed -n 's/^erased //p' "$TO/.tmp/inventory" >"$TO/.tmp/erasures"
if [[ -s $TO/.tmp/erasures ]]; then
	mv "$TO/.tmp/erasures" "$TO/blobs/erasures.list"
else
	echo "ATTENTION : liste des effacements vide. Normal seulement si personne n'a jamais été effacé" >&2
fi
for sha in "${!wanted[@]}"; do echo "fichier absent de la copie : $sha" >&2; done
echo "copie $(basename "$inventory" .txt.age) ouverte dans $TO : $dump, $((total - ${#wanted[@]})) fichier(s) sur $total"
((${#wanted[@]} == 0 && bad == 0)) || die "copie incomplète : ${#wanted[@]} fichier(s) manquant(s), $bad paquet(s) illisible(s)"
