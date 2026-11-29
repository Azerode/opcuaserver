# Transports et encodages

## En bref

Un client peut parler à fastua de deux façons :

- **opc.tcp** (UA TCP + UA Secure Conversation + UA Binary) : le transport natif d'OPC UA, le plus rapide, proposé par défaut sur le port 4840 ;
- **opc.https** (HTTPS) : chaque requête est un POST HTTP sur TLS, en binaire (`https-uabinary`) ou en JSON (`https-uajson`). Utile pour traverser des proxys HTTP, ou pour un client web qui ne parle pas OPC UA binaire.

Les deux transports donnent accès aux mêmes sessions et aux mêmes services.

| Profil de transport | URL | Encodage | Sécurité | Norme |
|---|---|---|---|---|
| UA TCP UA-SC UA-Binary | `opc.tcp://hôte:4840` | UA Binary | SecureChannel OPC UA (None, RSA, ECC) | [Partie 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1), [§6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7), [§5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2) |
| HTTPS UA-Binary | `opc.https://hôte:port` | UA Binary | TLS 1.2 / 1.3 | [Partie 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4) |
| HTTPS UA-JSON | même URL | UA JSON (forme compacte) | TLS 1.2 / 1.3 | [Partie 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4), [§5.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4) |

## UA TCP (opc.tcp)

### Ce que dit la norme

Le protocole de connexion UA TCP ([Partie 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1)) commence par un échange **Hello / Acknowledge** qui négocie la taille des tampons, la taille maximale des messages et le nombre maximal de chunks. Les erreurs fatales sont signalées par un message **Error** avant la fermeture. Au-dessus, UA Secure Conversation ([Partie 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7)) transporte trois types de messages : `OPN` (OpenSecureChannel), `MSG` (requêtes de service) et `CLO` (CloseSecureChannel). Un message trop grand pour un tampon est découpé en **chunks** ([§6.7.3](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.3)) : intermédiaires (`C`), final (`F`) ou abandon (`A`).

### Ce que fait fastua

```mermaid
sequenceDiagram
    participant C as Client
    participant S as fastua
    C->>S: HEL (tailles de tampon, EndpointUrl)
    S-->>C: ACK (tailles retenues)
    C->>S: OPN OpenSecureChannel (Issue)
    S-->>C: OPN réponse (ChannelId, TokenId, durée de vie)
    loop requêtes
        C->>S: MSG (un ou plusieurs chunks)
        S-->>C: MSG réponse
    end
    C->>S: OPN OpenSecureChannel (Renew) avant 75 % de la durée de vie
    S-->>C: OPN réponse (nouveau TokenId)
    C->>S: CLO
```

- **Négociation** : fastua propose des chunks de 65 535 octets au plus, refuse un tampon client inférieur à 8 192 octets (minimum imposé par la norme) et ferme une connexion qui n'envoie pas de `HEL` valide dans les 10 secondes.
- **Chunks dans les deux sens** : une requête en plusieurs chunks est réassemblée (jusqu'à 16 Mio et 4 096 chunks), un chunk `A` abandonne le message en cours, des chunks entrelacés de deux messages sont une erreur de protocole. Une réponse plus grande qu'un chunk est découpée ; si elle dépasse ce que le client a annoncé, il reçoit `BadResponseTooLarge`.
- **Pipeline** : un client peut envoyer plusieurs requêtes sans attendre les réponses ; elles sont traitées dans l'ordre, souvent ramenées par un seul `recv`.
- **Jetons de sécurité** : un `OpenSecureChannel` de type *Renew* crée un nouveau jeton et de nouvelles clés. L'ancien jeton reste accepté pour les messages encore en vol, et un jeton est utilisable jusqu'à 125 % de sa durée de vie ([Partie 4 §5.6.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2)). La durée de vie demandée est bornée entre 10 s et 1 h.
- **Numéros de séquence** : ils doivent se suivre ; un trou ou un retour en arrière ferme la connexion (`BadSequenceNumberInvalid`). Pour les politiques ECC ils commencent à 0 et reviennent de 2³²−1 à 0.
- **Erreurs** : chaque erreur de protocole est envoyée dans un message `ERR` avec son code (`BadTcpMessageTypeInvalid`, `BadTcpMessageTooLarge`, `BadSecureChannelIdInvalid`…) puis la connexion est fermée.

### Fonctionnement interne

Voir aussi [Architecture](architecture.md#chemin-dune-requête). Dans [`channel.rs`](../crates/fastua/src/channel.rs) :

- Les tampons de réception, d'assemblage et d'émission sont alloués une fois par connexion. Un tampon d'assemblage qui a grossi pour un gros message est réduit ensuite.
- Le corps de la réponse est écrit derrière un en-tête de 24 octets réservé. Une fois le corps connu, l'en-tête est rempli, puis le chunk est signé et chiffré en place et envoyé en un seul `write`.
- Les en-têtes de `MSG` sont vérifiés dans l'ordre : identifiant de canal, jeton (courant ou précédent), expiration, puis signature ou étiquette AEAD, et enfin numéro de séquence.

## Encodage UA Binary

### Ce que dit la norme

UA Binary ([Partie 6 §5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2)) est un encodage compact, petit-boutiste, des types de base (entiers, flottants, chaînes UTF-8 préfixées par leur longueur, NodeId en plusieurs formes compactes, Variant, DataValue, ExtensionObject) et des structures de requête et de réponse.

### Ce que fait fastua

[`codec.rs`](../crates/fastua/src/codec.rs) et [`types.rs`](../crates/fastua/src/types.rs) implémentent l'encodage :

- **Zéro copie** au décodage : les chaînes et ByteStrings sont des tranches empruntées au tampon de réception.
- **Robustesse** : chaque longueur (tableau, chaîne) est bornée par ce qui reste dans le message avant toute allocation. Un client malveillant ne peut pas faire allouer plus que la taille de ce qu'il a envoyé.
- **NodeId** : les identifiants numériques, de loin les plus fréquents, sont stockés en ligne (8 octets, sans allocation) et hachés en quelques instructions.
- **Chemins rapides** : le `RequestHeader` et les `ReadValueId` des requêtes Read ont des décodeurs spécialisés pour leur disposition la plus courante.

## HTTPS

### Ce que dit la norme

Le transport HTTPS ([Partie 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4)) envoie chaque requête OPC UA dans le corps d'un POST HTTP et reçoit la réponse dans le corps de la réponse HTTP. TLS assure la confidentialité et l'intégrité ; l'endpoint est annoncé avec la SecurityPolicy `None` (la sécurité est portée par TLS). Le profil `https-uabinary` utilise UA Binary, `https-uajson` utilise UA JSON.

### Utilisation

```bash
fastua --https-listen 0.0.0.0:4843 --https-endpoint opc.https://mon-serveur:4843
```

GetEndpoints liste alors l'endpoint HTTPS deux fois (une par profil de transport). GetEndpoints filtre selon les profils de transport demandés par le client.

### Ce que fait fastua

- **TLS** : rustls avec aws-lc-rs, TLS 1.2 et 1.3. Le certificat TLS est le certificat applicatif RSA du magasin PKI.
- **Requêtes** : HTTP/1.1, connexions persistantes, requêtes traitées dans l'ordre. Chaque POST porte une requête encodée (NodeId du type puis corps, sans en-tête de chunk). Un corps plus grand que la taille maximale des messages reçoit `413`, une requête sans `Content-Length` reçoit `411`, une autre méthode que POST reçoit `405`.
- **Jetons utilisateur** : protégés comme sur l'endpoint opc.tcp `None` (mot de passe chiffré avec la clé du serveur).
- **Une session sur plusieurs connexions** : les clients HTTP répartissent les requêtes d'une même session sur plusieurs connexions TLS (la pile .NET de l'OPC Foundation en ouvre une nouvelle dès que les autres attendent une réponse Publish). fastua regroupe les connexions d'une même identité cliente en un **canal virtuel** : toutes les connexions sans certificat client TLS en partagent un, chaque certificat client a le sien. Une session est utilisable depuis n'importe quelle connexion de son canal, mais une session activée avec un certificat est inaccessible depuis une connexion qui ne le présente pas. Les identifiants de requête sont uniques entre connexions.
- **Publish** : une requête Publish garde sa réponse HTTP en attente jusqu'à ce qu'une notification ou un keep-alive soit dû ; pendant ce temps la connexion qui attend évalue les abonnements de la session. La file Publish de la session est partagée par ses connexions et servie dans l'ordre : une connexion ne répond que lorsque sa propre requête est en tête, donc chaque réponse part sur la connexion de sa requête.
- **Coût** : un Read d'une valeur en aller-retour local prend 41 µs en HTTPS contre 34 µs en opc.tcp (VM de développement). opc.tcp reste le chemin rapide.

### Certificats clients TLS

`--https-client-certs off|optional|required` (défaut `optional`) règle la demande de certificat pendant la poignée de main TLS ([Partie 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4)) :

- un certificat présenté est validé contre la liste de confiance applicative (`pki/trusted`, CRL, `--trust-all-clients`), comme un certificat opc.tcp. Un certificat refusé reçoit `403` et la connexion est fermée ;
- un certificat accepté devient le certificat client de la connexion : `CreateSession` doit présenter le même certificat et son ApplicationUri (`BadSecurityChecksFailed`, `BadCertificateUriInvalid` sinon) ; `ActivateSession` n'exige pas de signature client, la poignée de main ayant prouvé la possession de la clé ; les diagnostics de session affichent le certificat.

### Limites

- Pas de corps de requête en `Transfer-Encoding: chunked`.

## Encodage UA JSON (https-uajson)

### Ce que dit la norme

UA JSON ([Partie 6 §5.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4)) encode les mêmes structures en JSON. La forme **compacte** omet les valeurs par défaut et identifie les types par NodeId. Un message est un ExtensionObject `{"TypeId": ..., "Body": {...}}`.

### Utilisation

Un POST avec `Content-Type: application/json` (tout type contenant `json`) sur l'endpoint HTTPS :

Séquence complète, telle que la teste [`tests/https.rs`](../crates/fastua/tests/https.rs) (un message par POST, `-k` car le certificat est auto-signé) :

```bash
post() { curl -sk https://localhost:4843 -H 'Content-Type: application/json' -d "$1"; }

# 1. GetEndpoints (sans session) -> TypeId i=429
post '{"TypeId":"i=426","Body":{"RequestHeader":{}}}'

# 2. CreateSession -> TypeId i=462, récupérer Body.AuthenticationToken
post '{"TypeId":"i=459","Body":{"RequestHeader":{"Timestamp":"2026-01-01T00:00:00Z","RequestHandle":7},
  "ClientDescription":{"ApplicationUri":"urn:json","ApplicationName":{"Text":"json"},"ApplicationType":1},
  "EndpointUrl":"opc.https://localhost:4843","SessionName":"json","RequestedSessionTimeout":60000}}'

# 3. ActivateSession en anonyme -> TypeId i=468
post '{"TypeId":"i=465","Body":{"RequestHeader":{"AuthenticationToken":"<jeton>"},
  "UserIdentityToken":{"TypeId":"i=319","Body":{"PolicyId":"anonymous"}}}}'

# 4. Read de ServerStatus/State (i=2259) par son NodeId, et d'une variable par l'URI de son namespace -> TypeId i=632
post '{"TypeId":"i=629","Body":{"RequestHeader":{"AuthenticationToken":"<jeton>"},
  "NodesToRead":[{"NodeId":"i=2259","AttributeId":13},{"NodeId":"nsu=urn:example:machine1;s=Level","AttributeId":13}]}}'
```

Le TypeId peut être le DataType de la requête ou le NodeId de son encodage binaire. La réponse revient en `application/json`, avec pour TypeId le DataType de la réponse (`i=632` pour une ReadResponse, `i=395` pour une ServiceFault). La valeur d'un DataValue porte les champs de son Variant en ligne : `{"UaType": 11, "Value": 2.5, "ServerTimestamp": "…"}`.

### Règles d'encodage appliquées

- valeurs par défaut omises ; Int64 et UInt64 en chaînes ; NaN et Infinity en chaînes ;
- DateTime en RFC 3339 avec une précision de 100 ns ;
- NodeId sous forme `i=`, `s=`, `g=`, `b=`, avec `nsu=<uri>;` pour les namespaces autres que 0 (`ns=<index>;` est accepté en entrée) ;
- StatusCode en `{"Code": n}` ; Variant en `{"UaType", "Value", "Dimensions"}` ; DataValue avec les champs du Variant en ligne, plus `Status`, les horodatages et les picosecondes ;
- structures à champs optionnels avec `EncodingMask` ([§5.4.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4.7)), unions avec `SwitchField`, énumérations en nombres (`"Nom_N"` accepté) ;
- ExtensionObjects de types connus écrits en JSON, les autres gardent leur corps binaire en base64 (`Encoding: 1`) ; les noms de champs `UaTypeId`, `UaEncoding` et `UaBody` sont acceptés.

Un corps JSON invalide ou un type inconnu reçoit `400` avec la raison en texte.

### Fonctionnement interne

La couche de services ne connaît que UA Binary. `json::Transcoder` ([`json.rs`](../crates/fastua/src/json.rs)) traduit la requête JSON en binaire, appelle le service, puis traduit la réponse binaire en JSON. Il s'appuie sur `data/types.bin`, les définitions de structure et d'énumération des **497 DataTypes** du namespace 0, générées par [`tools/gen_types.py`](../crates/fastua/tools/gen_types.py) à partir du nodeset officiel `Opc.Ua.NodeSet2.Services.xml`. La CI vérifie que le fichier correspond au nodeset.

Conséquence : tous les services fonctionnent en JSON sans code dédié, et une requête binaire ne paie qu'un test d'en-tête. Les diagnostics de session indiquent l'encodage (« UA JSON ») et le profil de transport utilisé par CreateSession.

## Tests

- [`tests/end_to_end.rs`](../crates/fastua/tests/end_to_end.rs) : protocole UA TCP, chunks, renouvellement de jetons.
- [`tests/https.rs`](../crates/fastua/tests/https.rs) : HTTPS binaire et JSON, certificats clients, session sur plusieurs connexions (`session_over_several_connections`), latence (`cargo test --release --test https latency -- --ignored --nocapture`).
- La pile .NET de l'OPC Foundation teste opc.https en CI (session, Read, Browse, abonnement). Aucun client tiers testé n'implémente le JSON : il n'est couvert que par les tests de fastua ([Conformité](conformite.md)).
