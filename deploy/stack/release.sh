#!/usr/bin/env bash
# Livraison complète en une commande (P2-T22k, OPERATIONS §2) : contrôles, copie des fichiers de la pile,
# deploy.sh, preuves, durée de chaque étape. À lancer avec sudo depuis l'archive GitHub du commit à livrer :
#   cd "$(mktemp -d)" && curl -fsSL https://codeload.github.com/salam-islam/waqf-support/tar.gz/<commit> | tar xz &&
#     sudo bash ./*/deploy/stack/release.sh sha256:<digest>
# Le nom du dossier de l'archive donne le commit ; la signature de l'image doit porter ce même commit, vérifié avant toute
# écriture : les fichiers et l'image viennent donc de la même version.
# Une seule sauvegarde : celle que deploy.sh fait juste avant la migration, sans laquelle rien n'est migré.
# Jamais touchés : waqf.env, config.local.toml, secrets présents, pare-feu, unités systemd (une différence est signalée).
# Arrêt au premier écart. Codes : 0 livré et contrôlé ; 1 pas livré ; 2 livré, mais un contrôle a échoué.
# WAQF_PREFIX (tests seulement) : dossier mis devant les chemins du serveur.
set -euo pipefail
# Droits de création ordinaires, quel que soit l'umask de qui lance : sinon current-digest n'est lisible que par deploy.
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
readonly ISSUER=https://token.actions.githubusercontent.com
readonly PREFIX=${WAQF_PREFIX:-}
readonly TARGET=$PREFIX/srv/waqf/stack
# Raccord propre à ce serveur (sites voisins servis par le même Caddy), absent du dépôt : rejoué après chaque copie.
readonly HOOK=$PREFIX/srv/extra-sites/reapply.sh
# Adresses des sites voisins à contrôler après la livraison, une par ligne (facultatif).
readonly HOOK_URLS=$PREFIX/srv/extra-sites/urls
# Surveillance après le démarrage : une application qui s'arrête et repart toute seule passe les tests de fumée.
readonly WATCH_SECONDS=60
readonly MIN_FREE_KIB=$((2 * 1024 * 1024)) # 2 Gio : image, sauvegarde et marge

die() {
	echo "release.sh : $*" >&2
	exit 1
}

# Commande sous l'utilisateur deploy, avec son dossier personnel : l'accès au registre d'images y est rangé.
as_deploy() { runuser -u deploy -- env HOME="$PREFIX/home/deploy" "$@"; }

step_name=""
step_start=0
step() {
	[[ -z $step_name ]] || echo "   $((SECONDS - step_start)) s"
	step_name=$1
	step_start=$SECONDS
	[[ -z $step_name ]] || echo "== $step_name"
}

[[ $# -eq 1 && $1 =~ ^sha256:[0-9a-f]{64}$ ]] || die "usage : release.sh sha256:<64 caractères hexadécimaux> (jamais une étiquette)"
readonly DIGEST=$1
readonly HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
archive=$(basename "$(cd "$HERE/../.." && pwd)")
readonly COMMIT=${archive##*-}
[[ $COMMIT =~ ^[0-9a-f]{40}$ ]] || die "à lancer depuis l'archive GitHub d'un commit complet (dossier $archive)"

step "1/5 Contrôles (rien n'est écrit)"
[[ ! -d $PREFIX/srv/waqf/staging ]] || die "serveur aux noms d'avant : lancer d'abord « sudo bash $HERE/rename-stack.sh » (OPERATIONS §2), puis cette commande"
[[ -w $TARGET && -w $(dirname "$TARGET") ]] || die "$TARGET absent ou non modifiable : lancer avec sudo"
[[ -r $TARGET/waqf.env ]] || die "waqf.env absent : première installation, voir first-deploy.sh"
set -a
# shellcheck source=/dev/null
. "$TARGET/waqf.env"
set +a
readonly STATE=${WAQF_STATE:?dossier WAQF_STATE exigé (waqf.env)}
readonly DOMAIN=${WAQF_DOMAIN:?domaine exigé (waqf.env)}
readonly SECRETS=${WAQF_SECRETS:?dossier WAQF_SECRETS exigé (waqf.env)}
exec 8>"$TARGET.lock"
flock --nonblock 8 || die "une autre livraison est en cours"
[[ -r $STATE/current-digest ]] || die "aucune version en service : $STATE/current-digest illisible"
previous=$(<"$STATE/current-digest")
systemctl is-active --quiet waqf-egress.service || die "filtre de sortie inactif (waqf-egress.service)"
free=$(df --output=avail -k "$TARGET" | tail -1)
((free >= MIN_FREE_KIB)) || die "moins de 2 Gio libres sur le disque"
cd "$TARGET"
as_deploy cosign verify "$IMAGE@$DIGEST" --certificate-identity "$IDENTITY" --certificate-oidc-issuer "$ISSUER" \
	--certificate-github-workflow-sha "$COMMIT" >/dev/null ||
	die "image non signée, ou construite depuis un autre commit que $COMMIT"
echo "   commit $COMMIT, en service $previous"

step "2/5 Fichiers de la pile"
# Une connexion coupée n'arrête pas une livraison entre l'arrêt et le démarrage : la suite continue et reste lisible ici.
trap '' HUP PIPE
exec > >(tee -p "$TARGET.log") 2>&1
copy=$TARGET.avant-$(date -u +%Y%m%dT%H%M%SZ)
[[ ! -e $copy ]] || die "$copy existe déjà"
cp -a "$TARGET" "$copy"
while IFS= read -r -d '' file; do
	name=${file#"$HERE/"}
	mkdir -p "$TARGET/$(dirname "$name")"
	# Copie à côté puis renommage : jamais un fichier à moitié écrit. Droits posés ici, pas repris de l'archive : extraite
	# sous un umask strict, elle donnerait un Caddyfile ou un pg_hba.conf illisible par son conteneur.
	mode=644
	# Les bits du fichier, pas « -x » : dans un /tmp monté en noexec, « -x » répond non et le script serait posé sans droit.
	[[ $(stat -c %A "$file") != *x* ]] || mode=755
	install -m "$mode" "$file" "$TARGET/$name.nouveau"
	chown --reference="$TARGET" "$(dirname "$TARGET/$name")" "$TARGET/$name.nouveau"
	mv -f "$TARGET/$name.nouveau" "$TARGET/$name"
done < <(find "$HERE" -type f -print0)
# Dit si l'on peut revenir en arrière, même sans réseau (waqf).
if [[ -f $HERE/../../docs/VERSIONS.md ]]; then install -m 644 "$HERE/../../docs/VERSIONS.md" "$TARGET/VERSIONS.md"; fi
if [[ -f $HOOK ]] && ! bash "$HOOK" "$TARGET" >/dev/null; then
	cp -a "$copy/." "$TARGET/"
	die "raccord des sites voisins en échec : fichiers d'avant remis, rien n'est redémarré"
fi
# Exigé par la pile (P2-T54j). Un serveur préparé avant ce secret ne l'a pas : créé ici, comme setup-server.sh ; jamais remplacé.
ro=$SECRETS/db_ro_password
if [[ ! -s $ro ]]; then
	{ rm -f "$ro.nouveau" && (umask 077 && openssl rand -hex 32 | tr -d '\n' >"$ro.nouveau") && chown root:waqf-secrets "$ro.nouveau" &&
		chmod 0440 "$ro.nouveau" && mv -f "$ro.nouveau" "$ro"; } || {
		cp -a "$copy/." "$TARGET/"
		die "secret $ro impossible à créer : fichiers d'avant remis, rien n'est redémarré"
	}
	echo "   secret db_ro_password créé (rôle de lecture seule)"
fi
changed=$(diff -rq "$copy" "$TARGET" || true)
echo "${changed:-   aucun fichier changé}"
echo "   fichiers d'avant : $copy"

step "3/5 Livraison (l'arrêt de l'ancienne version peut prendre 4 min 30)"
if ! as_deploy "$TARGET/deploy.sh" "$DIGEST"; then
	# La version en service reprend ses fichiers (P2-T54a) : sinon la livraison suivante les garderait comme ceux d'avant, et un
	# retour lancerait l'ancienne image avec la pile d'une version jamais mise en service.
	if [[ $(<"$STATE/current-digest") == "$previous" ]]; then
		cp -a "$copy/." "$TARGET/"
		as_deploy "$TARGET/waqf-compose" up --detach app caddy render </dev/null ||
			echo "release.sh : version d'avant pas relancée avec ses fichiers : « sudo waqf status »" >&2
	fi
	die "PAS LIVRÉ (voir le message de deploy.sh) ; fichiers d'avant remis depuis $copy"
fi
# Ce qu'il faut à « waqf rollback » (P2-T54a) : la version remplacée, ses fichiers, celle qui la remplace, et la sauvegarde que la
# première sait lire, notée par deploy.sh. Livrée de nouveau à l'identique, une version n'est pas sa propre version d'avant.
if [[ $previous != "$DIGEST" ]]; then
	readable=-
	if [[ -r $STATE/replaced && $(<"$STATE/replaced") == "$previous "* ]]; then readable=$(awk '{ print $3 }' "$STATE/replaced"); fi
	as_deploy tee "$STATE/previous" <<<"$previous $(basename "$copy") $DIGEST ${readable:--}" >/dev/null
fi

step "4/5 Preuves"
failures=0
check() { # check <nom> <commande…>
	local name=$1
	shift
	if "$@"; then
		echo "   ok     $name"
	else
		echo "   ÉCHEC  $name"
		failures=$((failures + 1))
	fi
}
digest_noted() { [[ $(<"$STATE/current-digest") == "$DIGEST" ]]; }
container() {
	docker ps --all --quiet --filter label=com.docker.compose.project=waqf --filter "label=com.docker.compose.service=$1"
}
# État et nombre de redémarrages, par exemple « running 0 ».
service_state() { docker inspect --format '{{.State.Status}} {{.RestartCount}}' "$(container "$1")" 2>/dev/null || true; }
service_steady() { [[ $(service_state "$1") == "${before[$1]}" && ${before[$1]} == "running "* ]]; }
healthy() { [[ $(curl --silent --max-time 10 --resolve "$DOMAIN:443:127.0.0.1" "https://$DOMAIN/healthz") == ok ]]; }
site_up() { [[ $(curl --silent --max-time 10 --output /dev/null --write-out '%{http_code}' "$1") == 200 ]]; }
tasks_ok() { [[ $(as_deploy "$TARGET/waqf-compose" exec -T caddy wget -q -T 5 -O- http://app:8080/tasksz 2>/dev/null </dev/null) == ok ]]; }
readonly services=(app caddy postgres render)
declare -A before
for service in "${services[@]}"; do before[$service]=$(service_state "$service"); done
sleep "$WATCH_SECONDS"
check "digest noté" digest_noted
for service in "${services[@]}"; do check "conteneur $service stable pendant $WATCH_SECONDS s" service_steady "$service"; done
check "https://$DOMAIN/healthz" healthy
check "tâches de fond (/tasksz)" tasks_ok
for timer in waqf-backup waqf-backup-check waqf-restore-check; do
	check "minuterie $timer" systemctl is-active --quiet "$timer.timer"
done
if [[ -f $HOOK_URLS ]]; then
	while IFS= read -r url || [[ -n $url ]]; do
		[[ -z $url ]] || check "$url" site_up "$url"
	done <"$HOOK_URLS"
elif [[ -f $HOOK ]]; then
	echo "   non vérifié : sites voisins ($HOOK_URLS absent)"
fi

step "5/5 À savoir"
# Comptes seulement : aucune ligne du journal n'est recopiée.
if log=$(as_deploy "$TARGET/waqf-compose" logs --no-log-prefix --since 10m app 2>/dev/null </dev/null); then
	echo "   journal de app, 10 dernières minutes : $(grep -c ERROR <<<"$log" || true) ERROR, $(grep -c WARN <<<"$log" || true) WARN"
else
	echo "   non vérifié : journal de app illisible"
fi
cmp -s "$copy/config.toml" "$TARGET/config.toml" || echo "   config.toml a changé : relire config.local.toml, jamais modifié ici"
outdated=()
cmp -s "$HERE/waqf-egress.sh" "$PREFIX/usr/local/sbin/waqf-egress.sh" || outdated+=(waqf-egress.sh)
cmp -s "$HERE/update.sh" "$PREFIX/usr/local/sbin/waqf-update.sh" || outdated+=(waqf-update.sh)
for unit in "$HERE"/*.service "$HERE"/*.timer; do
	cmp -s "$unit" "$PREFIX/etc/systemd/system/$(basename "$unit")" || outdated+=("$(basename "$unit")")
done
[[ -L $PREFIX/usr/local/bin/waqf ]] || outdated+=("commande waqf")
((${#outdated[@]} == 0)) || echo "   pas à jour sur le serveur, à installer par setup-server.sh : ${outdated[*]}"
step ""

echo "LIVRÉ : $DIGEST (commit $COMMIT) en $SECONDS s ; avant : $previous"
((failures == 0)) || {
	echo "release.sh : livré, mais $failures contrôle(s) en échec" >&2
	exit 2
}
