# ADR 0020 — Rôles et droits : quatre rôles emboîtés, droits en plus, propriétaires nommés par le serveur

- Statut : accepté (17 décembre 2026, validé par le propriétaire, décisions R1 à R8). Complète l'ADR 0008 (passkeys et capacités typées),
  qui reste en vigueur. Remplace, dans BOT §10 et SPEC §0, le rôle `kb_editor` et la délégation prévue par l'ancienne tâche P5-T13.
- Contexte : le code connaît quatre rôles fixes (`admin`, `agent`, `kb_editor`, `viewer`) et six capacités. Tous les administrateurs sont
  égaux : un administrateur dont le compte est volé peut écarter tous les autres. `kb_editor` réunit en un bloc le bot, les articles et les
  bulletins, et modifier y vaut publier. Rien ne permet de confier le bot seul à une personne, ni de lui donner une durée. Le propriétaire a
  demandé (15 déc. 2026) une gestion des droits « comme Intercom, mais plus simple », avec des rôles par défaut et des droits qu'on donne ou
  qu'on retire. Intercom, Zendesk, Chatwoot et Zammad ont été lus le 15 décembre.

## Décision

1. **Un rôle par personne, quatre rôles emboîtés** : Observateur (`viewer`), Agent de support (`agent`), Administrateur (`admin`),
   Propriétaire (`owner`, nouveau, deux ou trois personnes). Chaque rôle peut tout ce que peut le précédent (R1).
2. **Liste fermée de 24 droits** (D1 à D24, SPEC §0), écrite dans le code et **calculée** par une seule fonction pure de `domain` à partir du
   rôle et des droits en plus, jamais copiée sur la personne. Test exhaustif 4 rôles × 256 combinaisons × 24 droits.
3. **Huit droits en plus**, cochables sur un agent seulement : D10 modifier le bot, D11 le mettre en ligne (exige D10), D12 le relancer,
   D13 modifier le centre d'aide, D14 le publier (exige D13), D5 macros partagées, D6 catalogue des étiquettes, D24 réponse groupée. D11 et D12
   portent une date de fin facultative (1 à 90 jours). Deux raccourcis d'écran : Responsable du bot (D10, D11), Rédacteur du centre d'aide
   (D13, D14). `kb_editor` disparaît : ses titulaires deviennent agents avec D10, D11, D13, D14 (R2). Modifier ne permet jamais de mettre en
   ligne (R3). L'administrateur a d'office tous les droits de contenu (R4).
4. **On ne donne que ce qu'on a** : l'administrateur gère les agents et les observateurs, seul le propriétaire gère les administrateurs (R5) ;
   personne ne change ses propres droits. Données d'une personne (RGPD) : administrateur avec clé d'accès ; export complet : propriétaire seul
   (R6).
5. **Propriétaires nommés et retirés seulement par une commande du serveur**, journalisée, annoncée aux autres propriétaires, qui refuse de
   retirer le dernier (R8). C'est aussi la porte du premier compte et de la reprise d'un propriétaire qui a perdu ses clés.
6. **Garde-fous G1 à G13** (SECURITY §4), dont l'annonce de chaque changement à toute l'administration, le blocage après un changement de compte étendu à tout
   geste à clé et au droit coché (depuis le 30 déc. 2026, une option éteinte par défaut, décision du propriétaire : SECURITY §4bis), et la page « Qui peut quoi » pour la revue trimestrielle.
7. **Reportés** (R7) : rôles sur mesure, conversations réservées à une équipe ou à l'assigné, droits par langue, double rôle.
   **Révisé le 30 déc. 2026** (P2-T39, accord du propriétaire sur maquette) : les quatre rôles restent, sans rôle nouveau, mais le propriétaire règle
   14 droits de l'agent et de l'administrateur dans un tableau (SPEC F-RBAC-6). Le point 3 et « Retirer des droits à un rôle », ci-dessous, ne valent
   donc plus tels quels : l'exception n'est pas cachée, le tableau montré à l'écran est celui qui s'applique. Au départ, l'agent a en plus D5, D6, D10, D13 et D23.

## Conséquences

- Nouvelle tâche P5-T14 (cinq lots), dont les trois premiers précèdent P5-T3c ; P5-T13 y est absorbée (la délégation devient D11 et D12 en
  droits en plus, avec date de fin).
- Base : valeur `owner`, table `agent_grants`, conversion des comptes `kb_editor` ; `kb_editor` reste dans le type PostgreSQL mais n'est plus
  attribuable.
- Trois points fins tranchés avec le modèle : la réponse groupée est réservée à l'administrateur sauf droit coché (F-BULLETIN-3 la donnait à
  tout agent), l'observateur n'ouvre pas les pièces jointes, la relance du bot peut être confiée à un agent (sauf après un arrêt pour
  « compte à risque »).
- Ajouter un droit plus tard coûte une ligne de la liste et une ligne du test exhaustif, sans refaire le modèle.

## Options écartées

- **Rôles sur mesure** (Intercom, plus de soixante-dix cases) : première source d'erreur pour une équipe de bénévoles.
- **Plusieurs rôles par personne** (Zammad) : le cumul rend la question « qui peut quoi ? » difficile à lire.
- **Propriétaire unique** (Zendesk) : un seul compte perdu bloque tout ; ici deux ou trois, avec un avertissement s'il n'en reste qu'un.
- **Nommer un propriétaire dans l'application avec un délai de 48 heures annulable** : plus confortable, plus de code, et un compte volé reste
  une porte d'entrée.
- **Retirer des droits à un rôle** : chaque exception cachée rend le tableau faux ; on donne le rôle du dessous et on coche ce qu'il faut.
