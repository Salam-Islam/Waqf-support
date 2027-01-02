# Décisions

**Un fichier par décision**, depuis le 2 janvier 2027, pour que le projet (ou une autre association) retrouve **pourquoi** une chose a été choisie.
Avant cette date : `docs/DECISIONS.md`, figé, qu'on lit sans rien y ajouter. Choix d'architecture : `docs/adr/`.

Chercher dans les deux : `grep -rn "<mot>" docs/DECISIONS.md docs/decisions/`. Par sujet : `grep -rl "^- Sujet : Sécurité" docs/decisions/`.

## Écrire une décision

Créer `docs/decisions/AAAA-MM-JJ-<tâche>-<sujet>.md` (minuscules sans accent, chiffres et tirets), par exemple `2027-01-02-p2-t57-un-fichier-par-decision.md`. La tâche dans le nom évite que deux branches prennent le même. Contenu :

```markdown
# La décision, en une phrase

- Sujet : Sécurité
- Raison : pourquoi, et ce qui a été écarté
- Décidé par : propriétaire
- Référence : P2-T57, ADR, PR ou issue
```

- **Sujet** : un de ceux-ci, tel quel : Produit et périmètre · IA et bot · Données et vie privée · Sécurité · Conception et fiabilité · Dépendances, méthode et livraison · Hébergement.
- **Décidé par** : `propriétaire` (le responsable de l'association), `architecte` (Claude, par délégation, voir `docs/ARCHITECTE.md`) ou `relecture` (relecture indépendante), avec une précision au besoin.
- Chaque champ tient sur sa ligne, pour que `grep` montre la phrase entière. 3 Kio au plus : au-delà, c'est un ADR.
- Jamais de donnée personnelle, de nom de serveur, d'adresse IP, de secret ni de chiffre de budget.
- Une décision fusionnée ne se réécrit pas : un renversement est un nouveau fichier qui cite l'ancien.

`crates/testkit/tests/decisions.rs` vérifie le nom, les champs et que l'ancien journal n'a pas bougé.
