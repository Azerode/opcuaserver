# Services

## En bref

Un client OPC UA ne fait qu'envoyer des **requêtes de service** et lire les réponses. La [Partie 4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5) regroupe ces services en *Service Sets*. Cette page décrit, pour chaque service que fastua implémente, ce qu'il fait et les particularités de l'implémentation. Les abonnements, l'historique et les méthodes d'alarme ont leurs propres pages.

| Service Set | Services implémentés | Norme | Page |
|---|---|---|---|
| Discovery | FindServers, GetEndpoints | [Partie 4 §5.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5) | ici |
| SecureChannel | OpenSecureChannel, CloseSecureChannel | [Partie 4 §5.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6) | [Transports](transport.md), [Sécurité](securite.md) |
| Session | CreateSession, ActivateSession, CloseSession, Cancel | [Partie 4 §5.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7) | ici |
| View | Browse, BrowseNext, TranslateBrowsePathsToNodeIds, RegisterNodes, UnregisterNodes | [Partie 4 §5.9](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9) | ici |
| Attribute | Read, Write, HistoryRead, HistoryUpdate | [Partie 4 §5.11](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11) | ici, [Historique](historique.md) |
| Method | Call | [Partie 4 §5.12](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.12) | ici |
| MonitoredItem | Create, Modify, Delete, SetMonitoringMode, SetTriggering | [Partie 4 §5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13) | [Abonnements](abonnements.md) |
| Subscription | Create, Modify, Delete, SetPublishingMode, Publish, Republish, TransferSubscriptions | [Partie 4 §5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14) | [Abonnements](abonnements.md) |
| NodeManagement | — (non implémenté) | [Partie 4 §5.8](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.8) | — |
| Query | — (non implémenté) | [Partie 4 §5.10](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10) | — |

Un service inconnu ou non implémenté reçoit `BadServiceUnsupported`.

## Règles communes

- **Nombre d'opérations** : une requête porte au plus 10 000 opérations (nœuds à lire, à écrire, à parcourir…) ; au-delà, `BadTooManyOperations`. Les limites sont publiées dans `OperationLimits`.
- **Session** : tous les services sauf la découverte et la création de session exigent une session activée ; sinon `BadSessionIdInvalid` ou `BadSessionNotActivated`.
- **Réponses** : elles sont encodées directement dans le tampon d'émission, sans structure intermédiaire ([Architecture](architecture.md#chemin-dune-requête)).
- **Horodatage** : le `Timestamp` des réponses vient d'une horloge grossière (`CLOCK_REALTIME_COARSE`, résolution de 1 à 4 ms), lue une fois par requête : une horloge précise coûte 24 à 31 ns, plus que le reste d'un Read.

## Discovery

### GetEndpoints — [Partie 4 §5.5.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5.4)

**Fonction** : avant de se connecter, le client demande la liste des endpoints (URL, politique de sécurité, mode, jetons utilisateur acceptés, certificat du serveur) pour choisir comment se connecter.

**fastua** : renvoie chaque endpoint de `--endpoints`, plus les endpoints HTTPS (`https-uabinary` et `https-uajson`) si `--https-listen` est actif. Le filtre `ProfileUris` du client est appliqué. Chaque endpoint liste les politiques de jetons utilisateur actives (anonyme si `--anonymous` n'est pas `off`, nom d'utilisateur si `--users`, X.509) avec la politique de sécurité qui protège le jeton. Le certificat annoncé est celui qui correspond à la politique (RSA ou certificat de la courbe ECC).

### FindServers — [Partie 4 §5.5.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5.2)

**Fonction** : liste les serveurs connus d'un serveur de découverte.

**fastua** : n'est pas un serveur de découverte ; il se décrit lui-même (ApplicationUri, nom, type Server, URL de découverte).

## Session

### CreateSession — [Partie 4 §5.7.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.2)

**Fonction** : crée une session dans le canal sécurisé et prouve l'identité du serveur.

**fastua** :

- vérifie le certificat client et son ApplicationUri (le même que celui du canal) ;
- borne le délai d'expiration demandé entre 10 s et 1 h ; au plus 100 sessions (`BadTooManySessions`) ;
- renvoie un nonce serveur et une signature du serveur sur le certificat et le nonce du client (sur les politiques ECC, la signature est liée au canal, voir [Sécurité](securite.md#politiques-ecc)) ;
- renvoie les endpoints du serveur, que le client doit comparer à ceux de GetEndpoints.

### ActivateSession — [Partie 4 §5.7.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.3)

**Fonction** : authentifie l'utilisateur et rend la session utilisable. Peut être rappelé pour changer d'utilisateur ou pour reprendre la session sur un nouveau canal après une coupure.

**fastua** :

- vérifie la signature du client (preuve de possession de la clé de son certificat ; inutile en HTTPS avec certificat TLS) ;
- vérifie le jeton utilisateur (anonyme, mot de passe, X.509) et fixe les droits de la session ;
- une session ne peut passer que sur un canal de même sécurité et de même certificat client ; elle se lie alors à la nouvelle connexion, qui pilote désormais ses abonnements ;
- renvoie un nouveau nonce serveur (et une nouvelle clé éphémère ECC si demandée) ;
- émet un événement d'audit `AuditActivateSessionEventType`, y compris en cas d'échec.

### CloseSession — [Partie 4 §5.7.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.4)

Ferme la session. Avec `deleteSubscriptions = false`, ses abonnements restent transférables à une autre session de la même identité jusqu'à la fin de leur durée de vie ([Abonnements](abonnements.md#déplacer-un-abonnement)).

### Cancel — [Partie 4 §5.7.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.5)

Annule des requêtes en attente par leur `RequestHandle`. Chez fastua, seules les requêtes Publish attendent : celles qui ont ce handle sont répondues avec `BadRequestCancelledByClient`, et le nombre d'annulations est renvoyé.

### Expiration

Une session sans requête pendant son délai d'expiration est fermée par le thread `fastua-sessions` (vérification chaque seconde), avec un événement d'audit `Session/Timeout` et le compteur `SessionTimeoutCount`.

## View

### Browse — [Partie 4 §5.9.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.2)

**Fonction** : liste les références d'un nœud, pour parcourir l'espace d'adresses.

**fastua** :

- direction (avant, inverse, les deux ; sinon `BadBrowseDirectionInvalid`), type de référence avec ou sans sous-types (`BadReferenceTypeIdInvalid` pour un type inconnu), masque de classes de nœuds et masque de résultat ;
- au plus 1 000 références par nœud et par réponse, ou moins si le client le demande ; le reste est accessible par un **point de continuation**, au plus 16 par session (`BadNoContinuationPoints` au-delà) ;
- les vues ne sont pas supportées : une `View` non nulle donne `BadViewIdUnknown`.

**Fonctionnement interne** : les références sont stockées en index denses résolus à la construction du snapshot, donc un Browse ne fait qu'une recherche (celle du nœud de départ) puis parcourt un tableau. Le test « est un sous-type de » utilise la hiérarchie des types de références compilée depuis le namespace 0.

### BrowseNext — [Partie 4 §5.9.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.3)

Poursuit un Browse à partir de ses points de continuation, ou les libère (`releaseContinuationPoints`).

### TranslateBrowsePathsToNodeIds — [Partie 4 §5.9.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.4)

**Fonction** : trouve le NodeId d'un nœud à partir d'un chemin de BrowseNames (par exemple `Objects/Machine1/Process/Level`), pour éviter de coder des NodeIds en dur.

**fastua** : suit chaque élément du chemin (type de référence, sous-types, sens, BrowseName qualifié) ; renvoie `BadNoMatch` si aucun nœud ne correspond.

### RegisterNodes / UnregisterNodes — [Partie 4 §5.9.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.5)

**Fonction** : permet au client d'annoncer les nœuds qu'il va utiliser souvent, pour que le serveur optimise leur accès.

**fastua** : chaque recherche de nœud est déjà en temps constant (table directe pour les NodeIds numériques, hachage sinon), il n'y a donc rien à préparer : RegisterNodes renvoie les mêmes NodeIds, UnregisterNodes ne fait rien.

## Attribute

### Read — [Partie 4 §5.11.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.2)

**Fonction** : lit un ou plusieurs attributs de un ou plusieurs nœuds.

**fastua** :

- tous les attributs de toutes les classes de nœuds, y compris `DataTypeDefinition`, `UserAccessLevel` (calculé selon les droits de la session) et `AccessLevelEx` ;
- `TimestampsToReturn` (source, serveur, les deux, aucun) respecté ; `maxAge` négatif ou NaN refusé (`BadMaxAgeInvalid`), sinon ignoré puisque la valeur est toujours la valeur courante ;
- **IndexRange** ([Partie 4 annexe A.3](https://reference.opcfoundation.org/specs/OPC-10000-4/a-3)) sur les tableaux, les String et les ByteString ;
- erreurs par opération : `BadNodeIdUnknown`, `BadAttributeIdInvalid`, `BadIndexRangeInvalid`, `BadIndexRangeNoData`…

**Fonctionnement interne** : décodage du `ReadValueId` par un chemin à disposition fixe, recherche du nœud par table directe, lecture de la ValueCell par seqlock (sans attente, sans écriture partagée), encodage du DataValue directement dans la réponse. Coût mesuré côté service : 34 ns pour un Read d'une valeur, 11 ns par valeur pour un Read de 100 valeurs (x86_64). Voir [Performance](performance.md).

### Write — [Partie 4 §5.11.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.4)

**Fonction** : écrit la valeur (ou un autre attribut) de nœuds.

**fastua** :

- seul l'attribut `Value` des variables inscriptibles s'écrit ; un autre attribut renvoie `BadNotWritable` ;
- le type de la valeur doit être celui de la variable (`BadTypeMismatch`) ;
- un utilisateur sans droit d'écriture reçoit `BadUserAccessDenied` ; une variable non inscriptible, `BadNotWritable` ;
- **IndexRange** sur les String et ByteString : la nouvelle valeur doit avoir exactement le nombre d'éléments sélectionnés ;
- chaque écriture alimente l'historique et évalue l'alarme de la variable si elle en a, et émet un événement d'audit `AuditWriteUpdateEventType` avec l'ancienne et la nouvelle valeur si quelqu'un est abonné aux événements ([Événements](evenements.md#audit-des-écritures)).

**Fonctionnement interne** : l'écriture se fait sous le seqlock de la cellule, puis met à jour le tampon de changement du bloc de 64 cellules (un `store` avec `release`, environ 1 ns). Coût : 8,1 ns pour une variable sans historique, 17 ns pour une variable historisée (x86_64).

### HistoryRead et HistoryUpdate — [Partie 4 §5.11.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.3), [§5.11.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.5)

Voir [Historique](historique.md) et [Agrégats](agregats.md).

## Method : Call — [Partie 4 §5.12.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.12.2)

**Fonction** : appelle une méthode d'un objet, avec des arguments d'entrée et de sortie.

**fastua** implémente les méthodes suivantes ; les autres méthodes du namespace 0 sont marquées `Executable = false` et renvoient `BadMethodInvalid`, comme une méthode qui n'est pas un composant de l'objet appelé.

| Méthode | Objet | Page |
|---|---|---|
| `GetMonitoredItems`, `ResendData` | Server | [Abonnements](abonnements.md#méthodes-de-lobjet-server) |
| `ConditionRefresh`, `ConditionRefresh2` | ConditionType | [Alarmes](alarmes.md#conditionrefresh) |
| `Enable`, `Disable`, `AddComment` | condition | [Alarmes](alarmes.md#méthodes) |
| `Acknowledge`, `Confirm` | condition | [Alarmes](alarmes.md#méthodes) |
| `TimedShelve`, `OneShotShelve`, `Unshelve` (et variantes 2) | ShelvingState | [Alarmes](alarmes.md#mise-en-sommeil-shelving) |
| `Suppress`, `Unsuppress`, `RemoveFromService`, `PlaceInService`, `Silence`, `Reset` (et variantes 2) | condition | [Alarmes](alarmes.md#suppression-hors-service-silence-verrouillage) |
| `Respond`, `Respond2` | dialogue | [Alarmes](alarmes.md#dialogues) |

Les arguments sont vérifiés : `BadArgumentsMissing`, `BadTooManyArguments`, ou `BadInvalidArgument` avec `BadTypeMismatch` dans le résultat de l'argument fautif.

## Non implémenté

| Service | Raison |
|---|---|
| NodeManagement (AddNodes, AddReferences, DeleteNodes, DeleteReferences) | L'espace d'adresses est piloté par les fichiers de configuration. |
| Query (QueryFirst, QueryNext) | Rarement implémenté et non requis par le profil Standard 2017. |
| FindServersOnNetwork, RegisterServer, RegisterServer2 | Rôle d'un serveur de découverte (LDS), pas d'un serveur applicatif. |

## Tests

- [`tests/end_to_end.rs`](../crates/fastua/tests/end_to_end.rs) : chaque service, ses erreurs et ses limites.
- Les quatre clients tiers de la CI ([Conformité](conformite.md)) appellent tous ces services : parcours complet, Write et Read de chaque type de base, IndexRange, RegisterNodes, TranslateBrowsePaths, Call.
