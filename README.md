# fastua — serveur OPC UA ultra-rapide

fastua est un serveur OPC UA écrit de zéro en Rust, conçu pour la latence la plus basse possible et une empreinte minimale. Son espace d'adresses est décrit par un répertoire de fichiers JSON, rechargé à chaud à chaque modification. Il tourne nativement sous Linux **x86_64** et **aarch64**.

- **Rapide** : un Read coûte 34 ns dans la couche de services ; un aller-retour réseau local prend 8,5 µs avec `--busy-poll` ; 1,5 à 3 fois moins de latence que le serveur open62541 sur la même machine.
- **Complet** : namespace 0 complet de la norme 1.05, tous les services d'abonnement, événements, historique, 37 agrégats, alarmes et conditions, politiques RSA et ECC, HTTPS et JSON.
- **Vérifié** : quatre piles clientes indépendantes en CI, dont la pile de référence de l'OPC Foundation. Profil Standard 2017 UA Server annoncé, en auto-évaluation (pas de certification CTT).

📖 **Documentation complète : [docs/](docs/README.md)**

## Démarrage rapide

```bash
cargo build --release
./target/release/fastua --config config/machines --listen 0.0.0.0:4840
```

Ou avec Docker :

```bash
docker compose up -d --build      # opc.tcp://localhost:4840
```

Un fichier de namespace minimal (`config/machines/ma-machine.json`) :

```json
{
  "Name": "Machine1",
  "Namespace": "urn:example:machine1",
  "Subscriptions": [
    { "Name": "Process",
      "Items": [
        { "Name": "Level", "NodeId": "s=Level", "Type": "Double", "EURange": [0, 200],
          "Historizing": true, "Alarm": { "High": 170, "HighHigh": 190 } } ] }
  ]
}
```

La variable apparaît sous `Objects/Machine1/Process/Level`, historisée, avec une alarme de seuil. Le fichier est pris en compte 50 ms après son enregistrement, sans redémarrage. Toutes les options : [Configuration et exploitation](docs/configuration.md).

## Fonctionnalités

Chaque ligne renvoie à la page qui explique la fonctionnalité (usage et fonctionnement interne) et à la partie de la norme OPC UA (OPC 10000 / IEC 62541) qu'elle met en œuvre.

| Fonctionnalité | Ce que fait fastua | Documentation | Norme |
|---|---|---|---|
| Transport UA TCP | HEL/ACK/ERR, chunks dans les deux sens, requêtes en pipeline | [Transports](docs/transport.md#ua-tcp-opctcp) | [Partie 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1), [§6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7) |
| HTTPS et JSON | opc.https en UA Binary et UA JSON (forme compacte), certificats clients TLS | [Transports](docs/transport.md#https) | [Partie 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4), [§5.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4) |
| Sécurité RSA | Basic256Sha256, Aes128_Sha256_RsaOaep, Aes256_Sha256_RsaPss en Sign et SignAndEncrypt | [Sécurité](docs/securite.md#politiques-rsa) | [Partie 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7), [Partie 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) |
| Sécurité ECC | nistP256, nistP384, curve25519 avec AES-GCM ou ChaCha20-Poly1305, SecureChannelEnhancements ; anciennes politiques ECC en option | [Sécurité](docs/securite.md#politiques-ecc) | [Partie 6 §6.8](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.8) |
| PKI | Chaîne, CRL, ApplicationUri, confiance sans redémarrage | [Sécurité](docs/securite.md#certificats) | [Partie 4 §6.1.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1.3), [Partie 12 annexe F](https://reference.opcfoundation.org/GDS/v105/docs/F.1) |
| Utilisateurs | Anonyme, nom d'utilisateur et mot de passe (PBKDF2), X.509 ; droits lecture ou lecture-écriture | [Sécurité](docs/securite.md#utilisateurs) | [Partie 4 §7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41) |
| Services | GetEndpoints, FindServers, sessions, Read, Write (IndexRange), Browse, BrowseNext, TranslateBrowsePaths, RegisterNodes, Call | [Services](docs/services.md) | [Partie 4 §5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5) |
| Espace d'adresses | Namespace 0 complet (5 477 nœuds, 1.05.07) avec DataTypeDefinition, objet Server, diagnostics vivants | [Espace d'adresses](docs/espace-adresses.md) | [Partie 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/), [Partie 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) |
| Abonnements | Tous les services MonitoredItem et Subscription, deadbands absolus et en pourcentage, files, transfert ; intervalles jusqu'à 0,05 ms ; aucune allocation en régime établi | [Abonnements](docs/abonnements.md) | [Partie 4 §5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13), [§5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14), [Partie 8](https://reference.opcfoundation.org/Core/Part8/v105/docs/) |
| Événements | EventFilter complet, audit des sessions et des écritures, événements de configuration | [Événements](docs/evenements.md) | [Partie 4 §7.22.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.3), [Partie 5 §6.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4) |
| Historique | HistoryRead brut, modifié, à des instants, événements ; HistoryUpdate ; persistance sur disque | [Historique](docs/historique.md) | [Partie 11](https://reference.opcfoundation.org/Core/Part11/v105/docs/) |
| Agrégats | 37 fonctions, ReadProcessedDetails et AggregateFilter | [Agrégats](docs/agregats.md) | [Partie 13](https://reference.opcfoundation.org/Core/Part13/v105/docs/) |
| Alarmes et conditions | Seuils exclusifs, OffNormal, dialogues ; acquittement, confirmation, sommeil, suppression, verrouillage, branches, ConditionRefresh | [Alarmes](docs/alarmes.md) | [Partie 9](https://reference.opcfoundation.org/Core/Part9/v105/docs/) |
| Rechargement à chaud | inotify, échange atomique, valeurs conservées, configuration invalide refusée | [Configuration](docs/configuration.md#rechargement-à-chaud) | — |

## Documentation

| Page | Contenu |
|---|---|
| [Sommaire et carte de la norme](docs/README.md) | Par où commencer, quelle Partie de la norme est où |
| [Glossaire](docs/glossaire.md) | Rappels OPC UA et vocabulaire |
| [Architecture](docs/architecture.md) | Threads, chemin d'une requête, stockage des valeurs, organisation du code |
| [Configuration et exploitation](docs/configuration.md) | Fichiers de namespace, options, limites, Docker, recettes |
| [Performance](docs/performance.md) | Mesures, techniques, comparaison avec open62541, expériences écartées |
| [Conformité et tests](docs/conformite.md) | Profil, interopérabilité, ce qui n'est pas implémenté, lancer les tests |

## Tests

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release --example bench          # mesures de performance
```

Les suites d'interopérabilité (pile .NET de l'OPC Foundation, node-opcua, open62541, asyncua) et la comparaison avec open62541 tournent en CI sur x86_64 et aarch64 ([`.github/workflows/rust.yml`](.github/workflows/rust.yml)). Pour les lancer en local : [Conformité et tests](docs/conformite.md#tests-et-ci).

## License
MIT License

Copyright (c) 2025 Azerode

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
