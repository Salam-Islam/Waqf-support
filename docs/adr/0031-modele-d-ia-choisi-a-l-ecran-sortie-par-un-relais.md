# ADR 0031 — Le modèle d'IA et sa clé se règlent à l'écran ; la sortie passe par un relais

- Statut : accepté pour le principe (30 décembre 2026, demandes du propriétaire ; détails par Claude). La page attend son avis sur la
  maquette. Rien n'est codé, sauf le refus des adresses internes et le profil par fonction (P6-T11 a et b).
- Remplace : dans l'ADR 0025 §1, « les profils se déclarent dans la configuration du serveur » et « ni adresse ni clé d'API ne se saisissent dans l'application ».
- Inchangé : fiche seule vers un tiers (ADR 0026), préalables à un profil externe (ADR 0025), un port et un format standard (ADR 0030), IA éteinte par défaut.

## Contexte

Le propriétaire veut choisir le modèle et saisir la clé depuis l'interface, « sans avoir à te demander à chaque fois ». L'ADR 0025 l'avait écarté
pour une bonne raison : un compte volé enverrait les données ailleurs. Il refuse aussi que l'application sorte librement vers Internet, et
veut une solution simple, qui marche chez une autre organisation (une machine, AWS, un cluster).

## Décision

### 1. À l'écran

- **Le modèle du serveur** reste le choix de départ. Il se déclare toujours dans `[ai]` : l'application ne peut pas l'installer elle-même.
- **Un autre service** : un service connu (adresse déjà remplie), ou « Autre » (adresse, clé, modèle). Les services connus sont des **données**
  (nom, adresse, différences du format), jamais du code par fournisseur.
- **Un choix par fonction** ; celles qui n'existent pas encore (traduction, voix) sont dites « pas encore disponibles ».
- **Tester** envoie une phrase inventée, fixe, jamais un message ; essais limités par quart d'heure ; l'erreur ne recopie rien de la réponse.
- Droit D20 (propriétaire), confirmation avec sa clé d'accès, ligne au journal d'audit sans la clé, propriétaires prévenus par email.

### 2. La clé d'API

- Chiffrée en base (AES-256-GCM) avec une clé dérivée d'un secret du serveur : une copie de la base ou une sauvegarde seule ne la donne pas.
  L'adresse du service et la fonction sont liées au chiffré : déplacée ailleurs dans la base, la clé ne s'ouvre plus.
- **Changer d'adresse efface la clé** : un compte volé ne peut pas la faire partir vers son propre serveur.
- Jamais réaffichée, même en partie ; absente des journaux, de l'audit, de l'export complet et du fichier des réglages.
- Secret du serveur changé : la clé ne s'ouvre plus, l'écran demande de la saisir de nouveau, et l'IA externe s'arrête sans autre effet.
- Limite : qui prend la main sur l'application en marche peut lire la clé. Mettre un plafond de dépense chez le fournisseur.

### 3. La sortie : un relais séparé

- Un petit programme de la même image, dans son propre conteneur : un proxy HTTP `CONNECT`, le format standard des proxys de sortie. Une organisation
  qui a déjà le sien met son adresse à la place. L'application ne connaît que cette adresse ; sans elle, aucun modèle externe n'est joignable.
- Il n'accepte que le port 443, vers une **liste fermée de noms** : les services connus, et ceux que le serveur ajoute dans la configuration du
  relais. L'écran ne peut pas l'élargir : un « Autre » hors de la liste est dit « à autoriser sur le serveur ».
- Il résout le nom lui-même et refuse toute adresse qui n'est pas d'Internet, puis se connecte à l'adresse contrôlée.
- Il n'a ni secret, ni base, ni volume, et ne voit que des octets chiffrés : le TLS va de l'application au service.
- Aucun port publié : rien n'entre. Éteint au départ ; **l'allumer demande l'accord du propriétaire**.
- La protection tient dans le relais ; le filtre de l'hôte (`waqf-egress.sh`) ou la `NetworkPolicy` d'un cluster sont une couche de plus.

### 4. Ce que la page fait respecter

Un service externe s'enregistre et se teste, mais ne s'allume pour une fonction que si : le test a réussi avec ces réglages exacts ; le contrat et le registre
(avec l'AIPD) sont déclarés faits, avec la date et le compte ; la fiche de l'ADR 0026 est branchée. Changer d'adresse ou de service remet tout à zéro.
Le code refuse de toute façon un message vers un tiers, quel que soit l'écran.

## Écarté

- **HTTPS ouvert vers tout Internet pour l'application** : proposé, refusé par le propriétaire. Un pirate de l'application aurait une sortie libre.
- **Filtrer par adresse IP** : celles des fournisseurs changent sans prévenir.
- **Relais qui lit la liste en base** : une application compromise y ajouterait son adresse.
- **Clé dans un fichier du serveur** : c'était le choix de l'ADR 0025 ; il faudrait une intervention à chaque changement.

## Conséquences

- Il reste une fuite possible : une application compromise peut envoyer des données à un compte pirate **chez un service de la liste**. Beaucoup plus
  étroit qu'Internet entier, et éteint tant qu'aucun service externe n'est voulu.
- Une clé perdue après un changement de secret se ressaisit : c'est voulu.
