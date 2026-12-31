#!/usr/bin/env bash
# Mettre à jour l'application en une commande (P2-T52a, guide : docs/INSTALLER.md). Sur le serveur, depuis un compte qui a sudo :
#   sudo bash /srv/waqf/stack/update.sh            montre ce qui change, demande « oui », puis met à jour
#   sudo bash /srv/waqf/stack/update.sh --check    montre seulement (code 0 : à jour ; 10 : une version plus récente existe)
#   waqf-update.sh --auto                          la minuterie waqf-update (P2-T52b), sur la copie de root posée par setup-server.sh : à
#                                                  l'heure choisie dans l'application, lui dit ce qui attend et n'installe que si elle répond « install »
# Ne suit que les versions numérotées (docs/VERSIONS.md de main), jamais chaque changement du code, et n'installe jamais une
# version plus ancienne que celle en service. La liste informe ; la confiance vient de la signature de l'image, exigée ici pour ce
# commit précis avant de télécharger et de lancer quoi que ce soit de la nouvelle version. Sauvegarde, migration, contrôles et retour : release.sh.
# WAQF_PREFIX (tests seulement) : dossier mis devant les chemins du serveur.
set -euo pipefail
umask 022

# Dépôt d'où viennent le code, les images et leur signature : Salam-Islam/Waqf-support, ou la copie de l'organisation, notée par
# root dans ce fichier à l'installation (P2-T54e). Même bloc dans chaque script : la copie de root ne lit rien qui soit à deploy.
readonly SOURCE=${WAQF_PREFIX:-}/etc/waqf/source
repo=Salam-Islam/Waqf-support
[[ ! -e $SOURCE ]] || repo=$(<"$SOURCE")
[[ $repo =~ ^[A-Za-z0-9-]+/[A-Za-z0-9._-]+$ ]] || {
	echo "dépôt illisible dans $SOURCE : « Organisation/Dépôt » attendu" >&2
	exit 1
}
readonly IMAGE=ghcr.io/${repo,,}
readonly IDENTITY=https://github.com/$repo/.github/workflows/ci.yml@refs/heads/main
readonly REPO=${repo,,}
readonly ISSUER=https://token.actions.githubusercontent.com
readonly PREFIX=${WAQF_PREFIX:-}
readonly TARGET=$PREFIX/srv/waqf/stack
readonly TITLE='^## ((0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})) \(.+\)$'
readonly LIST_MAX_BYTES=$((1024 * 1024))
readonly ARCHIVE_MAX_BYTES=$((100 * 1024 * 1024))
readonly UPDATE_AVAILABLE=10

die() {
	echo "update.sh : $*" >&2
	exit 1
}
as_deploy() { runuser -u deploy -- env HOME="$PREFIX/home/deploy" "$@"; }
fetch() { curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' --max-time 120 "$@"; }
# newer <a> <b> : a est strictement plus récente que b.
newer() { [[ $1 != "$2" && $(printf '%s\n' "$1" "$2" | sort -V | tail -1) == "$1" ]]; }

# ask <commande…> : la réponse de l'application, un mot (docs/OPERATIONS.md §2). Elle ne reçoit rien d'autre et ne lance rien.
ask() { as_deploy "$TARGET/waqf-compose" run --rm --no-deps -T app "$@" /etc/waqf/config.toml </dev/null; }

check_only=0 auto=0
case "${1:-}" in
"") ;;
--check) check_only=1 ;;
--auto) auto=1 ;;
*) die "usage : update.sh [--check | --auto]" ;;
esac
[[ $# -le 1 ]] || die "usage : update.sh [--check | --auto]"
[[ -r $TARGET/waqf.env ]] || die "application pas installée ici ($TARGET/waqf.env illisible) : lancer avec sudo, ou voir docs/INSTALLER.md"
set -a
# shellcheck source=/dev/null
. "$TARGET/waqf.env"
set +a
digest=$(<"${WAQF_STATE:?dossier WAQF_STATE exigé (waqf.env)}/current-digest") || die "aucune version en service"
[[ $digest =~ ^sha256:[0-9a-f]{64}$ ]] || die "digest en service illisible"
if ((auto == 1)); then
	case $(ask update-due) in
	now) ;;
	later) exit 0 ;;
	*) die "l'application ne dit pas si c'est l'heure" ;;
	esac
fi

# « 1.2.3 », « 1.2.3+<code> » entre deux versions, ou rien pour une image d'avant les versions numérotées.
label=$(docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$IMAGE@$digest" | sed -n 's/^WAQF_VERSION=//p') ||
	die "image en service introuvable"
current=${label%%+*}
[[ -z $current || "## $current (x)" =~ $TITLE ]] || die "version en service illisible : $label"
echo "En service : ${label:-une version sans numéro}"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fetch --max-filesize "$LIST_MAX_BYTES" --output "$work/VERSIONS.md" "https://raw.githubusercontent.com/$REPO/main/docs/VERSIONS.md" ||
	die "liste des versions illisible (connexion à GitHub ?)"
numbers=$(sed -nE "s/$TITLE/\1/p" "$work/VERSIONS.md" | sort -rV)
[[ -n $numbers ]] || die "aucune version lisible dans la liste : impossible de dire si celle-ci est à jour"

# La plus récente dont l'étiquette existe : une version tout juste écrite n'est pas encore publiée.
version="" commit=""
while IFS= read -r candidate; do
	[[ -z $current ]] || newer "$candidate" "$current" || break
	status=$(fetch --no-fail --header 'Accept: application/vnd.github.sha' --max-filesize 1000000 --output "$work/commit" --write-out '%{http_code}' \
		"https://api.github.com/repos/$REPO/commits/tags%2Fv$candidate") || die "GitHub ne répond pas"
	case $status in
	200)
		version=$candidate commit=$(<"$work/commit")
		break
		;;
	404 | 422) echo "   (version $candidate pas encore publiée)" ;;
	*) die "GitHub répond $status : réessayer plus tard" ;;
	esac
done <<<"$numbers"
if [[ -z $version ]]; then
	((auto == 0)) || ask update-seen none >/dev/null || die "réponse de l'application manquante"
	echo "À jour : aucune version plus récente."
	exit 0
fi
[[ $commit =~ ^[0-9a-f]{40}$ ]] || die "commit de la version $version illisible"

echo "Nouvelle version : $version"
echo
# between <liste> : tout ce qui sépare les deux versions, sans caractère de commande pour le terminal (C0, C1) ni de sens du texte.
between() {
	local shown=0 line
	while IFS= read -r line; do
		if [[ $line =~ $TITLE ]]; then
			shown=0
			if ! newer "${BASH_REMATCH[1]}" "$version" && { [[ -z $current ]] || newer "${BASH_REMATCH[1]}" "$current"; }; then shown=1; fi
		fi
		((shown == 0)) || printf '%s\n' "$line"
	done < <(tr -d '\000-\010\013-\037\177' <"$1" |
		LC_ALL=C sed 's/\xc2[\x80-\x9f]//g; s/\xe2\x80[\xaa-\xae]//g; s/\xe2\x81[\xa6-\xa9]//g')
}
# facts <liste> : ce que disent ces versions prises ensemble, « ordinary|security alone|by-hand ». Une seule ligne absente, répétée ou
# mal écrite, un geste à faire ou un retour impossible : personne ne l'installe à la place du propriétaire.
facts() {
	local text count rule content=ordinary install=alone
	text=$(between "$1")
	count=$(grep -cE "$TITLE" <<<"$text" || true)
	! grep -qE '^- \*\*Sécurité\*\* : oui\b' <<<"$text" || content=security
	for rule in 'À faire avant\*\* : [Rr]ien\.?[[:space:]]*$' 'Retour arrière\*\* : possible\b' 'Sécurité\*\* : (oui|non)\b'; do
		[[ $(grep -cE "^- \*\*$rule" <<<"$text") == "$count" && $(grep -cE "^- \*\*${rule%% : *}" <<<"$text") == "$count" ]] || install=by-hand
	done
	# Une suite sur la ligne d'après changerait leur sens ; seul « Ce qui change » peut s'étendre.
	! awk '/^(- \*\*|## )/ { rule = !/^(- \*\*Ce qui change|## )/; next } rule && NF { found = 1 } END { exit !found }' <<<"$text" || install=by-hand
	echo "$content $install"
}
between "$work/VERSIONS.md"
((check_only == 0)) || exit "$UPDATE_AVAILABLE"

if ((auto == 1)); then
	seen=$(facts "$work/VERSIONS.md")
	content=${seen% *}
	# Déjà tentée seule sans réussir : pas d'arrêt de l'application chaque nuit, une personne regarde.
	[[ ! -r $WAQF_STATE/update-tried || $(<"$WAQF_STATE/update-tried") != "$version" ]] || seen="$content by-hand"
	answer=$(ask update-seen "$version" "$content" "${seen#* }") || die "réponse de l'application manquante"
	[[ $answer == install ]] || {
		echo "Rien n'est installé : l'application a répondu « $answer »."
		exit 0
	}
	# Vérifié ici aussi : l'application ne peut pas, à elle seule, faire sauter un geste.
	[[ ${seen#* } == alone ]] || die "l'application demande d'installer la version $version, qui ne s'installe pas seule"
	# Arrêt avant la fin : les propriétaires l'apprennent, une fois. Code 2 : la version est en service, seul un contrôle a échoué.
	trap 'code=$?; rm -rf "$work"; ((code == 0 || code == 2)) || ask update-seen "$version" "$content" by-hand >/dev/null || true' EXIT
else
	echo
	echo "Une sauvegarde est faite d'abord ; l'application s'arrête quelques minutes au plus. Si la nouvelle ne démarre pas, l'ancienne est remise."
	read -r -p "Avez-vous fait ce que demande « À faire avant » ? Écrivez « oui » pour mettre à jour : " answer || answer=""
	[[ $answer == oui ]] || die "rien n'a été changé"
fi

new_digest=$(as_deploy docker buildx imagetools inspect "$IMAGE:$commit" --format '{{.Manifest.Digest}}') ||
	die "image non lisible : accès au registre manquant ou expiré (docs/INSTALLER.md, « Accès à l'image ») ; rien n'a été changé"
[[ $new_digest =~ ^sha256:[0-9a-f]{64}$ ]] || die "réponse inattendue du registre d'images"
# Avant tout code de la nouvelle version : le release.sh de l'archive ne peut pas se porter garant de lui-même. Une étiquette
# déplacée vers un commit jamais fusionné, ou construit pour un autre numéro, s'arrête ici.
as_deploy cosign verify "$IMAGE@$new_digest" --certificate-identity "$IDENTITY" --certificate-oidc-issuer "$ISSUER" \
	--certificate-github-workflow-sha "$commit" >/dev/null ||
	die "image non signée, ou construite depuis un autre commit que $commit ; rien n'a été changé"
built=$(as_deploy docker buildx imagetools inspect "$IMAGE@$new_digest" --format '{{json .Image}}') || die "image illisible"
[[ $built == *"\"WAQF_VERSION=$version\""* ]] || die "l'image n'est pas la version $version ; rien n'a été changé"
fetch --max-filesize "$ARCHIVE_MAX_BYTES" --output "$work/archive.tar.gz" "https://codeload.github.com/$REPO/tar.gz/$commit" || die "archive de la version illisible"
mkdir "$work/archive"
tar -xzf "$work/archive.tar.gz" -C "$work/archive" --no-same-owner
files=("$work"/archive/*-"$commit")
[[ ${#files[@]} -eq 1 && -r ${files[0]}/deploy/stack/release.sh ]] || die "archive inattendue"
[[ $(sed -nE "s/$TITLE/\1/p" "${files[0]}/docs/VERSIONS.md" | awk 'NR == 1') == "$version" ]] || die "l'archive n'est pas la version $version"
if ((auto == 1)); then
	# La liste de main n'est pas signée ; celle-ci vient du commit que la signature désigne.
	[[ $(facts "${files[0]}/docs/VERSIONS.md") == "$seen" ]] || die "la version $version ne dit pas la même chose que la liste ; rien n'a été changé"
fi
[[ $(<"$WAQF_STATE/current-digest") == "$digest" ]] || die "une autre version vient d'être livrée ; rien n'a été changé"
# Tentée, à la main comme seule : si elle est ensuite retirée, la minuterie ne la remet pas.
as_deploy tee "$WAQF_STATE/update-tried" <<<"$version" >/dev/null
# Une connexion coupée n'efface pas l'archive pendant que release.sh y lit encore.
trap '' HUP PIPE
code=0
bash "${files[0]}/deploy/stack/release.sh" "$new_digest" || code=$?
# Refusée par les premiers contrôles (disque plein, autre livraison) : rien n'a été copié ni arrêté, on pourra réessayer.
if ((code == 1)) && [[ -z $(find "$(dirname "$TARGET")" -maxdepth 1 -name "$(basename "$TARGET").avant-*" -cnewer "$work/archive.tar.gz") ]]; then
	as_deploy rm -f "$WAQF_STATE/update-tried"
fi
exit "$code"
