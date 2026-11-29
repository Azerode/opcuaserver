# Conformité et tests

## En bref

- fastua annonce le profil **Standard 2017 UA Server** dans `Server/ServerCapabilities/ServerProfileArray`.
- Cette conformité est **auto-évaluée** contre la [Partie 7 (Profiles)](https://reference.opcfoundation.org/Core/Part7/v105/docs/) : le serveur n'a pas été certifié avec le CTT (Compliance Test Tool) de l'OPC Foundation, réservé à ses membres.
- Pour compenser, la CI fait tourner **quatre piles clientes indépendantes**, dont la pile de référence .NET de l'OPC Foundation, contre le binaire release, sur x86_64 et aarch64, à chaque modification.

## Profils

### Ce que dit la norme

Un **profil** ([Partie 7 §4](https://reference.opcfoundation.org/Core/Part7/v105/docs/4)) est un ensemble nommé de *conformance units* (fonctionnalités testables) et d'autres profils (*facets*). Le profil [Standard 2017 UA Server](https://profiles.opcfoundation.org/UA-Profile/Server/StandardUA2017) est le profil serveur généraliste : services de base, namespace 0 complet, abonnements, méthodes, sécurité, diagnostics. Le site [profiles.opcfoundation.org](https://profiles.opcfoundation.org/profile/) détaille chaque profil.

### Auto-évaluation

| Domaine du profil Standard 2017 | Statut | Page |
|---|---|---|
| Services Discovery, Session, View, Attribute, Method | Implémentés (sauf NodeManagement et Query, hors profil) | [Services](services.md) |
| Abonnements (MonitoredItem et Subscription, toutes les fonctions) | Implémentés | [Abonnements](abonnements.md) |
| Namespace 0 complet (Opc.Ua.NodeSet2.xml 1.05.07), DataTypeDefinition | Implémenté | [Espace d'adresses](espace-adresses.md) |
| Objet Server, capacités, OperationLimits | Implémenté | [Espace d'adresses](espace-adresses.md#objet-server) |
| ServerDiagnosticsSummary et tableaux de diagnostics | Implémentés | [Espace d'adresses](espace-adresses.md#diagnostics) |
| Événements et audit | Implémentés | [Événements](evenements.md) |
| Sécurité : politiques RSA recommandées, PKI, jetons utilisateur | Implémentés | [Sécurité](securite.md) |
| Data Access (AnalogItemType, EURange, deadband en pourcentage) | Implémenté | [Abonnements](abonnements.md#filtres) |

Facets optionnelles également implémentées :

| Facet | Page |
|---|---|
| Accès historique aux données et aux événements, mises à jour | [Historique](historique.md) |
| Agrégats (37 fonctions) | [Agrégats](agregats.md) |
| Alarmes et conditions (seuils, OffNormal, acquittement, confirmation, sommeil, suppression, dialogues, branches, ConditionRefresh) | [Alarmes](alarmes.md) |
| Politiques ECC (AEAD 1.05.04+ et dépréciées) | [Sécurité](securite.md#politiques-ecc) |
| Transport HTTPS, encodages UA Binary et UA JSON | [Transports](transport.md) |

Historique de l'audit : un premier audit contre le profil a relevé deux bloquants (namespace 0 incomplet, ServerDiagnosticsSummary absent), corrigés avant d'annoncer StandardUA2017 ; les fonctionnalités optionnelles identifiées ensuite (audit des écritures, DataTypeDefinition, historique d'événements, persistance, sommeil des alarmes, HTTPS, JSON) ont toutes été ajoutées.

## Non implémenté

| Fonctionnalité | Norme | Commentaire |
|---|---|---|
| NodeManagement (AddNodes…) | [Partie 4 §5.8](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.8) | L'espace d'adresses est piloté par les fichiers de configuration |
| Query | [Partie 4 §5.10](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10) | — |
| Serveur de découverte (LDS, RegisterServer, FindServersOnNetwork) | [Partie 12](https://reference.opcfoundation.org/GDS/v105/docs/) | fastua n'est pas un LDS |
| Gestion des certificats par GDS (push / pull) | [Partie 12 §7](https://reference.opcfoundation.org/GDS/v105/docs/7) | Les certificats se gèrent dans les répertoires `pki/` |
| PubSub | Partie 14 | — |
| Redondance | [Partie 4 §6.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.6) | `RedundancySupport` = None |
| Vues | [Partie 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/) | — |
| Variables d'état des conditions parcourables, autres types d'alarmes | [Partie 9](https://reference.opcfoundation.org/Core/Part9/v105/docs/) | Voir [Alarmes](alarmes.md#limites) |
| Annotations, HistoryUpdate d'événements | [Partie 11](https://reference.opcfoundation.org/Core/Part11/v105/docs/) | Voir [Historique](historique.md#limites) |
| Politiques Basic128Rsa15, Basic256 | Partie 7 | Dépréciées par la norme, volontairement absentes |

## Interopérabilité

CI ([`.github/workflows/rust.yml`](../.github/workflows/rust.yml)) : chaque vérification affiche PASS ou FAIL ; un seul échec fait échouer le job.

| Client | Ce qu'il vérifie |
|---|---|
| [OPC Foundation UA-.NETStandard](https://github.com/OPCFoundation/UA-.NETStandard) 1.5.378 (pile de référence) | GetEndpoints, FindServers ; None et chaque politique RSA en Sign et SignAndEncrypt (réponses en plusieurs chunks) ; nom d'utilisateur (mauvais mot de passe, utilisateur en lecture seule, mot de passe sur None) ; **opc.https** : session, Read, Browse, abonnement ; tout l'espace d'adresses parcouru (pages BrowseNext selon MaxBrowseContinuationPoints) et lu par le modèle de nœuds de la pile (environ 4 900 nœuds) ; DataTypeDefinition de chaque type décodé ; arbre des types ; TranslateBrowsePaths ; EURange ; Write et Read de chaque type de base, erreur de type, attribut non inscriptible ; RegisterNodes ; items de données et d'événements avec where clause OfType ; Acknowledge par Call ; GetMonitoredItems et erreurs d'arguments ; TransferSubscriptions vers une seconde session ; HistoryRead brut, points de continuation, agrégé (Count), à des instants, événements ; HistoryUpdate insert. |
| [node-opcua](https://github.com/node-opcua/node-opcua) 2.186 | Découverte ; None et chaque politique et mode RSA ; jetons utilisateur ; tout l'espace d'adresses parcouru par pages de 7 références et chaque attribut obligatoire de chaque nœud lu et décodé strictement (56 000 attributs) ; DataTypeDefinition ; ServerStatus et BuildInfo construits depuis leurs définitions ; parcours inverse ; TranslateBrowsePaths ; Write et Read de chaque type de base, IndexRange ; RegisterNodes ; changements de données, événements d'audit, alarme et Acknowledge ; GetMonitoredItems ; HistoryRead brut, point de continuation, agrégé (Maximum), événements. |
| [open62541](https://github.com/open62541/open62541) (master) | Chaque politique ECC (AEAD et dépréciées) dans les deux modes avec connexions anonyme, X.509 et nom d'utilisateur, et renouvellement de jeton ([`open62541_ecc.c`](../crates/fastua/tests/interop/open62541_ecc.c)) ; None et chaque politique RSA, droits utilisateur, TranslateBrowsePaths, Browse et BrowseNext, Write et Read, RegisterNodes, items de données et d'événements, Call, HistoryRead avec points de continuation ([`open62541_services.c`](../crates/fastua/tests/interop/open62541_services.c)). |
| [asyncua](https://github.com/FreeOpcUa/opcua-asyncio) (Python) | Flux de confiance des certificats (rejeté puis accepté), politiques RSA, clés de 4 096 bits, utilisateurs par nom et X.509, abonnements avec deadbands absolus et en pourcentage, rechargement à chaud, événements et where clauses, historique (brut, points de continuation, agrégé), alarmes et ConditionRefresh, IndexRange. |

Corrigé grâce à ces clients : le `Filter` de ReadEventDetails est un EventFilter encodé en place et non un ExtensionObject (node-opcua, .NET) ; les mots de passe chiffrés à l'ancienne peuvent porter un remplissage après le secret (.NET) ; une session HTTPS n'est plus liée à une seule connexion TLS (.NET).

Non couvert par un client tiers : l'encodage JSON (https-uajson), qu'aucune de ces piles n'implémente (couvert par les tests de fastua). Les politiques ECC ne sont vérifiées que par open62541.

## Tests et CI

```bash
cargo test                                   # tests unitaires et de bout en bout
cargo clippy --all-targets -- -D warnings
```

| Fichier | Contenu |
|---|---|
| [`tests/end_to_end.rs`](../crates/fastua/tests/end_to_end.rs) | Serveur réel et client minimal : protocole, sécurité, services, rechargement |
| [`tests/subscriptions.rs`](../crates/fastua/tests/subscriptions.rs) | Abonnements |
| [`tests/events.rs`](../crates/fastua/tests/events.rs) | Événements |
| [`tests/history.rs`](../crates/fastua/tests/history.rs) | Historique et agrégats |
| [`tests/alarms.rs`](../crates/fastua/tests/alarms.rs) | Alarmes et dialogues |
| [`tests/https.rs`](../crates/fastua/tests/https.rs) | HTTPS et JSON |
| [`tests/no_alloc.rs`](../crates/fastua/tests/no_alloc.rs) | Absence d'allocation en régime établi |
| [`tests/interop`](../crates/fastua/tests/interop) | Suites d'interopérabilité |
| [`tests/compare`](../crates/fastua/tests/compare) | Comparaison avec open62541 |

Lancer les suites d'interopérabilité en local :

```bash
I=crates/fastua/tests/interop B=target/release/fastua
pip install asyncua cryptography
python3 $I/asyncua_interop.py $B config/machines
# client open62541 (compilé avec UA_ENABLE_ENCRYPTION=OPENSSL)
cc $I/open62541_ecc.c -lopen62541 -lssl -lcrypto -o open62541_ecc
$I/open62541_ecc.sh $B config/machines ./open62541_ecc
cc $I/open62541_services.c -lopen62541 -lssl -lcrypto -o open62541_services
$I/serve.sh $B ./open62541_services
# node-opcua (Node.js 22) et la pile .NET de l'OPC Foundation (SDK .NET 8)
npm ci --prefix $I/node-opcua && $I/serve.sh $B node $I/node-opcua/interop.mjs
dotnet build -c Release -o dotnet-interop $I/dotnet/Interop.csproj
$I/serve.sh $B dotnet dotnet-interop/fastua-interop-dotnet.dll
```

`serve.sh` démarre un serveur neuf (namespace [`tests/interop/config`](../crates/fastua/tests/interop/config/Plant/Plant.json), tous les endpoints par défaut, HTTPS, utilisateurs `operator` et `viewer`, historique d'événements) et lance le client contre lui.

La CI construit, teste, mesure les performances et lance les quatre suites d'interopérabilité nativement sur x86_64 et aarch64. Elle vérifie aussi que `data/ns0.bin` et `data/types.bin` correspondent aux nodesets officiels.
