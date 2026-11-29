# Alarmes et conditions

## En bref

Une **alarme** signale à un opérateur qu'une grandeur est sortie de sa plage normale : niveau trop haut, porte ouverte. Elle a un **état** qui évolue (active ou non, acquittée ou non, confirmée ou non, en sommeil…) et chaque changement d'état est envoyé aux clients sous forme d'**événement**. L'opérateur agit sur l'alarme par des **méthodes** : acquitter, confirmer, commenter, mettre en sommeil.

Avec fastua, on ajoute une alarme à une variable en une ligne de configuration ; le serveur l'évalue à chaque écriture de la variable.

| Configuration | Type OPC UA créé | Cas d'usage |
|---|---|---|
| `"Alarm": {"High": 170, "HighHigh": 190, …}` | ExclusiveLimitAlarmType | Grandeur analogique avec seuils (niveau, température) |
| `"Alarm": {"Normal": false}` | OffNormalAlarmType | État qui doit rester à une valeur (porte fermée, défaut absent) |
| `"Dialog": {"Prompt": …, "Options": […]}` | DialogConditionType | Question posée à l'opérateur (confirmer un redémarrage) |

## Ce que dit la norme

| Sujet | Norme |
|---|---|
| Concepts (conditions, acquittement, branches, synchronisation) | [Partie 9 §4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4) |
| États précédents et branches de conditions | [Partie 9 §4.4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4.4) |
| Synchronisation des états, ConditionRefresh | [Partie 9 §4.5](https://reference.opcfoundation.org/Core/Part9/v105/docs/4.5), [§5.5.7](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.5.7) |
| Modèle de condition (ConditionType, Enable, Disable, AddComment) | [Partie 9 §5.5](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.5) |
| Dialogues | [Partie 9 §5.6](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.6) |
| Acquittement et confirmation | [Partie 9 §5.7](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.7) |
| Modèle d'alarme (AlarmConditionType, suppression, hors service, silence, verrouillage) | [Partie 9 §5.8](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8), [§5.8.2](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.2), [§5.8.12](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.12) |
| Mise en sommeil (ShelvedStateMachineType) | [Partie 9 §5.8.17](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.17) |
| Alarmes de seuil | [Partie 9 §5.8.18](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.18), [§5.8.19](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.19) |
| Alarmes discrètes, OffNormalAlarmType | [Partie 9 §5.8.24](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.24), [§5.8.24.2](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.24.2) |

## Utilisation

```json
{ "Name": "Level", "NodeId": "s=Level", "Type": "Double",
  "Alarm": { "HighHigh": 190, "High": 170, "Low": 20, "LowLow": 5,
             "Deadband": 2, "Severity": 700, "Message": "Niveau cuve 1",
             "MaxTimeShelved": 3600000, "Latching": false } }
```

Référence complète des champs : [Configuration](configuration.md#champ-alarm).

L'alarme devient un objet `<Name>Alarm` (`ns=<ns>;s=__alarm/<NodeId>`), relié à la variable par une référence `HasCondition`. Sa ConditionClass est `ProcessConditionClassType`. Les événements sont émis sur l'objet Server : un client s'abonne aux événements de `Server` ([Événements](evenements.md)) avec un filtre `OfType(AlarmConditionType)`.

## Cycle de vie d'une alarme

```mermaid
stateDiagram-v2
    direction LR
    state "Normal" as N
    state "Active, non acquittée" as AU
    state "Active, acquittée" as AA
    state "Inactive, non acquittée" as IU
    state "Inactive, à confirmer" as IC
    [*] --> N
    N --> AU: valeur hors seuil
    AU --> AA: Acknowledge
    AU --> IU: retour à la normale
    AA --> IC: retour à la normale
    IU --> IC: Acknowledge
    IC --> N: Confirm
    AA --> AU: seuil plus sévère
```

- `Retain` est vrai tant que l'alarme est active ou attend un acquittement ou une confirmation : c'est ce qui la fait apparaître dans la liste des alarmes d'un client.
- Une alarme qui redevient active alors que son occurrence précédente n'est pas acquittée et confirmée crée une **branche** (voir plus bas).

## Évaluation

- **Déclenchement** : chaque écriture de la variable évalue la condition. Les variables sans alarme ne paient qu'un test de bit dans le remplissage de leur cellule.
- **Alarme de seuil** : le seuil le plus sévère franchi l'emporte (HighHigh avant High, LowLow avant Low). On ne quitte un état de seuil que lorsque la valeur est revenue de `Deadband` du côté normal (hystérésis), ce qui évite le battement autour d'un seuil.
- **Alarme de non-normalité** : active dès que la valeur diffère de `Normal`.
- **Qualité** : une valeur Bad conserve l'état et ne met à jour que le champ `Quality`.
- **Nouvelle sévérité** : un nouvel état, ou un état plus sévère, exige un nouvel acquittement et une nouvelle confirmation.

## Événements

Chaque changement d'état émet un événement du type de l'alarme, avec tous les champs du type :

| Groupe | Champs |
|---|---|
| BaseEventType | EventId, EventType, SourceNode (la variable), SourceName, Time, ReceiveTime, Message, Severity |
| ConditionType | ConditionId (attribut NodeId de ConditionType), ConditionName, ConditionClassId, BranchId, Retain, EnabledState (et Id), Quality, LastSeverity, Comment, ClientUserId |
| AcknowledgeableConditionType | AckedState, ConfirmedState (et Id, TransitionTime) |
| AlarmConditionType | ActiveState (Id, EffectiveDisplayName, TransitionTime), SuppressedState, OutOfServiceState, SilenceState, LatchedState, ShelvingState (CurrentState, LastTransition, UnshelveTime), SuppressedOrShelved, MaxTimeShelved |
| LimitAlarmType et ExclusiveLimitAlarmType | HighHighLimit, HighLimit, LowLimit, LowLowLimit, LimitState/CurrentState |

Les select clauses utilisent des chemins de BrowseNames comme `ActiveState/Id` ou `LimitState/CurrentState`.

## Méthodes

Toutes s'appellent par le service Call sur la condition, avec la méthode de son type ([Services](services.md#method--call--partie-4-5122)).

| Méthode | Effet | Erreurs |
|---|---|---|
| `Acknowledge(EventId, Comment)` | L'opérateur a vu l'alarme | `BadEventIdUnknown` (EventId qui n'est pas le dernier de la condition ou d'une de ses branches), `BadConditionBranchAlreadyAcked` |
| `Confirm(EventId, Comment)` | L'action corrective est faite | `BadConditionBranchAlreadyConfirmed` |
| `AddComment(EventId, Comment)` | Ajoute un commentaire | `BadEventIdUnknown` |
| `Enable()`, `Disable()` | Active ou désactive la surveillance (droit d'écriture) | `BadConditionAlreadyEnabled`, `BadConditionAlreadyDisabled` ; les autres méthodes renvoient `BadConditionDisabled` sur une condition désactivée |

### ConditionRefresh

`ConditionRefresh(SubscriptionId)` et `ConditionRefresh2(SubscriptionId, MonitoredItemId)` (sur ConditionType) permettent à un client qui vient de se connecter de connaître l'état courant de toutes les alarmes : le serveur envoie `RefreshStartEvent`, chaque condition retenue (et ses branches), puis `RefreshEndEvent`, à cet abonnement (ou à cet item) seulement. RefreshStart et RefreshEnd passent quelle que soit la where clause, pour qu'un client qui filtre sur ses types d'alarmes les voie quand même.

## Mise en sommeil (shelving)

Un opérateur peut **mettre en sommeil** une alarme gênante (capteur en maintenance) pendant un temps donné. Chaque condition a un objet `ShelvingState` (`ns=<ns>;s=__alarm/<NodeId>/ShelvingState`, ShelvedStateMachineType), sur lequel (ou sur la condition) on appelle :

| Méthode | Effet |
|---|---|
| `TimedShelve(ShelvingTime)` / `TimedShelve2(ShelvingTime, Comment)` | En sommeil pendant `ShelvingTime` ms ; fin automatique (vérifiée chaque seconde) |
| `OneShotShelve()` / `OneShotShelve2(Comment)` | En sommeil jusqu'au retour à la normale de l'alarme |
| `Unshelve()` / `Unshelve2(Comment)` | Fin de la mise en sommeil |

Erreurs : `BadConditionAlreadyShelved`, `BadConditionNotShelved`, `BadShelvingTimeOutOfRange` (durée non positive ou supérieure à `MaxTimeShelved`). Les événements portent `ShelvingState/CurrentState` (et Id), `LastTransition` (Id, TransitionTime), `UnshelveTime` (ms restantes), `SuppressedOrShelved` et `MaxTimeShelved`. Une alarme en sommeil **émet toujours ses événements** : c'est au client de la masquer d'après `SuppressedOrShelved`, comme le prévoit la norme.

## Suppression, hors service, silence, verrouillage

| Méthode | Effet | État |
|---|---|---|
| `Suppress` / `Unsuppress` (droit d'écriture) | Suppression par la logique (alarme non pertinente dans l'état de l'installation) | SuppressedState |
| `RemoveFromService` / `PlaceInService` (droit d'écriture) | Alarme hors service (équipement retiré) | OutOfServiceState |
| `Silence` | Fait taire l'alarme sonore jusqu'à la prochaine occurrence | SilenceState |
| `Reset` | Avec `"Latching": true`, l'alarme reste active jusqu'à ce `Reset`, qui exige que la valeur soit revenue à la normale (`BadInvalidState` sinon) | LatchedState |

Chacune a une variante 1.05 (`Suppress2`, …, `Reset2`) qui prend un commentaire. Un appel qui ne change rien n'émet rien. `SuppressedOrShelved` est vrai quand l'alarme est en sommeil, supprimée ou hors service ; les événements partent quand même.

## Dialogues

Un **dialogue** (DialogConditionType, [Partie 9 §5.6](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.6)) pose une question à l'opérateur et attend sa réponse.

```json
{ "Name": "Restart", "NodeId": "s=Restart", "Type": "Int32",
  "Dialog": { "Prompt": "Redémarrer la ligne ?", "Options": ["Oui", "Non"], "Default": 1, "Ok": 0, "Cancel": 1 } }
```

```mermaid
sequenceDiagram
    participant App as Application (automate, script)
    participant S as fastua
    participant Op as Client opérateur
    App->>S: Write Restart = -1 (question en attente)
    S-->>Op: événement DialogConditionType (DialogState actif, Prompt, options)
    Op->>S: Call Respond(0) sur RestartDialog
    S->>S: écrit 0 dans Restart, ferme le dialogue
    S-->>Op: événement (dialogue inactif, LastResponse = 0)
    App->>S: Read Restart = 0 (réponse « Oui »)
```

- La variable doit être numérique signée. Une valeur négative ouvre le dialogue ; toute valeur ≥ 0 le ferme (l'application a reçu sa réponse ou retire la question).
- `Respond(SelectedResponse)` (ou `Respond2` avec un commentaire) vérifie l'index (`BadDialogNotActive`, `BadDialogResponseInvalid`) et l'écrit dans la variable.
- Les événements portent DialogState, Prompt, ResponseOptionSet, DefaultResponse, OkResponse, CancelResponse et LastResponse.

## Branches

Une alarme qui redevient active alors que son occurrence précédente n'est pas encore acquittée et confirmée **garde cette occurrence comme branche** ([Partie 9 §4.4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4.4)) ; un seuil plus sévère reste la même occurrence.

- La branche est signalée immédiatement avec son `BranchId`, garde son état et ses propres EventIds : Acknowledge, Confirm et AddComment avec l'EventId d'une branche n'agissent que sur elle.
- Une fois acquittée et confirmée, elle est signalée avec `Retain = false` puis supprimée.
- ConditionRefresh signale les branches retenues après leur condition ; désactiver la condition les supprime ; au plus 64 par condition.

## Fonctionnement interne

[`alarms.rs`](../crates/fastua/src/alarms.rs) :

- La condition est attachée à la cellule de la variable (structure annexe) ; le bit `HOOK_ALARM` de la cellule déclenche son évaluation à l'écriture.
- L'état (actif, acquitté, confirmé, niveau, sommeil, branches…) est protégé par un mutex propre à la condition, pris seulement à l'écriture de la variable ou à l'appel d'une méthode.
- Les événements passent par l'EventBus commun ([Événements](evenements.md#fonctionnement-interne)).
- Le thread `fastua-sessions` termine les mises en sommeil temporisées chaque seconde.
- **Rechargements** : les états survivent ; de nouveaux seuils ou une nouvelle sévérité s'appliquent à l'évaluation suivante ; une alarme retirée disparaît.

## Limites

- Les variables d'état de la condition (ActiveState, AckedState…) ne sont pas des nœuds parcourables : leurs valeurs voyagent dans les événements. Un client qui lit ces nœuds au lieu de s'abonner ne les trouvera pas.
- Pas d'autres types d'alarmes (NonExclusiveLimitAlarm, taux de variation, déviation, alarmes discrètes autres que OffNormal).
- Pas de méthodes d'audit spécifiques aux conditions (AuditConditionEventType).

## Tests

- [`tests/alarms.rs`](../crates/fastua/tests/alarms.rs) : évaluation, méthodes, ConditionRefresh, sommeil, suppression, verrouillage, dialogues, branches, rechargements.
- En CI : asyncua (alarmes et ConditionRefresh), node-opcua (alarme et Acknowledge), la pile .NET (Acknowledge par Call).
