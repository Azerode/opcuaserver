# Événements

## En bref

Un **événement** est une notification ponctuelle, par opposition à une valeur qui évolue : « un utilisateur s'est connecté », « la variable X a été écrite par operator », « la configuration a été rechargée », « l'alarme Niveau est passée en High ». Chaque événement a un **type** (BaseEventType et ses sous-types) qui fixe ses champs : EventId, EventType, SourceNode, SourceName, Time, Message, Severity, et des champs propres au sous-type.

Pour les recevoir, un client crée un MonitoredItem sur l'attribut `EventNotifier` d'un objet notifieur, avec un **EventFilter** qui dit quels champs il veut (*select clauses*) et quels événements l'intéressent (*where clause*). Chez fastua, le notifieur est l'objet **Server** (`i=2253`), qui reçoit tous les événements du serveur.

## Ce que dit la norme

| Sujet | Norme |
|---|---|
| Modèle d'événements, BaseEventType | [Partie 3 §9 (Standard EventTypes)](https://reference.opcfoundation.org/specs/OPC-10000-3/9) |
| Types d'événements du namespace 0 (audit, système, changement de modèle, débordement de file…) | [Partie 5 §6.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4) |
| EventFilter | [Partie 4 §7.22.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.3) |
| ContentFilter (where clause, opérateurs) | [Partie 4 §7.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.7) |
| Audit | [Partie 4 §6.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.5) |
| Files d'événements, EventQueueOverflowEventType | [Partie 4 §5.13.1.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1.5) |

## Événements émis par fastua

| Origine | Type | Contenu |
|---|---|---|
| Création de session | AuditCreateSessionEventType | SessionId, ClientUserId, certificat, délai révisé ; `SourceName` = `Session/CreateSession` |
| Activation de session (réussie ou non) | AuditActivateSessionEventType | identité utilisateur ; `Status = false` en cas d'échec ; `Session/ActivateSession` |
| Fermeture, expiration de session | AuditSessionEventType | `Session/CloseSession`, `Session/Timeout` |
| Chaque opération de Write | AuditWriteUpdateEventType | AttributeId, IndexRange, OldValue, NewValue, `Status` ; la source est le nœud écrit |
| HistoryUpdate | AuditHistoryValueUpdateEventType, AuditHistoryRawModifyDeleteEventType, AuditHistoryAtTimeDeleteEventType | UpdatedNode, ParameterDataTypeId, PerformInsertReplace |
| Rechargement réussi | BaseModelChangeEventType | sévérité 100 |
| Rechargement refusé | SystemEventType | sévérité 700, message d'erreur dans `Message` |
| Changement d'état d'une alarme ou d'un dialogue | type de la condition | voir [Alarmes](alarmes.md#événements) |
| File d'un item pleine | EventQueueOverflowEventType | inséré dans la file de l'item |

Tous ces types, avec leurs déclarations de champs, sont dans le namespace 0 : un client peut construire ses filtres en parcourant `Types/ObjectTypes/BaseObjectType/BaseEventType`.

### Audit des écritures

Le serveur annonce `Auditing = true`. Chaque opération de Write, réussie ou non, produit un AuditWriteUpdateEventType avec l'ancienne et la nouvelle valeur, ce qui permet de tracer qui a modifié quoi. L'événement n'est construit que si quelqu'un est abonné aux événements : sinon un Write ne paie qu'une lecture atomique relâchée.

## EventFilter

### Select clauses

Chaque *select clause* désigne un champ par un type d'événement et un chemin de BrowseNames (`Message`, `Severity`, `ActiveState/Id`…). fastua supporte les champs de BaseEventType et de ses sous-types. Un champ que l'événement n'a pas vaut un Variant nul, comme le `ConditionId` d'un événement qui n'est pas une condition (le `ConditionId` d'une condition est l'attribut NodeId de ConditionType, voir [Alarmes](alarmes.md#événements)).

### Where clause

La *where clause* est un ContentFilter : une liste d'éléments, chacun un opérateur et des opérandes (littéral, attribut d'événement, résultat d'un autre élément).

| Opérateurs supportés |
|---|
| `Equals`, `IsNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual` |
| `Like` (motifs `%`, `_`, `[...]`) |
| `Not`, `And`, `Or` (logique à trois valeurs de SQL) |
| `Between`, `InList` |
| `OfType` (le type de l'événement ou un sous-type) |
| `BitwiseAnd`, `BitwiseOr` |

`Cast`, `InView` et `RelatedTo` renvoient `BadFilterOperatorUnsupported`. Les erreurs sont détaillées par élément et par opérande dans l'`EventFilterResult`, avec `BadEventFilterInvalid` comme statut de l'item.

Exemple : recevoir les alarmes de sévérité ≥ 500 et les écritures.

```
Select : EventId, EventType, SourceName, Time, Message, Severity
Where  : Or( And( OfType(AlarmConditionType), GreaterThanOrEqual(Severity, 500) ),
             OfType(AuditWriteUpdateEventType) )
```

## Files

- Une taille de file demandée de 0 donne 1 000 événements.
- Quand une file déborde, un événement **EventQueueOverflowEventType** prend la place de l'événement le plus ancien (`discardOldest`) ou du plus récent, pour que le client sache qu'il a perdu des événements.

## Fonctionnement interne

[`events.rs`](../crates/fastua/src/events.rs) :

```mermaid
flowchart LR
    W[Write, session,<br/>reload, alarme] -->|emit : 1 verrou court| R[(EventBus<br/>anneau de 4096)]
    R -->|curseur, lu quand<br/>l'abonnement est servi| I1[Item d'événements A]
    R --> I2[Item d'événements B]
    I1 --> F1[EventFilter → EventFieldList]
    I2 --> F2[EventFilter → EventFieldList]
```

- Les événements vont dans un **anneau de 4 096** partagé par toutes les sessions.
- Un item d'événements garde un **curseur** dans l'anneau et ne le lit que lorsque son abonnement est servi. Les abonnements sans item d'événements ne le regardent jamais.
- Émettre un événement alors que personne n'est abonné coûte **une lecture atomique**.
- Un lecteur lent qui prend plus de 4 096 événements de retard reçoit un événement de débordement.
- Coût mesuré d'un événement serveur jusqu'à son EventFieldList (where clause, 6 champs) : environ 340 ns (x86_64).

## Historique d'événements

Avec `--event-history N`, l'objet Server garde les N derniers événements pour HistoryRead. Voir [Historique](historique.md#historique-des-événements).

## Limites

- Seul l'objet Server est notifieur ; les objets des namespaces configurés ne le sont pas (les événements d'alarme ont pour source la variable et sont émis via Server).
- Les champs `OldValues` / `NewValues` des événements d'audit de HistoryUpdate ne sont pas remplis.
- Opérateurs `Cast`, `InView`, `RelatedTo` non supportés.

## Tests

- [`tests/events.rs`](../crates/fastua/tests/events.rs) : types, select et where clauses, débordement, audit.
- En CI : asyncua (where clauses), node-opcua (événements d'audit), la pile .NET (where clause `OfType`), open62541.
