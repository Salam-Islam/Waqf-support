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
readonly REACH_TRIES=20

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
	local before
	echo "Redémarrage de l'application (jusqu'à 5 min si un email est en train de partir)…"
	before=$(kube get pod "$POD" --ignore-not-found -o jsonpath='{.metadata.uid}') || return 1
	kube delete pod "$POD" --ignore-not-found --wait=false >/dev/null || return 1
	old=$before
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
where() { # remplit `state` et `current`
	local line
	line=$(inside state) || return 1
	read -r state current <<<"$line" || true
}
# Le pod est peut-être en train de redémarrer, surtout quand on relance cette commande après une coupure.
for ((tries = 1; ; tries++)); do
	! where 2>/dev/null || break
	((tries < REACH_TRIES)) || die "conteneur « backup » du pod $POD injoignable : kubectl -n $NAMESPACE describe pod $POD (chart d'avant cette commande : le mettre à jour)"
	((tries > 1)) || echo "Le pod $POD ne répond pas encore, nouvel essai…"
	sleep "$POLL_SECONDS"
done

if [[ $dump == --check ]]; then
	inside check
	exit
fi
if [[ $dump == --resume ]]; then
	[[ $state == retenue || $state == aucune ]] || die "une restauration n'est pas finie : la terminer d'abord (« restore.sh $NAMESPACE »)"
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
earlier=0
case $state in
voulue | annulee)
	echo "Une restauration demandée plus tôt n'est pas finie : elle reprend."
	[[ $state != voulue ]] || inside want "$current" || die "demande perdue ; relancer cette commande"
	restart || die "redémarrage impossible (accès, réseau) ; relancer cette commande"
	;;
essai)
	earlier=1
	echo "Une restauration commencée plus tôt attend sa confirmation : elle reprend."
	;;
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
		inside undo "$dump" || true
		die "rien n'a été changé"
	fi
	if ! inside want "$dump" || ! restart; then
		# Une demande oubliée s'appliquerait à un redémarrage que personne n'attend.
		inside undo "$dump" && die "redémarrage ou demande impossible (accès, réseau) ; rien n'a été changé"
		die "cluster injoignable. Une demande est peut-être en attente : relancer cette commande, sinon elle ne vaut plus dans une heure"
	fi
	;;
*) die "état inconnu : $state" ;;
esac

if wait_ready; then
	where || die "pod injoignable ; relancer cette commande"
	if [[ $state == essai ]]; then
		restored=$current
		# Une connexion coupée pendant la dernière sauvegarde ne défait rien : l'état fait foi.
		inside confirm || { where && [[ $state == retenue || $state == aucune ]]; } || die "restauration faite, mais pas confirmée ; relancer cette commande"
		cat <<TXT

RESTAURÉ : la base est celle de $restored.
Avant de rallumer l'envoi : ouvrir le site, relire les dernières demandes et refaire les réponses qui manquent. Le bot public s'est
peut-être arrêté : le relancer depuis sa page. Puis : restore.sh $NAMESPACE --resume
TXT
		exit 0
	fi
	kube logs "$POD" -c restore --tail=20 >&2 || true
	die "restauration abandonnée ou annulée (raison plus haut) ; l'application tourne sur la base d'avant"
fi
kube logs "$POD" --all-containers --prefix --tail=5 >&2 || true
where || die "pod injoignable ; relancer cette commande"
if ((earlier == 1)); then
	echo "L'application ne répond pas. La base restaurée sert depuis un moment : la quitter ferait perdre ce qui y a été fait (une sauvegarde en est gardée)."
	read -r -p "Écrivez « oui » pour remettre la base d'avant la restauration : " answer || answer=""
	[[ $answer == oui ]] || die "rien n'a été changé ; chercher d'abord la panne : kubectl -n $NAMESPACE describe pod $POD"
fi
echo "restore.sh : l'application ne démarre pas ; la base d'avant est remise" >&2
[[ $state == aucune ]] || inside undo "$current" || die "annulation pas demandée ; relancer cette commande"
restart || die "redémarrage impossible ; relancer cette commande"
wait_ready || die "application toujours pas prête : kubectl -n $NAMESPACE describe pod $POD ; relancer ensuite cette commande"
die "restauration annulée, rien n'a changé dans l'application"
