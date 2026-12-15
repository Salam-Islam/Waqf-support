# VISION — pourquoi ce projet existe

## Contexte
Le projet est un Waqf, gratuit et sans publicité, qui aide les musulmans à connaître les horaires de prière de leur mosquée
(écrans, application mobile et web).
Une équipe support bénévole de 5 à 6 personnes répond aux administrateurs de mosquées et aux fidèles :
environ **3 000 demandes par mois**, surtout en français, puis en arabe, puis en anglais (les autres langues sont plus rares).
Les demandes arrivent surtout par **email**, et aussi par le bouton « Contacter le support » du site web et de l'application mobile.
Le back-office de l'association permet aux agents de voir (et changer) les emails des administrateurs principal et secondaire d'une mosquée.

Aujourd'hui le support tourne sur Intercom, payé par siège. Fin AI, payée par résolution, n'est pas utilisée faute de budget.
Intercom a été racheté par Salesforce en septembre 2026.

## Objectifs (par ordre de priorité)
1. **Ne rien perdre** : chaque demande reçue est enregistrée, rattachée au bon fil et reçoit une réponse.
2. **Faire gagner du temps aux bénévoles** : collaboration sans doublon, macros, traduction et brouillons assistés.
3. **Répondre juste** : un bot qui ne répond qu'à partir de sources validées et qui passe la main sinon.
4. **Réduire les coûts** de plusieurs milliers d'euros par an à moins de 60 €/mois tout compris.
5. **Rester maîtres de l'outil et des données** : code ouvert, hébergement UE, RGPD, export possible à tout moment.
   L'outil est **agnostique** : aucun cloud ni fournisseur email imposé (IMAP/SMTP, S3 compatible, Docker), pour pouvoir changer de fournisseur et être réutilisé par d'autres.

## Non-objectifs (tant qu'ils ne sont pas ajoutés explicitement)
- Chat en temps réel côté utilisateur (le widget crée une demande, la réponse arrive par email et sur une page de suivi).
- Réseaux sociaux, WhatsApp, téléphone, SMS, campagnes marketing.
- Application mobile pour les agents (l'interface web est responsive).
- Multi-organisation (un seul espace par instance).

## Principes produit
- **Sobriété** : chaque écran sert une tâche. Pas de tableau de bord décoratif.
- **Trois langues de premier rang** : français, arabe (droite à gauche), anglais. Toute interface publique est traduisible.
- **Transparence** : l'utilisateur sait toujours s'il parle à un assistant IA (AI Act, article 50) et peut demander un humain.
- **Prudence religieuse** : l'outil aide à utiliser les produits de l'association. Il ne donne ni horaire de prière ni avis religieux.

## Glossaire
| Terme | Définition |
|---|---|
| Conversation (ticket) | Un fil d'échanges avec un contact sur un sujet, identifié par `WS-<numéro>` |
| Message | Un élément d'une conversation : entrant, réponse publique, note interne, message du bot, message système |
| Contact | Une personne qui écrit au support, identifiée par une ou plusieurs adresses email |
| Agent | Un bénévole de l'équipe support |
| Macro | Une réponse type multilingue, éventuellement avec des actions (tags, statut) |
| Article | Une page du centre d'aide, versionnée et multilingue |
| Bulletin | Un message temporaire sur un incident connu (ex. bug après une mise à jour), prioritaire partout |
| Bot | Le parcours de boutons (accueil → thème → sujet → réponse ou équipe), voir `BOT.md` |
| Outbox | La file des effets externes à exécuter (envois d'email, appels IA), avec idempotence |
| Capacité | Un jeton typé qui prouve au compilateur qu'une autorisation a été vérifiée |
