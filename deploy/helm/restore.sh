#!/usr/bin/env bash
# Restaurer une sauvegarde dans un cluster, en une commande (P2-T53b, docs/KUBERNETES.md). Se lance depuis son poste :
#   restore.sh <espace de noms>                  montre les sauvegardes, demande laquelle ; reprend une restauration coupée
#   restore.sh <espace de noms> <nom>.dump       celle-là
#   restore.sh <espace de noms> --resume         rallume l'envoi après une restauration, une fois les demandes relues
#   restore.sh <espace de noms> --check          lance tout de suite l'exercice de restauration, sans toucher au service
# La sauvegarde est chargée et vérifiée pendant que l'application tourne. Ensuite seulement le pod redémarre : la base en service est
# sauvegardée puis remplacée. Si l'application ne démarre pas sur la base restaurée, celle d'avant est remise.
# Le travail se fait dans le pod (deploy/helm/waqf/files/restore.sh) ; ici, les questions et le redémarrage.
# Environnement : KUBECTL (kubectl par défaut), WAQF_RELEASE (nom de l'installation, waqf par défaut).
set -euo pipefail

readonly KUBECTL=${KUBECTL:-kubectl}
readonly NAME=${WAQF_RELEASE:-waqf}
readonly POD=$NAME-0
readonly LISTED=20
readonly POLL_SECONDS=${WAQF_POLL_SECONDS:-3}
readonly PREPARE_SECONDS=${WAQF_PREPARE_SECONDS:-1800} # arrêt, sauvegarde de la base en service, migrations
readonly START_SECONDS=${WAQF_START_SECONDS:-120}      # l'application répond, une fois tout préparé
readonly MAX_RESTARTS=3

die() {
	echo "restore.sh : $*" >&2
	exit 1
}
usage() { die "usage : restore.sh <espace de noms> [<sauvegarde>.dump | --resume | --check]"; }
kube() { "$KUBECTL" -n "$NAMESPACE" "$@"; }
inside() { kube exec "$POD" -c backup -- bash /etc/waqf/restore.sh "$@" </dev/null; }
# seen : « <uid> <prêt ?> <préparé ?> <redémarrages des étapes de préparation…> » du pod ; vide s'il n'existe pas.
seen() {
	kube get pod "$POD" --ignore-not-found -o jsonpath='{.metadata.uid} r={.status.conditions[?(@.type=="Ready")].status} i={.status.conditions[?(@.type=="Initialized")].status} {.status.initContainerStatuses[*].restartCount}'
}
restart() {
	echo "Redémarrage de l'application (jusqu'à 5 min si un email est en train de partir)…"
	old=$(kube get pod "$POD" --ignore-not-found -o jsonpath='{.metadata.uid}') || die "cluster injoignable ; relancer cette commande"
	kube delete pod "$POD" --ignore-not-found --wait=false >/dev/null || die "redémarrage refusé ; relancer cette commande"
}
# wait_ready : 0 si le pod qui remplace $old répond ; 1 s'il n'y arrive pas. Une coupure du réseau d'ici ne compte pas comme un échec.
wait_ready() {
	local line uid ready prepared restarts count began=$SECONDS prepared_at=""
	while ((SECONDS - began < PREPARE_SECONDS)); do
		sleep "$POLL_SECONDS"
		line=$(seen 2>/dev/null) || continue
		read -r uid ready prepared restarts <<<"$line" || true
		[[ -n $uid && $uid != "$old" ]] || continue
		[[ $ready != r=True ]] || return 0
		for count in $restarts; do
			((count < MAX_RESTARTS)) || return 1
		done
		[[ $prepared == i=True ]] || continue
		[[ -n $prepared_at ]] || prepared_at=$SECONDS
		((SECONDS - prepared_at < START_SECONDS)) || return 1
	done
	return 1
}

[[ $# -ge 1 && $# -le 2 && $1 =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?$ ]] || usage
readonly NAMESPACE=$1
dump=${2:-}
[[ -z $dump || $dump == --resume || $dump == --check || $dump =~ ^[a-z]+(-[a-z]+)?-[0-9]{8}T[0-9]{6}Z\.dump$ ]] || usage
state=$(inside state) || die "conteneur « backup » du pod $POD injoignable : kubectl -n $NAMESPACE get pod $POD (installation d'une version d'avant : la mettre à jour)"

if [[ $dump == --check ]]; then
	inside check
	exit
fi
if [[ $dump == --resume ]]; then
	boxes=$(inside held) || die "boîtes illisibles"
	if [[ -z $boxes ]]; then
		inside release || die "liste des boîtes pas oubliée ; relancer cette commande"
		echo "Aucune boîte n'attend : l'envoi n'est pas coupé par une restauration."
		exit 0
	fi
	echo "Boîte(s) coupée(s) depuis la restauration :"
	sed 's/^/  /' <<<"$boxes"
	echo "Les réponses écrites depuis la restauration ne partiront pas : elles sont à renvoyer. Les suivantes partiront vers de vraies personnes."
	read -r -p "Écrivez « oui » pour rallumer l'envoi : " answer || answer=""
	[[ $answer == oui ]] || die "rien n'a été changé"
	while IFS= read -r box; do
		kube exec "$POD" -c app -- /usr/local/bin/app mailbox-send-mode --address "$box" live /etc/waqf/config.toml </dev/null ||
			die "envoi pas rallumé pour toutes les boîtes ; relancer cette commande"
	done <<<"$boxes"
	inside release || die "envoi rallumé, mais liste pas oubliée ; relancer cette commande"
	echo "Envoi rallumé."
	exit 0
fi

old=""
case $state in
voulue | annulee)
	echo "Une restauration demandée plus tôt n'est pas finie : elle reprend."
	restart
	;;
essai) echo "Une restauration commencée plus tôt attend sa confirmation : elle reprend." ;;
aucune | chargee | retenue)
	domain=$(kube get configmap "$NAME" -o 'jsonpath={.data.config\.toml}' | sed -n 's|^public_origin = "https://\(.*\)"$|\1|p') && [[ -n $domain ]] || die "adresse du site illisible"
	list=$(inside list) || die "sauvegardes illisibles"
	[[ -n $list ]] || die "aucune sauvegarde sur le disque « backups »"
	if [[ -z $dump ]]; then
		mapfile -t found <<<"$list"
		echo "Sauvegardes, de la plus récente à la plus ancienne :"
		for ((n = 0; n < ${#found[@]} && n < LISTED; n++)); do echo "  $((n + 1)). ${found[n]#* }"; done
		read -r -p "Laquelle ? (son numéro) " answer || answer=""
		[[ $answer =~ ^[1-9][0-9]?$ ]] && ((answer <= n)) || die "rien n'a été changé"
		dump=${found[answer - 1]%% *}
	fi
	echo "Chargement et vérification, à côté de la base en service…"
	summary=$(inside load "$dump") || die "sauvegarde refusée (raison plus haut)"
	cat <<TXT

$summary
Tout ce qui a été fait depuis la sauvegarde disparaît de l'application : demandes, réponses, réglages, comptes.
Les emails restent dans la boîte mail. Une sauvegarde de la base en service est faite d'abord. Le site est coupé quelques minutes.
Aucune réponse ne partira avant « restore.sh $NAMESPACE --resume ».
TXT
	read -r -p "Pour continuer, écrivez l'adresse du site ($domain) : " answer || answer=""
	if [[ $answer != "$domain" ]]; then
		inside undo || true
		die "rien n'a été changé"
	fi
	inside want || die "restauration pas demandée ; rien n'a été changé"
	restart
	;;
*) die "état inconnu : $state" ;;
esac

if wait_ready; then
	state=$(inside state) || die "pod injoignable ; relancer cette commande"
	case $state in
	essai)
		done=$(inside confirm) || die "restauration faite, mais pas confirmée ; relancer cette commande"
		cat <<TXT

RESTAURÉ. $done
Avant de rallumer l'envoi : ouvrir le site, relire les dernières demandes et refaire les réponses qui manquent. Le bot public s'est
peut-être arrêté : le relancer depuis sa page. Puis : restore.sh $NAMESPACE --resume
TXT
		exit 0
		;;
	esac
	kube logs "$POD" -c restore --tail=20 >&2 || true
	die "restauration abandonnée ou annulée (raison plus haut) ; l'application tourne sur la base d'avant"
fi
echo "restore.sh : l'application ne démarre pas ; la base d'avant est remise" >&2
kube logs "$POD" --all-containers --prefix --tail=5 >&2 || true
inside undo || die "annulation pas demandée ; relancer cette commande"
restart
wait_ready || die "application toujours pas prête : kubectl -n $NAMESPACE describe pod $POD ; relancer ensuite cette commande"
die "restauration annulée, rien n'a changé dans l'application"
