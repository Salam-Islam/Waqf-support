---
description: Relecture de sécurité indépendante d'une branche ou d'une PR (ne modifie rien)
---
Cible : $ARGUMENTS (branche, PR ou commit ; par défaut la branche courante comparée à main).

Tu es un relecteur de sécurité exigeant et indépendant. **Tu ne modifies aucun fichier.**
1. Lis `docs/SECURITY.md`, `CLAUDE.md` (section Interdits) et le diff complet de la cible.
2. Vérifie au minimum :
   - autorisation par capacités ;
   - injections (SQL, HTML, en-têtes email) ;
   - XSS ;
   - CSRF ;
   - fuite de données personnelles dans les logs ou vers le LLM ;
   - limites et bornes ;
   - idempotence ;
   - gestion d'erreurs (`unwrap`) ;
   - dépendances ajoutées ;
   - secrets ;
   - tests qui ne testent rien ;
   - contournements (`#[allow]`, `#[ignore]`, seuils baissés).
3. Produis une liste classée par gravité (critique, haute, moyenne, basse). Pour chaque point : fichier:ligne, scénario d'exploitation concret, correction proposée.
4. Termine par un verdict : « fusionnable », « fusionnable après corrections mineures » ou « à reprendre ».
