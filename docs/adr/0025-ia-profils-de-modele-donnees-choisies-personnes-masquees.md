# ADR 0025 — IA : profils de modèle, données choisies, personnes masquées

- Statut : accepté (24 décembre 2026, direction donnée par le propriétaire ; détails par Claude). Aucun code encore. §2 remplacé en partie par l'ADR 0026 pour un profil externe. Taille du profil local : ADR 0029. §1 et « Avant d'allumer », point 4 (clé en fichier secret), remplacés en partie par l'ADR 0031 : modèle, adresse et clé se règlent à l'écran.
- Remplace : dans l'ADR 0006, « articles entiers » comme seule forme et « 25 000 tokens ». Complète l'ADR 0018 (un port, un adaptateur).
- Inchangé : aucun outil, vérifications V1 à V10 (ADR 0005), pas de recherche vectorielle, IA éteinte par défaut, un humain relit et envoie.

## Contexte

Demande du propriétaire (24 déc. 2026) : rester simple et modulaire ; chez nous, un petit modèle local qui ne reçoit que l'essentiel ;
pouvoir demain mettre une clé d'API, envoyer beaucoup plus à un plus gros modèle, et **choisir quelles données** partent ; ne jamais envoyer
email, téléphone ni prénom, mais des repères (« prénom femme », « prénom homme »), remplacés par les vraies valeurs dans la réponse reçue.

Aujourd'hui, les tailles sont des constantes faites pour le modèle local (8 000 jetons en tout, environ 4 000 en entrée), une seule source
de données est lue (réponses de la bibliothèque), et le masquage écrit `[NOM_1]` sans distinguer les personnes.

## Décision

Trois pièces indépendantes, chacune remplaçable sans toucher aux autres.

### 1. Le profil : quel modèle

Un profil = nom, adresse, nom du modèle, fichier de la clé, raisonnement, taille du contexte, sortie et délai au plus, `local` ou `externe`.
Les profils se déclarent dans la configuration du serveur ; un profil par défaut, `local`. L'écran ne fait que **choisir** parmi eux (D20,
propriétaire, avec sa clé) : ni adresse ni clé d'API ne se saisissent dans l'application, sinon un compte volé enverrait les données
ailleurs. Les constantes actuelles deviennent les valeurs du profil local ; `domain::limits` garde un plafond absolu.

### 2. Le choix des données : ce qui part

Une liste fermée de données, réglée **par profil** (même droit D20). La valeur de départ est l'essentiel, quel que soit le profil :

| Donnée | Départ | Peut s'élargir à |
|---|---|---|
| Réponses de la bibliothèque, publiques et actives | les 5 plus utiles | toutes, si elles tiennent |
| Articles du centre d'aide, en ligne | **sections utiles**, entières | articles entiers, puis tout le centre d'aide |
| Bulletins actifs | oui | |
| Dernier message de la personne, masqué | oui | toute la conversation, masquée |
| Langue, produit, version de l'application | oui | |

Jamais, quel que soit le profil, et sans réglage pour l'autoriser : notes internes, pièces jointes, adresses, en-têtes d'email, fiche du contact,
autres demandes, journal d'audit, comptes de l'équipe, copie de la base. Une donnée non listée ne peut pas partir : le type fermé ne la connaît pas.

Une section d'article se découpe seulement aux titres (niveaux 2 et 3), entière ou pas du tout, avec le titre de l'article, son
introduction et la mention « extrait ». Un encadré d'avertissement situé hors de la section l'accompagne ; s'il ne tient pas, l'article
est écarté. Un article qui tient est donné en entier. Ce qui ne tient pas dans le contexte du profil est écarté, jamais coupé.

### 3. Le masque : les personnes

Le masquage est le même pour tous les profils et ne se désactive pas.

- Une personne devient `[FEMME_1]`, `[HOMME_1]` ou `[PERSONNE_1]`. Le genre vient seulement de ce qui est **écrit** : « Mme », « M. », « sœur »,
  « الأخت », « السيد »… Jamais deviné d'après le prénom : beaucoup sont mixtes ou inconnus d'une liste, et une erreur donnerait « Chère
  Madame » à un homme. Sans indice : `[PERSONNE_1]`, et le modèle a pour consigne une tournure neutre.
- La même personne garde le même repère dans toute la conversation. Email, téléphone, adresse, IP, IBAN, liens et mots de passe
  gardent leurs repères actuels.
- La correspondance reste en mémoire sur notre serveur, le temps de l'appel : ni envoyée, ni gardée en base, ni journalisée.
- Au retour, nos vraies valeurs remplacent les repères **dans le brouillon montré à l'agent**. Un repère inventé par le modèle ou mal recopié
  bloque le brouillon (nouvelle vérification V11). `[SECRET_n]` n'est jamais remis. V9 se juge avant la remise des valeurs.

### Avant d'allumer un profil externe

Le masquage réduit les données personnelles, il ne les supprime pas : un prénom cité sans indice (« j'ai vu Karim ») peut passer (AI §5). Donc :
1. registre des traitements, AIPD et contrat du fournisseur (SECURITY §7), et accord du propriétaire ;
2. le bac à sable (P6-T7) montre **le texte exact** qui partirait, avec le profil et les données choisis ;
3. le taux de noms oubliés est mesuré sur des messages fictifs (FR, AR, EN), et le propriétaire voit ce chiffre avant de décider ;
4. https et clé en fichier secret, déjà imposés par l'adaptateur ; budget en jetons d'entrée comme de sortie, car ils coûtent de l'argent.

## Écarté

- Envoyer la base ou un accès à la base : contraire à « aucun outil » et au choix des données.
- Un module par fournisseur : le format commun suffit (ADR 0018).
- Une liste de prénoms par genre : fausse trop souvent, surtout en arabe translittéré.
- Faire masquer le texte par le petit modèle avant l'envoi au gros : à reprendre si la mesure du point 3 est mauvaise ; environ 100 s de plus par demande.

## Conséquences

- Passer du petit au gros modèle : une section de configuration, un choix à l'écran, puis le jeu d'évaluation (P6-T6). Aucun code.
- Un petit modèle ne lit que des extraits : il s'abstiendra parfois. À revoir si Hit@5 < 0,90 (P6-T6).
- Les tailles viennent d'estimations, à comparer aux jetons comptés par le modèle au branchement (P6-T5).
