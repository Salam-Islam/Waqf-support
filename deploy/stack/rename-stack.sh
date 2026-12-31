#!/usr/bin/env bash
# Passe un serveur installé sous l'ancien nom aux noms neutres (P2-T50d, OPERATIONS §2), sans changer de version :
#   dossier /srv/waqf/staging → /srv/waqf/stack ; staging.env → waqf.env ; pile Compose waqf-staging → waqf.
# À lancer une fois, avec sudo, depuis l'archive GitHub d'un commit (comme release.sh, avant lui) :
#   sudo bash ./*/deploy/stack/rename-stack.sh          (passage)
#   sudo bash /srv/waqf/stack/rename-stack.sh --back    (retour aux noms d'avant, tant que la même version est en service)
# Aucune donnée n'est copiée ni déplacée : la base et les certificats restent dans leurs volumes, que WAQF_VOLUMES
# désigne ; secrets, emails et sauvegardes ne changent pas de place. Jamais `down --volumes` ici.
# Une sauvegarde d'abord, puis une coupure : l'ancienne pile s'arrête entièrement avant que la nouvelle démarre (deux
# PostgreSQL sur les mêmes fichiers les abîmeraient). Si la nouvelle ne répond pas, l'ancienne est remise en service.
# Interrompu (panne, redémarrage) : relancer la même commande, elle remet d'abord les noms d'avant.
# WAQF_PREFIX (tests seulement) : dossier mis devant les chemins du serveur.
set -euo pipefail
umask 022

readonly PREFIX=${WAQF_PREFIX:-}
readonly ROOT=$PREFIX/srv/waqf
readonly OLD=$ROOT/staging
readonly NEW=$ROOT/stack
readonly KEPT=$ROOT/staging.avant-noms # l'ancien dossier après le passage : gardé pour --back
readonly OLD_PROJECT=waqf-staging
readonly NEW_PROJECT=waqf
readonly UNITS=$PREFIX/etc/systemd/system
readonly SAVED=unites-avant # dans l'ancien dossier : unités systemd d'avant le passage
readonly HOOK=$PREFIX/srv/extra-sites/reapply.sh # sites voisins, voir release.sh
readonly HOOK_URLS=$PREFIX/srv/extra-sites/urls
readonly SMOKE_ATTEMPTS=30                       # espacés de 2 s, comme deploy.sh
readonly HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)

die() {
	echo "rename-stack.sh : $*" >&2
	exit 1
}

as_deploy() { runuser -u deploy -- env HOME="$PREFIX/home/deploy" "$@"; }

# Valeur d'une variable du fichier d'environnement de la pile.
setting() { (
	set -a
	# shellcheck source=/dev/null
	. "$1"
	printf '%s' "${!2:?$2 absent de $1}"
); }

# Plus aucun conteneur du projet, même arrêté. Docker muet : non.
gone() {
	local left
	left=$(docker ps --all --quiet --filter "label=com.docker.compose.project=$1") && [[ -z $left ]]
}

stop() { as_deploy "$1/waqf-compose" down && gone "$2"; }

# La base par le réseau interne, puis le site par le Caddy de cette machine (comme deploy.sh).
answers() {
	[[ $(as_deploy "$1/waqf-compose" exec -T caddy wget -q -T 2 -O- http://app:8080/readyz 2>/dev/null </dev/null) == ready &&
		$(curl --silent --max-time 2 --resolve "$DOMAIN:443:127.0.0.1" "https://$DOMAIN/healthz") == ok ]]
}

start() {
	local attempt
	as_deploy "$1/waqf-compose" up --detach --wait app caddy render || return 1
	for ((attempt = 0; attempt < SMOKE_ATTEMPTS; attempt++)); do
		! answers "$1" || return 0
		sleep 2
	done
	return 1
}

backup() { as_deploy env WAQF_BACKUPS="$ROOT/backups" "$1/backup.sh" || die "sauvegarde en échec, rien n'est changé"; }

# Unités d'avant remises depuis le dossier $1 ; rien si le passage ne les avait pas encore remplacées.
restore_units() {
	[[ -d $1/$SAVED ]] || return 0
	find "$1/$SAVED" -type f -exec install -m 644 -t "$UNITS" {} + && systemctl daemon-reload && rm -r "${1:?}/$SAVED"
}

# Sites voisins servis par le même Caddy, recréé ici : un écart est dit, il ne défait pas le passage.
neighbours() {
	local url
	[[ -f $HOOK_URLS ]] || return 0
	while IFS= read -r url || [[ -n $url ]]; do
		[[ -z $url || $(curl --silent --max-time 10 --output /dev/null --write-out '%{http_code}' "$url") == 200 ]] ||
			echo "   ATTENTION : $url ne répond pas, voir /srv/extra-sites"
	done <"$HOOK_URLS"
}

# Remet en service la pile d'avant, encore à sa place, et écarte la nouvelle.
restore_old() {
	[[ ! -f $NEW/waqf.env ]] || as_deploy "$NEW/waqf-compose" down || true
	gone "$NEW_PROJECT" || die "la nouvelle pile ne s'arrête pas, l'ancienne n'est pas relancée : intervention manuelle (OPERATIONS §2)"
	start "$OLD" || die "la pile d'avant ne répond pas : intervention manuelle (OPERATIONS §2)"
	restore_units "$OLD" || die "la pile d'avant est en service, mais ses unités systemd ne sont pas remises : relancer cette commande"
	mv -T "$NEW" "$ROOT/stack.abandon-$(date -u +%Y%m%dT%H%M%S%NZ)"
}

back=0
case $# in
0) ;;
1) [[ $1 == --back ]] || die "usage : rename-stack.sh [--back]" && back=1 ;;
*) die "usage : rename-stack.sh [--back]" ;;
esac
[[ -w $ROOT && -w $UNITS ]] || die "$ROOT absent ou non modifiable : lancer avec sudo"
# `deploy` garde le dossier courant : un dossier fermé ferait échouer Docker Compose.
cd /

if [[ -d $OLD ]]; then
	env_file=$OLD/staging.env
elif [[ $back == 0 && -d $NEW ]]; then
	env_file=$NEW/waqf.env
elif [[ $back == 1 && -d $NEW && -d $KEPT ]]; then
	env_file=$NEW/waqf.env
else
	die "rien à renommer : $([[ $back == 0 ]] && echo "$OLD" || echo "$KEPT") absent"
fi
[[ $back == 0 || -d $NEW ]] || die "déjà aux noms d'avant"
[[ ! -d $OLD || ! -e $KEPT ]] || die "$OLD et $KEPT existent tous les deux : déplacer le second"
[[ -r $env_file ]] || die "$env_file illisible"
STATE=$(setting "$env_file" WAQF_STATE)
DOMAIN=$(setting "$env_file" WAQF_DOMAIN)
readonly STATE DOMAIN
[[ -r $STATE/current-digest ]] || die "aucune version en service : $STATE/current-digest illisible"

# Aucune livraison pendant le passage : verrous de release.sh (avant et après P2-T50d) et de deploy.sh. Ce dernier
# appartient à deploy : lu ici, jamais créé par root.
as_deploy touch "$STATE/deploy.lock"
exec 6>"$OLD.lock" 7>"$NEW.lock" 9<"$STATE/deploy.lock"
for lock in 6 7 9; do flock --nonblock "$lock" || die "une livraison est en cours"; done
for unit in waqf-backup waqf-restore-check waqf-offsite; do
	[[ $(systemctl show --property ActiveState --value "$unit.service") != activating ]] || die "$unit.service est en cours : attendre sa fin"
done
systemctl is-active --quiet waqf-egress.service || die "filtre de sortie inactif (waqf-egress.service)"

# Une connexion coupée n'arrête rien entre l'arrêt et le démarrage.
trap '' HUP PIPE
exec > >(tee -p -a "$ROOT/rename-stack.log") 2>&1

if [[ -d $OLD && -d $NEW ]]; then
	echo "== Passage interrompu : retour aux noms d'avant"
	restore_old
	((back == 0)) || {
		echo "NOMS D'AVANT : $OLD, pile $OLD_PROJECT"
		exit 0
	}
fi

if [[ $back == 0 && ! -d $OLD ]]; then
	# Un retour interrompu peut avoir laissé la pile arrêtée.
	answers "$NEW" || start "$NEW" || die "noms neutres déjà en place, mais la pile ne répond pas : intervention manuelle (OPERATIONS §2)"
	echo "Déjà aux nouveaux noms, et en service : rien à faire."
	exit 0
fi

if ((back == 1)); then
	kept_digest=$(<"$KEPT/version-au-passage")
	[[ $(<"$STATE/current-digest") == "$kept_digest" ]] ||
		die "une autre version a été livrée depuis : revenir d'abord à $kept_digest par deploy.sh (OPERATIONS §2), puis relancer"
	echo "== 1/3 Sauvegarde"
	# Arrêtée par un retour interrompu : relancée d'abord.
	answers "$NEW" || start "$NEW" || die "la pile en service ne répond pas, rien n'est changé"
	backup "$NEW"
	# Réglages changés depuis le passage : gardés.
	[[ ! -f $NEW/config.local.toml ]] || cp -a "$NEW/config.local.toml" "$KEPT/config.local.toml"
	sed "s#$NEW/#$OLD/#; /^WAQF_VOLUMES=/d" "$NEW/waqf.env" >"$KEPT/staging.env"
	# Le raccord des sites voisins a pu changer depuis le passage.
	[[ ! -f $HOOK ]] || bash "$HOOK" "$KEPT" >/dev/null || die "raccord des sites voisins en échec, rien n'est arrêté"
	echo "== 2/3 Arrêt, puis démarrage sous les noms d'avant"
	if ! stop "$NEW" "$NEW_PROJECT"; then
		start "$NEW" || die "la pile ne s'arrête ni ne redémarre : intervention manuelle (OPERATIONS §2)"
		die "la pile ne s'arrête pas, elle reste sous les nouveaux noms"
	fi
	mv "$KEPT" "$OLD"
	if ! start "$OLD"; then
		as_deploy "$OLD/waqf-compose" down || true
		gone "$OLD_PROJECT" || die "la pile d'avant ne s'arrête pas : intervention manuelle (OPERATIONS §2)"
		mv "$OLD" "$KEPT"
		start "$NEW" || die "aucune des deux piles ne répond : intervention manuelle (OPERATIONS §2)"
		die "la pile d'avant ne répond pas : les nouveaux noms restent en service"
	fi
	echo "== 3/3 Unités systemd"
	restore_units "$OLD" || die "unités systemd d'avant pas remises : relancer cette commande"
	rm -f "$OLD/version-au-passage"
	neighbours
	mv -T "$NEW" "$ROOT/stack.abandon-$(date -u +%Y%m%dT%H%M%S%NZ)"
	echo "NOMS D'AVANT : $OLD, pile $OLD_PROJECT"
	exit 0
fi

answers "$OLD" || die "la pile en service ne répond pas, rien n'est changé"
echo "== 1/4 Nouveau dossier (la pile en service n'est pas touchée)"
cp -a "$OLD" "$NEW"
prepare() {
	local file mode
	rm "$NEW/staging.env" || return 1
	while IFS= read -r -d '' file; do
		mode=644
		# Les bits du fichier, pas « -x » : dans un /tmp monté en noexec, « -x » répond non et le script serait posé sans droit.
		[[ $(stat -c %A "$file") != *x* ]] || mode=755
		install -D -m "$mode" "$file" "$NEW/${file#"$HERE/"}" || return 1
	done < <(find "$HERE" -type f -print0)
	# `$a\` : une dernière ligne sans retour à la ligne ne doit pas avaler WAQF_VOLUMES.
	{
		sed -e "s#$OLD/#$NEW/#" -e '$a\' "$OLD/staging.env" &&
			echo "WAQF_VOLUMES=$OLD_PROJECT"
	} >"$NEW/waqf.env" || return 1
	chmod --reference="$OLD/staging.env" "$NEW/waqf.env" && chown -R --reference="$OLD" "$NEW" || return 1
	[[ ! -f $HOOK ]] || bash "$HOOK" "$NEW" >/dev/null || return 1
	# Exigé par la nouvelle pile (P2-T54j) ; un serveur aux noms d'avant peut ne pas l'avoir. Même geste que release.sh.
	local ro=$ROOT/secrets/db_ro_password
	if [[ ! -s $ro ]]; then
		rm -f "$ro.nouveau" && (umask 077 && openssl rand -hex 32 | tr -d '\n' >"$ro.nouveau") && chown root:waqf-secrets "$ro.nouveau" &&
			chmod 0440 "$ro.nouveau" && mv -f "$ro.nouveau" "$ro" || return 1
	fi
	as_deploy "$NEW/waqf-compose" config --quiet
}
if ! prepare; then
	rm -r "${NEW:?}"
	die "nouveau dossier refusé (voir plus haut), rien n'est changé"
fi

echo "== 2/4 Sauvegarde"
if ! (backup "$OLD"); then
	rm -r "${NEW:?}"
	exit 1
fi

echo "== 3/4 Arrêt, puis démarrage sous les nouveaux noms (l'arrêt peut prendre 4 min 30)"
if ! { stop "$OLD" "$OLD_PROJECT" && start "$NEW"; }; then
	echo "rename-stack.sh : échec, retour aux noms d'avant" >&2
	restore_old
	die "PAS RENOMMÉ : la pile d'avant est de nouveau en service"
fi

echo "== 4/4 Unités systemd"
units() {
	local unit name
	mkdir -p "$OLD/$SAVED" || return 1
	for unit in "$HERE"/*.service "$HERE"/*.timer; do
		name=$(basename "$unit")
		# Jamais une unité que ce serveur n'avait pas : setup-server.sh l'installe et l'active.
		[[ -f $UNITS/$name ]] || continue
		cp -a "$UNITS/$name" "$OLD/$SAVED/$name" && install -m 644 "$unit" "$UNITS/$name" || return 1
	done
	systemctl daemon-reload
}
if ! units; then
	restore_old
	die "PAS RENOMMÉ : unités systemd pas remplacées, la pile d'avant est de nouveau en service"
fi
cp "$STATE/current-digest" "$OLD/version-au-passage"
mv "$OLD" "$KEPT"
neighbours
echo "RENOMMÉ : $NEW, pile $NEW_PROJECT, même version, mêmes données ; ancien dossier gardé dans $KEPT"
