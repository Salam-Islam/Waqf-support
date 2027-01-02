#!/usr/bin/env bash
# Alerte extérieure (P2-T7c, OPERATIONS §4). Toutes les 5 minutes, ce serveur regarde son état (`waqf status --local`) et, si tout va
# bien, appelle une adresse donnée par un outil de surveillance posé sur UNE AUTRE machine (Uptime Kuma, Healthchecks, ou tout service
# qui attend un appel régulier). Plus d'appel : l'autre machine prévient. Serveur éteint, réseau coupé, tâche de fond bloquée ou
# sauvegarde en retard donnent donc la même alerte, et rien de plus n'est ouvert au public : `/tasksz` reste interne.
# L'autre machine n'apprend que « tout va bien » ou « à voir », jamais pourquoi : la raison se lit ici, par « sudo waqf status ».
#   watch.sh          réglage, en root, par « waqf watch » : questions, essai, fausse alerte
#   watch.sh --off    arrêter l'alerte
#   watch.sh --pass   un passage (waqf-watch.timer, sous l'utilisateur deploy) ; sans réglage, ne fait rien
# WAQF_PREFIX, WAQF_LOCKS (tests seulement) : dossier mis devant les chemins du serveur, liste des verrous.
set -euo pipefail
umask 077

readonly PREFIX=${WAQF_PREFIX:-}
readonly ROOT=$PREFIX/srv/waqf
readonly TARGET=$ROOT/stack
readonly CONFIG=$ROOT/watch.env
readonly FORM='^https://[A-Za-z0-9._~:/?&=%+@-]+$'
readonly LOCKS=${WAQF_LOCKS:-/proc/locks}
readonly RECHECK_SECONDS=120 # une panne d'un instant n'alerte personne, ni un redémarrage (DATABASE_RETRY_INTERVAL : une minute)

die() {
	echo "waqf watch : $*" >&2
	exit 1
}
# call <adresse> : elle porte un jeton, donc jamais dans la ligne de commande, que tout compte du serveur peut lire.
# Une redirection (page de connexion, outil déplacé) n'est pas un appel reçu.
call() {
	local code
	code=$(curl --disable --config - --silent --show-error --fail --output /dev/null --write-out '%{http_code}' --max-time 20 --retry 3 --proto '=https' <<<"url = \"$1\"") || return 1
	[[ $code == 2?? ]] || {
		echo "réponse $code au lieu de 200" >&2
		return 1
	}
}
address() { sed -n "s/^$1=//p" "$CONFIG"; }

# busy : un des deux verrous des livraisons est-il pris ? Une livraison ratée garde le second pendant qu'elle remet la version d'avant.
# Lus sans les prendre : une livraison qui commence au même instant serait refusée.
busy() {
	local lock
	for lock in "$ROOT/state/deploy.lock" "$TARGET.lock"; do
		[[ ! -e $lock ]] || ! grep -q ":$(stat -c %i "$lock") " "$LOCKS" || return 0
	done
	return 1
}

# Livraison ou restauration en cours : l'arrêt est voulu, aucun appel. Si elle dure trop, c'est l'autre machine qui prévient.
quiet_if_busy() {
	if busy; then
		echo "livraison en cours : aucun appel"
		exit 0
	fi
}

pass() {
	local url attempt said
	if [[ ! -e $CONFIG ]]; then
		echo "alerte extérieure : pas réglée"
		exit 0
	fi
	for attempt in 1 2; do
		quiet_if_busy
		if said=$(bash "$TARGET/waqf" status --local 2>&1); then
			url=$(address OK)
			[[ $url =~ $FORM ]] || die "réglage illisible : sudo waqf watch"
			call "$url" || die "l'outil de surveillance ne répond pas"
			exit 0
		fi
		((attempt == 2)) || sleep "$RECHECK_SECONDS"
	done
	quiet_if_busy # commencée pendant le second regard
	grep -v '^   ok ' <<<"$said" >&2 || true
	url=$(address FAIL)
	[[ -z $url ]] || { [[ $url =~ $FORM ]] && call "$url"; } || echo "waqf watch : appel d'alerte en échec ; le silence préviendra" >&2
	die "un point est à voir : sudo waqf status"
}

# ask <question> <facultatif ?> : réponse dans `answer`.
ask() {
	local attempt
	for attempt in 1 2 3; do
		read -r -p "$1 : " answer || die "rien n'a été changé"
		[[ ! $answer =~ $FORM && ! ($2 == oui && -z $answer) ]] || return 0
		((attempt == 3)) || echo "  Ce n'est pas la forme attendue : https://…, sans espace"
	done
	die "rien n'a été changé"
}

case ${1:-} in
--pass) pass ;;
--off)
	rm -f -- "$CONFIG"
	echo "ARRÊTÉ : ce serveur n'appelle plus. Supprimer aussi la surveillance sur l'autre machine, sinon elle va prévenir."
	exit 0
	;;
"") ;;
*) die "usage : sudo waqf watch [--off]" ;;
esac

systemctl is-active --quiet waqf-watch.timer || die "minuterie waqf-watch absente ou arrêtée : relancer setup-server.sh (docs/OPERATIONS.md §2)"
cat <<'TXT'
Être prévenu quand ce serveur va mal, même s'il est éteint. Il faut un outil de surveillance sur UNE AUTRE machine, où vous avez créé
une surveillance qui ATTEND un appel. Uptime Kuma : type « Push », intervalle 1500 secondes, 0 nouvelle tentative. Healthchecks : période
5 minutes, délai de grâce 20 minutes.
TXT
ask "Adresse à appeler quand tout va bien" non
ok=$answer
case $ok in
*status=up*) # Uptime Kuma
	fail=${ok/status=up/status=down}
	fail=${fail/msg=OK/msg=a-voir}
	;;
*)
	echo "Adresse à appeler tout de suite quand un point est à voir (Healthchecks : la même, suivie de /fail)."
	ask "Rien si l'outil n'en a pas" oui
	fail=$answer
	;;
esac
[[ $fail != "$ok" ]] || die "les deux adresses sont les mêmes : une panne passerait pour une bonne nouvelle ; rien n'a été changé"
call "$ok" || die "cette adresse ne répond pas (raison juste au-dessus) ; rien n'a été changé"
[[ -z $fail ]] || call "$fail" || die "l'adresse d'alerte ne répond pas (raison juste au-dessus) ; rien n'a été changé"

trap 'rm -f -- "$CONFIG.nouveau"' EXIT
# keep <SEEN> : « non » si la fausse alerte n'est pas arrivée, « jamais » si aucun essai n'a été fait ; « waqf status » le rappelle.
keep() {
	printf 'OK=%s\nFAIL=%s\nSEEN=%s\n' "$ok" "$fail" "$1" >"$CONFIG.nouveau"
	chown deploy:deploy "$CONFIG.nouveau"
	mv -f "$CONFIG.nouveau" "$CONFIG"
}
keep non
seen=oui
echo
if [[ -n $fail ]]; then
	read -r -p "Une fausse alerte vient de partir. L'avez-vous reçue, sur votre téléphone ou par email ? [o/N] " answer || answer=""
	call "$ok" || true
	if [[ ! $answer =~ ^[oOyY] ]]; then
		echo "waqf watch : réglage gardé, mais l'alerte n'arrive à personne. Régler qui est prévenu dans l'outil de surveillance, puis relancer : sudo waqf watch" >&2
		exit 2
	fi
else
	# Rien à recevoir d'ici : l'essai est à faire à la main.
	echo "À ESSAYER : sudo systemctl stop waqf-watch.timer, attendre l'alerte (20 minutes), puis sudo systemctl start waqf-watch.timer."
	read -r -p "Cet essai est-il déjà fait, alerte reçue ? [o/N] " answer || answer=""
	[[ $answer =~ ^[oOyY] ]] || seen=jamais
fi
keep "$seen"
bash "$TARGET/waqf" status --local >/dev/null 2>&1 || echo "ATTENTION : un point est déjà à voir sur ce serveur, une vraie alerte va suivre : sudo waqf status"
cat <<TXT
RÉGLÉ : un appel toutes les 5 minutes tant que tout va bien. Reste à faire, dans le même outil :
  - surveiller aussi https://$(sed -n 's/^WAQF_DOMAIN=//p' "$TARGET/waqf.env" | tr -d "\"'")/healthz : ce serveur ne voit pas si on le joint du dehors.
TXT
