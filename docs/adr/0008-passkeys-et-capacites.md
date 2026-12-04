# ADR 0008 — Passkeys uniquement et autorisation par capacités typées

- Statut : accepté
- Authentification :
  - passkeys (WebAuthn) : au moins une obligatoire par agent, une 2ᵉ fortement recommandée (rappel à chaque connexion tant qu'elle manque ; révisé le 2 décembre 2026) ;
  - 10 codes de récupération aléatoires, hachés en SHA-256 (révisé le 2 décembre 2026, voir SECURITY §3) ;
  - aucun mot de passe.
- Autorisation :
  - chaque commande sensible exige une capacité (`CanReply`, `CanResolveSensitive`…) ;
  - les constructeurs des capacités sont privés au module `authz` ;
  - le compilateur empêche d'oublier une vérification.
- Conséquence : résistance au phishing, et une matrice des permissions testée de façon exhaustive.
