# Glossaire et rappels OPC UA

Cette page rappelle les notions d'OPC UA nécessaires pour lire le reste de la documentation. Elle ne remplace pas la [Partie 1 (Overview and Concepts)](https://reference.opcfoundation.org/Core/Part1/v105/docs/) de la norme, mais donne de quoi suivre.

## OPC UA en une minute

OPC UA (Open Platform Communications Unified Architecture) est un standard d'échange de données industrielles. Un **serveur** expose un **espace d'adresses** : un graphe de **nœuds** (machines, capteurs, variables, méthodes, types) reliés par des **références**. Un **client** s'y connecte, parcourt ce graphe, lit et écrit des valeurs, appelle des méthodes et s'abonne aux changements et aux événements.

Les échanges passent par des **services** normalisés (Partie 4), transportés en binaire sur TCP ou en HTTPS (Partie 6), et protégés par un **canal sécurisé** (Partie 2, Partie 6). fastua est un serveur : il ne fait que répondre aux clients.

```mermaid
flowchart LR
    C[Client OPC UA] -- "HEL / ACK" --> T[Connexion TCP]
    T -- "OpenSecureChannel" --> SC[SecureChannel<br/>chiffrement, signature]
    SC -- "CreateSession / ActivateSession" --> S[Session<br/>utilisateur, droits]
    S -- "Read, Write, Browse, Call,<br/>CreateSubscription, Publish…" --> AS[(Espace d'adresses)]
```

## Vocabulaire

| Terme | Signification | Norme |
|---|---|---|
| **Nœud (Node)** | Élément de l'espace d'adresses. Il a une classe (NodeClass), des attributs et des références. | [Partie 3 §4](https://reference.opcfoundation.org/Core/Part3/v105/docs/4) |
| **NodeClass** | Nature du nœud : Object, Variable, Method, ObjectType, VariableType, ReferenceType, DataType, View. | [Partie 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5) |
| **NodeId** | Identifiant unique d'un nœud : un index de namespace et un identifiant numérique (`i=`), texte (`s=`), GUID (`g=`) ou opaque (`b=`). Exemple : `ns=2;s=Level`. | [Partie 3 §8.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2) |
| **Namespace** | Espace de noms identifié par une URI. Son **index** (le `ns=`) est attribué par le serveur et publié dans `NamespaceArray`. Le namespace 0 est celui de la norme. | [Partie 3 §8.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2) |
| **Attribut** | Propriété d'un nœud : `NodeId`, `BrowseName`, `DisplayName`, `Value`, `DataType`, `AccessLevel`, `Historizing`… On les lit avec le service Read. | [Partie 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5) |
| **Référence** | Lien typé entre deux nœuds (`Organizes`, `HasComponent`, `HasProperty`, `HasTypeDefinition`, `HasCondition`…). Le service Browse les parcourt. | [Partie 3 §4](https://reference.opcfoundation.org/Core/Part3/v105/docs/4) |
| **DataValue** | Valeur d'une variable avec son **StatusCode** (qualité) et ses horodatages source et serveur. | [Partie 4 §7.11](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.11) |
| **StatusCode** | Code de résultat sur 32 bits : `Good…`, `Uncertain…` ou `Bad…` (par exemple `BadUserAccessDenied`). | [Partie 4 §7 (StatusCode)](https://reference.opcfoundation.org/Core/Part4/v105/docs/7) |
| **Endpoint** | Point d'accès proposé par le serveur : une URL, une SecurityPolicy, un mode de sécurité et les jetons utilisateur acceptés. Le client le choisit après GetEndpoints. | [Partie 4 §7.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.14) |
| **SecurityPolicy** | Jeu d'algorithmes cryptographiques (par exemple Basic256Sha256 ou ECC_nistP256_AesGcm). | [Partie 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) |
| **MessageSecurityMode** | `None` (en clair), `Sign` (signé) ou `SignAndEncrypt` (signé et chiffré). | [Partie 4 §7 (MessageSecurityMode)](https://reference.opcfoundation.org/Core/Part4/v105/docs/7) |
| **SecureChannel** | Canal de communication sécurisé ouvert par `OpenSecureChannel`, avec des clés symétriques renouvelées périodiquement (jeton de sécurité). | [Partie 4 §5.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6), [Partie 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7) |
| **Session** | Contexte applicatif d'un client authentifié (identité utilisateur, abonnements). Elle survit à la perte d'un canal et peut être réactivée sur un autre. | [Partie 4 §5.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7) |
| **Subscription** | Abonnement : regroupe des MonitoredItems et envoie leurs notifications au rythme de son **publishing interval**, en réponse aux requêtes Publish du client. | [Partie 4 §5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14) |
| **MonitoredItem** | Surveillance d'un attribut (en général `Value`) ou des événements d'un nœud, avec un **sampling interval**, un filtre et une file. | [Partie 4 §5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13) |
| **Deadband** | Seuil de variation sous lequel un changement n'est pas notifié (absolu, ou en pourcentage de l'EURange). | [Partie 4 §7.22.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.2) |
| **Événement (Event)** | Notification ponctuelle (audit, alarme, changement de modèle) portant des champs définis par son type (BaseEventType et sous-types). | [Partie 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/), [Partie 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) |
| **EventFilter** | Filtre d'un MonitoredItem d'événements : *select clauses* (champs voulus) et *where clause* (condition). | [Partie 4 §7.22.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.3) |
| **Condition / Alarme** | Objet d'état (actif, acquitté, confirmé…) qui émet des événements à chaque changement d'état. | [Partie 9](https://reference.opcfoundation.org/Core/Part9/v105/docs/) |
| **Historizing** | Une variable historisée conserve ses valeurs passées, lisibles par HistoryRead. | [Partie 11](https://reference.opcfoundation.org/Core/Part11/v105/docs/) |
| **Agrégat** | Calcul sur un intervalle de temps de l'historique (moyenne, minimum, durée en bon état…). | [Partie 13](https://reference.opcfoundation.org/Core/Part13/v105/docs/) |
| **Profil / Facet** | Ensemble nommé de fonctionnalités qu'une application déclare supporter (ServerProfileArray). | [Partie 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) |
| **CTT** | Compliance Test Tool de l'OPC Foundation, l'outil de certification officiel (réservé aux membres). | [Conformité](conformite.md) |
| **PKI** | Infrastructure de certificats : certificats de confiance, autorités intermédiaires, listes de révocation (CRL). | [Partie 4 §6.1](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1), [Partie 12 annexe F](https://reference.opcfoundation.org/GDS/v105/docs/F.1) |

## Termes propres à fastua

| Terme | Signification |
|---|---|
| **Snapshot** | Version immuable de l'espace d'adresses, reconstruite à chaque rechargement de la configuration et publiée par un échange atomique de pointeur. Voir [Architecture](architecture.md#rechargement-à-chaud). |
| **Cellule de valeur (ValueCell)** | Emplacement mémoire de la valeur courante d'une variable, protégé par un *seqlock*. Voir [Architecture](architecture.md#stockage-des-valeurs). |
| **Seqlock** | Verrou à numéro de séquence : l'écrivain incrémente un compteur avant et après l'écriture, le lecteur relit si le compteur a bougé. Les lectures ne bloquent jamais et n'écrivent rien en mémoire partagée. |
| **Busy-poll** | Mode où le thread d'une connexion surveille sa socket en boucle active pendant quelques microsecondes au lieu de s'endormir, pour supprimer le temps de réveil par l'ordonnanceur. Voir [Performance](performance.md#busy-poll-adaptatif). |
| **Groupe** | Dans un fichier de namespace, la liste `Subscriptions` décrit des groupes de variables (dossiers sous l'objet du namespace). Ce n'est pas une Subscription OPC UA : le nom vient de l'ancien format de configuration du dépôt. |
