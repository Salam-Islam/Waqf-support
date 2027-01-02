# ADR 0021 — Voix : l'agent propose, la personne déclenche, la transcription se branche

- Statut : **accepté** (2 janvier 2027 ; étude du 18 décembre 2026, écrite ici le 30). Codé par P1-T25d, éteint au départ, modèle du serveur seulement.
- Le numéro était réservé et déjà cité (PLAN P1-T21, `docs/design/`, `domain::parole`).

## Contexte

Le propriétaire veut dicter des ordres et du texte. L'étude ne prévoyait que whisper.cpp sur notre serveur et « jamais l'audio dehors ». Le 30 décembre,
il demande de pouvoir brancher aussi une API ou un serveur dédié.
Mesure du 18 décembre sur le VPS d'essai (4 cœurs, sans carte graphique, voix de synthèse) : Whisper small, 0,4 Go, 1 à 2 s par phrase, 15 commandes
sur 20 parfaites. Vraies voix, bruit et arabe parlé : non mesurés.

## Décision

1. **Aucun outil.** La voix donne un texte, lu par l'interpréteur sans IA (`domain::parole`) ou mis dans le champ que la personne a choisi. Il en
   sort une proposition, jamais un effet.
2. **La personne déclenche**, par la même route que le clic (session, droit, audit). Envoyer et mettre en ligne : clavier ou souris.
3. **Appuyer pour parler.** Pas d'écoute permanente ni de mot de réveil, témoin visible, 15 s au plus. Jamais la dictée du navigateur, qui
   peut envoyer la voix à son éditeur sans passer par nos réglages. Tout reste faisable au clavier.
4. **Transcription derrière un port** `ai::speech::Transcriber`, un seul adaptateur : `POST {base}/audio/transcriptions`. Départ : whisper.cpp local.
5. **L'audio** passe par notre serveur, même vers une API (la clé ne va jamais au navigateur) : gardé en mémoire le temps de l'appel, ni écrit,
   ni journalisé ; le texte transcrit n'est pas journalisé non plus.

## Le format (vérifié le 30 décembre 2026)

- Noyau commun : envoi `multipart/form-data` avec `file` et `model` ; réponse JSON dont on ne lit que `text`. On envoie du **WAV**
  16 kHz mono, que tous acceptent sans conversion ; 15 s font environ 470 Kio, loin des 25 Mo d'OpenAI et de vLLM.
- Différences, chacune un réglage du profil :

  | Serveur | Langue | Mots attendus | À savoir |
  |---|---|---|---|
  | OpenAI | `languages` pour `gpt-transcribe` (pas `language`) | `keywords`, `prompt` | `whisper-1` et `gpt-4o-transcribe` s'arrêtent le 26 février 2027 |
  | Mistral (Voxtral) | `language` ou `languages` | `context_bias` | ni `prompt` ni `response_format` |
  | vLLM | `language` | `prompt` | se dit compatible OpenAI |
  | whisper.cpp | `language` | `prompt` | chemin `/inference` par défaut : lancer avec `--inference-path /v1/audio/transcriptions` |

- Les « mots attendus » sont nos noms d'étiquettes, de vues et de réponses, **jamais** un nom de contact ; vers un tiers, pas de nom d'agent non plus.

## La voix est une donnée personnelle

Une voix reconnaît une personne, et **on ne peut pas la masquer** : le masquage lit du texte, et le texte n'existe qu'après la transcription. Un
agent peut aussi dire le nom d'un contact, et un collègue ou un visiteur parler derrière lui. Envoyer l'audio à un tiers contourne donc le
masque (ADR 0025) et la fiche fermée (ADR 0026). Avant d'allumer un tiers pour la voix :

1. **accord du propriétaire, écrit dans un ADR** qui dit que l'ADR 0026 ne couvre pas la voix de l'équipe, et pourquoi ;
2. registre, AIPD, contrat du fournisseur : durée de conservation (zéro si possible), aucun entraînement, pays de traitement ;
3. chaque agent prévenu, un choix par personne, et le clavier toujours suffisant ; l'écran dit où part la voix pendant qu'il écoute ;
4. seulement la voix de l'équipe, à l'appui sur le bouton. **Jamais** celle d'un contact (message vocal, pièce jointe) ;
5. aucune reconnaissance de qui parle (`diarize`, empreinte de voix) : ce serait une donnée biométrique au sens de l'article 9 du RGPD.

Sur le serveur de l'application ou un serveur dédié de l'organisation (ADR 0030 point 4), la voix ne sort pas : 1, le contrat du fournisseur et la
durée chez lui tombent ; registre et information de l'équipe restent.

## Écarté

- Refuser toute API pour la voix (étude du 18 décembre) : contraire à la règle du propriétaire. Le code le permet, les conditions le retiennent.
- Voix en direct (WebSocket, « realtime ») : pas de format commun aux serveurs libres et aux API ; inutile pour 15 s.

## Sources

Types publiés par OpenAI (`openai-python`, `transcription_create_params.py`) et par Mistral (`client-python`, `audiotranscriptionrequest.py`) ;
documentation de vLLM (« Speech to Text APIs ») ; `examples/server/README.md` de whisper.cpp ; CEPD, lignes directrices 02/2021 sur les
assistants vocaux.
