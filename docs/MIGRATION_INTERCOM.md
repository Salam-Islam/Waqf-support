# MIGRATION depuis Intercom (Fin)

> **Préalable** : l'accès à Intercom et aux exports est réalisé **par l'équipe de l'association**, avec un jeton API en lecture seule
> créé par un admin Intercom, au moment décidé par l'association. Claude Code écrit les **outils** d'import ; il ne se connecte pas lui-même à Intercom.

## 1. Ce qui se migre et comment

| Donnée | Méthode | Limites connues |
|---|---|---|
| Articles et collections du centre d'aide (toutes langues) | API Articles + Help Center Collections (lecture, pagination) → fichiers JSON → `just import-intercom-articles <dossier>` | Pas d'export dans l'interface ; images à télécharger et réhéberger ; garder `intercom_id` pour les redirections 301 |
| Contacts | Export CSV ou API Contacts (pagination par curseur) → `just import-intercom-contacts` | Contacts fusionnés absents |
| Conversations (historique) | Export de données vers stockage S3 (JSON/JSONL), ou API Conversations | L'API renvoie au plus les 500 dernières parties d'une conversation ; vérifier un échantillon. Pièces jointes à rapatrier |
| Workflow du bot | Export JSON d'un workflow par identifiant (API récente) **ou** recopie manuelle | Conversion **hors du dépôt**, sur le poste qui détient l'export, vers le format JSON du bot (BOT §8), puis import en production bot arrêté (P5-T9) ; `docs/bot-exemple.json` n'est qu'un exemple neutre |
| Macros (réponses enregistrées) | API ou copie manuelle | À relire : beaucoup sont obsolètes |
| Tags, équipes, attributs | Recopie manuelle (petit volume) | |

## 2. Outils à écrire (phase P4)
- `tools/intercom-export` : script **hors application** (binaire séparé de `xtask`), lancé par un humain avec un jeton en variable d'environnement, qui écrit des fichiers JSON locaux. Lecture seule, avec limites de débit respectées.
- `import` (dans l'application, admin) : lit ces fichiers, **valide** chaque objet (parse, don't validate), produit un **rapport** (importés, ignorés, erreurs) et est **idempotent** (relançable sans doublon grâce à `intercom_id`).
- Historique des conversations : importé en lecture seule (statut `closed`, canal d'origine, tag `import-intercom`), sur 24 mois au plus ; le reste est archivé chiffré hors ligne puis supprimé selon la politique de rétention.

## 3. Plan de bascule

| Étape | Durée | Action | Retour arrière |
|---|---|---|---|
| 0. Préparation | P0 à P3 | Développement avec les boîtes de test du propriétaire | — |
| 1. Exports | 1 jour | Exports complets d'Intercom, chiffrés et archivés | — |
| 2. Marche parallèle | 2 à 4 semaines | Copie du flux email de l'association vers le nouvel outil, **envoi désactivé**. Comparaison quotidienne : réception (Message-ID), classification, rendus, délais. Intercom reste la référence. Attention : un transfert ou un BCC casse souvent DKIM/DMARC (faux « suspects ») et les réponses partent d'Intercom, donc le threading ne se compare que sur les messages entrants | Rien à faire |
| 3. Bascule email | 1 jour | Le nouvel outil lit la boîte support et envoie ; Intercom n'est plus branché sur la boîte | Rebrancher Intercom sur la boîte (moins d'une heure) |
| 4. Bascule widget | 1 jour | Remplacer le script Intercom par le nôtre (P3-T2) sur les sites (drapeau de fonctionnalité) ; activer les redirections 301 du centre d'aide | Remettre l'ancien script |
| 5. Observation | 30 jours | Intercom sert à terminer les conversations déjà ouvertes (§3 bis) et à consulter l'historique ; aucune nouvelle conversation n'y arrive | — |
| 6. Fin | — | Résiliation, demande d'effacement des données chez Intercom/Fin | — |

## 3 bis. Conversations en cours au moment de la bascule
- Les conversations **ouvertes dans Intercom** le jour de la bascule email y **restent pendant 30 jours** : les agents les terminent dans Intercom (en lecture et réponse), sans migration.
- Une réponse d'un client à un **ancien email envoyé par Intercom** arrive dans le nouvel outil sans en-tête ni jeton reconnu : elle devient une **nouvelle conversation** (EMAIL §3, étape 4). L'agent peut consulter l'historique dans Intercom pendant la période d'observation.
- Au-delà de 30 jours, l'historique utile est celui importé en lecture seule (§2).

## 4. Critères de passage (go/no-go) de l'étape 2 à 3
- 0 email perdu sur 14 jours consécutifs (comparaison des `Message-ID`).
- Classification et rattachement des messages entrants identiques ou meilleurs sur 98 % des conversations ; écarts tous expliqués.
- Restauration de sauvegarde réussie dans le mois.
- Test d'intrusion du staging réalisé ; aucune vulnérabilité haute ouverte.
- Tous les agents se sont connectés (passkeys) et ont traité au moins 5 conversations en staging.
