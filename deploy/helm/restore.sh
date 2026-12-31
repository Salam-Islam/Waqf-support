#!/usr/bin/env bash
# Restaurer une sauvegarde dans un cluster, en une commande (P2-T53b, docs/KUBERNETES.md). Se lance depuis son poste :
#   restore.sh <espace de noms>                  montre les sauvegardes, demande laquelle ; reprend une restauration coupée
#   restore.sh <espace de noms> <nom>.dump       celle-là
#   restore.sh <espace de noms> --from <dossier> cluster neuf : copie ouverte par deploy/stack/offsite-open.sh (backups/ et blobs/), et dans
#                                                secrets/, si on les a gardés à part, reply_key, ip_hash_key et mailboxes/
#   restore.sh <espace de noms> --resume         rallume l'envoi après une restauration, une fois les demandes relues
#   restore.sh <espace de noms> --check          lance tout de suite l'exercice de restauration, sans toucher au service
# La sauvegarde est chargée et vérifiée pendant que l'application tourne. Ensuite seulement le pod redémarre : la base en service est
# sauvegardée puis remplacée. Si l'application ne démarre pas sur la base restaurée, celle d'avant est remise.
# Avec --from, les fichiers des emails arrivent avant l'échange, comparés à leur empreinte ; un envoi coupé reprend où il en était.
# Le travail se fait dans le pod (deploy/helm/waqf/files, restore.sh et files.sh) ; ici, les questions et le redémarrage.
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
readonly SEND_TRIES=5
readonly CARRIED=(reply_key ip_hash_key)
# Mot de passe d'une boîte : même forme de nom que dans l'application (SecretName).
readonly MAILBOX='^mailbox-[a-z0-9_-][a-z0-9_.-]{0,55}$'

die() {
	echo "restore.sh : $*" >&2
	exit 1
}
usage() { die "usage : restore.sh <espace de noms> [<sauvegarde>.dump | --from <dossier> | --resume | --check]"; }
kube() { "$KUBECTL" -n "$NAMESPACE" "$@"; }
inside() { kube exec "$POD" -c backup -- bash /etc/waqf/restore.sh "$@" </dev/null; }
# feed <conteneur> <script> <arguments…> : ce qui arrive sur l'entrée standard part dans le conteneur.
feed() { kube exec -i "$POD" -c "$1" -- bash "/etc/waqf/$2" "${@:3}"; }

sum_of() {
	local line
	if command -v sha256sum >/dev/null; then line=$(sha256sum <"$1"); else line=$(shasum -a 256 <"$1"); fi || return 1
	echo "${line%% *}"
}
# again <essai raté> : attend de plus en plus, environ deux minutes en tout ; échoue après le dernier essai.
again() { (($1 < SEND_TRIES)) && sleep $((POLL_SECONDS * 4 * $1)); }
# send <fichier> <conteneur> <script> <arguments…> : envoi rejoué ; son empreinte est le dernier argument.
send() {
	local file=$1 sum tries
	shift
	sum=$(sum_of "$file") || return 1
	for ((tries = 1; ; tries++)); do
		! feed "$@" "$sum" <"$file" || return 0
		again "$tries" || return 1
	done
}
# send_dump : la sauvegarde et ses rôles, ceux-ci d'abord : la liste ne montre jamais une sauvegarde sans ses rôles.
send_dump() {
	local name
	for name in "${dump%.dump}.roles.sql" "$dump"; do
		send "$from/backups/$name" backup restore.sh receive "$name" || die "sauvegarde pas envoyée (raison plus haut) ; rien n'a été changé"
	done
}
# send_files : le cluster dit ce qui lui manque, on l'envoie, on redemande. Il ne range que des fichiers dont le contenu est le bon.
# Appelée dans une condition : chaque échec s'y dit par `return`, sinon une liste mal écrite (poste plein) passerait pour un succès.
send_files() {
	local total before="" fails=0 kib
	cp "$tmp/copied" "$tmp/wanted" || return 1
	while true; do
		total=$(wc -l <"$tmp/wanted" | tr -d ' ') || return 1
		((total > 0)) || return 0
		if feed files files.sh missing <"$tmp/wanted" >"$tmp/answer" && [[ $(tail -n 1 "$tmp/answer") == "fin $total "* ]]; then
			sed -nE 's/^(absent|altere) ([0-9a-f]{64})$/\2/p' "$tmp/answer" >"$tmp/left" && mv "$tmp/left" "$tmp/wanted" || return 1
			total=$(wc -l <"$tmp/wanted" | tr -d ' ') || return 1
			((total > 0)) || return 0
			# Un envoi coupé qui avance n'est pas un échec.
			[[ $total == "$before" ]] || fails=0
			before=$total
			echo "Fichiers des emails à envoyer : $total"
			sed -E 's#^(..)(..)(.*)$#sha256/\1/\2/\1\2\3#' "$tmp/wanted" >"$tmp/paths" || return 1
			kib=$(cd "$from/blobs" && xargs du -k <"$tmp/paths" | awk '{ sum += $1 } END { print sum }') || return 1
			feed files files.sh room "$kib" </dev/null || return 1
			COPYFILE_DISABLE=1 tar -c -f - --no-xattrs -C "$from/blobs" -T "$tmp/paths" | feed files files.sh receive || true
		fi
		fails=$((fails + 1))
		again "$fails" || {
			echo "restore.sh : $total fichier(s) toujours absents ou refusés, dont $(head -n 1 "$tmp/wanted")" >&2
			return 1
		}
	done
}

# Secrets d'un ancien serveur : deux clés dans $secret, les mots de passe des boîtes dans $secret-mailboxes. Ceux d'ici sont gardés à côté
# (`avant.<nom>`) jusqu'à la fin : une restauration annulée les remet. Aucune valeur n'est affichée ni passée en argument.
# value <Secret> <nom> : en base64 ; vide s'il n'existe pas.
value() { kube get secret "$1" -o "go-template={{with .data}}{{with index . \"$2\"}}{{.}}{{end}}{{end}}"; }
patch() { [[ -z $2 ]] || printf '{"data":{%s}}' "${2#,}" | kube patch secret "$1" --type merge --patch-file /dev/stdin >/dev/null; }
# box_file <nom> : le fichier de ce mot de passe dans la copie. Sur une machine, deux boîtes peuvent l'avoir encore hors de mailboxes/.
box_file() {
	if [[ -s $from/secrets/mailboxes/$1 ]]; then echo "$from/secrets/mailboxes/$1"; elif [[ -s $from/secrets/$1 ]]; then echo "$from/secrets/$1"; fi
}
bring_secrets() {
	local name file new now change="" found
	for name in "${CARRIED[@]}"; do
		[[ -s $from/secrets/$name ]] || continue
		new=$(base64 <"$from/secrets/$name" | tr -d '\n') && now=$(value "$secret" "$name") || return 1
		[[ $new == "$now" ]] || change+=",\"$name\":\"$new\",\"avant.$name\":\"$now\""
	done
	patch "$secret" "$change" || return 1
	change=""
	[[ -n $passwords ]] || return 0
	found=$(kube get secret "$secret-mailboxes" --ignore-not-found -o name) || return 1
	[[ -n $found ]] || kube create secret generic "$secret-mailboxes" >/dev/null || return 1
	for name in $passwords; do
		file=$(box_file "$name")
		new=$(base64 <"$file" | tr -d '\n') && now=$(value "$secret-mailboxes" "$name") || return 1
		[[ $new == "$now" ]] || change+=",\"$name\":\"$new\",\"avant.$name\":\"$now\""
	done
	patch "$secret-mailboxes" "$change"
}
# lacking_passwords : ceux que la base chargée exige et que ni le cluster ni la copie n'ont. L'application ne démarre pas sans eux.
lacking_passwords() {
	local needed name there now
	needed=$(inside passwords) && there=$(kube get secret "$secret-mailboxes" --ignore-not-found -o name) || return 1
	for name in $needed; do
		[[ $name =~ $MAILBOX ]] || continue
		[[ -z $from || -z $(box_file "$name") ]] || continue
		if [[ -n $there ]]; then
			now=$(value "$secret-mailboxes" "$name") || return 1
			[[ -z $now ]] || continue
		fi
		echo "$name"
	done
}
# settle_secrets <back|forget> : remet ceux d'avant, ou les oublie. `settled` : quelque chose a changé.
settle_secrets() {
	local each found kept old change
	settled=0
	for each in "$secret" "$secret-mailboxes"; do
		found=$(kube get secret "$each" --ignore-not-found -o name) || return 1
		[[ -n $found || $each == "$secret" ]] || continue
		found=$(kube get secret "$each" -o 'go-template={{range $key, $value := .data}}{{$key}} {{end}}') || return 1
		change=""
		for kept in $found; do
			[[ $kept == avant.* ]] || continue
			if [[ $1 == back ]]; then
				old=$(value "$each" "$kept") || return 1
				# Vide : il n'existait pas ici. Une clé, elle, reste, vide : un pod qui la monte ne démarrerait plus.
				if [[ -z $old && $each != "$secret" ]]; then old=null; else old="\"$old\""; fi
				change+=",\"${kept#avant.}\":$old"
			fi
			change+=",\"$kept\":null"
		done
		[[ -z $change ]] || settled=1
		patch "$each" "$change" || return 1
	done
}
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

tmp=$(mktemp -d)
loaded="" # sauvegarde chargée dont l'échange n'est pas encore demandé
# Terminal fermé, Ctrl-C ou échec avant la demande : la base chargée ne reste pas dans le cluster.
cleanup() {
	[[ -z $loaded ]] || inside undo "$loaded" >/dev/null 2>&1 || true
	rm -rf "$tmp"
}
trap cleanup EXIT
from="" passwords=""
if [[ ${2:-} == --from ]]; then
	[[ $# -eq 3 ]] || usage
	from=$(cd "$3" 2>/dev/null && pwd) || die "dossier introuvable : $3"
	set -- "$1"
fi
[[ $# -ge 1 && $# -le 2 && $1 =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?$ ]] || usage
readonly NAMESPACE=$1
dump=${2:-}
[[ -z $dump || $dump == --resume || $dump == --check || $dump =~ ^[a-z]+(-[a-z]+)?-[0-9]{8}T[0-9]{6}Z\.dump$ ]] || usage
if [[ -n $from ]]; then
	[[ -d $from/backups && -d $from/blobs/sha256 ]] || die "$from ne contient pas backups/ et blobs/ : l'ouvrir d'abord avec deploy/stack/offsite-open.sh"
	dump=$(find "$from/backups" -type f -name '*.dump' | sed 's|.*/||')
	[[ $dump =~ ^waqf-[0-9]{8}T[0-9]{6}Z\.dump$ && -s $from/backups/${dump%.dump}.roles.sql ]] || die "$from/backups doit contenir une seule sauvegarde et ses rôles"
	# `.DS_Store` : écrit par macOS dans tout dossier regardé.
	odd=$(find "$from/blobs/sha256" ! -type d ! -name .DS_Store) || die "$from/blobs illisible"
	odd=$(grep -vE '/[0-9a-f]{64}$' <<<"$odd" || true)
	[[ -z $odd && -z $(find "$from/blobs/sha256" -type l) ]] || die "$from/blobs contient autre chose que des fichiers d'emails"
	passwords=$(find "$from/secrets" "$from/secrets/mailboxes" -maxdepth 1 -type f -name 'mailbox-*' -size +0 2>/dev/null | sed 's|.*/||' | grep -E "$MAILBOX" | sort -u || true)
	find "$from/blobs/sha256" -type f ! -name .DS_Store | sed 's|.*/||' | LC_ALL=C sort -u >"$tmp/copied" || die "liste des fichiers pas écrite (place libre sur cet ordinateur ?)"
fi
where() { # remplit `state` et `current`
	local line
	line=$(inside state) || return 1
	read -r state current <<<"$line" || true
}
# Le pod est peut-être en train de redémarrer, surtout quand on relance cette commande après une coupure.
reach() {
	local tries
	for ((tries = 1; ; tries++)); do
		! where 2>/dev/null || break
		((tries < REACH_TRIES)) || die "conteneur « backup » du pod $POD injoignable : kubectl -n $NAMESPACE describe pod $POD (chart d'avant cette commande : le mettre à jour)"
		((tries > 1)) || echo "Le pod $POD ne répond pas encore, nouvel essai…"
		sleep "$POLL_SECONDS"
	done
}
reach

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

secret=$(kube get statefulset "$NAME" -o 'jsonpath={.spec.template.spec.volumes[?(@.name=="secrets")].secret.secretName}') && [[ -n $secret ]] || die "nom du Secret illisible"
old=""
earlier=0
case $state in
voulue | annulee)
	echo "Une restauration demandée plus tôt n'est pas finie : elle reprend."
	[[ $state != annulee ]] || settle_secrets back || die "secrets d'avant pas remis ; relancer cette commande"
	[[ $state != voulue ]] || inside want "$current" || die "demande perdue ; relancer cette commande"
	restart || die "redémarrage impossible (accès, réseau) ; relancer cette commande"
	;;
essai)
	earlier=1
	echo "Une restauration commencée plus tôt attend sa confirmation : elle reprend."
	;;
aucune | chargee | retenue)
	domain=$(kube get configmap "$NAME" -o 'jsonpath={.data.config\.toml}' | sed -n 's|^public_origin = "https://\(.*\)"$|\1|p') && [[ -n $domain ]] || die "adresse du site illisible"
	# Un passage coupé avant l'échange avait peut-être déjà apporté ceux d'un autre serveur.
	settle_secrets back || die "Secret $secret illisible ; rien n'a été changé"
	if ((settled == 1)); then
		# Le pod les a peut-être lus. S'il ne démarre plus, c'est peut-être pour cela qu'on restaure : on continue.
		echo "Secrets d'un passage précédent retirés."
		restart || die "redémarrage impossible (accès, réseau) ; relancer cette commande"
		wait_ready || echo "L'application ne répond pas sur la base en service."
		reach
	fi
	if [[ -n $from ]]; then
		# Charger une sauvegarde exécute ce qu'elle contient, en maître de la base : rien ne prouve l'origine d'une copie.
		echo "ATTENTION : ne continuer que si cette copie vient de vous. Après un piratage, prendre l'état du stockage d'avant (docs/OPERATIONS.md §3)."
		[[ -s $from/secrets/reply_key ]] ||
			echo "ATTENTION : secrets/reply_key absent. Si ce cluster n'a pas reçu les secrets de l'ancien, une réponse à un ancien email ouvrira une nouvelle demande."
		[[ -s $from/secrets/ip_hash_key ]] ||
			echo "ATTENTION : secrets/ip_hash_key absent. Dans le même cas, une personne effacée après cette sauvegarde reviendrait."
		echo "L'ancien serveur doit être arrêté : sinon, les deux relèveraient les mêmes boîtes."
		read -r -p "Écrivez « oui » si cette copie vient de vous : " answer || answer=""
		[[ $answer == oui ]] || die "rien n'a été changé"
		echo "Envoi de la sauvegarde…"
		send_dump
	fi
	list=$(inside list) || die "sauvegardes illisibles"
	[[ -n $list ]] || die "aucune sauvegarde sur le disque « backups »"
	if [[ -z $dump ]]; then
		# Sans `mapfile`, absent du bash de macOS.
		found=()
		while IFS= read -r name; do found+=("$name"); done <<<"$list"
		echo "Sauvegardes, de la plus récente à la plus ancienne :"
		for ((n = 0; n < ${#found[@]} && n < LISTED; n++)); do echo "  $((n + 1)). ${found[n]#* }"; done
		read -r -p "Laquelle ? (son numéro) " answer || answer=""
		[[ $answer =~ ^[1-9][0-9]?$ ]] && ((answer <= n)) || die "rien n'a été changé"
		dump=${found[answer - 1]%% *}
	fi
	echo "Chargement et vérification, à côté de la base en service…"
	summary=$(inside load "$dump") || die "sauvegarde refusée (raison plus haut)"
		loaded=$dump
	lacking=$(lacking_passwords) || die "mots de passe des boîtes illisibles ; rien n'a été changé"
	for name in $lacking; do
		summary+=$'\n'"ATTENTION : mot de passe « $name » absent, l'application ne démarrera pas sur cette base. S'arrêter ici et le poser : create-secrets.sh $NAMESPACE --mailbox $name"
	done
	if [[ -n $from ]]; then
		kube exec "$POD" -c backup -- bash /etc/waqf/backup.sh kept waqf_restauration </dev/null | LC_ALL=C sort -u >"$tmp/kept" || die "fichiers attendus illisibles ; rien n'a été changé"
		gone=$(LC_ALL=C comm -23 "$tmp/kept" "$tmp/copied" | wc -l | tr -d ' ')
		[[ $gone == 0 ]] || summary+=$'\n'"ATTENTION : $gone fichier(s) d'emails attendus par cette sauvegarde ne sont pas dans la copie : purgés pendant qu'elle se faisait, ou perdus."
	fi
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
	if [[ -n $from ]]; then
		# Avant l'échange : une base ne sert jamais sans ses fichiers. Un fichier en trop ne gêne pas, et une personne effacée le reste.
		if ! send_files || { [[ -s $from/blobs/erasures.list ]] && ! send "$from/blobs/erasures.list" files files.sh erasures; }; then
			inside undo "$dump" || true
			die "fichiers des emails pas tous envoyés (raison plus haut) ; la base n'a pas changé. Relancer cette commande reprend l'envoi ; les fichiers déjà arrivés restent sur le disque"
		fi
		if ! bring_secrets; then
			inside undo "$dump" || true
			settle_secrets back || true
			die "secrets pas enregistrés ; relancer cette commande"
		fi
	fi
	loaded=""
	if ! inside want "$dump" || ! restart; then
		# Une demande oubliée s'appliquerait à un redémarrage que personne n'attend.
		inside undo "$dump" && settle_secrets back && die "redémarrage ou demande impossible (accès, réseau) ; rien n'a été changé"
		die "cluster injoignable. Une demande est peut-être en attente : relancer cette commande, sinon elle ne vaut plus dans une heure"
	fi
	;;
*) die "état inconnu : $state" ;;
esac

if wait_ready; then
	where || die "pod injoignable ; relancer cette commande"
	if [[ $state == essai ]]; then
		restored=$current
		settle_secrets forget || die "restauration faite, mais pas confirmée ; relancer cette commande"
		# Une connexion coupée pendant la dernière sauvegarde ne défait rien : l'état fait foi.
		inside confirm || { where && [[ $state == retenue || $state == aucune ]]; } || die "restauration faite, mais pas confirmée ; relancer cette commande"
		cat <<TXT

RESTAURÉ : la base est celle de $restored.
Avant de rallumer l'envoi : ouvrir le site, relire les dernières demandes et refaire les réponses qui manquent. Le bot public s'est
peut-être arrêté : le relancer depuis sa page. Puis : restore.sh $NAMESPACE --resume
TXT
		[[ -z $from ]] || echo "Supprimer $from : cette copie est en clair."
		exit 0
	fi
	kube logs "$POD" -c restore --tail=20 >&2 || true
	settle_secrets back || die "restauration abandonnée, mais secrets d'avant pas remis ; relancer cette commande"
	((settled == 0)) || { restart && wait_ready; } || die "restauration abandonnée, mais application pas repartie avec ses secrets : kubectl -n $NAMESPACE describe pod $POD"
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
settle_secrets back || die "secrets d'avant pas remis ; relancer cette commande"
restart || die "redémarrage impossible ; relancer cette commande"
wait_ready || die "application toujours pas prête : kubectl -n $NAMESPACE describe pod $POD ; relancer ensuite cette commande"
die "restauration annulée, rien n'a changé dans l'application"
