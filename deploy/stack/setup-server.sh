#!/usr/bin/env bash
# Mise en place du serveur (OPERATIONS §2, « Mise en place du serveur »).
# À lancer UNE FOIS, sur Debian 13 ou Ubuntu LTS (24.04, 26.04), depuis le compte `debian` : sudo bash setup-server.sh
# Idempotent : on peut le relancer sans danger. N'affiche jamais un secret.
#
# Ce que le script fait :
#   1. mises à jour de sécurité automatiques (unattended-upgrades) ;
#   2. SSH : clé seulement, root refusé, seuls le compte d'administration (`debian` par défaut) et `deploy` admis ;
#   3. pare-feu (waqf-firewall.sh, à côté de ce script) : tout refusé en entrée sauf 80/tcp, 443/tcp et SSH ; si WireGuard
#      est configuré (/etc/wireguard/wg0.conf), son port UDP est ouvert et SSH n'est joignable que par wg0, sinon 22/tcp ;
#   4. Docker Engine + plugin compose depuis le dépôt officiel Docker (empreinte de la clé vérifiée) ;
#   5. cosign, à la version de la CI (`COSIGN_VERSION` plus bas, test `ac_p0_t9c_server_cosign_matches_ci`), somme de contrôle SHA-256 épinglée dans ce script ;
#   6. utilisateur `deploy` (groupe docker, pas de sudo ; le groupe docker équivaut à root : clé SSH protégée comme celle de root) ;
#   7. dossiers /srv/waqf/{state,secrets,backups,blobs}, les 7 secrets aléatoires (créés seulement s'ils manquent), le fichier vide du mot de passe de la boîte, le filtre de sortie du courrier (waqf-egress*), et la sauvegarde
#      nocturne de la base (waqf-backup*.service et .timer, fournis à côté de ce script, T9c1), et sa copie hors du serveur
#      (waqf-offsite*, avec `age` ; elle ne fait rien sans /srv/waqf/offsite.env, P2-T7b), la minuterie des mises à jour (waqf-update*, P2-T52b), et
#      celle de l'alerte extérieure (waqf-watch*, qui ne fait rien sans /srv/waqf/watch.env, P2-T7c).
# Ce qu'il ne fait PAS : installer WireGuard (OPERATIONS §2 ; une fois en place, une relance le garde), jeton GHCR,
# premier déploiement (first-deploy.sh).
set -euo pipefail

[[ $EUID -eq 0 ]] || { echo "Lancer avec sudo : sudo bash $0" >&2; exit 1; }
. /etc/os-release
case "${ID:-} ${VERSION_ID:-}" in
"debian 13" | "ubuntu 24.04" | "ubuntu 26.04") ;;
*) echo "Ce script est prévu pour Debian 13, Ubuntu 24.04 et Ubuntu 26.04." >&2; exit 1 ;;
esac

# Serveur aux noms d'avant P2-T50d : ce script poserait des unités qui ne trouveraient ni la pile ni la base (sauvegarde
# de nuit perdue). Il passe d'abord aux noms de ce dossier.
[[ ! -d /srv/waqf/staging ]] || { echo "Noms d'avant (/srv/waqf/staging) : lancer d'abord rename-stack.sh, voir docs/OPERATIONS.md §2." >&2; exit 1; }

# Compte d'administration gardé en SSH à côté de `deploy` (P2-T50b) : `debian` par défaut (image d'OVHcloud), celui de la
# personne qui installe avec install.sh. Vérifié avant toute écriture : un nom faux couperait l'accès au serveur.
# Sans variable, une relance garde le compte déjà admis : celui de la personne qui a installé ne perd jamais son accès.
known_admin=$(sed -n 's/^AllowUsers \([a-z_][a-z0-9_-]*\) deploy$/\1/p' /etc/ssh/sshd_config.d/00-waqf.conf 2>/dev/null || true)
readonly ADMIN=${WAQF_ADMIN_USER:-${known_admin:-debian}}
[[ $ADMIN =~ ^[a-z_][a-z0-9_-]{0,31}$ && $ADMIN != root && $ADMIN != deploy ]] || { echo "Compte d'administration refusé : $ADMIN" >&2; exit 1; }
admin_home=$(getent passwd "$ADMIN" | cut -d: -f6) || { echo "Compte $ADMIN absent." >&2; exit 1; }
readonly admin_keys=$admin_home/.ssh/authorized_keys
[[ -s $admin_keys ]] || { echo "Clé SSH de $ADMIN introuvable." >&2; exit 1; }

readonly COSIGN_VERSION=3.1.7
# Sommes SHA-256 des paquets de CETTE version, relevées le 22 déc. 2026 (version 3.1.7, égales au fichier de sommes de la release) et relues dans la PR. Changer de version
# impose de changer les trois lignes : le test ac_p0_t9c_server_cosign_matches_ci et le script refusent sinon.
readonly COSIGN_SUMS_FOR=3.1.7
readonly COSIGN_SHA256_AMD64=65a67257b2916e20172687e38fdf4798eeab759c49c69eb6d767cb156121f196
readonly COSIGN_SHA256_ARM64=c6c9b7d4038cfe1ef35bbbd399b6584b62dac7bce8c358addb9a5c6802398169
readonly DOCKER_KEY_FPR=9DC858229FC7DD38854AE2D88D81803C0EBFCD88
export DEBIAN_FRONTEND=noninteractive
# Dossier de ce script : les fichiers posés sur le serveur (pare-feu, filtre de sortie, unités) viennent d'à côté.
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
[[ -f $here/waqf-firewall.sh ]] || { echo "waqf-firewall.sh absent à côté du script" >&2; exit 1; }

echo "== 1/7 Paquets de base et mises à jour automatiques"
apt-get update -qq
apt-get install -y -qq ca-certificates curl gnupg ufw unattended-upgrades openssl age >/dev/null
printf 'APT::Periodic::Update-Package-Lists "1";\nAPT::Periodic::Unattended-Upgrade "1";\n' >/etc/apt/apt.conf.d/20auto-upgrades

echo "== 2/7 Utilisateur deploy (sans sudo)"
if ! id deploy >/dev/null 2>&1; then
	adduser --disabled-password --gecos "" deploy >/dev/null
fi
install -d -m 700 -o deploy -g deploy /home/deploy/.ssh
# Première fois : même clé que le compte d'administration (la seule connue du serveur). Une clé déjà posée pour deploy (clé dédiée) n'est
# jamais remplacée par une relance (P2-T22e, audit M1).
[[ -s /home/deploy/.ssh/authorized_keys ]] || install -m 600 -o deploy -g deploy "$admin_keys" /home/deploy/.ssh/authorized_keys

echo "== 3/7 SSH : clé seulement, pas de root"
cat >/etc/ssh/sshd_config.d/00-waqf.conf <<EOF
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
PubkeyAuthentication yes
AllowUsers $ADMIN deploy
EOF
# Ubuntu ne démarre SSH qu'à la première connexion : le dossier que `sshd -t` exige peut manquer, et il n'y a alors rien à recharger.
install -d -m 755 /run/sshd
sshd -t
systemctl try-reload-or-restart ssh

echo "== 4/7 Pare-feu (80, 443, SSH : par WireGuard s'il est configuré)"
bash "$here/waqf-firewall.sh"

echo "== 5/7 Docker Engine + compose (dépôt officiel Docker)"
if ! command -v docker >/dev/null; then
	install -m 0755 -d /etc/apt/keyrings
	curl -fsSL "https://download.docker.com/linux/$ID/gpg" -o /tmp/docker.asc
	# Une seule clé primaire, celle attendue (P2-T22e, audit M2) : une seconde clé ajoutée au fichier serait de confiance
	# pour apt sans que son empreinte soit lue.
	keys=$(gpg --show-keys --with-colons /tmp/docker.asc)
	primaries=$(awk -F: '$1=="pub"' <<<"$keys" | wc -l)
	actual=$(awk -F: '$1=="fpr"{print $10; exit}' <<<"$keys")
	[[ $primaries -eq 1 && $actual == "$DOCKER_KEY_FPR" ]] ||
		{ echo "Clé Docker inattendue : $primaries clé(s), empreinte $actual" >&2; exit 1; }
	gpg --dearmor </tmp/docker.asc >/etc/apt/keyrings/docker.gpg
	rm -f /tmp/docker.asc
	echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.gpg] https://download.docker.com/linux/$ID $VERSION_CODENAME stable" \
		>/etc/apt/sources.list.d/docker.list
	apt-get update -qq
	apt-get install -y -qq docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin >/dev/null
fi
usermod -aG docker deploy
docker compose version

echo "== 6/7 cosign $COSIGN_VERSION (et IPv6 de Sigstore)"
if ! command -v cosign >/dev/null || ! cosign version 2>/dev/null | grep -q "$COSIGN_VERSION"; then
	[[ $COSIGN_SUMS_FOR == "$COSIGN_VERSION" ]] || { echo "Sommes de cosign relevées pour la version $COSIGN_SUMS_FOR, pas $COSIGN_VERSION : les relever à nouveau." >&2; exit 1; }
	arch=$(dpkg --print-architecture)
	case "$arch" in
		amd64) sum=$COSIGN_SHA256_AMD64 ;;
		arm64) sum=$COSIGN_SHA256_ARM64 ;;
		*) echo "Architecture $arch sans somme de contrôle de cosign épinglée : arrêt." >&2; exit 1 ;;
	esac
	tmp=$(mktemp -d)
	deb="cosign_${COSIGN_VERSION}_${arch}.deb"
	curl -fsSL "https://github.com/sigstore/cosign/releases/download/v${COSIGN_VERSION}/$deb" -o "$tmp/$deb"
	echo "$sum  $tmp/$deb" | sha256sum --check --status || { echo "Somme de contrôle de cosign invalide." >&2; exit 1; }
	dpkg -i "$tmp/$deb" >/dev/null
	rm -rf "$tmp"
fi
cosign version | head -3
# Depuis certains VPS (OVHcloud), le CDN de la racine de confiance de Sigstore répond 403 en IPv6 et 200 en IPv4 : cosign échoue
# alors, et le déploiement s'arrête (voulu : jamais de vérification sautée). Dans ce cas seulement, on fixe l'IPv4 du CDN dans
# /etc/hosts. Relancer ce script rafraîchit la ligne si l'adresse change ; si cosign échoue plus tard avec un 403, relancer.
tuf=tuf-repo-cdn.sigstore.dev
sed -i "/ $tuf\$/d" /etc/hosts
if [[ $(curl -6 -s -o /dev/null -w '%{http_code}' --max-time 10 "https://$tuf/" || true) == 403 ]]; then
	v4=$(getent ahostsv4 "$tuf" | awk 'NR==1{print $1}')
	[[ $v4 =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "IPv4 de $tuf introuvable" >&2; exit 1; }
	printf '%s    %s\n' "$v4" "$tuf" >>/etc/hosts
	echo "IPv6 refusé par $tuf : IPv4 $v4 fixée dans /etc/hosts"
fi

echo "== 7/7 Dossiers et secrets"
install -d -m 755 -o root -g root /srv/waqf
install -d -m 755 -o deploy -g deploy /srv/waqf/state
# Groupe des secrets au GID fixe 10999 (relecture de sécurité de P0, B7), celui de compose.yaml : jamais le GID 999, dont
# le nom sur l'hôte dépend de l'ordre d'installation des paquets. Arrêt si ce GID est déjà pris par un autre groupe.
if ! getent group waqf-secrets >/dev/null; then
	if getent group 10999 >/dev/null; then
		echo "GID 10999 déjà pris : $(getent group 10999)" >&2
		exit 1
	fi
	groupadd --gid 10999 waqf-secrets
fi
[[ $(getent group waqf-secrets | cut -d: -f3) == 10999 ]] || { echo "waqf-secrets n'a pas le GID 10999" >&2; exit 1; }
install -d -m 750 -o root -g waqf-secrets /srv/waqf/secrets
# Mots de passe des boîtes mail, posés un à un par mailbox-secret.sh.
install -d -m 750 -o root -g waqf-secrets /srv/waqf/secrets/mailboxes
for name in csrf_key db_password db_ro_password ip_hash_key migrator_password superuser_password reply_key; do
	f=/srv/waqf/secrets/$name
	if [[ ! -e $f ]]; then
		( umask 077; printf '%s' "$(openssl rand -hex 32)" >"$f" )
	fi
	# Lisible par le groupe waqf-secrets (ajouté par compose aux conteneurs qui lisent un secret), personne d'autre.
	chown root:waqf-secrets "$f"
	chmod 0440 "$f"
done
# Mot de passe de la boîte mail : fichier vide, que le propriétaire remplit lui-même (jamais généré ni affiché ici).
# Tant qu'il est vide ou qu'aucune boîte ne le désigne, rien n'est relevé ni envoyé.
[[ -e /srv/waqf/secrets/mailbox-support ]] || install -m 0440 -o root -g waqf-secrets /dev/null /srv/waqf/secrets/mailbox-support
ls -l /srv/waqf/secrets | awk 'NR>1{print $1, $3, $4, $NF}'
# Sauvegardes (dossier 0700) et minuterie nocturne ; les fichiers viennent du dossier de ce script.
install -d -m 700 -o deploy -g deploy /srv/waqf/backups
# Brut des emails reçus : à l'utilisateur 65532 de l'image, rien pour le groupe ni les autres (sinon l'application refuse le dossier).
install -d -m 700 -o 65532 -g 65532 /srv/waqf/blobs
install -d -m 755 -o deploy -g deploy /srv/waqf/stack
# Filtre de sortie du réseau « courrier » (ports 465, 587, 993 et DNS) : script à root hors du dossier de la pile, unité
# exigée par Docker. Sans les deux fichiers à côté de ce script, arrêt : deploy.sh refuserait de livrer.
[[ -f $here/waqf-egress.sh && -f $here/waqf-egress.service ]] || { echo "waqf-egress.sh ou waqf-egress.service absent à côté du script" >&2; exit 1; }
install -m 755 -o root -g root "$here/waqf-egress.sh" /usr/local/sbin/waqf-egress.sh
install -m 644 -o root -g root "$here/waqf-egress.service" /etc/systemd/system/waqf-egress.service
systemctl daemon-reload
# Lancé ici à chaque passage : une unité déjà active ne rejouerait pas un script mis à jour (et la redémarrer
# redémarrerait Docker). Le script remplace ses règles d'un seul coup et ne pose chaque saut qu'une fois.
/usr/local/sbin/waqf-egress.sh
systemctl enable --now waqf-egress.service >/dev/null
# Après le filtre, qu'il exige. Un Docker déjà installé mais arrêté ferait échouer la suite.
systemctl enable --now docker.service >/dev/null
units=(waqf-backup.service waqf-backup.timer waqf-backup-check.service waqf-backup-check.timer
	waqf-restore-check.service waqf-restore-check.timer waqf-offsite.service waqf-offsite.timer
	waqf-watch.service waqf-watch.timer)
missing=0
for u in "${units[@]}"; do [[ -f $here/$u ]] || missing=1; done
if ((missing == 0)); then
	for u in "${units[@]}"; do install -m 644 -o root -g root "$here/$u" /etc/systemd/system/; done
	systemctl daemon-reload
	systemctl enable --now waqf-backup.timer waqf-backup-check.timer waqf-restore-check.timer waqf-offsite.timer waqf-watch.timer >/dev/null
else
	echo "unités waqf-backup* absentes à côté du script : sauvegarde non installée" >&2
fi

# Mises à jour au choix du propriétaire (P2-T52b) : script à root hors du dossier de la pile, comme le filtre de sortie. Tant que
# le choix est « prévenir seulement » (départ), rien ne s'installe seul.
if [[ -f $here/update.sh && -f $here/waqf-update.service && -f $here/waqf-update.timer ]]; then
	install -m 755 -o root -g root "$here/update.sh" /usr/local/sbin/waqf-update.sh
	install -m 644 -o root -g root "$here/waqf-update.service" "$here/waqf-update.timer" /etc/systemd/system/
	systemctl daemon-reload
	systemctl enable --now waqf-update.timer >/dev/null
else
	echo "update.sh ou waqf-update* absents à côté du script : mises à jour non surveillées" >&2
fi

# La commande de tous les jours (P2-T54a). Un lien : chaque livraison la met à jour avec la pile.
ln -sfn /srv/waqf/stack/waqf /usr/local/bin/waqf

echo
echo "Terminé. Vérifications :"
sshd -T 2>/dev/null | grep -E '^(passwordauthentication|permitrootlogin|allowusers) '
ufw status | head -8
