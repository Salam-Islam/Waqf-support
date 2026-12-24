# MIGRATION depuis Intercom (Fin)

> **Préalable** : l'accès à Intercom et aux exports est réalisé **par l'équipe de l'association**, avec un jeton API en lecture seule
> créé par un admin Intercom, au moment décidé par l'association. Claude Code écrit les **outils** d'import ; il ne se connecte pas lui-même à Intercom.

## 1. Ce qui se migre et comment

| Donnée | Méthode | Limites connues |
|---|---|---|
| Articles et collections du centre d'aide (toutes langues) | API Articles + Help Center Collections (lecture, pagination) → fichiers convertis hors du dépôt → import (P4-T3a) | Pas d'export dans l'interface ; images à télécharger et réhéberger ; garder `intercom_id` pour les redirections 301 |
| Contacts | Pas d'import (24 déc. 2026) : une fiche se crée au premier message reçu | — |
| Conversations (historique) | Par défaut, pas d'import : consultation dans l'ancien outil pendant l'observation. Sinon, accord écrit et décision du propriétaire d'abord | L'API renvoie au plus les 500 dernières parties d'une conversation ; pièces jointes à rapatrier |
| Workflow du bot | Export JSON d'un workflow par identifiant (API récente) **ou** recopie manuelle | Conversion **hors du dépôt**, sur le poste qui détient l'export, vers le format JSON du bot (BOT §8), puis import en production bot arrêté (P5-T9) ; `docs/bot-exemple.json` n'est qu'un exemple neutre |
| Macros (réponses enregistrées) | Conversion hors du dépôt, puis import en brouillon (P4-T3c) | À relire : beaucoup sont obsolètes |
| Tags, équipes, attributs | Recopie manuelle (petit volume) | |

## 2. Outils à écrire (phase P4)
- **Export et conversion** : hors du dépôt, sur le poste qui détient le contenu, lancés par une personne de l'association. Lecture seule ; le jeton est lu dans un fichier protégé, jamais dans une variable d'environnement ni en argument.
- **Import** (commande du serveur) : lit le fichier converti, **valide** chaque objet (parse, don't validate), produit un **rapport** (importés, ignorés, erreurs) et est **idempotent** (relançable sans doublon grâce à l'ancien identifiant). Tout arrive en brouillon. Essayé sur un jeu inventé.
- **Historique des conversations** : aucun outil prévu. S'il est décidé un jour : lecture seule, 24 mois au plus.

## 3. Plan de bascule

| Étape | Durée | Action | Retour arrière |
|---|---|---|---|
| 0. Préparation | P0 à P3 | Développement avec les boîtes de test du propriétaire | — |
| 1. Exports | 1 jour | Exports complets d'Intercom, chiffrés et archivés | — |
| 2. Marche parallèle | 2 à 4 semaines | Copie du flux email de l'association vers le nouvel outil, **envoi désactivé**. Comparaison quotidienne : réception (Message-ID), classification, rendus, délais. Intercom reste la référence. Attention : un transfert ou un BCC casse souvent DKIM/DMARC (faux « suspects ») et les réponses partent d'Intercom, donc le threading ne se compare que sur les messages entrants | Rien à faire |
| 3. Bascule email | 1 jour | Le nouvel outil lit la boîte support et envoie ; Intercom n'est plus branché sur la boîte | Rebrancher Intercom sur la boîte (moins d'une heure) |
| 4. Bascule widget | 1 jour | Remplacer le script Intercom par `<waqf-support>` sur les sites (drapeau de fonctionnalité) ; activer les redirections 301 du centre d'aide | Remettre l'ancien script |
| 5. Observation | 30 jours | Intercom sert à terminer les conversations déjà ouvertes (§3 bis) et à consulter l'historique ; aucune nouvelle conversation n'y arrive | — |
| 6. Fin | — | Résiliation, demande d'effacement des données chez Intercom/Fin | — |

## 3 bis. Conversations en cours au moment de la bascule
- Les conversations **ouvertes dans Intercom** le jour de la bascule email y **restent pendant 30 jours** : les agents les terminent dans Intercom (en lecture et réponse), sans migration.
- Une réponse d'un client à un **ancien email envoyé par Intercom** arrive dans le nouvel outil sans en-tête ni jeton reconnu : elle devient une **nouvelle conversation** (EMAIL §3, étape 4). L'agent peut consulter l'historique dans Intercom pendant la période d'observation.
- Au-delà de 30 jours, l'historique reste dans l'archive chiffrée de l'étape 1, sauf décision d'import (§2).

## 4. Critères de passage (go/no-go) de l'étape 2 à 3
- 0 email perdu sur 14 jours consécutifs (comparaison des `Message-ID`).
- Classification et rattachement des messages entrants identiques ou meilleurs sur 98 % des conversations ; écarts tous expliqués.
- Restauration de sauvegarde réussie dans le mois.
- Test d'intrusion du staging réalisé ; aucune vulnérabilité haute ouverte.
- Tous les agents se sont connectés (passkeys) et ont traité au moins 5 conversations en staging.
