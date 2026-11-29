# Abonnements (Subscriptions et MonitoredItems)

## En bref

Plutôt que de lire une valeur en boucle, un client s'**abonne** : il crée une *Subscription*, y ajoute des *MonitoredItems* (une variable à surveiller, ou les événements d'un objet), et le serveur lui envoie uniquement ce qui a changé, au rythme convenu. C'est le mode d'échange principal d'OPC UA pour la supervision.

Trois rythmes interviennent :

- l'**intervalle d'échantillonnage** (*sampling interval*) d'un MonitoredItem : à quelle fréquence le serveur regarde la valeur ;
- l'**intervalle de publication** (*publishing interval*) de la Subscription : à quelle fréquence il envoie les changements accumulés ;
- le **keep-alive** : s'il n'y a rien à envoyer pendant `MaxKeepAliveCount` intervalles, un message vide prouve que l'abonnement vit.

fastua implémente **tous** les services des Service Sets MonitoredItem et Subscription, avec des intervalles jusqu'à 0,05 ms.

## Ce que dit la norme

| Sujet | Norme |
|---|---|
| Modèle des MonitoredItems (échantillonnage, mode, filtre, file, déclenchement) | [Partie 4 §5.13.1](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1) |
| Filtres | [Partie 4 §5.13.1.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1.4), [§7.22](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22) |
| Paramètres de file (taille, `discardOldest`, bit Overflow) | [Partie 4 §5.13.1.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1.5) |
| DataChangeFilter (déclencheur, deadband) | [Partie 4 §7.22.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.2) |
| Deadband en pourcentage, EURange | [Partie 8 §7](https://reference.opcfoundation.org/Core/Part8/v105/docs/7), [§5.3.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2) |
| Modèle des Subscriptions (machine d'états, keep-alive, durée de vie) | [Partie 4 §5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14) |
| Republish | [Partie 4 §5.14.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14.6) |
| TransferSubscriptions | [Partie 4 §5.14.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14.7) |
| Rétablissement des connexions | [Partie 4 §6.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.7) |
| DataChangeNotification | [Partie 4 §7.25.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.25.2) |

## Services

| Service | Ce qu'il fait chez fastua |
|---|---|
| CreateSubscription | Crée un abonnement. Intervalle de publication borné par `--min-publishing-interval` (1 ms par défaut) et 1 h ; compteurs de keep-alive et de durée de vie révisés (durée de vie au moins trois fois le keep-alive). Au plus 100 abonnements par session. |
| ModifySubscription | Change intervalle, compteurs, `MaxNotificationsPerPublish`, priorité. |
| SetPublishingMode | Active ou suspend la publication (les items continuent d'échantillonner). |
| DeleteSubscriptions | Supprime des abonnements et leurs items. |
| CreateMonitoredItems | Ajoute des items (au plus 100 000 par abonnement) : nœud, attribut, IndexRange, mode, intervalle d'échantillonnage, filtre, taille de file, `discardOldest`. La valeur initiale est envoyée à la première publication. |
| ModifyMonitoredItems | Change intervalle, filtre, file. |
| SetMonitoringMode | `Disabled`, `Sampling` (échantillonne sans notifier) ou `Reporting`. |
| SetTriggering | Lie des items : quand un item déclencheur notifie, les items liés en mode `Sampling` notifient aussi. |
| DeleteMonitoredItems | Supprime des items. |
| Publish | Le client fournit à l'avance des requêtes Publish (au plus 32 en attente par session) ; le serveur répond à l'une d'elles quand un abonnement a quelque chose à envoyer. Chaque Publish acquitte aussi les messages reçus. |
| Republish | Renvoie un message non acquitté (les 64 derniers sont gardés par abonnement). |
| TransferSubscriptions | Déplace un abonnement vers une autre session. |

## Fonctionnement d'un cycle

```mermaid
sequenceDiagram
    participant C as Client
    participant T as Thread de connexion
    participant G as Groupe d'échantillonnage
    participant Q as Files des items
    C->>T: Publish (requête en attente)
    C->>T: Publish (requête en attente)
    loop toutes les sampling intervals
        T->>G: échantillonne les items dus
        G->>Q: copie les valeurs changées (entrées de 32 octets)
    end
    Note over T: fin du publishing interval
    T->>T: encode la NotificationMessage directement<br/>dans la PublishResponse
    T-->>C: PublishResponse (numéro de séquence n)
    C->>T: Publish (acquitte n)
    Note over T: n est retiré de la file de retransmission
```

Le thread de la connexion à laquelle la session est liée attend dans `ppoll` **la prochaine requête ou la prochaine échéance** (échantillonnage ou publication), avec une marge de minuterie (*timer slack*) de 1 ns. Avec `--busy-poll`, il boucle activement jusqu'à l'échéance. Aucun thread de minuterie séparé : pas de réveil croisé entre threads.

Une notification part **à la fin de l'intervalle de publication**, comme l'exige la norme : c'est l'intervalle de publication qui fixe la latence. Mesure en CI : écriture → notification en 0,53 ms (p50) avec des intervalles de 1 ms, et en 64 µs avec des intervalles de 0,1 ms et `--busy-poll`.

## Échantillonnage

**Fonctionnel** : un item n'est notifié que si sa valeur (ou son statut, selon le filtre) a changé depuis le dernier échantillon. Les items avec un IndexRange ne comparent et ne rapportent que les éléments sélectionnés.

**Technique** ([`subscription.rs`](../crates/fastua/src/subscription.rs)) :

- les items sont regroupés par intervalle d'échantillonnage ; les minuteries d'échantillonnage sont alignées en phase sur celle de publication, pour qu'un changement n'attende jamais plus d'un intervalle ;
- les cellules de valeur sont créées par **blocs de 64** qui partagent un *tampon de changement*. Chaque écriture y range, après la valeur, une valeur unique au couple (cellule, écriture) (`store` avec `release`, environ 1 ns sur l'écriture) ;
- un groupe garde ses items triés par bloc. Un passage lit le tampon de chaque bloc une fois et **saute le bloc s'il n'a pas bougé** : une valeur inchangée coûte quelques centièmes de nanoseconde (0,02 ns par item en CI). Dans un bloc qui a bougé, le compteur de changement de chaque item est comparé (lectures simples, ordonnées par la lecture `acquire` du tampon) ;
- une valeur numérique changée est copiée hors du seqlock dans une entrée fixe de 32 octets, gardée en ligne pour la taille de file par défaut de 1 ; coût complet d'une valeur changée (échantillon + file + encodage) : 22 ns par item.

## Filtres

### DataChangeFilter

- **Déclencheurs** : `Status`, `StatusValue` (par défaut) et `StatusValueTimestamp`.
- **Deadband absolu** : notifie seulement si `|nouvelle − dernière notifiée| > deadband`.
- **Deadband en pourcentage** ([Partie 8 §7](https://reference.opcfoundation.org/Core/Part8/v105/docs/7)) : sur les variables qui ont un `EURange` (AnalogItemType). Le pourcentage devient un deadband absolu de `pct / 100 × (High − Low)`, recalculé si un rechargement change la plage. Une variable sans EURange renvoie `BadFilterNotAllowed`.

### AggregateFilter

Un item peut recevoir une valeur agrégée par intervalle (moyenne, minimum…) au lieu de chaque changement, sur une variable historisée. Voir [Agrégats](agregats.md#aggregatefilter-sur-les-monitoreditems).

### EventFilter

Pour les items d'événements. Voir [Événements](evenements.md).

## Files

- Taille demandée bornée à 10 000 ; 1 par défaut.
- Quand la file est pleine, `discardOldest = true` écarte la plus ancienne valeur, sinon la plus récente est remplacée ; la valeur gardée au bord de la perte porte le bit **Overflow** du StatusCode, comme le décrit la [Partie 4 §5.13.1.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1.5).

## Machine d'états de publication

- **Keep-alive et durée de vie** par abonnement. Si le client n'envoie plus de Publish pendant `LifetimeCount` intervalles, l'abonnement expire et une `StatusChangeNotification` avec `BadTimeout` est envoyée.
- **`MaxNotificationsPerPublish`** respecté ; le surplus part dans les réponses suivantes avec `MoreNotifications`.
- **Priorités** : quand plusieurs abonnements d'une session sont prêts, le plus prioritaire reçoit la prochaine requête Publish.
- **Délai des requêtes Publish** : une requête en attente au-delà de son `timeoutHint` est répondue avec `BadTimeout`.
- **Acquittements** traités à l'arrivée de chaque Publish.
- **Retransmission** : les messages non acquittés restent disponibles pour Republish (64 par abonnement).

**Technique** : la NotificationMessage est encodée directement dans la PublishResponse. Une fois envoyée, ce tampon lui-même est **gardé pour Republish** et la connexion continue avec un tampon recyclé : aucune copie (sauf en SignAndEncrypt, où le message est copié avant le chiffrement en place). Une fois les files et tampons à leur taille, **rien n'est alloué** en régime établi pour les valeurs numériques ; [`tests/no_alloc.rs`](../crates/fastua/tests/no_alloc.rs) le vérifie avec un allocateur compteur sur 1 000 cycles de publication.

## Déplacer un abonnement

Utile quand un client perd sa connexion et rouvre une session neuve ([Partie 4 §6.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.7)) :

- **TransferSubscriptions** déplace un abonnement vers une session de **même identité utilisateur**, en renvoyant éventuellement les valeurs initiales (`sendInitialValues`). L'ancienne session reçoit une `StatusChangeNotification` `GoodSubscriptionTransferred`.
- Les abonnements d'une session fermée avec `deleteSubscriptions = false` restent transférables jusqu'à la fin de leur durée de vie.
- Le mutex d'une session n'est disputé que dans ce cas, quand une autre connexion prend ou donne un abonnement.

## Méthodes de l'objet Server

Définies par `ServerType` ([Partie 5 §6.3.1](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.1)), appelées par Call :

- **GetMonitoredItems(SubscriptionId)** renvoie les handles serveur et client des items de l'abonnement ;
- **ResendData(SubscriptionId)** renvoie la valeur courante de chaque item à la prochaine publication.

## Rechargement à chaud

Les items suivent les rechargements : une variable qui garde son NodeId et son type garde sa cellule, donc les items continuent sans interruption. Un nœud qui disparaît rapporte `BadNodeIdUnknown`.

## Limites

- Les deadbands en pourcentage exigent un `EURange` configuré.
- Les compteurs de diagnostic « republish », « transfer » et « late publish » ne sont pas tenus (0).

## Tests

- [`tests/subscriptions.rs`](../crates/fastua/tests/subscriptions.rs) : chaque service, files, déclenchement, transferts, durées de vie.
- [`tests/no_alloc.rs`](../crates/fastua/tests/no_alloc.rs) : absence d'allocation en régime établi.
- `cargo run --release --example bench` : coût d'échantillonnage et latence écriture → notification.
- En CI : asyncua (deadbands absolus et en pourcentage, rechargement), node-opcua, open62541 et la pile .NET (abonnement, GetMonitoredItems, TransferSubscriptions vers une seconde session).
