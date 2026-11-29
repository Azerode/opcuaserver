# Configuration et exploitation

## En bref

fastua n'a pas de base de données ni d'interface d'administration. Son espace d'adresses est décrit par un **répertoire de fichiers JSON**, un fichier par namespace. Le serveur surveille ce répertoire : ajouter, modifier ou supprimer un fichier prend effet environ 50 ms plus tard, sans redémarrage et sans couper les clients. Le reste du comportement (endpoints, sécurité, utilisateurs, historique) se règle par des options de ligne de commande.

## Démarrage

```bash
cargo build --release
./target/release/fastua --config config/machines --listen 0.0.0.0:4840
```

Au démarrage, le serveur :

1. ouvre le magasin de certificats (`--pki`) et crée un certificat auto-signé RSA 2048 s'il n'en existe pas, ainsi qu'un certificat par courbe ECC ;
2. charge le fichier d'utilisateurs s'il est donné (`--users`) ;
3. lit le répertoire de configuration, construit l'espace d'adresses et affiche les namespaces avec leur index ;
4. relit l'historique persistant (`--history-dir`) avant d'écouter ;
5. démarre la surveillance du répertoire, puis écoute sur `--listen` (et `--https-listen`).

Le journal (sur la sortie d'erreur) liste chaque endpoint proposé, chaque connexion fermée et chaque rechargement.

Pour un binaire optimisé pour le processeur qui l'exécute :

```bash
RUSTFLAGS="-C target-cpu=native" cargo build --release
```

## Fichiers de namespace

Chaque fichier `*.json` du répertoire, cherché récursivement, décrit **un namespace** :

```json
{
  "Name": "Machine1",
  "Namespace": "urn:example:machine1",
  "Subscriptions": [
    { "Name": "Process",
      "Items": [
        { "Name": "Counter", "NodeId": "i=1000", "Type": "Int32" },
        { "Name": "Level", "NodeId": "s=Level", "Type": "Double",
          "EURange": { "Low": 0, "High": 200 },
          "Historizing": true, "HistoryCapacity": 50000,
          "Alarm": { "HighHigh": 190, "High": 170, "Low": 20, "Deadband": 2, "Severity": 700 } },
        { "Name": "Door", "NodeId": "s=Door", "Type": "Boolean", "Writable": true,
          "Alarm": { "Normal": false, "Message": "Porte ouverte" } },
        { "Name": "Restart", "NodeId": "s=Restart", "Type": "Int32",
          "Dialog": { "Prompt": "Redémarrer ?", "Options": ["Oui", "Non"], "Default": 1, "Ok": 0, "Cancel": 1 } }
      ] }
  ]
}
```

Les variables apparaissent dans l'espace d'adresses sous `Objects/<Name>/<groupe>/<item>` : un objet par fichier, un dossier par groupe, une variable par item.

### Niveau fichier

| Champ | Obligatoire | Description |
|---|---|---|
| `Namespace` | oui | URI du namespace. Le serveur lui attribue un index (publié dans `Server/NamespaceArray`) et le garde stable pendant toute la vie du processus, même si le fichier disparaît puis revient. |
| `Name` | non | Nom de l'objet racine sous `Objects`. Par défaut, l'URI. |
| `Subscriptions` (ou `Groups`) | non | Liste des groupes de variables. Le nom `Subscriptions` vient de l'ancien format du dépôt ; il ne s'agit **pas** d'abonnements OPC UA. |

### Niveau groupe

| Champ | Description |
|---|---|
| `Name` | Nom du dossier (FolderType) qui contient les variables. |
| `Items` | Liste des variables. |

### Niveau variable (item)

| Champ | Défaut | Description | Norme |
|---|---|---|---|
| `Name` | — | BrowseName et DisplayName de la variable. | [Partie 3 §5.6](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.6) |
| `NodeId` | — | Identifiant : `i=` (numérique), `s=` (texte), `g=` (GUID) ou `b=` (ByteString en base64). Un préfixe `ns=` est **ignoré** : c'est le serveur qui attribue l'index de namespace. | [Partie 3 §8.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2) |
| `Type` | — | Boolean, SByte, Byte, Int16, UInt16, Int32, UInt32, Int64, UInt64, Float, Double, String, DateTime, Guid, ByteString. Le préfixe `System.` (ancien format) et quelques alias (`int`, `long`, `Single`, `byte[]`…) sont acceptés. | [Partie 3 §8](https://reference.opcfoundation.org/Core/Part3/v105/docs/8) |
| `Writable` | `true` | Positionne le bit d'écriture de l'attribut `AccessLevel`. Un utilisateur sans droit d'écriture voit `UserAccessLevel` sans ce bit. | [Partie 3 §5.6](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.6) |
| `EURange` | aucun | Types numériques seulement : `{"Low": 0, "High": 100}` ou `[0, 100]`. La variable devient une **AnalogItemType** avec une propriété `EURange` (structure `Range`), ce qui autorise les deadbands en pourcentage. | [Partie 8 §5.3.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2) |
| `Historizing` | `false` | Enregistre chaque écriture pour HistoryRead. Voir [Historique](historique.md). | [Partie 11 §5](https://reference.opcfoundation.org/Core/Part11/v105/docs/5) |
| `HistoryCapacity` | 10 000 | Nombre de valeurs conservées (strictement positif). | — |
| `Alarm` | aucune | Alarme de seuil ou de non-normalité. Voir ci-dessous et [Alarmes](alarmes.md). | [Partie 9 §5.8](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8) |
| `Dialog` | aucun | Dialogue opérateur (exclusif avec `Alarm`). Voir [Alarmes](alarmes.md#dialogues). | [Partie 9 §5.6](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.6) |

### Champ `Alarm`

Une alarme a **soit des seuils** (alarme de seuil exclusive, sur un type numérique), **soit une valeur normale** (alarme de non-normalité, sur un booléen ou un nombre), jamais les deux.

| Champ | Défaut | Description |
|---|---|---|
| `LowLow`, `Low`, `High`, `HighHigh` | — | Seuils, n'importe quel sous-ensemble, ordonnés `LowLow ≤ Low ≤ High ≤ HighHigh`. |
| `Deadband` | 0 | Hystérésis : un état de seuil n'est quitté que lorsque la valeur est revenue de `Deadband` du côté normal. |
| `Normal` | — | Valeur normale (booléen ou nombre du type de la variable). Toute autre valeur active l'alarme. |
| `Severity` | 500 | Sévérité des événements, de 1 à 1000. |
| `Message` | généré | Préfixe du champ `Message` des événements, complété par l'état (`Niveau: High`, `Niveau: back to normal`). Sans `Message`, le texte est construit à partir du nom de la variable (`Level High limit`, `Door off normal`). |
| `MaxTimeShelved` | aucune limite | Durée maximale d'une mise en sommeil temporisée, en millisecondes. |
| `Latching` | `false` | Alarme verrouillée : elle reste active jusqu'à un `Reset` explicite. |

### Champ `Dialog`

Sur une variable numérique **signée** (SByte, Int16, Int32, Int64, Float, Double). Une valeur négative signifie « question en attente ».

| Champ | Défaut | Description |
|---|---|---|
| `Prompt` | — | Question posée à l'opérateur. |
| `Options` | — | Réponses possibles (liste non vide). |
| `Default` | 0 | Index de la réponse par défaut. |
| `Ok`, `Cancel` | -1 (aucune) | Index des réponses « OK » et « Annuler ». |
| `Severity` | 500 | Sévérité des événements. |

### Erreurs de configuration

Un fichier invalide (JSON incorrect, type inconnu, seuils non ordonnés, `Alarm` et `Dialog` ensemble…) fait **rejeter tout le rechargement** : la configuration précédente reste en service, le message d'erreur est journalisé et un événement `SystemEventType` de sévérité 700 portant le message est émis sur l'objet Server. Au démarrage, une configuration invalide empêche le serveur de démarrer.

## Rechargement à chaud

- Linux : inotify sur le répertoire et ses sous-répertoires ; autres systèmes : scrutation des dates de modification.
- Après le dernier événement, le serveur attend **50 ms de calme** (les éditeurs et `cp` écrivent souvent un fichier en plusieurs fois), relit tout le répertoire et construit un nouvel espace d'adresses à part.
- Le nouvel espace est publié par un **échange atomique de pointeur**. Les requêtes en cours terminent sur l'ancien ; aucune n'attend.
- Une variable qui garde son NodeId et son type garde sa valeur, son historique et l'état de son alarme. Les MonitoredItems la suivent ; un nœud supprimé leur renvoie `BadNodeIdUnknown`.
- Un événement `BaseModelChangeEventType` (sévérité 100) annonce chaque rechargement réussi, pour que les clients sachent qu'ils doivent reparcourir l'espace d'adresses (modèle de changement de la [Partie 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/), BaseModelChangeEventType).

Le fonctionnement interne est décrit dans [Architecture](architecture.md#rechargement-à-chaud).

## Options de ligne de commande

`fastua --help` les liste toutes.

### Réseau et identité

| Option | Défaut | Effet |
|---|---|---|
| `--config DIR` | `config/machines` | Répertoire des fichiers de namespace, surveillé. |
| `--listen ADDR:PORT` | `0.0.0.0:4840` | Adresse d'écoute opc.tcp. |
| `--endpoint URL` | `opc.tcp://<hostname>:<port>` | URL annoncée aux clients. Elle doit être l'adresse que les clients utilisent réellement (important derrière un NAT ou dans un conteneur). |
| `--application-uri URI` | `urn:<hostname>:fastua` | ApplicationUri du serveur, reprise dans son certificat. |
| `--https-listen ADDR:PORT` | désactivé | Ajoute le transport HTTPS (`opc.https`). Voir [Transports](transport.md#https). |
| `--https-endpoint URL` | `opc.https://<hostname>:<port>` | URL HTTPS annoncée. |
| `--https-client-certs off\|optional\|required` | `optional` | Certificats clients TLS. |

### Sécurité et utilisateurs

| Option | Défaut | Effet |
|---|---|---|
| `--endpoints LIST` | toutes sauf les dépréciées | Endpoints proposés, séparés par des virgules. Voir la liste dans [Sécurité](securite.md#endpoints). `default` désigne la liste par défaut (`default,ecc-nistp256-encrypt` ajoute un endpoint déprécié). |
| `--pki DIR` | `pki` | Magasin de certificats. |
| `--users FILE` | aucun | Active la connexion par nom d'utilisateur et mot de passe. |
| `--anonymous off\|read\|write` | `read` | Droits des utilisateurs anonymes (`off` refuse l'anonyme). |
| `--x509-users read\|write` | `write` | Droits des utilisateurs authentifiés par certificat. |
| `--trust-all-clients` | désactivé | Accepte tout certificat client. **Développement uniquement.** |

### Abonnements et performance

| Option | Défaut | Effet |
|---|---|---|
| `--min-publishing-interval MS` | 1 | Plus petit intervalle de publication accepté (au moins 0,05 ms). |
| `--min-sampling-interval MS` | 1 | Plus petit intervalle d'échantillonnage accepté (au moins 0,05 ms). |
| `--busy-poll US` | désactivé | Chaque connexion surveille sa socket en boucle active pendant `US` µs avant de dormir. Latence minimale, au prix de cœurs occupés. Voir [Performance](performance.md#busy-poll-adaptatif). |
| `--busy-poll-threads N` | cœurs − 1 | Nombre maximal de connexions en boucle active simultanément. |

### Historique et diagnostics

| Option | Défaut | Effet |
|---|---|---|
| `--history-dir DIR` | désactivé | Persiste l'historique des variables historisées (écrit chaque seconde). |
| `--event-history N` | 0 | Conserve les N derniers événements pour HistoryRead sur l'objet Server. |
| `--session-diagnostics` | désactivé | Compte les requêtes par session et par service (`SessionDiagnosticsArray`, `EnabledFlag` à vrai). |

### Sous-commande

`echo -n 's3cret' | fastua hash-password` affiche le hachage PBKDF2 d'un mot de passe pour le fichier d'utilisateurs ([Sécurité](securite.md#utilisateurs)).

## Limites internes

Ces valeurs sont fixées dans `Limits` ([`server.rs`](../crates/fastua/src/server.rs)) et publiées dans `Server/ServerCapabilities` ([Partie 5 §6.3.2](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.2)) :

| Limite | Valeur |
|---|---|
| Taille de chunk (envoi et réception) | 65 535 octets |
| Taille maximale d'un message réassemblé | 16 Mio |
| Nombre maximal de chunks par message | 4 096 |
| Sessions | 100 |
| Opérations par requête (Read, Write, Browse…) | 10 000 |
| Points de continuation de Browse par session | 16 |
| Références par résultat de Browse | 1 000 |
| Délai d'expiration de session | 10 s à 1 h |
| Durée de vie d'un jeton de canal | 10 s à 1 h |
| Délai entre connexion TCP et HEL | 10 s |
| Abonnements par session | 100 |
| MonitoredItems par abonnement | 100 000 |
| Requêtes Publish en attente par session | 32 |
| Messages conservés pour Republish par abonnement | 64 |
| Taille maximale d'une file de MonitoredItem | 10 000 |
| Notifications par Publish | 100 000 |

## Docker

Une commande construit l'image et démarre le serveur sur le port 4840 :

```bash
docker compose up -d --build
docker compose logs -f          # endpoints et connexions
docker compose down             # arrêt (le magasin de certificats est conservé)
```

Les clients se connectent à `opc.tcp://localhost:4840`. L'image est construite en deux étapes : le binaire release (même profil LTO) sur `gcr.io/distroless/cc-debian12:nonroot`, environ 12 Mo compressés, sans shell, utilisateur non root.

- `config/machines` est monté en lecture seule sur `/config` : modifier, ajouter ou supprimer un fichier sur l'hôte est pris en compte sans redémarrage.
- Le volume `fastua-data` (`/data`) conserve le certificat du serveur, les certificats clients acceptés et rejetés (`/data/pki`) et l'historique (`/data/history`, avec `--history-dir /data/history`).
- L'endpoint annoncé doit être l'adresse utilisée par les clients, pas le nom d'hôte du conteneur. Réglez `FASTUA_HOST` (et `FASTUA_PORT` pour un autre port hôte), par exemple `FASTUA_HOST=192.168.1.20 docker compose up -d`.
- Les autres options se placent dans la liste `command:` de `docker-compose.yml`, qui remplace les arguments par défaut de l'image.
- `docker build --build-arg TARGET_CPU=native -t fastua .` produit un binaire optimisé pour le processeur de la machine de construction, à n'exécuter que sur celle-ci.

Sans Compose :

```bash
docker build -t fastua .
docker run -d -p 4840:4840 -v "$PWD/config/machines:/config:ro" -v fastua-data:/data fastua \
  --config /config --pki /data/pki --endpoint opc.tcp://localhost:4840
```

## Recettes

**Accepter un nouveau client sécurisé.** Au premier essai, son certificat est rejeté et copié dans `pki/rejected/certs/`. Déplacez le fichier dans `pki/trusted/certs/` : le serveur relit le répertoire à la connexion suivante, sans redémarrage ([Sécurité](securite.md#certificats)).

**N'autoriser que des connexions chiffrées et authentifiées.**

```bash
fastua --endpoints aes256-encrypt,ecc-nistp256-aesgcm-encrypt --anonymous off --users users.json
```

**Latence minimale sur une machine dédiée.**

```bash
taskset -c 2-3 fastua --busy-poll 200 --min-publishing-interval 0.1 --min-sampling-interval 0.1
```

**Historique qui survit aux redémarrages, avec historique d'événements.**

```bash
fastua --history-dir /var/lib/fastua/history --event-history 10000
```
