# ADR 0006 — Contexte ciblé d'articles entiers avant tout RAG vectoriel

- Statut : **remplacé par l'ADR 0029** (27 déc. 2026 : l'IA lit le sommaire des fiches). Avant : accepté ; « articles entiers » seuls et « 25 000 tokens » remplacés par l'ADR 0025 (24 déc. 2026 : taille et données selon le profil)
- Contexte : environ 59 articles. Le bot connaît déjà le produit et le thème grâce aux boutons.
- Décision : Retriever v1 = bulletins actifs + articles **entiers** filtrés par produit, version et validité, classés par FTS, limités à 25 000 tokens, avec un cache de prompt. Pas d'embeddings, pas de reranker, pas de découpage.
- Déclencheur de révision : plus de 150 documents actifs, ou Hit@5 < 0,90 sur le jeu doré. Le Retriever v2 (hybride avec pgvector) fera alors l'objet d'un nouvel ADR.
- Conséquence : un service de moins, environ 2 Go de RAM libérés, aucune erreur de découpage.
