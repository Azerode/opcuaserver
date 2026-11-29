# Historique

## En bref

Une variable marquée `"Historizing": true` garde ses dernières valeurs (10 000 par défaut, réglable par `HistoryCapacity`). Un client peut alors :

- **lire le passé** (HistoryRead) : les valeurs brutes d'une plage de temps, les valeurs modifiées, la valeur à des instants donnés (interpolée), ou des valeurs agrégées par intervalle ([Agrégats](agregats.md)) ;
- **corriger le passé** (HistoryUpdate) : insérer, remplacer, mettre à jour ou supprimer des valeurs, chaque modification étant tracée avec son auteur.

Par défaut l'historique est en mémoire ; avec `--history-dir` il survit aux redémarrages. Avec `--event-history N`, l'objet Server garde aussi les N derniers événements.

## Ce que dit la norme

| Sujet | Norme |
|---|---|
| Services HistoryRead et HistoryUpdate | [Partie 4 §5.11.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.3), [§5.11.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.5) |
| Modèle d'information (attribut Historizing, HistoryServerCapabilities) | [Partie 11 §5](https://reference.opcfoundation.org/Core/Part11/v105/docs/5) |
| Utilisation des services, structures de détails | [Partie 11 §6](https://reference.opcfoundation.org/Core/Part11/v105/docs/6) |
| ReadRawModifiedDetails | [Partie 11 §6.5.3](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.5.3.1), lecture modifiée [§6.5.2.4](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.5.2.4) |
| ReadAtTimeDetails | [Partie 11 §6.5.5](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.5.5.2) |
| ReadEventDetails | [Partie 11 §6.5.2](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.5.2.1) |
| Codes de résultat | [Partie 11 §6.2.2](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.2.2) |
| ReadProcessedDetails | [Partie 13](https://reference.opcfoundation.org/Core/Part13/v105/docs/5), voir [Agrégats](agregats.md) |

## Utilisation

```json
{ "Name": "Level", "NodeId": "s=Level", "Type": "Double", "Historizing": true, "HistoryCapacity": 50000 }
```

La variable a alors l'attribut `Historizing` à vrai et les bits `HistoryRead` (et `HistoryWrite` si elle est inscriptible) de son `AccessLevel`. Chaque écriture, par un client ou par un rechargement, est enregistrée avec son statut et ses horodatages.

`Server/ServerCapabilities/HistoryServerCapabilities` décrit ce qui est supporté (`AccessHistoryDataCapability`, `InsertDataCapability`, `ReplaceDataCapability`, `UpdateDataCapability`, `DeleteRawCapability`, `DeleteAtTimeCapability`, `AccessHistoryEventsCapability`, `MaxReturnDataValues`, `MaxReturnEventValues`, fonctions d'agrégat…).

## HistoryRead

### Valeurs brutes (ReadRawModifiedDetails, `IsReadModified = false`)

- **Sens** : avant (début avant fin) ou arrière (début après fin, ou seulement une fin). Début inclus, fin exclue (les deux incluses s'ils sont égaux).
- **`NumValuesPerNode`** limite le nombre de valeurs ; au-delà, un **point de continuation** permet de lire la suite.
- **`ReturnBounds`** ajoute les valeurs juste avant et juste après la plage, ou une valeur de remplacement `BadBoundNotFound` s'il n'y en a pas.
- Au plus 10 000 valeurs par nœud et par appel (`MaxReturnDataValues`).

### Valeurs modifiées (`IsReadModified = true`)

Renvoie un **HistoryModifiedData** : les valeurs remplacées, supprimées ou insérées par HistoryUpdate, avec l'heure de la modification, son type et l'utilisateur.

### Valeurs à des instants (ReadAtTimeDetails)

La valeur à chaque instant demandé : interpolation linéaire (*sloped*) pour les nombres, avec le bit Interpolated dans le statut ; la dernière valeur avec `UncertainDataSubNormal` après la fin de l'historique ; `BadNoData` avant son début.

### Valeurs agrégées (ReadProcessedDetails)

Voir [Agrégats](agregats.md).

### Points de continuation

Ils contiennent le nœud, le type de lecture et la position où reprendre. Ils **n'occupent aucune mémoire côté serveur** et ne s'épuisent jamais (`MaxHistoryContinuationPoints` = 0, sans limite). Les libérer (`releaseContinuationPoints`) n'a donc rien à faire.

## HistoryUpdate

| Détail | Effet | Résultat par valeur |
|---|---|---|
| UpdateDataDetails, `Insert` | ajoute une valeur à un horodatage libre | `GoodEntryInserted` ou `BadEntryExists` |
| UpdateDataDetails, `Replace` | remplace une valeur existante | `GoodEntryReplaced` ou `BadNoEntryExists` |
| UpdateDataDetails, `Update` | insère ou remplace | `GoodEntryInserted` ou `GoodEntryReplaced` |
| DeleteRawModifiedDetails | supprime les valeurs brutes (ou modifiées) d'une plage | — |
| DeleteAtTimeDetails | supprime les valeurs à des instants donnés | par instant |

- Il faut un utilisateur avec droit d'écriture et une variable inscriptible (`BadUserAccessDenied`, `BadNotWritable`).
- Chaque modification va dans l'historique des modifications (lisible par `IsReadModified`) avec l'utilisateur, et émet un événement d'audit ([Événements](evenements.md)).

## Historique des événements

Avec `--event-history N` :

- l'objet Server (EventNotifier `SubscribeToEvents | HistoryRead`) enregistre les N derniers événements qu'il notifie (sauf les rejeux de ConditionRefresh), **même sans abonnement** ;
- HistoryRead avec **ReadEventDetails** les renvoie à travers un EventFilter : la *select clause* choisit les champs et la *where clause* les événements ([Événements](evenements.md#eventfilter)) ;
- la plage de temps fonctionne comme pour les valeurs brutes (avant, arrière, ou les `NumValuesPerNode` plus récents jusqu'à une fin) ;
- les points de continuation contiennent le numéro de séquence du prochain événement ; les événements sortis de l'historique entre-temps sont sautés ;
- `AccessHistoryEventsCapability`, `MaxReturnEventValues` (10 000) et `MaxNodesPerHistoryReadEvents` suivent l'option.

## Persistance (`--history-dir DIR`)

```mermaid
flowchart LR
    W[Écriture d'une variable historisée] -->|sous le verrou déjà pris,<br/>1 fois / 32 écritures| J[Journal en mémoire]
    W --> R[(Anneau en mémoire)]
    J -->|thread de fond,<br/>chaque seconde| F[fichier hash.fh<br/>ajout + fsync]
    U[HistoryUpdate,<br/>fichier abîmé ou trop gros] -->|réécriture complète<br/>fichier temporaire + rename| F
    F -->|au démarrage,<br/>avant l'écoute| R
```

- Un fichier par variable historisée, nommé par un hachage de l'URI de son namespace et de son identifiant : un changement d'index de namespace ne compte pas.
- Les écrivains **ne touchent jamais le disque** : une valeur enregistrée est aussi poussée dans un journal, sous le verrou d'historique déjà pris (une fois toutes les 32 écritures). Un thread de fond se réveille chaque seconde, encode chaque journal, l'ajoute au fichier et le synchronise.
- HistoryUpdate, un fichier abîmé (dernier enregistrement tronqué, autre type) ou un fichier de plus de deux fois la capacité provoquent une **réécriture complète** via un fichier temporaire et un renommage. L'historique des modifications est persisté aussi.
- Au démarrage, les fichiers sont relus **avant** que le serveur écoute ; les variables ajoutées par un rechargement sont restaurées au passage suivant.
- Un arrêt brutal perd **au plus la dernière seconde**.
- Format ([`persist.rs`](../crates/fastua/src/persist.rs)) : `FUAH`, version, type de valeur, clé, puis des enregistrements : étiquette 0 et une valeur (horodatage source, horodatage serveur, statut, Variant), ou étiquette 1, une modification (heure, type de mise à jour, utilisateur) et sa valeur.
- Coût : environ +4,5 ns par écriture historisée.

## Fonctionnement interne

[`history.rs`](../crates/fastua/src/history.rs) :

- **Stockage** : un anneau de `HistoryCapacity` valeurs par variable, trié par horodatage source (une écriture hors ordre est insérée à sa place). L'anneau n'alloue plus une fois plein.
- **Écriture** : une écriture teste un drapeau logé dans le remplissage de la cellule (aucun coût mesurable pour une variable non historisée). Une écriture historisée numérique, booléenne ou DateTime est d'abord **mise en attente dans un tampon sans verrou de 64 cases**, par de simples `store`, pendant que l'écrivain tient encore le seqlock de la cellule (il est donc le seul producteur). Le mutex de l'anneau n'est pris qu'**une fois toutes les 32 écritures**, pour y déplacer le lot d'un coup, et par les lecteurs, qui vident d'abord le tampon. Les autres types (String, ByteString, Guid) prennent le mutex à chaque écriture.
- **Lecture** : HistoryRead encode chaque DataValue directement depuis l'anneau, sous le verrou, sans copier les valeurs.
- **Rechargement** : l'historique survit aux rechargements qui gardent la variable. Un rechargement qui désactive `Historizing` garde les données, et le réactiver reprend le même historique.
- **Coûts mesurés** (x86_64) : écriture historisée 17 ns (contre 8,1 ns sans historique) ; HistoryRead brut de 1 000 valeurs : 9,7 ns par valeur.

## Limites

- Pas d'annotations.
- Pas de HistoryUpdate d'événements.
- Historique d'événements seulement sur l'objet Server.

## Tests

- [`tests/history.rs`](../crates/fastua/tests/history.rs) : chaque type de lecture et de mise à jour, bornes, points de continuation, persistance.
- En CI : asyncua (brut, points de continuation, agrégés), node-opcua (brut, point de continuation, Maximum, événements), open62541 (points de continuation), la pile .NET (brut, points de continuation, Count, à des instants, événements, HistoryUpdate insert).
