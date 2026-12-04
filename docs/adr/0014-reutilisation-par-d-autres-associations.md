# ADR 0014 — Réutilisation par d'autres associations

- Statut : accepté (2 décembre 2026, validé par le propriétaire)
- Contexte : l'outil est construit pour le support de l'association, mais le propriétaire veut qu'il puisse servir à d'autres associations,
  en particulier musulmanes. Rien n'est encore en production : c'est le bon moment pour éviter de coder le nom de l'association en dur,
  sans pour autant construire une plateforme générique que personne n'a encore demandée.

## Décision

1. **Une seule organisation par instance.** L'association utilise sa propre instance ; une autre association (ou entreprise) qui veut l'outil
   récupère le code et l'installe sur sa propre instance, avec sa base de données et ses secrets (précision du propriétaire, 2 décembre 2026).
   Pas de multi-tenant : aucune notion d'« organisation » dans le schéma, aucune colonne `tenant_id`. Une fuite de données d'une organisation
   vers une autre devient impossible par construction, et chacune reste seule responsable de ses données (RGPD plus simple).
   Le code reste donc **aussi agnostique que possible** : tout ce qui distingue une organisation d'une autre est dans sa configuration.
2. **Rien de spécifique à l'association dans le code.** Nom, logo, couleurs, domaine, adresses email, textes, signatures et règles du bot
   vont dans la configuration ou dans le contenu (base, fichiers de traduction), pas dans le code Rust ni dans les gabarits.
   Points concrets déjà repérés :
   - le préfixe `WS-` des numéros de conversation (P0-T2b) est codé en dur : il devient un réglage de `config.toml`
     (1 à 5 lettres majuscules ASCII, validé au démarrage, `WS` dans la configuration de Waqf Support), **avant** qu'une donnée réelle n'existe
     (tâche P0-T2d, après P0-T3) ;
   - les langues des agents sont un `CHECK` SQL (`fr`, `ar`, `en`) : ajouter une langue devrait ne demander qu'un fichier de traduction.
     À revoir quand une 4ᵉ langue d'interface arrive (pas avant).
3. **Garde-fous IA en paquets de règles configurables.** Le paquet « association musulmane » (ni horaire de prière, ni avis religieux,
   sujets sensibles toujours confiés à un humain, AI.md) est activé par défaut : il est utile à toute association musulmane.
   Un paquet ne peut qu'ajouter des interdits ; le socle (aucun outil qui agit, pas de ticket brut dans le contexte, ADR 0005) ne se désactive pas.
4. **L'IA reste optionnelle.** L'outil est complet sans IA. Chaque association apporte sa clé et choisit son fournisseur (une option UE au moins).
5. **Installation et mises à jour simples** pour des bénévoles non techniques : une commande, sauvegarde automatique avant chaque migration,
   documentation d'exploitation en français (OPERATIONS.md).
6. **Intégrations propres à l'association** (comptes des mosquées, application mobile, back-office) : adaptateurs optionnels derrière un port,
   activés par configuration, jamais dans `domain` ni dans le parcours par défaut.
7. **Licence** : AGPL-3.0 proposée (ADR 0010, en attente de l'association), pour que les améliorations restent ouvertes à toutes les associations.
   Dépôt public plus tard, sur décision du propriétaire.

## Ce que cet ADR n'autorise pas

- Construire une interface d'administration multi-associations, un système de thèmes ou de plugins avant qu'une deuxième association le demande.
- Ralentir P0 ou P1 : la seule règle immédiate est « rien en dur » ; chaque tâche l'applique à ce qu'elle touche.

## Conséquences

- Relecture des PR : un nom, un domaine, une adresse ou un texte propre à l'association dans le code est un défaut à corriger (sauf tests et fixtures).
- La configuration grossit : chaque nouveau réglage est validé au démarrage (clé inconnue ou valeur invalide = refus de démarrer, comme en P0-T7a).
- Une deuxième association pourra installer l'outil sans modifier le code ; ses données ne croisent jamais celles d'une autre.
