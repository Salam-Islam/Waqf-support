# ADR 0029 — L'IA lit le sommaire des fiches, choisit, puis écrit

- Statut : accepté (27 décembre 2026, choix du propriétaire entre plusieurs méthodes mesurées ; détails par Claude). Code de base écrit
  (P6-T2b1), pas branché.
- Remplace : ADR 0006 (recherche par mots avant tout RAG vectoriel, Retriever v1 et v2).
- Ajuste : ADR 0018 point 2 (raisonnement : réglable, coupé au départ) et ADR 0025 (taille du profil local).

## Contexte

Pour écrire un brouillon, l'IA doit d'abord trouver la bonne fiche parmi quelques centaines. La recherche par mots (P6-T2a) échoue dès
qu'une personne dit la même chose avec d'autres mots ou dans une autre langue. Essais des 26 au 28 décembre 2026, sur le serveur
d'essai (4 cœurs, sans carte graphique), avec des demandes inventées ; le contenu des fiches d'essai est privé et n'est pas dans ce dépôt.

| Méthode (104 questions) | Bonne fiche parmi les 3 premières |
|---|---|
| **Sommaire des fiches lu par Gemma 4 E4B** | **93 %** |
| EmbeddingGemma, puis choix par le modèle | 90 % |
| EmbeddingGemma seul | 82 % |
| Mots (P6-T2a) | 42 % |

| Rédaction (moyenne par brouillon) | Bonne fiche (sur 67) | S'abstient quand il faut (sur 11) | Temps | Justes (sur 35) |
|---|---|---|---|---|
| Gemma 4 avec réflexion | 61 | 11 | 181 s | 22 |
| **Gemma 4 sans réflexion** | 61 | 10 | 59 s | 24 |
| Nemotron 3.5 Bolt E4B sans réflexion | 62 | 11 | 60 s | 25 |

Les réponses ont été notées à l'aveugle par Claude seul. Écarts de un ou deux : pas de vainqueur entre les deux modèles. Environ sept
brouillons sur dix se gardent tels quels : **la relecture par une personne reste obligatoire**.

## Décision

1. **Un sommaire, une ligne par fiche** : son numéro, son titre et le début de son texte (80 caractères). Le modèle le lit en entier.
   PostgreSQL garde les fiches ; aucun index de vecteurs, aucun service de plus.
2. **Une conversation, deux étapes.** Le modèle rend d'abord les numéros des fiches utiles (cinq au plus, forme imposée, sans réflexion),
   ou aucune : il n'y a alors pas de brouillon. Puis il reçoit le texte des trois premières et écrit, dans le contrat vérifié d'AI §4.
3. **Le début ne change jamais** entre deux demandes : consignes puis sommaire, dans l'ordre de création des fiches, sans date ni valeur
   au hasard. Le serveur du modèle le lit une fois (environ 5 minutes) puis le garde ; un choix prend ensuite environ 13 secondes. Une
   fiche ajoutée va à la fin. Une fiche modifiée ou retirée, ou un sommaire plein, fait relire la suite.
4. **Rien n'est coupé en silence** : une fiche dont la ligne ne tient pas est laissée de côté et comptée ; l'écran le dira.
5. **Réflexion coupée au départ, et réglable**, comme le modèle (ADR 0028, P6-T9c2) : trois fois plus rapide, sans perte mesurée.
6. **Un second essai, un seul**, avec un rappel, quand la réponse est inutilisable pour une raison de forme : illisible (le modèle a parfois
   rendu sa liste de numéros) ou consigne recopiée, mauvaise langue, promesse. Tout autre refus laisse l'agent écrire.
7. **Aucune promesse** (contrôle V12) : une fiche écrite pour « après l'action » dit « nous avons fait… » ; recopiée dans un brouillon,
   c'est faux. Marquer ces fiches pour les écarter : P6-T2b3.
8. **Fiches dépassées écartées avant** : le modèle ne reconnaît pas la consigne la plus récente (6 fois sur 12, et 3 sur 12 avec les dates).
   Une fiche que personne n'a vérifiée depuis le délai réglé n'entre pas au sommaire, et l'équipe en voit le nombre.
9. **Profil local** : 24 000 jetons de contexte au lieu de 8 000 (environ 250 fiches en français, moins en arabe), 3 000 de sortie.

## À faire avant d'allumer

- **Rejouer le banc avec le vrai contrat.** L'essai demandait un texte libre qui cite `[F1]` ; le produit demande un JSON avec des
  extraits exacts. Un schéma imposé à la rédaction a parfois coupé l'arabe : la forme n'est donc imposée qu'au choix.
- **Mesurer la mémoire à 24 000 jetons** : 4,9 Gio mesurés à 16 000, sur un serveur de 7,6 Gio.
- Essayer le choix sans réflexion quand la réflexion est allumée pour la rédaction (réglage du serveur jamais essayé).
- Vérifier que le serveur garde bien le début en mémoire entre deux demandes, et refuse une requête trop longue.

## Conséquences

- La recherche par mots (`store::sources::find`) et son mini jeu doré restent jusqu'à ce que le sommaire soit branché et mesuré, puis partent.
- Limite connue : quelques centaines de fiches. Au-delà, un premier tri par EmbeddingGemma réduit le sommaire (90 % mesurés) ; nouvel ADR.
- Le sommaire est propre à l'organisation, pas à la demande : un modèle externe pourrait le lire, mais l'ADR 0026 continue d'interdire
  d'y envoyer un message.
