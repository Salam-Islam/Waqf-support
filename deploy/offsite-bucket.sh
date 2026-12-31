#!/usr/bin/env bash
# Crée l'espace de stockage verrouillé de la copie hors du serveur (P2-T54c, OPERATIONS §3), chez tout fournisseur S3. À lancer depuis
# l'ordinateur de la personne qui administre le stockage, JAMAIS sur le serveur : la clé tapée ici a tous les droits sur le compte.
#   offsite-bucket.sh <https://serveur du fournisseur> <région> <nom de l'espace>
# Chez AWS, l'adresse est https://s3.<région>.amazonaws.com ; une clé d'AWS CloudShell marche aussi (jeton de session demandé).
# Ce qui est posé : versions et verrou « conformité » de 30 jours (personne n'efface une copie avant, titulaire du compte compris), puis
# effacement seul après 31 jours. Relu à la fin : le script échoue si le fournisseur n'a pas gardé ces réglages.
# Rejouable : un espace déjà réglé par ce script l'est de nouveau. Tout autre espace qui contient quelque chose est refusé, sans rien y
# changer : l'effacement après 31 jours vaudrait aussi pour ce qui s'y trouve. Rien n'est écrit sur cet ordinateur.
set -euo pipefail
umask 077

readonly LOCK_DAYS=30 EXPIRE_DAYS=31
die() {
	echo "offsite-bucket.sh : $*" >&2
	exit 1
}
[[ $# -eq 3 ]] || die "usage : offsite-bucket.sh <https://serveur> <région> <nom de l'espace>"
readonly HOST=${1%/} REGION=$2 BUCKET=$3
[[ $HOST =~ ^https://[a-z0-9.:-]+$ ]] || die "adresse du fournisseur invalide (https://<serveur>)"
[[ $REGION =~ ^[a-z0-9-]+$ ]] || die "région invalide"
[[ $BUCKET =~ ^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$ ]] || die "nom d'espace invalide : 3 à 63 minuscules, chiffres ou tirets"

echo "Espace $BUCKET chez ${HOST#https://} ($REGION)."
echo "Chaque copie déposée y sera impossible à effacer pendant $LOCK_DAYS jours, même par vous : elle sera facturée au moins ce temps."
read -r -p "Écrivez « oui » pour continuer : " answer || answer=""
[[ $answer == oui ]] || die "rien n'a été fait"
read -r -p "Identifiant de la clé d'administration du stockage : " access || access=""
[[ $access =~ ^[A-Za-z0-9]+$ ]] || die "identifiant invalide"
read -r -s -p "Clé secrète (rien ne s'affiche) : " secret || secret=""
echo
[[ $secret =~ ^[A-Za-z0-9/+=-]+$ ]] || die "clé secrète invalide"
read -r -s -p "Jeton de session (vide si votre clé n'en a pas) : " session || session=""
echo
[[ $session =~ ^[A-Za-z0-9/+=_-]*$ ]] || die "jeton de session invalide"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# s3 <méthode> <?requête> <contenu> <en-têtes curl…> : code HTTP sur la sortie, réponse dans $tmp/answer. La clé ne passe pas par les arguments.
s3() {
	local method=$1 query=$2 sum
	printf '%s' "$3" >"$tmp/body"
	shift 3
	sum=$(openssl dgst -sha256 "$tmp/body" | sed 's/^.*= *//')
	local body=()
	[[ $method != PUT || -s $tmp/body ]] || body=(--header 'Content-Length: 0')
	[[ ! -s $tmp/body ]] || body=(--data-binary "@$tmp/body" --header 'Content-Type: application/xml' --header "Content-MD5: $(openssl dgst -md5 -binary "$tmp/body" | base64)")
	{
		printf 'user = "%s:%s"\naws-sigv4 = "aws:amz:%s:s3"\n' "$access" "$secret" "$REGION"
		[[ -z $session ]] || printf 'header = "x-amz-security-token: %s"\n' "$session"
	} | curl --disable --config - --silent --show-error --proto =https --connect-timeout 30 --max-time 120 --request "$method" \
		--output "$tmp/answer" --write-out '%{http_code}' --header "x-amz-content-sha256: $sum" ${body[@]+"${body[@]}"} "$@" "$HOST/$BUCKET$query"
}
# reason : ce que le fournisseur répond, sur une ligne, sans caractère de commande.
reason() { sed -n 's/.*<Message>\([^<]*\)<.*/\1/p' "$tmp/answer" | tr -cd '[:print:]' | head -c 300; }
put() { # put <quoi> <?requête> <contenu>
	local code
	code=$(s3 PUT "$2" "$3") || die "$1 : pas de réponse du fournisseur"
	[[ $code == 2* ]] || die "$1 refusé ($code) : $(reason)"
}

place=""
# us-east-1 est la seule région qu'AWS refuse d'entendre nommer.
[[ $REGION == us-east-1 ]] || place="<CreateBucketConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><LocationConstraint>$REGION</LocationConstraint></CreateBucketConfiguration>"
code=$(s3 PUT "" "$place" --header 'x-amz-bucket-object-lock-enabled: true') || die "création : pas de réponse du fournisseur"
case $code in
2*) echo "espace créé" ;;
409)
	grep -q BucketAlreadyOwnedByYou "$tmp/answer" || die "ce nom est déjà pris chez ce fournisseur : en choisir un autre"
	echo "espace déjà à vous"
	;;
*) die "création refusée ($code) : $(reason)" ;;
esac
# locked, expires : ces réglages sont-ils ceux de ce script ?
locked() { [[ $(s3 GET "?object-lock=" "") == 200 ]] && grep -q '<Mode>COMPLIANCE</Mode>' "$tmp/answer" && grep -q "<Days>$LOCK_DAYS</Days>" "$tmp/answer"; }
expires() { [[ $(s3 GET "?lifecycle=" "") == 200 ]] && grep -q "<Days>$EXPIRE_DAYS</Days>" "$tmp/answer" && grep -q '<NoncurrentDays>1</NoncurrentDays>' "$tmp/answer"; }
# Même après « espace créé » : AWS répond ainsi, en us-east-1, pour un espace que l'on a déjà.
[[ $(s3 GET "?max-keys=1&versions=" "") == 200 ]] || die "contenu de l'espace illisible : rien n'y a été changé"
if grep -qE '<(Version|DeleteMarker)>' "$tmp/answer" && ! { locked && expires; }; then
	die "cet espace contient déjà autre chose, qui serait effacé après $EXPIRE_DAYS jours : choisir un autre nom ; rien n'y a été changé"
fi
put "verrou" "?object-lock=" "<ObjectLockConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><ObjectLockEnabled>Enabled</ObjectLockEnabled><Rule><DefaultRetention><Mode>COMPLIANCE</Mode><Days>$LOCK_DAYS</Days></DefaultRetention></Rule></ObjectLockConfiguration>"
put "effacement après $EXPIRE_DAYS jours" "?lifecycle=" "<LifecycleConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Rule><ID>copies</ID><Filter><Prefix></Prefix></Filter><Status>Enabled</Status><Expiration><Days>$EXPIRE_DAYS</Days></Expiration><NoncurrentVersionExpiration><NoncurrentDays>1</NoncurrentDays></NoncurrentVersionExpiration></Rule><Rule><ID>restes</ID><Filter><Prefix></Prefix></Filter><Status>Enabled</Status><Expiration><ExpiredObjectDeleteMarker>true</ExpiredObjectDeleteMarker></Expiration></Rule></LifecycleConfiguration>"

locked ||
	die "le fournisseur n'a pas gardé le verrou de $LOCK_DAYS jours : ne pas utiliser cet espace"
expires ||
	die "le fournisseur n'a pas gardé l'effacement après $EXPIRE_DAYS jours : une personne effacée resterait dans les copies"
cat <<TXT

PRÊT. Ensuite :
  1. chez le fournisseur, une clé d'accès qui sait seulement DÉPOSER dans cet espace (ni lire, ni effacer), ou un rôle de machine chez AWS ;
  2. sur le serveur : sudo waqf offsite, avec l'adresse $HOST/$BUCKET
TXT
