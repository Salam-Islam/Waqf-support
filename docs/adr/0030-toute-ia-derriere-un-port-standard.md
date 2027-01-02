# ADR 0030 — Toute IA se branche par un format standard, où qu'elle tourne

- Statut : accepté (30 décembre 2026, règle du propriétaire ; détails par Claude). Étend l'ADR 0018, écrit pour le texte, à toute fonction d'IA.
- Inchangé : aucun outil qui agit (ADR 0005), masquage et données choisies (ADR 0025), fiche seule vers un tiers (ADR 0026), réglage à
  l'écran (ADR 0028), pas de recherche vectorielle (ADR 0029), IA éteinte par défaut.

## Contexte

Règle du propriétaire : « Peu importe où ça se situe, si c'est de l'IA, on communique avec un standard qui permet de connecter cette IA, que ce
soit à un modèle local ou externe, toujours. Ça, c'est un impératif. » Il cite la voix en texte, les modèles de GPT ou d'autres, et un serveur à part.

## Décision

1. **Un port par fonction, un format standard par port.** Le reste du code ne connaît que le port. Un modèle ne se charge jamais dans
   l'application : on l'appelle par le réseau, même s'il tourne à côté.

   | Fonction | Format | État |
   |---|---|---|
   | Texte (brouillon, traduction, résumé, tri) | `POST {base}/chat/completions` d'OpenAI | Existe (`ai::openai`) |
   | Voix en texte | `POST {base}/audio/transcriptions` d'OpenAI | Existe (`ai::speech`, ADR 0021) |
   | Recherche par le sens | `POST {base}/embeddings` d'OpenAI | Écartée (ADR 0029) ; ce format si elle revient |
   | Détecteur de données personnelles | Aucun standard connu : notre port `ai::detector::Detector` | Port seul, sans détecteur réel |
   | Nouvelle fonction | Le format que servent à la fois des serveurs libres et des API ; sinon notre port, raison dans un ADR | |

2. **Trois places, un seul code** : sur le serveur de l'application, sur un serveur dédié de l'organisation, chez un tiers. Passer de
   l'une à l'autre est un réglage : adresse, nom du modèle, clé éventuelle, délai, et les petites différences entre serveurs. Aucun `if` par
   fournisseur : une différence est un réglage nommé d'après ce qu'elle change (comme `Thinking`), avec un test.
3. **Un modèle par fonction** : la voix peut rester locale pendant que le texte part vers une API, et l'inverse.
4. **Le lieu décide des données, pas du code.** Un serveur dédié compte comme « chez nous » s'il est à l'organisation **et** joint par un réseau
   privé chiffré (tunnel) ; toute autre adresse est un tiers. Ce qui part vers un tiers suit les ADR 0025 et 0026.
5. **Exception : ce qui masque reste chez nous.** Le détecteur lit le texte avant qu'il soit propre : serveur de l'application ou serveur dédié, jamais un tiers.
6. **Preuve** : chaque adaptateur a un faux serveur au même format dans ses tests, et un essai montre que changer d'adresse suffit.

## Conséquences

- Pouvoir brancher n'est pas allumer : un tiers attend toujours registre, AIPD, contrat et accord du propriétaire (SECURITY §7).
- « Compatible » n'est jamais parfait : les écarts connus et ceux du code d'aujourd'hui sont dans AI §1 bis, les corrections dans PLAN P6-T11.
- Le filtre réseau du serveur ferme la sortie vers les modèles : ouvrir une destination est une étape de l'installation, pour cette adresse seule.

## Écarté

- Une bibliothèque par fournisseur : dépendances en plus, et le code finit par suivre un fournisseur.
- Un intermédiaire (LiteLLM ou autre) dans la pile : un service de plus à tenir. Une organisation peut en mettre un : il parle le même format.
