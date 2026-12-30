# ADR 0018 — IA : un port unique au format compatible OpenAI, modèle local d'abord

- Statut : accepté (16 décembre 2026, choix du propriétaire après le banc d'essai du même jour). Raisonnement (point 2) coupé au départ et
  réglable, contexte de 24 k jetons au lieu de 8 : ADR 0029. Étendu à toute fonction d'IA par l'ADR 0030.
- Remplace : les « modèles par défaut » de l'ADR 0005 (Claude Haiku, Sonnet et Opus) et le fournisseur par défaut d'AI §5 (Bedrock EU).
  Le reste de l'ADR 0005 est inchangé : aucun outil, sortie JSON vérifiée par du code (V1 à V10).

## Contexte

Règle du propriétaire (7 déc. 2026) : « le plus important est de pouvoir brancher n'importe quel modèle (API, auto-hébergé, autre) : un
port unique, format compatible OpenAI, choix par configuration ».

Banc d'essai du 16 déc. 2026 sur le VPS de staging (4 vCPU sans GPU, llama.cpp, 12 tickets fictifs FR/EN/AR avec pièges) : Gemma 4 E4B
avec raisonnement obtient 162/168, sans invention, avec un arabe bon, en environ 100 s par ticket. Qwen3.5-9B fait moins bien
(144 sans raisonnement, 120 avec). Gemma 4 est publié sous licence Apache 2.0.

## Décision

1. **Un seul port**, `ai::llm::LlmClient` : une requête (nos consignes, puis les données **masquées**), une réponse de texte. Le seul
   adaptateur réseau parle le format `POST /v1/chat/completions` (OpenAI), que servent llama.cpp, vLLM, Ollama, Mistral, OpenRouter et
   d'autres. Adresse, nom du modèle, clé éventuelle (fichier secret) et raisonnement se règlent dans la configuration. Aucun code
   propre à un fournisseur. Un faux modèle (`ScriptedLlm`) sert aux tests et à la simulation.
2. **Modèle de départ : Gemma 4 E4B, avec raisonnement**, servi par llama.cpp sur le même serveur, joint seulement par le réseau interne
   de la pile (jamais exposé). Le raisonnement est toujours demandé explicitement : sur Gemma il est actif par défaut.
3. **L'IA est coupée par défaut** et tout fonctionne sans elle. Au départ, elle ne fait que des brouillons préparés en arrière-plan (1 à
   3 minutes sur ce serveur), qu'un agent relit, modifie et envoie lui-même. Rien n'est jamais envoyé seul.
4. **Le texte d'un contact n'entre que masqué** : la partie « données » de `ChatRequest` n'accepte que `ai::redact::Redacted`. La partie
   « consignes » est réservée à nos gabarits versionnés et aux sources validées (bibliothèque de réponses) ; ce point est vérifié en
   relecture, pas par le compilateur.
5. **Budget journalier** d'appels et de jetons de sortie, vérifié avant chaque appel (un modèle local coûte du temps de calcul sur le
   serveur partagé, pas d'argent).

## Conséquences

- Changer de modèle, ou passer à une API, est un changement de configuration, puis un passage du jeu d'évaluation (P6-T6).
- Le contexte du modèle local est court (8 k jetons) : les sources fournies sont triées et bornées (`AI_REQUEST_MAX_CHARS`).
- Une API externe ferait sortir des données (masquées) du serveur : avant de l'activer en production, l'inscrire au registre des
  traitements et compléter l'AIPD (SECURITY §7). Un modèle local n'envoie rien hors du serveur.
- Mémoire : le modèle prend environ 5 Gio sur un serveur de 7,6 Gio sans swap. Sur le staging, il s'allume par créneaux ou à la
  demande, et l'application affiche « IA indisponible » quand il est éteint.
