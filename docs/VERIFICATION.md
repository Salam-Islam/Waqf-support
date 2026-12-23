# VERIFICATION — rendre le cœur du système « mathématiquement juste »

## 0. Ce que « prouvé » veut dire ici (honnêtement)
- Une **preuve** garantit qu'une **propriété écrite** est vraie **pour toutes les entrées** dans un domaine donné. Pour Kani, ce domaine est borné : par exemple, toutes les suites de 6 commandes.
- Elle ne garantit pas que la propriété est la bonne. C'est pourquoi les propriétés ci-dessous sont **écrites en français, relues par un humain**, puis traduites en code.
- On prouve le **cœur pur** (`domain`), là où se trouvent les règles qui ne doivent jamais casser. Les I/O (réseau, base, SMTP) sont couvertes par la simulation, les tests d'intégration et le corpus.

## 1. Les cinq niveaux

| Niveau | Technique | Ce que ça garantit | Coût |
|---|---|---|---|
| 1 | **Types** : enums, newtypes, capacités | Des familles entières d'erreurs ne compilent pas (note envoyée, réponse sans autorisation, statut incohérent) | Nul à l'exécution |
| 2 | **Propriétés** (`proptest`) et **tests basés sur un modèle** (`proptest-state-machine`) | Les invariants tiennent sur des milliers de suites aléatoires, réduites automatiquement en cas d'échec | Faible |
| 3 | **Preuves bornées** (Kani, model checker d'AWS) | Les invariants tiennent pour **toutes** les entrées jusqu'à une borne ; absence de panique, de débordement et de `unwrap` qui échoue | Moyen (CI) |
| 4 | **Simulation déterministe** (crate `sim`) | Le système complet (domaine + adaptateurs simulés) respecte les invariants sous concurrence, pannes, doublons et désordre, de façon rejouable par graine | Moyen (CI + nuit) |
| 5 | **Spécification formelle** du protocole de concurrence (TLA+ ou Quint), vérifiée par model checking | Le **protocole** (verrou optimiste + soft-lock + outbox + relances) est sûr, indépendamment du code | Facultatif, ponctuel |

## 2. Propriétés prouvées par Kani (`crates/domain/src/proofs.rs`, `#[cfg(kani)]`)

Écrire le code de `domain` pour qu'il soit **vérifiable** : fonctions pures, pas de `HashMap` dans les chemins prouvés (utiliser `Vec` ou `BTreeMap` bornés), types de petite taille, pas d'I/O.

| ID | Propriété (en français) | Harnais |
|---|---|---|
| K1 | Pour tout statut et tout événement, `transition()` ne panique jamais et renvoie exactement ce que dit la table : un statut autorisé, « nouvelle conversation liée », `InvalidTransition`, ou `SnoozeNotInFuture` pour un report à une date passée | `kani_transition_total_and_sound` : statut et événement `kani::any()` |
| K2 | Pour toute suite de commandes sur une conversation, aucune `InternalNote` ne produit d'`OutboundEmail`. Prouvé sur un état **quelconque** (pas encore ouverte, ou ouverte avec tout statut, version, assignation et priorité ; sans étiquette ni langue, que `AddNote` ne lit pas et que la propriété fait varier) : `AddNote` n'y produit que `InternalNoteAdded`, jamais `PublicReplyQueued` ni `PublicReplySent` ; tout état atteint par une suite de commandes, quelle que soit sa longueur, en fait partie (l'énoncé d'origine bornait la suite à 6 commandes). Aucune commande ne prend une note en entrée. Côté base : contrainte `internal_note ⇒ delivery = 'none'` (P1-T10) | `kani_note_never_emailed`, `prop_internal_note_never_emailed` |
| K3 | Pour toute suite de commandes, `version` augmente d'exactement 1 par commande acceptée et ne bouge pas sur un refus (par construction : `decide` ne reçoit qu'une référence). Preuve par récurrence sur **une** étape depuis une conversation ouverte quelconque, découpée par famille de commandes (statut, message reçu, envoi noté parti ou en échec ; ouverture, note, assignation ; ajout d'un tag ; retrait d'un tag : les deux seuls harnais avec des tags symboliques ; auto-résolution et auto-clôture, P2-T4b, avec en plus « jamais avant le délai écoulé depuis le début du statut » ; délais par défaut dans ce harnais, et pour tout délai réglé accepté par `kani_auto_due_never_early` (la comparaison seule, sans conversation) reliée à `decide` par la propriété `prop_auto_status_follows_auto_due`, P2-T4c1). Hors des preuves : `SendPublicReply`, `SetLanguage` et `SetLanguageFromEmail`, couvertes par la propriété `prop_version_strictly_increments`, qui tire toutes les commandes (`ac_p0_t3_any_command_covers_every_command`). La boucle d'`apply` est bornée par `limits::MAX_EVENTS_PER_COMMAND` (P0-T3) | `kani_version_monotonic_status`, `kani_version_monotonic_note_assign`, `kani_version_monotonic_tag`, `kani_version_monotonic_untag`, `kani_auto_status_never_early`, `kani_auto_due_never_early`, `prop_auto_status_follows_auto_due`, `prop_version_strictly_increments` |
| K4 | Deux `SendPublicReply` avec la même `expected_version` : au plus un est accepté | `kani_single_reply_per_version` |
| K5 | *(retirée le 9 déc. 2026 avec les demandes sensibles : une étiquette suffit, SPEC §9)* | — |
| K6 | L'écriture base 32 d'une conversation se relit à l'identique, et le décodage n'accepte que l'écriture canonique (inverse exact sur 26 octets quelconques) ; la comparaison du MAC est exacte ; toute chaîne d'une autre longueur est refusée par la première garde ; jamais de panique. La mise en forme autour et le HMAC réel sont testés par propriétés | `kani_reply_token`, `kani_reply_token_rejects_others` |
| K7 | `resolve_thread()` respecte l'ordre de priorité (jeton signé > en-têtes > sujet > nouveau) pour toutes les combinaisons de présence et de validité, et n'attache jamais un autre expéditeur sans le jeton | `kani_thread_priority` |
| K8 | Le calcul des échéances SLA ne déborde jamais et l'échéance est ≥ à l'instant de départ ; au-delà du plus grand instant représentable, il n'y a pas d'échéance (`domain::sla::deadline` rend `None`, P2-T4b) | `kani_sla_no_overflow` |
| K9 | **Prévue (P2-T2b), aucune preuve écrite.** Les fonctions de limites (`domain::limits`) rejettent toute taille au-delà de la borne et acceptent toute taille en deçà | `kani_limits` (à écrire) |
| K10 | Bot (réécrite le 15 déc. 2026 avec l'ADR 0016) : sur un modèle de **8 lignes au plus**, sans texte, pour tout plan que la vérification déclare « prêt », « Écrire à l'équipe » mène au formulaire en un clic depuis tout écran, et toute marche en avant atteint une réponse ou le formulaire en 2 clics au plus (la règle en demande 3). Le plan est une liste à profondeur (BOT §5) : cycles et orphelins ne sont pas représentables, la preuve n'a donc pas à les exclure. La borne de 8 lignes est citée partout où la preuve l'est ; le plan réel (100 lignes au plus) est couvert par la propriété `prop_bot_tree_human_exit`  **Graphe (P5-T1e, ADR 0019)** : sur un modèle d'un parcours de 3 blocs sans boucle (liens vers l'avant, tout graphe sans boucle s'y ramène par un ordre topologique), de sortes et de liens quelconques, construit sans `Graph::new` (ses tables ordonnées et la normalisation des textes dépassent le vérificateur : plus de 20 min dès 4 blocs ; sans `Graph::new`, 4 blocs dépassent encore 15 Go de mémoire) : le premier écran et tout écran qui montre un bouton montrent « Écrire à l'équipe », qui mène au formulaire ; le formulaire n'a aucun bouton ; tout bouton en avant mène au formulaire ou à un écran de bloc Boutons, Identifiant ou Réponse du parcours choisi, après au plus 3 blocs traversés. L'absence de boucle et la profondeur de 12 sont garanties par `Graph::new` et ses propriétés ; le graphe réel (600 blocs, sous-parcours) est couvert par `ac_p5_t1_graph_table_human_exit`. Durée locale : 3 min 30 et 7 min 20. | `kani_bot_outline_human_exit`, `kani_bot_graph_human_exit`, `kani_bot_graph_step_stays_human` |
| K11 | « En attente » n'est atteint que par `RecordPublicReplySent` : aucune autre commande (prouvé pour : réponse mise en file, note, statut, assignation, priorité, spam, message reçu, échec d'envoi ; par propriété pour toutes, donc aussi l'avis de non-remise, l'ouverture, les étiquettes, la langue, l'auto-résolution et l'auto-clôture) ne fait passer une conversation qui n'était pas en attente à « en attente » ; `RecordPublicReplySent` y mène toujours si rien n'est entré depuis la mise en file, sauf spam ou fermé, et ne change jamais le statut sinon ; un échec d'envoi laisse toujours la demande ouverte, sauf spam ou fermé. La preuve porte sur les commandes acceptées ; qu'une réponse partie ou en échec ne soit jamais refusée est vérifié par la propriété | `kani_pending_only_after_send`, `kani_send_outcome_status`, `prop_pending_only_after_send` |

CI : job séparé **dès P0-T1**, `cargo kani --tests` sur les crates modifiées par la PR (en pratique `-p domain`), avec cache et un délai maximal de 20 min. **Un échec bloque la fusion.**
Une preuve qui ne termine pas dans le délai est **reportée et signalée** (modèle réduit à écrire), jamais vidée de son contenu pour passer.

## 3. Tests basés sur un modèle
- Un **modèle de référence** très simple de la conversation (quelques lignes, écrit indépendamment, lisible par un humain) est comparé à l'implémentation réelle sur des suites aléatoires de commandes (`proptest-state-machine`).
- Même chose pour l'outbox : un modèle « ensemble des clés envoyées » comparé au worker réel avec pannes injectées.

## 4. Simulation déterministe (crate `sim`)
- **Tout est simulé dans un seul thread** : horloge (`FakeClock`), aléa (`SeededRng`), boîte mail (`MemorySource` avec doublons, désordre, retards), SMTP (`MemorySender` avec échecs 4xx/5xx/inconnus), stockage, antivirus, LLM (`ScriptedLlm`).
  La base est un `MemoryRepo` **conforme**, vérifié par la même batterie de tests de contrat que `PgRepo` (ARCHITECTURE §3) ; chaque nuit, un sous-ensemble de graines tourne aussi sur un vrai PostgreSQL (une base par graine).
- Un **ordonnanceur** choisit à chaque pas, selon la graine : un email arrive, un agent ouvre, écrit, envoie, annule, assigne ou résout, un job tourne, le temps avance, une panne survient.
- Après **chaque pas**, on vérifie les invariants de DATA_MODEL.md déjà implémentés (ajoutés au fil des tâches : INV-7 en P2-T8b, INV-10 en P5-T1) et ceux de l'outbox (pas d'email envoyé deux fois avec la même clé, pas d'email perdu sans état `dead` et alerte).
- **Existe (P2-T1b), version légère** : `sim::world` (pas d'antivirus, de LLM ni de réponses publiques simulés pour l'instant ; réception et envoi modélisés). `just sim SEED=12345` rejoue exactement un scénario. Toute graine qui a trouvé un bug est ajoutée à `sim/regressions.txt` et rejouée en CI à vie.

## 5. Spécification TLA+ ou Quint — **retirée le 7 déc. 2026** (décision de Bello, revue des décisions : coût trop élevé pour 3 000 demandes par mois ; le protocole reste couvert par K4, les tests sur modèle et la simulation ciblée). Texte gardé pour mémoire.
- Fichier `spec/Concurrency.qnt` (Quint, syntaxe proche du code, vérifiable avec Apalache ou TLC) modélisant : N agents, M emails entrants, le verrou optimiste `version`, le soft-lock, l'outbox avec relances et résultats inconnus.
- Propriétés : *Safety* « jamais deux réponses publiques pour la même version » ; « tout message reçu est soit stocké, soit rejeté avec événement » ; *Liveness* (sous équité) « tout élément de l'outbox finit `sent`, `cancelled` ou `dead` ».
- Ce modèle sert aussi de **documentation exécutable** du protocole.

## 6. Ce qui est volontairement hors du champ des preuves
- Le parsing MIME (bibliothèque externe) : couvert par fuzzing + corpus.
- L'interface web : couverte par E2E + accessibilité.
- La qualité des réponses de l'IA : couverte par l'évaluation (AI.md §7). En revanche, les **vérifications** de l'IA (`ai::verify`) sont des fonctions pures, testées par propriétés et par mutation.
