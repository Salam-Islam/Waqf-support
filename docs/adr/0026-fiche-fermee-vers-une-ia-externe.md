# ADR 0026 — Vers une IA externe : une fiche à choix fermés, jamais le message

- Statut : accepté (24 décembre 2026, choix du propriétaire sur une carte ; détails par Claude). Aucun code encore.
- Remplace en partie : l'ADR 0025 §2 (« dernier message masqué », « toute la conversation, masquée ») **pour un profil externe seulement**.
- Inchangé : profils, masque, liste de ce qui ne part jamais, préalables à un profil externe. Le modèle local reçoit toujours le message masqué.

## Contexte

Aucun détecteur ne trouve tous les noms : le meilleur essai en oublie 1 sur 741, sur des messages fictifs faciles (AI §5). Le propriétaire
a jugé 46 sur 48 insuffisant. Tant qu'un texte libre part, un nom finira par partir.

## Décision

1. Le modèle **local** lit le message masqué et remplit une fiche : sujet, produit, langue, version, étapes déjà essayées. Chaque champ
   vient d'une liste fermée tenue par nous ; la version a un format strict.
2. Le code la relit : une valeur hors liste, un champ en trop ou une fiche illisible, et **rien ne part**. Le type n'a **aucun champ de texte
   libre** : un nom oublié n'a pas de place où passer.
3. Seuls partent la fiche, nos consignes et nos textes publics choisis (réponses, articles, bulletins). Jamais le message, même masqué.
4. La réponse revient sans personne nommée ; la formule d'appel et le nom sont ajoutés chez nous.
5. Un sujet « autre », ou une fiche refusée : modèle local ou agent.

## Conséquences

- Le détecteur de noms (P6-T9e3, environ 5 Go) n'est plus nécessaire pour allumer un profil externe. Il ne servirait que si le
  propriétaire rouvrait l'envoi de texte masqué, par un nouvel ADR.
- Un détail absent des listes est perdu : la réponse peut être plus générale. À mesurer avec le jeu d'évaluation (P6-T6).
- Le petit modèle peut choisir un mauvais sujet : l'agent relit toujours le brouillon, à côté du vrai message.
- La fiche reste liée à une demande chez nous : registre, AIPD et accord du propriétaire restent exigés.
- Le prix en temps : une lecture par le modèle local avant l'appel externe, à mesurer.

## Écarté

- Envoyer le texte masqué par deux détecteurs : plus précis, mais un nom passerait de temps en temps.
- Une reformulation libre par le modèle local : il peut y recopier un nom.
