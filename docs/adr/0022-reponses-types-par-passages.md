# ADR 0022 — Réponses types multilingues : langue d'origine réglable, traduction par passages, titre par langue

- Statut : accepté (21 décembre 2026, validé par le propriétaire). Version 2 : le propriétaire a choisi le titre par langue et demandé que la langue d'origine se
  règle (20 déc., 23 h 16 Paris : « pour le moment en français ; si quelqu'un veut la mettre en anglais ou autre, il doit pouvoir le
  faire »). Complète l'ADR 0016 (textes figés à la mise en ligne du bot). Modifie F-MACRO-3 (repli) ; F-MACRO-1, 2 et 4 restent en vigueur.
- Contexte : la bibliothèque de réponses (P1-T12, migration 0037) garde des révisions immuables par langue. Le français y est l'original
  obligatoire : une traduction note la révision du français qu'elle traduit (`source_fr_revision`), et toute la langue passe « à revoir »
  dès que le français change, même pour une virgule, sans dire quoi relire. La maquette validée (CIBLE §8, écrans 08 et 10) demande
  l'original écrit une fois, la traduction « par passage », un titre par langue, et une ligne par réponse avec ses langues dans la liste
  d'insertion. Les macros réelles d'Intercom (analyse du 8 déc.) comptent 93 sujets en trois langues, dont 16 déjà divergents : c'est le
  défaut à éviter.

## Décision

1. **Chaque réponse a sa langue d'origine.** Une nouvelle réponse prend la **langue d'origine de l'équipe** (réglage d'administration,
   français au départ), et la personne qui la crée peut en choisir une autre. Les réponses existantes gardent le français. Les autres
   langues sont des traductions de l'original, quelle que soit sa langue.
2. **Changer l'original d'une réponse** est un geste de qui peut la modifier : une traduction à jour devient l'original. Les traductions
   qui étaient entièrement à jour restent à jour (elles disaient la même chose que l'ancien original au moment du changement) ; les autres
   passent entièrement « à revoir ». Le geste est journalisé. Changer le réglage de l'équipe ne touche aucune réponse existante.
3. **Un passage = un paragraphe** : les blocs séparés par une ligne vide, pour le texte commun et pour le texte d'email, au plus
   `limits::RESPONSE_PASSAGES_MAX` (20) par texte. Le texte reste stocké entier : insertion, rendu, variables, liens et copie dans une
   version du bot ne changent pas.
4. **Chaque passage traduit garde le texte du passage de l'original qu'il traduit**, tel qu'il était quand une personne l'a écrit ou
   validé. Les révisions écrites avant la migration le déduisent de leur révision source : aucune donnée réécrite.
5. **L'état d'un passage n'est jamais écrit, il est déduit** par une fonction pure de `domain` : **à jour** (son passage source existe
   encore tel quel dans l'original), **à revoir** (il a changé : l'écran montre l'ancien et le nouveau texte de l'original), **à traduire**
   (passage nouveau, sans traduction). Une langue est « validée » quand tous ses passages sont à jour. Un état déduit ne peut pas mentir après
   un retour arrière, une écriture concurrente ou un changement d'original.
6. **Valider ou corriger un passage écrit une nouvelle révision immuable** de la langue, où seul ce passage change de source. Conflit :
   refus si la langue a changé depuis la lecture, comme aujourd'hui. Droits : les mêmes qu'aujourd'hui pour modifier la réponse.
7. **Titre par langue, facultatif** (absent = le titre de l'original). La palette et la barre de parole cherchent dans **tous** les titres :
   un titre tapé en français ou en arabe trouve la réponse, qui s'insère ensuite dans la langue du contact. Chaque agent voit le titre dans
   la langue de son interface s'il existe, sinon celui de l'original, avec le code de sa langue.
8. **Insertion** : une ligne par réponse ; langue choisie d'office : celle du contact, sinon l'anglais, sinon **la langue d'origine de la
   réponse** (F-MACRO-3 disait « le français »). L'agent peut en prendre une autre (← →). Une langue pas encore validée s'insère quand même,
   en proposition, avec la mention « pas encore validée » (CIBLE §15, point 3). **Bot** : règle de mise en ligne inchangée (texte présent
   dans chaque langue servie ; un passage à revoir ou à traduire reste un conseil, F-BOT-3).
9. **Hors de cette décision**, chacun avec sa tâche ou son ADR : traduction ou « premier jet » par l'IA (décision de sécurité d'abord,
   CIBLE §15 point 3) ; dictée (ADR 0021) ; fichiers joints à une réponse type (après P1-T7d) ; langue d'origine par agent.

## Scénarios vérifiés

| Situation | Ce qui se passe |
|---|---|
| Aujourd'hui, tout est en français | Rien ne change pour les réponses existantes. |
| On corrige le 2e paragraphe d'une réponse | Seul le 2e paragraphe de chaque traduction passe « à revoir », avec l'ancien et le nouveau texte. |
| On ajoute un paragraphe | Il apparaît « à traduire » dans chaque langue ; le reste garde son état. |
| Un collègue anglophone rejoint l'équipe | Son interface est en anglais ; il voit les titres anglais quand ils existent, sinon les titres français marqués FR ; il trouve toutes les réponses en tapant en anglais ou en français. |
| Il écrit une réponse nouvelle | Il choisit l'anglais comme original ; les autres la traduisent paragraphe par paragraphe. |
| Il reprend une réponse française | Il peut faire de l'anglais l'original, si la traduction anglaise est à jour. |
| L'équipe passe le réglage en anglais | Seules les nouvelles réponses partent de l'anglais ; rien n'est converti. |
| Contact dans une langue absente (allemand) | Anglais, sinon la langue d'origine de la réponse, avec l'avertissement de repli. |
| Agent tape un titre en arabe | La réponse est trouvée et s'insère dans la langue du contact. |
| On revient à un ancien texte de l'original | Les traductions faites sur ce texte redeviennent à jour d'elles-mêmes. |
| Deux personnes valident en même temps | La seconde est refusée et relit, comme aujourd'hui. |
| Bot en ligne | Il garde ses textes figés jusqu'à la prochaine mise en ligne (ADR 0016). |

## Options écartées

- **Français obligatoire comme original** (version 1 de cet ADR) : écarté à la demande du propriétaire.
- **Une table d'un passage par ligne** : plus de jointures, et tout ce qui lit le texte entier devrait le recomposer.
- **Une empreinte (hash) du passage source** au lieu de son texte : une dépendance de hachage dans `domain`, et l'agent ne verrait pas ce qui
  a changé dans l'original.
- **Un état « validé » écrit par passage** : il deviendrait faux dès que l'original change.
- **Convertir toutes les réponses quand le réglage de l'équipe change** : réécriture de masse et traductions faussement « à jour ».

## Conséquences

- Migration (numéro pris au moment du lot) : `responses.source_lang` (défaut `fr`), la révision traduite ne nomme plus le français
  (`source_revision` dans la langue d'origine), textes des passages sources et titre facultatif sur les révisions, réglage de l'équipe.
  Données existantes : toutes d'origine française, rien de réécrit. DATA_MODEL, SCHEMAS et SPEC (F-MACRO-3 modifiée, F-MACRO-5 et 6
  nouvelles, critères AC à ajouter) mis à jour avec le code.
- Découpage de P1-T21f : **T21f1** liste d'insertion (écran 08 : langues de chaque réponse, choix de la langue, mention), sans changement
  de schéma ; **T21f2** langue d'origine par réponse et réglage de l'équipe ; **T21f3** passages dans `domain` et `store` (découpage, état
  déduit, propriétés) ; **T21f4** fiche d'une réponse (écran 10 : original une fois, passages face à face, valider ou corriger, changer
  l'original, ajouter une langue) ; **T21f5** titre par langue et recherche dans tous les titres.
