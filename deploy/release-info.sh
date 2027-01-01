#!/usr/bin/env bash
# Prépare une livraison (P2-T22k, OPERATIONS §2), sans toucher au serveur : lecture de GitHub et du dépôt.
# Usage, depuis le dépôt : deploy/release-info.sh <commit en service>   (outils : git, gh connecté)
# Refuse si la CI de main n'est pas entièrement verte, si l'image n'est pas publiée, si une migration nouvelle demande le
# superutilisateur, ou si une PR ouverte apporte une migration plus petite que la dernière de main (une fois fusionnée,
# elle ferait refuser le retour arrière). Affiche sinon ce qui change et la commande exacte à lancer sur le serveur.
set -euo pipefail

readonly REPO=${WAQF_SOURCE:-salam-islam/waqf-support} # sa propre copie : WAQF_SOURCE=Organisation/Dépôt
readonly MIGRATIONS=crates/store/migrations

die() {
	echo "release-info.sh : $*" >&2
	exit 1
}

[[ $# -eq 1 && $1 =~ ^[0-9a-f]{40}$ ]] || die "usage : release-info.sh <commit en service, 40 caractères>"
readonly OLD=$1
git fetch --quiet origin main
commit=$(git rev-parse origin/main)
git cat-file -e "$OLD^{commit}" 2>/dev/null || git fetch --quiet --depth=1 origin "$OLD" || die "commit en service introuvable : $OLD"

# Une ligne par contrôle : nom, état, résultat, identifiant. Le dernier lancement de chaque contrôle fait foi (GitHub).
runs=$(gh api "repos/$REPO/commits/$commit/check-runs?per_page=100" --jq '.check_runs[] | [.name, .status, .conclusion // "-", .id] | @tsv')
bad=$(awk -F'\t' '$2 != "completed" || ($3 != "success" && $3 != "skipped") { print $1 " : " $2 " " $3 }' <<<"$runs")
[[ -z $bad ]] || die "CI de main pas verte sur $commit :"$'\n'"$bad"
for name in "check (1)" "check (2)" "e2e (1)" "e2e (2)" image publish; do
	awk -F'\t' -v n="$name" '$1 == n && $3 == "success" { found = 1 } END { exit !found }' <<<"$runs" || die "contrôle « $name » absent ou sauté sur $commit"
done
job=$(awk -F'\t' '$1 == "publish" { print $4; exit }' <<<"$runs")
log=$(gh api "repos/$REPO/actions/jobs/$job/logs") || die "journal de publish illisible"
digests=$(grep -oE " REF: ghcr\.io/$REPO@sha256:[0-9a-f]{64}" <<<"$log" | grep -oE 'sha256:[0-9a-f]{64}' | sort -u || true)
[[ $digests =~ ^sha256:[0-9a-f]{64}$ ]] || die "digest introuvable (ou plusieurs) dans le journal de publish"

new=$(git diff --name-only --diff-filter=A "$OLD" "$commit" -- "$MIGRATIONS" | sed 's#.*/##')
superuser=$(git show "$commit:crates/store/src/setup.rs" | sed -n 's/^pub const SUPERUSER_MIGRATIONS: \[i64; [0-9]*\] = \[\(.*\)\];$/\1/p')
[[ -n $superuser ]] || die "SUPERUSER_MIGRATIONS illisible dans setup.rs"
for version in ${superuser//,/ }; do
	! grep -q "^$(printf %04d "$version")_" <<<"$new" || die "la migration $version demande le superutilisateur (OPERATIONS §2), pas cette commande"
done
last=$(git ls-tree --name-only "$commit" "$MIGRATIONS/" | sed 's#.*/##' | sort | tail -1)
pulls=$(gh api "repos/$REPO/pulls?state=open&base=main&per_page=100" --jq '.[].number')
for pull in $pulls; do
	files=""
	# GitHub donne 100 fichiers par page, 3 000 au plus.
	for ((page = 1; page <= 30; page++)); do
		part=$(gh api "repos/$REPO/pulls/$pull/files?per_page=100&page=$page" --jq '.[] | if .status == "added" or .status == "renamed" then .filename else "-" end')
		[[ -n $part ]] || break
		files+=$part$'\n'
	done
	while IFS= read -r file; do
		[[ $file != "$MIGRATIONS"/* || ${file##*/} > $last ]] || die "la PR $pull apporte ${file##*/}, plus petite que $last : la renuméroter d'abord"
	done <<<"$files"
done

echo "Commit : $commit"
echo "Digest : $digests"
echo "Migrations nouvelles : $([[ -z $new ]] && echo aucune || wc -l <<<"$new" | tr -d ' ')"
[[ -z $new ]] || sed 's/^/  /' <<<"$new"
echo "Fichiers de la pile changés :"
git diff -M --name-status "$OLD" "$commit" -- deploy/staging deploy/stack | sed 's/^/  /'
cat <<TXT

Sur le serveur (compte debian), après l'accord du propriétaire :
cd "\$(mktemp -d)" && curl -fsSL https://codeload.github.com/$REPO/tar.gz/$commit | tar xz && sudo bash ./*/deploy/stack/release.sh $digests
TXT
