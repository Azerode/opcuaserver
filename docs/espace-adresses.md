# Espace d'adresses

## En bref

L'espace d'adresses est ce que voit un client qui parcourt le serveur. Il contient :

- le **namespace 0** complet de la norme : les 5 477 nœuds de `Opc.Ua.NodeSet2.xml` 1.05.07 (types d'objets, de variables, de données, de références, l'objet `Server`…), pour que tout client générique trouve les types qu'il attend ;
- l'**objet Server** avec des valeurs vivantes : état, capacités, limites, diagnostics ;
- les **variables configurées**, une arborescence par fichier de namespace ;
- les **conditions** (alarmes et dialogues) attachées à ces variables.

## Ce que dit la norme

- [Partie 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/) définit le méta-modèle : les classes de nœuds ([§5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5)), les attributs, les références et leur hiérarchie de types, les DataTypes ([§5.8.3](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.8.3)) et leur attribut `DataTypeDefinition`.
- [Partie 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) définit le contenu standard du namespace 0, notamment le type `ServerType` ([§6.3.1](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.1)), `ServerCapabilitiesType` ([§6.3.2](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.2)), `OperationLimitsType` ([§6.3.11](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.11)) et l'objet `Server` lui-même ([§8.3](https://reference.opcfoundation.org/Core/Part5/v105/docs/8.3)).
- La [Partie 8](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2) définit `AnalogItemType` et sa propriété `EURange`.

## Organisation

```
Root
├── Objects
│   ├── Server                         (i=2253, objet standard, notifieur d'événements)
│   │   ├── ServerStatus               (état, heure, BuildInfo)
│   │   ├── NamespaceArray
│   │   ├── ServerCapabilities         (limites, profils, fonctions d'agrégat)
│   │   ├── ServerDiagnostics          (compteurs, sessions, abonnements)
│   │   ├── HistoryServerCapabilities
│   │   ├── ServerRedundancy, Auditing…
│   │   └── GetMonitoredItems(), ResendData()
│   └── <Name>                         (un dossier par fichier de namespace)
│       └── <groupe>                   (un dossier par groupe)
│           ├── <item>                 (variable : BaseDataVariableType ou AnalogItemType)
│           │   └── HasCondition → <item>Alarm / <item>Dialog
│           └── …
├── Types                              (ObjectTypes, VariableTypes, DataTypes, ReferenceTypes)
└── Views
```

### NodeIds des nœuds configurés

| Nœud | NodeId |
|---|---|
| Dossier racine d'un fichier | `ns=<ns>;s=__folder/<Name>` |
| Dossier de groupe | `ns=<ns>;s=__folder/<Name>/<groupe>` |
| Variable | celui du fichier (`i=`, `s=`, `g=`, `b=`) dans le namespace du fichier |
| Condition d'alarme | `ns=<ns>;s=__alarm/<NodeId de la variable>` |
| ShelvingState de l'alarme | `ns=<ns>;s=__alarm/<NodeId>/ShelvingState` |

L'index `<ns>` est attribué par le serveur dans l'ordre d'apparition des URIs et reste stable pendant la vie du processus. Un client doit le résoudre par `NamespaceArray` (ou utiliser `nsu=` en JSON) plutôt que le coder en dur.

### Attributs des variables

| Attribut | Valeur |
|---|---|
| `DataType` | type configuré (`Type`) |
| `ValueRank` | scalaire |
| `AccessLevel` | `CurrentRead`, plus `CurrentWrite` si `Writable`, plus `HistoryRead` (et `HistoryWrite` si inscriptible) si `Historizing` |
| `UserAccessLevel` | `AccessLevel` restreint par les droits de l'utilisateur de la session |
| `Historizing` | valeur de `Historizing` |
| `MinimumSamplingInterval` | 0 (la valeur peut être échantillonnée aussi vite que le client le demande, dans la limite de `--min-sampling-interval`) |
| `Value` | valeur courante, avec statut et horodatages source et serveur |

Seul l'attribut `Value` est inscriptible par Write ; écrire un autre attribut renvoie `BadNotWritable` (ou `BadAttributeIdInvalid` pour un attribut inexistant).

## Namespace 0

### Ce que fait fastua

- Les nœuds que fastua sert avec des valeurs vivantes (ServerStatus, capacités, historique, alarmes…) sont créés d'abord ; le reste du nodeset officiel est ensuite **fusionné** : nœuds et références manquants ajoutés, un nœud garde une seule définition de type et un seul supertype.
- Chaque DataType porte son attribut **DataTypeDefinition** (StructureDefinition ou EnumDefinition, 1.04+), ce qui permet aux clients génériques de décoder les structures sans les dictionnaires de types dépréciés.
- Les méthodes standard que fastua n'implémente pas ont `Executable = false`, pour qu'un client ne les appelle pas en vain.
- Le Server object annonce dans `ServerCapabilities/ServerProfileArray` le profil `http://opcfoundation.org/UA-Profile/Server/StandardUA2017` ([Conformité](conformite.md)).

### Fonctionnement interne

- [`tools/gen_ns0.py`](../crates/fastua/tools/gen_ns0.py) compile le nodeset en `data/ns0.bin` (attributs, valeurs statiques en UA Binary, références) et en [`ns0_ref_types.rs`](../crates/fastua/src/ns0_ref_types.rs) (hiérarchie des types de références). Le binaire embarque la table : aucun fichier à livrer.
- Coût : environ 2 ms par construction de l'espace d'adresses, 1,2 Mo dans le binaire, **rien par requête**. Le namespace 0 a toujours une table de recherche directe (130 Ko).
- La CI régénère les tables à partir du nodeset étiqueté (`UA-1.05.07-2026-07-30`) et échoue si elles diffèrent. Pour passer à un nodeset plus récent, changer `NODESET_TAG` dans le script et le relancer.

## Objet Server

| Élément | Contenu |
|---|---|
| `ServerStatus` | `State` (Running), `StartTime`, `CurrentTime`, `SecondsTillShutdown`, `ShutdownReason`, `BuildInfo` (ProductUri, ManufacturerName, ProductName, SoftwareVersion, BuildNumber, BuildDate) |
| `NamespaceArray` | URIs des namespaces, l'index étant la position |
| `ServerCapabilities` | `ServerProfileArray`, `LocaleIdArray`, `MinSupportedSampleRate`, `MaxBrowseContinuationPoints`, `MaxHistoryContinuationPoints`, `MaxArrayLength`, `MaxStringLength`, `MaxByteStringLength`, les limites 1.05 (`MaxSessions`, `MaxSubscriptions`, `MaxMonitoredItems`, `MaxSubscriptionsPerSession`, `MaxMonitoredItemsPerSubscription`, `MaxMonitoredItemsQueueSize`…), `OperationLimits` (`MaxNodesPerRead`, `MaxNodesPerWrite`, `MaxNodesPerBrowse`, `MaxNodesPerMethodCall`, `MaxMonitoredItemsPerCall`, `MaxNodesPerHistoryReadData`…), `AggregateFunctions`, `ModellingRules` |
| `HistoryServerCapabilities` | Capacités d'accès et de mise à jour de l'historique (voir [Historique](historique.md)) |
| `ServerDiagnostics` | `ServerDiagnosticsSummary`, `SessionsDiagnosticsSummary/SessionDiagnosticsArray` et `SessionSecurityDiagnosticsArray`, `SubscriptionDiagnosticsArray`, `EnabledFlag` (voir ci-dessous) |
| `ServerRedundancy` | `RedundancySupport` = None |
| `Auditing` | `true` : le serveur émet des événements d'audit ([Événements](evenements.md)) |
| `GetMonitoredItems`, `ResendData` | Méthodes implémentées (voir [Abonnements](abonnements.md#méthodes-de-lobjet-server)) |

Les limites publiées proviennent de la structure `Limits` du serveur ([Configuration](configuration.md#limites-internes)).

## Diagnostics

### Ce que dit la norme

`ServerDiagnosticsSummaryType` et les tableaux de diagnostics de sessions et d'abonnements sont définis dans la [Partie 5 §6.3](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3). Ils permettent à un outil de supervision de connaître la charge et les erreurs d'un serveur.

### Ce que fait fastua

**ServerDiagnosticsSummary** est toujours vivant, avec ses douze compteurs : sessions et abonnements courants et cumulés, sessions rejetées et rejetées pour raison de sécurité (CreateSession ou ActivateSession en échec), requêtes rejetées (toute autre ServiceFault), sessions expirées.

**SessionDiagnosticsArray**, **SessionSecurityDiagnosticsArray** et **SubscriptionDiagnosticsArray** sont encodés à la lecture à partir des sessions vivantes : description du client, endpoint, délais, heures de connexion et de dernier contact, nombre d'abonnements, de MonitoredItems et de Publish en attente, historique des identités, politique et mode de sécurité, certificat client, encodage et profil de transport ; et pour chaque abonnement ses paramètres, ses compteurs de keep-alive et de durée de vie, les messages non acquittés, le nombre d'items et le prochain numéro de séquence.

Les **compteurs de requêtes** (total, erreurs, non autorisées, et un par service) ne sont tenus qu'avec `--session-diagnostics`, qui met `EnabledFlag` à vrai. Les compteurs que le serveur ne suit pas (republish, transfert, publish tardif) valent 0.

### Fonctionnement interne

[`diagnostics.rs`](../crates/fastua/src/diagnostics.rs) : de simples atomiques relâchés, modifiés seulement quand une session ou un abonnement commence ou finit, ou quand une requête est rejetée, **jamais sur un Read, Write ou Publish réussi**. Avec `--session-diagnostics`, chaque requête coûte deux additions atomiques relâchées sur les compteurs de sa session (un chemin froid, sauté par un seul branchement sinon).

## Limites

- Les variables configurées sont scalaires ; pas de tableaux ni de structures configurables.
- Pas de NodeManagement (AddNodes, DeleteNodes…) : l'espace d'adresses se modifie par les fichiers de configuration.
- Les variables d'état des conditions (ActiveState, AckedState…) ne sont pas des nœuds parcourables : leurs valeurs voyagent dans les événements ([Alarmes](alarmes.md#limites)).
- Pas de vues (`Views` est vide).

## Tests

- [`tests/end_to_end.rs`](../crates/fastua/tests/end_to_end.rs) : parcours, lecture des attributs, diagnostics.
- node-opcua parcourt tout l'espace d'adresses par pages de 7 références et lit et décode strictement chaque attribut obligatoire de chaque nœud (56 000 attributs) ; la pile .NET parcourt et lit environ 4 900 nœuds et décode le DataTypeDefinition de chaque type ([Conformité](conformite.md)).
