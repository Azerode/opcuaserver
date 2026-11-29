# Performance

## En bref

La règle du projet est que **chaque cycle CPU compte**. Concrètement :

- un Read d'une valeur coûte **34 ns** dans la couche de services (x86_64) ;
- un aller-retour réseau local complet prend **8,5 µs** (p50) avec `--busy-poll`, **26 µs** sans ;
- la sécurité SignAndEncrypt n'ajoute que quelques centaines de nanosecondes par requête ;
- une fonctionnalité qu'on n'utilise pas (historique, alarmes, événements, diagnostics détaillés) ne coûte rien, ou un test de bit, aux requêtes qui ne s'en servent pas.

Tous les chiffres viennent de la CI (runners GitHub) et se reproduisent avec `cargo run --release --example bench`.

## Mesures

| Mesure | x86_64 | aarch64 |
|---|---|---|
| Read d'une valeur, couche de services | 34 ns | 54 ns |
| Read de 100 valeurs, par valeur | 11 ns | 19 ns |
| Aller-retour local p50 / p99, bloquant | 26 / 56 µs | 25 / 30 µs |
| Aller-retour local p50 / p99, `--busy-poll` | 8,5 / 12 µs | 8,9 / 12 µs |
| Crypto serveur par Read, Sign (RSA) | ~290 ns | ~280 ns |
| Crypto serveur par Read, SignAndEncrypt (RSA) | ~410 ns | ~410 ns |
| Aller-retour p50, SignAndEncrypt, `--busy-poll` | 8,8 µs | 9,7 µs |
| Crypto serveur par Read, ECC_nistP256_AesGcm SignAndEncrypt | ~135 ns | ~200 ns |
| Crypto serveur par Read, ECC_nistP256_ChaChaPoly SignAndEncrypt | ~365 ns | ~540 ns |
| Passage d'échantillonnage, valeur inchangée | 0,02 ns/item | 0,02 ns/item |
| Passage d'échantillonnage, 1 % des valeurs changées | 1,1 ns/item | 2,7 ns/item |
| Valeur changée (échantillon + file + encodage) | 22 ns/item | 26 ns/item |
| Écriture → notification p50 / p99, intervalles de 1 ms | 0,53 / 1,03 ms | 0,52 / 1,05 ms |
| Écriture → notification p50 / p99, 0,1 ms, `--busy-poll` | 64 / 114 µs | 64 / 113 µs |
| Événement serveur → EventFieldList (where clause, 6 champs) | ~340 ns | ~490 ns |
| Write, variable sans historique | 8,1 ns | 12,7 ns |
| Write, variable historisée | 17 ns | 18 ns |
| HistoryRead brut, 1 000 valeurs, par valeur | 9,7 ns | 15,4 ns |
| Lecture agrégée Average, 100 valeurs par intervalle, par valeur | 4,8 ns | 3,7 ns |
| Lecture agrégée TimeAverage, 100 valeurs par intervalle, par valeur | 8,2 ns | 6,5 ns |
| Read d'une valeur en aller-retour, HTTPS contre opc.tcp (VM de dev) | 41 µs | — (34 µs en opc.tcp) |

## Comparaison avec open62541

La CI lance le même client de charge ([`examples/compare.rs`](../crates/fastua/examples/compare.rs)) contre fastua et contre le serveur open62541 (même machine, mêmes 100 variables, en None, Basic256Sha256 SignAndEncrypt et ECC_nistP256_AesGcm SignAndEncrypt) et publie le rapport dans le résumé du job. Méthode et commandes : [`tests/compare/README.md`](../crates/fastua/tests/compare/README.md).

Résultats observés :

- avec `--busy-poll`, latence Read et Write **1,5 à 3 fois plus basse**, Read de 100 valeurs **2,4 à 3,6 fois** plus rapide, débit en pipeline **1,3 à 1,6 fois** supérieur ;
- établissement de session ECC **4 à 5 fois** plus rapide ; établissement RSA équivalent (dominé par l'opération RSA elle-même) ;
- fastua en mode bloquant est équivalent à open62541 pour la latence d'une valeur : le réveil par le noyau domine ;
- à 16 clients sur 4 cœurs, après l'ajout du busy-poll adaptatif : 1,80 fois le débit d'open62541 sur aarch64, 2,57 fois sur x86_64.

## Techniques

### Threads et entrées-sorties

- Un thread bloquant par connexion, sans runtime asynchrone ([Architecture](architecture.md#pourquoi-un-thread-par-connexion-sans-tokio)).
- `TCP_NODELAY`, tampons alloués une fois par connexion, réponse construite en place et envoyée en un seul appel système.
- Réception tamponnée : un `recv` ramène une requête entière, et les suivantes si le client les envoie en pipeline.

### Busy-poll adaptatif

Sans busy-poll, un thread qui attend une requête dort dans le noyau ; quand un paquet arrive, l'ordonnanceur doit le réveiller, ce qui coûte une dizaine de microsecondes. Avec `--busy-poll US`, le thread surveille sa socket en boucle active pendant `US` µs avant de s'endormir, ce qui supprime ce réveil (aller-retour local : environ 30 µs → 7 µs quand le client boucle aussi). L'option active aussi `SO_BUSY_POLL` pour la scrutation au niveau de la carte réseau (au-delà de `net.core.busy_read`, il faut `CAP_NET_ADMIN`).

Le risque : avec plus de clients actifs que de cœurs, des threads qui bouclent prennent le CPU des threads qui travaillent. fastua le limite par des **permis** :

- un thread `fastua-load` lit le nombre de threads exécutables (`/proc/loadavg`) toutes les 2 ms et autorise autant de threads en boucle qu'il y a de cœurs libres, dans la limite de `--busy-poll-threads` (défaut : cœurs − 1) ;
- un thread garde son permis tant que des requêtes arrivent (pas d'opération atomique par requête) et le rend quand il s'endort ou quand les CPU se remplissent.

Résultat : 16 clients sur 4 cœurs sont passés de 0,5 à environ 0,95 fois le débit du mode bloquant, tandis que la latence à un client reste à environ 7 µs. Pour les meilleurs résultats, épingler le serveur sur des cœurs dédiés (`taskset`, `isolcpus`).

### Recherches et décodage

- Valeurs dans des seqlocks : lectures sans attente et sans écriture partagée.
- NodeIds numériques des namespaces denses trouvés par table directe, les autres par FxHash ; références résolues en index denses à la construction.
- RequestHeader et ReadValueId décodés par des chemins rapides à disposition fixe.
- **Une seule lecture d'horloge grossière par requête** : `CLOCK_REALTIME_COARSE` (1 à 4 ms de résolution) pour l'horodatage des réponses ; l'activité des sessions est un drapeau converti chaque seconde. Une horloge précise coûtait 24 ns (x86) à 31 ns (arm64), plus que le reste d'un Read : c'était le principal levier qui a fait passer le Read de 255 à 72 ns.

### Sécurité

- États HMAC-SHA256 précalculés par clé de canal et instructions SHA matérielles : 270 → 160 ns par message.
- Politiques ECC : chaque chunk scellé et ouvert en place par un seul appel AEAD, sans remplissage.

### Abonnements, événements, historique

- Tampon de changement par bloc de 64 cellules : un passage d'échantillonnage saute un bloc inchangé en une lecture (1,2 → 0,03 ns par item inchangé).
- NotificationMessage encodée en place et tampon gardé pour Republish sans copie.
- Aucune allocation en régime établi (vérifié par [`tests/no_alloc.rs`](../crates/fastua/tests/no_alloc.rs)).
- Événements tirés d'un anneau partagé seulement quand l'abonnement est servi ; émettre sans abonné coûte une lecture atomique.
- Historique : tampon de mise en attente sans verrou, mutex une fois toutes les 32 écritures (écriture historisée 36 → 18 ns) ; agrégats calculés en place sans copier la fenêtre (Average 16,9 → 4,5 ns par valeur).

### Compilation

Profil release avec LTO complet (`lto = "fat"`), une seule unité de génération de code, `panic = "abort"`, symboles retirés ([`Cargo.toml`](../Cargo.toml)). `RUSTFLAGS="-C target-cpu=native"` pour optimiser pour le processeur cible.

## Expériences écartées

Les essais qui n'ont pas amélioré les mesures ne sont pas conservés, mais leur résultat est gardé ici pour ne pas les refaire.

| Essai | Résultat | Décision |
|---|---|---|
| io_uring avec SQPOLL (thread de soumission partagé) | p50 aarch64 9,8 µs contre 8,7 µs en busy-poll simple ; x86_64 9,4 contre 7,6 µs ; plus lent aussi sans busy-poll | Non retenu. Avec la pile TCP du noyau, sockets classiques + `--busy-poll` est l'optimum portable. À ne retenter qu'avec un nouvel angle (beaucoup de connexions par thread). |
| io_uring contre bloquant, sans SQPOLL | Égal à 1 client, bloquant meilleur à quelques clients, io_uring +10 à 20 % seulement à 64+ clients sur x86 | Bloquant conservé. |
| Runtime asynchrone (Tokio) | Coût de latence d'un ordonnanceur de tâches | Écarté dès la conception. |
| Boucle de lecture restructurée (moins d'instructions) | +10 ns par valeur malgré moins d'instructions mesurées par callgrind | Non retenue : on mesure en temps réel, en A/B entrelacé, pas en instructions. |
| Contournement du noyau (AF_XDP, DPDK + TCP en espace utilisateur) | Estimé à 2 à 4 µs d'aller-retour sur une vraie carte réseau, mais effort important | Non fait. |

## Méthode de mesure

- `cargo run --release --example bench` affiche le coût d'un Read dans la couche de services, la latence d'aller-retour local, le coût des canaux sécurisés, le coût du moteur d'abonnements par item et la latence écriture → notification. Chaque mesure est le meilleur de 7 passages.
- Les runners GitHub varient beaucoup d'un job à l'autre (aller-retour local x86 de 7,7 à 30 µs, service de 36 à 54 ns) : on ne compare que des chiffres d'**une même exécution**.
- Avant de garder une optimisation, les deux binaires sont comparés en A/B entrelacé sur la même machine.
- `cargo test --release --test https latency -- --ignored --nocapture` mesure l'aller-retour HTTPS.
