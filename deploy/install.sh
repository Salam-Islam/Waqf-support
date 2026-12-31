#!/usr/bin/env bash
# Première installation chez une organisation, en une commande (P2-T50b, guide : docs/INSTALLER.md). Sur une machine
# neuve et réservée à l'outil, Debian 13 ou Ubuntu LTS (24.04, 26.04), depuis un compte qui a sudo et une clé SSH :
#   (cloner puis choisir la dernière version numérotée : docs/INSTALLER.md)   sudo bash waqf-support/deploy/install.sh
# Pose deux questions (domaine, adresse du premier propriétaire), contrôle la machine, demande « oui », puis enchaîne
# setup-server.sh (serveur), first-deploy.sh (application) et bootstrap-admin (lien du premier compte).
# Avant le « oui », rien n'est écrit. L'image est celle du commit de ces fichiers, et sa signature doit le prouver.
# Relançable : une installation interrompue reprend ; une application déjà en service n'est jamais modifiée, seul le lien
# du premier compte est redemandé (refusé dès qu'un compte existe). Mettre à jour : stack/release.sh, pas ce script.
# --check : contrôles seulement. WAQF_DOMAIN, WAQF_OWNER_EMAIL et WAQF_SOURCE : réponses données d'avance.
# WAQF_PREFIX (tests seulement) : dossier mis devant les chemins du serveur.
set -euo pipefail
umask 022

readonly ISSUER=https://token.actions.githubusercontent.com
readonly DOMAIN_PATTERN='^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$'
readonly EMAIL_PATTERN='^[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$'
readonly PREFIX=${WAQF_PREFIX:-}
readonly ROOT=$PREFIX/srv/waqf
readonly TARGET=$ROOT/stack
readonly MIN_MEMORY_KIB=$((3500 * 1024)) # « 4 Go » annoncés par un hébergeur, moins ce que garde le noyau
readonly MIN_FREE_KIB=$((15 * 1024 * 1024))
readonly MIN_FREE_RESUME_KIB=$((2 * 1024 * 1024)) # reprise : Docker et les images sont déjà là (même seuil que release.sh)

die() {
	echo "install.sh : $*" >&2
	exit 1
}

as_deploy() { runuser -u deploy -- env HOME="$PREFIX/home/deploy" "$@"; }

ask() { # ask <question> : réponse sur la sortie standard
	local answer
	read -r -p "$1 " answer || die "réponse attendue"
	printf '%s' "$answer"
}

owner_link() {
	echo "== Lien du premier compte (valable 48 h, affiché une seule fois : ne le collez nulle part)"
	as_deploy "$TARGET/waqf-compose" run --rm app bootstrap-admin --email "$OWNER" /etc/waqf/config.toml ||
		die "pas de lien (raison affichée plus haut). Le plus souvent, un compte existe déjà ou un lien encore valable a été donné : docs/OPERATIONS.md §2"
}

check_only=0
if [[ ${1:-} == --check ]]; then
	check_only=1
	shift
fi
[[ $# -eq 0 ]] || die "usage : sudo bash install.sh [--check]"
[[ $EUID -eq 0 || -n $PREFIX ]] || die "à lancer avec sudo"
readonly HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
readonly REPO=$(dirname "$HERE")
# `deploy` garde le dossier courant : lancé depuis un dossier personnel fermé (0700), Docker Compose échouerait.
cd /

DOMAIN=${WAQF_DOMAIN:-$(ask "Adresse web de l'outil (par exemple support.mon-association.org) :")}
[[ $DOMAIN =~ $DOMAIN_PATTERN ]] || die "adresse web invalide : $DOMAIN (sans https://, sans /, en minuscules)"
OWNER=${WAQF_OWNER_EMAIL:-$(ask "Adresse email du premier propriétaire :")}
[[ $OWNER =~ $EMAIL_PATTERN ]] || die "adresse email invalide : $OWNER"
readonly DOMAIN OWNER

[[ ! -d $ROOT/staging ]] || die "installation aux noms d'avant ($ROOT/staging) : sudo bash $HERE/stack/rename-stack.sh (docs/OPERATIONS.md §2)"
if [[ -e $ROOT/state/current-digest ]]; then
	echo "L'application est déjà installée : rien n'est modifié."
	((check_only == 1)) || owner_link
	exit 0
fi

# Commit de ces fichiers : dépôt cloné et non modifié, ou archive GitHub d'un commit complet (nom du dossier).
if [[ -e $REPO/.git ]]; then
	command -v git >/dev/null || die "git absent : sudo apt install git"
	repo_git() { GIT_OPTIONAL_LOCKS=0 git -c safe.directory="$REPO" -C "$REPO" "$@"; }
	COMMIT=$(repo_git rev-parse HEAD) || die "commit illisible dans $REPO"
	[[ -z $(repo_git status --porcelain -- deploy) ]] || die "fichiers de deploy/ modifiés : repartir d'un clone neuf"
else
	COMMIT=${REPO##*-}
fi
[[ $COMMIT =~ ^[0-9a-f]{40}$ ]] || die "version inconnue : cloner le dépôt avec git (docs/INSTALLER.md)"
readonly COMMIT

# Dépôt qui publie et signe l'image (P2-T54e) : celui d'où viennent ces fichiers. S'il ne se lit pas (archive, autre hébergeur, alias
# SSH), la question est posée : jamais notre dépôt à la place du leur sans le dire. WAQF_SOURCE : réponse donnée d'avance.
readonly SOURCE=$PREFIX/etc/waqf/source
readonly OURS=Salam-Islam/Waqf-support
readonly REPO_NAME='[A-Za-z0-9-]+/[A-Za-z0-9._-]+'
repo=${WAQF_SOURCE:-}
if [[ -z $repo && -e $REPO/.git ]]; then
	origin=$(repo_git remote get-url origin 2>/dev/null || true)
	origin=${origin%/}
	[[ ! ${origin%.git} =~ ^(https://([^/@]+@)?github\.com/|(ssh://)?git@github\.com[:/])($REPO_NAME)$ ]] || repo=${BASH_REMATCH[4]}
fi
[[ -n $repo ]] || repo=$(ask "Dépôt GitHub qui publie l'image, « Organisation/Dépôt » (Entrée : $OURS) :")
repo=${repo:-$OURS}
[[ $repo =~ ^$REPO_NAME$ ]] || die "dépôt invalide : $repo (« Organisation/Dépôt » attendu)"
[[ ${repo,,} != "${OURS,,}" ]] || repo=$OURS
readonly repo
readonly IMAGE=ghcr.io/${repo,,}
readonly IDENTITY=https://github.com/$repo/.github/workflows/ci.yml@refs/heads/main

echo "== Contrôles (rien n'est écrit)"
problems=()
problem() { problems+=("$1"); }
[[ $(. "$PREFIX/etc/os-release" && echo "${ID:-} ${VERSION_ID:-}") =~ ^(debian\ 13|ubuntu\ (24|26)\.04)$ ]] || problem "il faut Debian 13, Ubuntu 24.04 ou Ubuntu 26.04"
[[ $(uname -m) == x86_64 ]] || problem "il faut un processeur x86-64 (l'image n'existe pas encore pour ARM)"
memory=$(awk '$1 == "MemTotal:" { print $2 }' "$PREFIX/proc/meminfo")
((memory >= MIN_MEMORY_KIB)) || problem "il faut 4 Go de mémoire au moins"
free=$(df --output=avail -k "$PREFIX/" | tail -1)
if [[ -d $TARGET ]]; then
	((free >= MIN_FREE_RESUME_KIB)) || problem "il faut 2 Gio libres sur le disque pour reprendre"
else
	((free >= MIN_FREE_KIB)) || problem "il faut 15 Gio libres sur le disque au moins"
fi
# Le serveur n'admettra plus que ce compte (et deploy) en SSH, par clé, sur le port 22 : tout ce qui couperait l'accès
# de la personne qui installe est refusé ici.
admin=${SUDO_USER:-root}
if [[ $admin == root || $admin == deploy ]]; then
	problem "lancer depuis un compte personnel qui a sudo, pas depuis « $admin »"
else
	home=$(getent passwd "$admin" | cut -d: -f6)
	ssh-keygen -lf "$PREFIX$home/.ssh/authorized_keys" >/dev/null 2>&1 || problem "le compte $admin n'a pas de clé SSH valable : la connexion par mot de passe va être coupée"
fi
[[ $(sshd -T 2>/dev/null | awk '$1 == "port" { print $2 }') == 22 ]] || problem "SSH doit écouter sur le port 22 seul (le pare-feu ferme les autres)"
own_caddy=""
if command -v docker >/dev/null; then
	own_caddy=$(docker ps --quiet --filter label=com.docker.compose.project=waqf --filter label=com.docker.compose.service=caddy 2>/dev/null || true)
	# setup-server.sh garde un Docker déjà installé : il lui faut ces deux compléments.
	[[ $(command -v docker) != /snap/* ]] || problem "Docker vient de « snap », qui ne voit pas les fichiers de l'outil : sudo snap remove docker, le script installera le bon"
	docker compose version >/dev/null 2>&1 && docker buildx version >/dev/null 2>&1 ||
		problem "Docker est déjà installé sans « compose » ou « buildx » : le retirer, le script installera le bon"
fi
for port in 80 443; do
	[[ -n $own_caddy || -z $(ss -Hltn "sport = :$port") ]] || problem "le port $port est déjà pris par un autre programme"
done
addresses=$(getent ahosts "$DOMAIN" | awk '{ print $1 }' | sort -u || true)
[[ -n $addresses ]] || problem "$DOMAIN ne mène nulle part : créer d'abord l'enregistrement DNS vers cette machine"
if ((${#problems[@]} > 0)); then
	printf '   à corriger : %s\n' "${problems[@]}" >&2
	die "${#problems[@]} point(s) à corriger, rien n'a été changé"
fi
echo "   machine prête, version $COMMIT de $repo"
own=$(ip -o addr show scope global | awk '{ sub("/.*", "", $4); print $4 }')
other=$(grep -vxFf <(printf '%s\n' "$own") <<<"$addresses" || true)
[[ -z $other ]] ||
	echo "   attention : $DOMAIN mène à $(tr '\n' ' ' <<<"$other")qui n'est pas une adresse de cette machine. Normal chez certains hébergeurs ; sinon le certificat HTTPS échouera."
((check_only == 0)) || exit 0

cat <<TXT

Ce qui va changer sur cette machine, à réserver à l'outil :
  - SSH : par clé seulement, pour « $admin » et « deploy » ; plus de mot de passe, plus de root ;
  - pare-feu : remis à zéro, seuls SSH, 80 et 443 restent ouverts ;
  - Docker et cosign installés ; mises à jour de sécurité du système et sauvegarde chaque nuit activées ;
  - l'application en ligne sur https://$DOMAIN ; elle et ses mises à jour viennent de github.com/$repo
Gardez cette fenêtre ouverte jusqu'à avoir réussi une nouvelle connexion SSH.

TXT
[[ $(ask "Continuer ? (écrire oui)") == oui ]] || die "arrêt, rien n'a été changé"

echo "== Préparation du serveur"
WAQF_ADMIN_USER=$admin bash "$HERE/stack/setup-server.sh"

echo "== Version à installer"
# Tant que l'image est privée (décision du propriétaire), il faut un accès, donné par lui et gardé par le seul compte deploy.
DIGEST=$(as_deploy docker buildx imagetools inspect "$IMAGE:$COMMIT" --format '{{.Manifest.Digest}}') || {
	echo "   Le serveur est prêt, mais l'image de la version $COMMIT n'est pas lisible. Deux causes possibles :" >&2
	echo "   - pas d'accès : sudo -u deploy -H docker login ghcr.io (docs/INSTALLER.md, « Accès à l'image »), puis relancer ;" >&2
	echo "   - version toute neuve, pas encore publiée : attendre une heure et relancer, ou choisir la dernière version numérotée (docs/INSTALLER.md)." >&2
	die "image non lisible, application pas installée"
}
[[ $DIGEST =~ ^sha256:[0-9a-f]{64}$ ]] || die "réponse inattendue du registre d'images"
as_deploy cosign verify "$IMAGE@$DIGEST" --certificate-identity "$IDENTITY" --certificate-oidc-issuer "$ISSUER" \
	--certificate-github-workflow-sha "$COMMIT" >/dev/null ||
	die "image non signée par $repo (mêmes majuscules que sur GitHub), ou construite depuis un autre commit que $COMMIT"
# Lu par tous les autres scripts ; seul root l'écrit, et il ne change plus ensuite (docs/INSTALLER.md).
install -d -m 755 "$(dirname "$SOURCE")"
printf '%s\n' "$repo" >"$SOURCE"

echo "== Application"
while IFS= read -r -d '' file; do
	mode=644
	# Les bits du fichier, pas « -x » : dans un /tmp monté en noexec, « -x » répond non et le script serait posé sans droit.
	[[ $(stat -c %A "$file") != *x* ]] || mode=755
	install -D -m "$mode" "$file" "$TARGET/${file#"$HERE/stack/"}"
done < <(find "$HERE/stack" -type f -print0)
chown -R --reference="$TARGET" "$TARGET"
as_deploy env WAQF_DOMAIN="$DOMAIN" "$TARGET/first-deploy.sh" "$DIGEST" ||
	die "application pas démarrée (voir le message plus haut) ; corriger, puis relancer ce script"
owner_link
echo
echo "INSTALLÉ : https://$DOMAIN (version $COMMIT)"
echo "Ouvrez le lien ci-dessus pour créer votre clé d'accès, puis suivez docs/INSTALLER.md pour la boîte mail."
