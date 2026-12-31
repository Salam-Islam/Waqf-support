# ADR 0031 — Le modèle d'IA et sa clé se règlent à l'écran ; la sortie passe par un relais

- Statut : accepté pour le principe (30 décembre 2026, demandes du propriétaire ; détails par Claude). La page attend son avis sur la
  maquette. Codés (P6-T11 a, b, c1) : un profil par fonction, `Dialect`, le relais et l'adaptateur qui passe par lui. Rien n'est encore branché
  ni installé : aucun réglage n'y mène.
- Remplace : dans l'ADR 0025 §1, « les profils se déclarent dans la configuration du serveur » et « ni adresse ni clé d'API ne se saisissent dans l'application ».
- Remplace aussi, dans « Avant d'allumer un profil externe » du même ADR, la clé « en fichier secret » (point 4) : elle est chiffrée en base. Le reste de cette liste est repris au §4.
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

- Chiffrée en base (AES-256-GCM, nonce tiré au sort à chaque écriture) avec une clé propre à cet usage : dérivée par HKDF-SHA-256 d'un secret du
  serveur, avec une étiquette à elle (`waqf:ai-service-key:v1`), jamais le secret lui-même. Le numéro de version est gardé à côté du chiffré, pour pouvoir
  changer de secret. Une copie de la base ou une sauvegarde seule ne donne pas la clé d'API.
- L'identifiant du service et son **adresse entière** (hôte, port, chemin) sont liés au chiffré : déplacée sur un autre service ou une autre adresse
  dans la base, la clé ne s'ouvre plus. La fonction n'y est pas : un même service sert plusieurs fonctions.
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
- Il lit le nom annoncé au début du TLS (SNI) et exige qu'il soit celui de la demande : sinon un passage ouvert pour un service de la liste
  mènerait à un autre site, servi par la même adresse.
- L'adaptateur externe **exige** le relais (`Reach::Relay`), un nom complet et le port 443 ; il ne résout pas le nom et ne se connecte jamais lui-même.
- Un proxy que l'organisation met à la place s'écrit `http://nom:port` et doit être à une adresse privée. Il doit garantir la même chose : liste fermée de noms, port 443 seulement, refus des adresses internes. L'application
  ne peut pas le vérifier : la marche à suivre le dira.
- Il n'a ni secret, ni base, ni volume, et ne voit que des octets chiffrés : le TLS va de l'application au service.
- Aucun port publié : rien n'entre. Éteint au départ ; **l'allumer demande l'accord du propriétaire**.
- La protection tient dans le relais ; le filtre de l'hôte (`waqf-egress.sh`) ou la `NetworkPolicy` d'un cluster sont une couche de plus.

### 4. Ce que la page fait respecter

Un service externe s'enregistre et se teste, mais ne s'allume pour une fonction que si **toutes** ces conditions sont réunies (seule liste à jour) :

1. le test a réussi avec ces réglages exacts ;
2. le contrat du fournisseur, le registre et l'AIPD sont déclarés faits, avec la date et le compte ;
3. la fiche de l'ADR 0026 est branchée pour cette fonction, et ses consignes sont un type fermé : aujourd'hui `ChatRequest::from_form` accepte encore
   n'importe quel texte de consigne ;
4. le bac à sable (P6-T7, P6-T9d) montre le texte exact qui partirait ;
5. l'écran et la politique de confidentialité disent le vrai lieu du modèle (P6-T11d).

Changer d'adresse ou de service remet tout à zéro.
Le code refuse de toute façon un message vers un tiers, quel que soit l'écran.

## Écarté

- **HTTPS ouvert vers tout Internet pour l'application** : proposé, refusé par le propriétaire. Un pirate de l'application aurait une sortie libre.
- **Filtrer par adresse IP** : celles des fournisseurs changent sans prévenir.
- **Relais qui lit la liste en base** : une application compromise y ajouterait son adresse.
- **Clé dans un fichier du serveur** : c'était le choix de l'ADR 0025 ; il faudrait une intervention à chaque changement.

## Conséquences

- Il reste une fuite possible : une application compromise peut envoyer des données à un compte pirate **chez un service de la liste**. Beaucoup plus
  étroit qu'Internet entier, et éteint tant qu'aucun service externe n'est voulu.
- Autre reste : le nom lu dans le TLS n'engage que le client. Un en-tête `Host` différent à l'intérieur du chiffrement, ou un nom chiffré (ECH), peut viser un
  autre site du même hébergeur, si cet hébergeur l'accepte. Le relais ne peut pas le voir sans déchiffrer, ce qu'il ne fait pas.
- L'adresse publique du serveur lui-même n'est pas reconnue comme interne : la liste fermée et le filtre de l'hôte s'en chargent.
- Une clé perdue après un changement de secret se ressaisit : c'est voulu.
