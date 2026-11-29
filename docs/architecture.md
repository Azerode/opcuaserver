# Architecture

## En bref

fastua est un unique binaire sans runtime asynchrone. Chaque connexion cliente a son propre thread bloquant, qui fait tout pour elle : lecture du socket, sécurité, exécution des services, échantillonnage des abonnements et envoi des réponses. Les données partagées (espace d'adresses, valeurs) sont organisées pour que ces threads ne se bloquent jamais entre eux sur le chemin d'une lecture.

Le principe directeur du projet est que **chaque cycle CPU compte** : toute fonctionnalité est conçue pour ne rien coûter aux requêtes qui ne l'utilisent pas.

## Vue d'ensemble

```mermaid
flowchart TB
    subgraph Disque
        CFG[config/*.json]
        PKI[pki/]
        HIST[history-dir/]
    end
    subgraph Processus fastua
        RL[Thread reload<br/>inotify + debounce 50 ms]
        STORE[(Store<br/>pointeur atomique vers le snapshot)]
        SW[Thread fastua-sessions<br/>toutes les secondes :<br/>expiration des sessions,<br/>fin des mises en sommeil]
        LD[Thread fastua-load<br/>permis de busy-poll]
        PS[Thread de persistance<br/>historique, chaque seconde]
        ACC[Thread d'acceptation opc.tcp]
        C1[Thread connexion 1]
        C2[Thread connexion N]
        HT[Threads HTTPS<br/>un par connexion TLS]
        BUS[(EventBus<br/>anneau de 4096 événements)]
        SESS[(Sessions)]
    end
    CFG --> RL --> STORE
    PKI --> C1
    ACC --> C1 & C2
    C1 & C2 & HT --> STORE
    C1 & C2 & HT --> SESS
    C1 & C2 & HT --> BUS
    STORE --> PS --> HIST
    SW --> SESS
```

| Élément | Rôle | Source |
|---|---|---|
| Thread d'acceptation | `accept()` sur le port opc.tcp, crée un thread par connexion (`TCP_NODELAY`). | [`server.rs`](../crates/fastua/src/server.rs) |
| Thread de connexion | Protocole UA TCP, SecureChannel, appel des services, pilotage des abonnements de ses sessions. | [`channel.rs`](../crates/fastua/src/channel.rs) |
| Store | Pointeur atomique vers le snapshot courant de l'espace d'adresses. | [`reload.rs`](../crates/fastua/src/reload.rs) |
| Thread reload | Surveille le répertoire de configuration et publie un nouveau snapshot. | [`reload.rs`](../crates/fastua/src/reload.rs) |
| Thread `fastua-sessions` | Chaque seconde : expire les sessions inactives, termine les mises en sommeil temporisées des alarmes. | [`server.rs`](../crates/fastua/src/server.rs) |
| Thread `fastua-load` | Seulement avec `--busy-poll` : mesure la charge CPU toutes les 2 ms et distribue les permis de boucle active. | [`server.rs`](../crates/fastua/src/server.rs) |
| Thread de persistance | Seulement avec `--history-dir` : écrit l'historique sur disque chaque seconde. | [`persist.rs`](../crates/fastua/src/persist.rs) |
| Threads HTTPS | Seulement avec `--https-listen` : un thread par connexion TLS. | [`https.rs`](../crates/fastua/src/https.rs) |
| EventBus | Anneau d'événements partagé par toutes les sessions. | [`events.rs`](../crates/fastua/src/events.rs) |

## Pourquoi un thread par connexion, sans Tokio

Un runtime asynchrone (Tokio, io_uring) multiplexe beaucoup de connexions sur peu de threads, ce qui est utile avec des milliers de clients. Un serveur OPC UA industriel en a typiquement quelques-uns à quelques dizaines, et chacun attend une réponse la plus rapide possible. Un thread bloquant par connexion :

- évite le passage par un ordonnanceur de tâches et les réveils croisés entre threads ;
- garde toutes les données d'une connexion (tampons, clés, abonnements) dans le cache d'un seul cœur ;
- permet le *busy-poll* : le thread peut surveiller sa socket en boucle active et répondre sans attendre l'ordonnanceur du noyau.

Ce choix a été mesuré, pas supposé : une variante io_uring (avec SQPOLL) a été écrite et comparée en CI. Elle était équivalente à un client, plus lente à quelques clients, et ne gagnait 10 à 20 % qu'au-delà de 64 clients sur x86. Elle n'a pas été conservée. Détails dans [Performance](performance.md#expériences-écartées).

## Chemin d'une requête

Exemple d'un `Read` sur un canal `SignAndEncrypt` :

```mermaid
sequenceDiagram
    participant Cl as Client
    participant T as Thread de connexion
    participant AS as Snapshot (lecture seule)
    participant V as ValueCell (seqlock)
    Cl->>T: chunk MSG chiffré
    Note over T: un seul recv() dans le tampon de réception<br/>(plusieurs requêtes pipelinées possibles)
    T->>T: vérifie le jeton et le numéro de séquence,<br/>déchiffre et vérifie la signature en place
    T->>T: décode RequestHeader (chemin rapide à disposition fixe)
    T->>AS: NodeId → index (table directe pour les ids numériques)
    AS->>V: lecture sans attente (seqlock)
    V-->>T: valeur, statut, horodatages
    T->>T: encode la réponse directement dans le tampon d'émission,<br/>signe et chiffre en place
    T->>Cl: un seul write()
```

Points clés :

1. **Réception** : le tampon de réception est alloué une fois par connexion. Un `recv` ramène une requête entière, et souvent les suivantes si le client les envoie en rafale ([`net.rs`](../crates/fastua/src/net.rs)).
2. **Sécurité** : la vérification et le déchiffrement se font dans le tampon, sans copie. Les états HMAC sont précalculés par clé de canal ([`crypto.rs`](../crates/fastua/src/crypto.rs), [`ecc.rs`](../crates/fastua/src/ecc.rs)).
3. **Décodage** : les chaînes et ByteStrings sont des tranches empruntées au tampon (zéro copie). Toute longueur est bornée avant allocation, donc un client hostile ne peut pas faire allouer plus que ce qu'il a envoyé ([`codec.rs`](../crates/fastua/src/codec.rs)).
4. **Aiguillage** : `services::dispatch` lit le NodeId du type de requête et appelle le gestionnaire ([`services.rs`](../crates/fastua/src/services.rs), [`sub_services.rs`](../crates/fastua/src/sub_services.rs), [`history.rs`](../crates/fastua/src/history.rs)).
5. **Encodage** : il n'y a pas de structure de réponse intermédiaire, le gestionnaire écrit directement les octets de la réponse derrière un en-tête réservé.
6. **Émission** : une réponse en un seul chunk (le cas courant) part en un seul appel système. Une grosse réponse est découpée en chunks assemblés dans un tampon de sortie réutilisé, puis envoyée elle aussi en un seul `write`. Si elle dépasse les limites annoncées par le client (taille de message, nombre de chunks), le client reçoit `BadResponseTooLarge`.

## Stockage des valeurs

Chaque variable configurée possède une **ValueCell** ([`value.rs`](../crates/fastua/src/value.rs)) :

- Les scalaires numériques, booléens et DateTime sont dans un **seqlock** : l'écrivain incrémente un compteur de séquence, écrit, puis l'incrémente à nouveau. Le lecteur lit le compteur, la valeur, relit le compteur et recommence s'il a changé. Une lecture ne bloque jamais et **n'écrit rien en mémoire partagée** : cent clients qui lisent la même variable ne se disputent pas la ligne de cache.
- Les valeurs de taille variable (String, ByteString, Guid) utilisent un court mutex.
- Les cellules sont créées par **blocs de 64** qui partagent un *tampon de changement* (change stamp). Chaque écriture y range une valeur unique au couple (cellule, écriture). Un passage d'échantillonnage peut donc sauter 64 variables inchangées avec une seule lecture atomique ([Abonnements](abonnements.md#échantillonnage)).
- Un octet de **crochets** (hooks), logé dans le remplissage de la première ligne de cache, indique si une écriture doit aussi alimenter l'historique ou évaluer une alarme. Une variable sans historique ni alarme ne paie qu'un test de bit.
- L'historique et l'alarme éventuels sont dans une structure annexe allouée seulement pour les variables qui en ont.

## Espace d'adresses et snapshots

L'espace d'adresses ([`address_space.rs`](../crates/fastua/src/address_space.rs)) est **immuable** une fois construit :

- toutes les références sont résolues en index `u32` denses à la construction : un Browse ne hache rien après le nœud de départ ;
- les NodeIds numériques des namespaces denses (dont le namespace 0) sont trouvés par une table directe, les autres par une table de hachage FxHash ;
- le namespace 0 complet est compilé dans le binaire et fusionné à chaque construction ([Espace d'adresses](espace-adresses.md)).

### Rechargement à chaud

```mermaid
sequenceDiagram
    participant FS as Répertoire config
    participant RL as Thread reload
    participant ST as Store (ArcSwap)
    participant RQ as Threads de requête
    FS-->>RL: événement inotify
    Note over RL: attend 50 ms de calme<br/>(les éditeurs écrivent en plusieurs fois)
    RL->>RL: relit tout le répertoire,<br/>construit un nouveau snapshot à part
    alt fichier invalide
        RL->>RQ: événement SystemEventType (sévérité 700)<br/>l'ancien snapshot reste actif
    else configuration valide
        RL->>ST: échange atomique du pointeur
        RL->>RQ: événement BaseModelChangeEventType
    end
    RQ->>ST: chaque requête charge le snapshot courant
```

- Les threads de requête gardent le snapshot qu'ils ont chargé jusqu'à la fin de la requête. Ils ne prennent aucun verrou et n'attendent jamais un rechargement.
- Une variable qui garde son NodeId et son type **garde la même ValueCell** : sa valeur, son historique et l'état de son alarme survivent au rechargement, et aucune écriture en cours n'est perdue.
- L'index d'un namespace reste stable pendant toute la vie du processus, même si le fichier disparaît puis revient.
- Sous Linux la surveillance utilise inotify ; ailleurs, une scrutation des dates de modification.

## Sessions et abonnements

- Les sessions sont stockées dans l'état partagé du serveur. Une session est **liée à la connexion** qui l'a activée : c'est le thread de cette connexion qui pilote ses abonnements, en attendant dans `ppoll` la prochaine requête ou la prochaine échéance d'échantillonnage ou de publication.
- Le mutex d'une session n'est disputé que lorsqu'une autre connexion lui transfère ou lui reprend un abonnement (TransferSubscriptions).
- L'activité d'une session est un simple drapeau, converti en horodatage par le thread `fastua-sessions` chaque seconde : aucune lecture d'horloge précise sur le chemin d'une requête. Une session expire donc avec au plus une seconde de retard.

## Organisation du code

Tout le serveur est dans la crate [`crates/fastua`](../crates/fastua).

| Module | Contenu | Partie de la norme |
|---|---|---|
| [`main.rs`](../crates/fastua/src/main.rs) | Ligne de commande, démarrage | — |
| [`server.rs`](../crates/fastua/src/server.rs) | État partagé, endpoints, sessions, limites, threads de service | Partie 4 §5.7 |
| [`channel.rs`](../crates/fastua/src/channel.rs) | UA TCP (HEL/ACK/ERR), chunks, SecureChannel | Partie 6 §6.7, §7.1 |
| [`net.rs`](../crates/fastua/src/net.rs) | Réception non bloquante, `SO_BUSY_POLL` | — |
| [`codec.rs`](../crates/fastua/src/codec.rs), [`types.rs`](../crates/fastua/src/types.rs) | Encodage UA Binary, types de base, NodeId | Partie 6 §5.2 |
| [`crypto.rs`](../crates/fastua/src/crypto.rs) | Politiques RSA | Partie 6 §6, Partie 7 |
| [`ecc.rs`](../crates/fastua/src/ecc.rs) | Politiques ECC | Partie 6 §6.8, Partie 7 |
| [`pki.rs`](../crates/fastua/src/pki.rs) | Magasin et validation de certificats | Partie 4 §6.1.3, Partie 12 annexe F |
| [`users.rs`](../crates/fastua/src/users.rs) | Utilisateurs, mots de passe, droits | Partie 4 §7.41 |
| [`https.rs`](../crates/fastua/src/https.rs) | Transport HTTPS | Partie 6 §7.4 |
| [`json.rs`](../crates/fastua/src/json.rs) | Encodage UA JSON (transcodage) | Partie 6 §5.4 |
| [`config.rs`](../crates/fastua/src/config.rs) | Lecture des fichiers de namespace | — |
| [`reload.rs`](../crates/fastua/src/reload.rs) | Rechargement à chaud | — |
| [`address_space.rs`](../crates/fastua/src/address_space.rs) | Snapshot de l'espace d'adresses, objet Server | Partie 3, Partie 5 |
| [`ns0.rs`](../crates/fastua/src/ns0.rs), [`ns0_ref_types.rs`](../crates/fastua/src/ns0_ref_types.rs) | Namespace 0 compilé | Partie 5 |
| [`value.rs`](../crates/fastua/src/value.rs) | ValueCell, seqlock, crochets | — |
| [`services.rs`](../crates/fastua/src/services.rs) | Services Discovery, Session, View, Attribute | Partie 4 §5.5 à §5.11 |
| [`sub_services.rs`](../crates/fastua/src/sub_services.rs), [`subscription.rs`](../crates/fastua/src/subscription.rs) | Services et moteur d'abonnements, Call | Partie 4 §5.12 à §5.14 |
| [`events.rs`](../crates/fastua/src/events.rs) | Bus d'événements, EventFilter | Partie 4 §7.7, §7.22.3 |
| [`history.rs`](../crates/fastua/src/history.rs), [`persist.rs`](../crates/fastua/src/persist.rs) | Historique et persistance | Partie 11 |
| [`aggregates.rs`](../crates/fastua/src/aggregates.rs) | Agrégats | Partie 13 |
| [`alarms.rs`](../crates/fastua/src/alarms.rs) | Alarmes et conditions | Partie 9 |
| [`diagnostics.rs`](../crates/fastua/src/diagnostics.rs) | Compteurs de diagnostic | Partie 5 §6.3 |
| [`client.rs`](../crates/fastua/src/client.rs) | Client minimal pour les tests et les benchmarks (pas un client généraliste) | — |

Autres répertoires :

| Chemin | Contenu |
|---|---|
| [`crates/fastua/data`](../crates/fastua/data) | `ns0.bin` (namespace 0 compilé) et `types.bin` (définitions de types pour le JSON) |
| [`crates/fastua/tools`](../crates/fastua/tools) | `gen_ns0.py` et `gen_types.py`, qui génèrent ces fichiers à partir des nodesets officiels |
| [`crates/fastua/tests`](../crates/fastua/tests) | Tests de bout en bout, suites d'interopérabilité, comparaison avec open62541 |
| [`crates/fastua/examples`](../crates/fastua/examples) | `bench.rs` (mesures de latence) et `compare.rs` (client de charge) |
| [`config/machines`](../config/machines) | Configuration d'exemple |
