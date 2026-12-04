# ADR 0011 — Construire l'outil plutôt qu'adopter Chatwoot

- Statut : accepté (2 décembre 2026), par le propriétaire du projet
- Contexte : le rapport de recherche initial recommandait **Chatwoot** auto-hébergé pour l'inbox, les agents et le centre d'aide,
  et de ne développer que la couche IA et la connaissance. Zammad était le plan B. Ce choix n'avait pas été tracé dans un ADR.
- Décision : on construit l'outil complet (inbox, email, widget, centre d'aide, bot, IA) selon les ADR 0001 à 0010. Pas de PoC Chatwoot en parallèle.

## Justification (résumé)
- **Garanties vérifiables sur ce qui ne doit jamais casser** : aucune perte d'email, aucune double réponse, une note interne jamais envoyée,
  les demandes sensibles soumises aux quatre yeux. Ces règles sont écrites dans un cœur pur, prouvé (Kani) et simulé (ADR 0009).
  Dans Chatwoot, elles dépendraient d'un code Ruby/Vue que nous ne maîtrisons pas.
- **Demandes sensibles et sécurité** : checklist, quatre yeux, capacités typées et audit chaîné sont au cœur du besoin. Chez Chatwoot, le journal
  d'audit est réservé à l'édition Enterprise, et le verrouillage « collision » exact restait à valider.
- **Sobriété d'exploitation** : un binaire et PostgreSQL, sans Redis ni Sidekiq. Chatwoot recommande lui-même 4 cœurs et 8 Go avec Redis.
- **Indépendance et réutilisation** : un outil agnostique du cloud et du fournisseur email, publiable en open source pour d'autres associations.
- **Coût assumé** : environ 98 sessions de développement au lieu d'une intégration. Ce coût est accepté par le propriétaire.

## Critère d'arrêt
**Si la phase P1 n'est pas verte (CI et validation du propriétaire) après 30 sessions consacrées à P1, on réévalue Chatwoot**
avant de continuer. La réévaluation compare : le travail restant estimé, les exigences que Chatwoot ne couvre pas (SPEC §9, §3 F-MAIL-OUT-5, audit),
et le coût d'une migration des données déjà produites.

## Conséquences
- (+) Maîtrise totale des invariants, des données et de l'hébergement.
- (−) Délai de 6 à 8 mois avant la bascule ; dépendance à un seul mainteneur au départ (voir PLAN P8-T4).
- Le point de décision de fin de P2 (marche parallèle sans perte) reste en place : un échec y déclenche aussi la réévaluation.
