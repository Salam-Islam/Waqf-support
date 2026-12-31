#!/usr/bin/env bash
# Filtre de sortie du réseau « courrier » (P0-T9c4, OPERATIONS §2). Lancé en root par waqf-egress.service,
# avant Docker. Le conteneur de l'application ne sort vers Internet que par le pont `waqf-mail` (réseau `mail` de
# compose.yaml), et seulement vers les ports du courrier : 465 et 587 (SMTP chiffré), 993 (IMAP chiffré). Le DNS (53)
# est permis pour résoudre le nom du serveur de courrier. Tout le reste est jeté : ni web, ni SSH, ni port 25.
# La chaîne WAQF-MAIL est remplacée d'un seul coup (iptables-restore) : jamais d'instant sans filtre. DOCKER-USER, que
# Docker consulte avant ses propres règles et ne vide jamais, n'est ni vidée ni réécrite : on y ajoute un seul saut.
# DOCKER-USER ne voit que ce qui traverse l'hôte : ce qui vise l'hôte lui-même (SSH, passerelle du pont) passe par INPUT,
# où tout ce qui entre par ce pont est jeté. Le réseau `mail` n'a pas d'IPv6 ; par précaution, tout IPv6 venu de ce pont
# est jeté aussi. L'antivirus (P1-T7c2, option) a de même son pont `waqf-av`, que seul `freshclam` rejoint : HTTPS et DNS, pour
# ses signatures. Le relais d'IA (P6-T11c2, option) a le sien, `waqf-ai`, aux mêmes ports. Ces règles sont posées même sans l'option. Une erreur arrête le script, donc l'unité, donc Docker.
set -euo pipefail

# Dit quels ponts sont filtrés (lu par deploy.sh) ; écrit seulement à la fin, une fois tout posé.
readonly EGRESS=${WAQF_EGRESS:-/run/waqf-egress}
rm -f "$EGRESS"

iptables-restore -w --noflush <<'RULES'
*filter
:WAQF-MAIL - [0:0]
:WAQF-AV - [0:0]
:WAQF-AI - [0:0]
-A WAQF-MAIL -p tcp -m multiport --dports 465,587,993 -j RETURN
-A WAQF-MAIL -p udp --dport 53 -j RETURN
-A WAQF-MAIL -p tcp --dport 53 -j RETURN
-A WAQF-MAIL -j DROP
-A WAQF-AV -p tcp --dport 443 -j RETURN
-A WAQF-AV -p udp --dport 53 -j RETURN
-A WAQF-AV -p tcp --dport 53 -j RETURN
-A WAQF-AV -j DROP
-A WAQF-AI -p tcp --dport 443 -j RETURN
-A WAQF-AI -p udp --dport 53 -j RETURN
-A WAQF-AI -p tcp --dport 53 -j RETURN
-A WAQF-AI -j DROP
COMMIT
RULES
# Au tout premier démarrage, Docker n'a pas encore créé DOCKER-USER : la créer ici ne le gêne pas (il la réutilise).
iptables -w -N DOCKER-USER 2>/dev/null || true
ip6tables -w -N DOCKER-USER 2>/dev/null || true
filter() { # filter <pont> <chaîne>
	iptables -w -C DOCKER-USER -i "$1" -j "$2" 2>/dev/null || iptables -w -I DOCKER-USER -i "$1" -j "$2"
	iptables -w -C INPUT -i "$1" -j DROP 2>/dev/null || iptables -w -I INPUT -i "$1" -j DROP
	ip6tables -w -C DOCKER-USER -i "$1" -j DROP 2>/dev/null || ip6tables -w -I DOCKER-USER -i "$1" -j DROP
	ip6tables -w -C INPUT -i "$1" -j DROP 2>/dev/null || ip6tables -w -I INPUT -i "$1" -j DROP
}
filter waqf-mail WAQF-MAIL
filter waqf-av WAQF-AV
filter waqf-ai WAQF-AI
printf '%s\n' waqf-mail waqf-av waqf-ai >"$EGRESS"
chmod 644 "$EGRESS"
