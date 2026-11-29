# Sécurité

## En bref

La sécurité OPC UA repose sur deux niveaux, que fastua implémente tous les deux :

1. **Sécurité applicative (SecureChannel)** : le client et le serveur s'authentifient mutuellement par leurs **certificats d'application** X.509, puis échangent des messages signés, ou signés et chiffrés. C'est la SecurityPolicy et le mode de sécurité de l'endpoint qui le déterminent.
2. **Sécurité utilisateur (Session)** : dans le canal, la personne ou le système qui utilise le client s'authentifie (anonyme, nom d'utilisateur et mot de passe, ou certificat utilisateur). Ses **droits** (lecture seule ou lecture-écriture) s'appliquent à toute la session.

Le modèle général est décrit dans la [Partie 2 (Security Model)](https://reference.opcfoundation.org/specs/OPC-10000-2/full). Toute la cryptographie passe par **aws-lc-rs** (et rustls pour TLS) ; il n'y a pas de dépendance à OpenSSL.

```mermaid
flowchart LR
    subgraph "SecureChannel (Partie 4 §5.6, Partie 6 §6.7)"
        A[Certificat d'application client] <-->|validation PKI| B[Certificat d'application fastua]
        B --> K[Clés symétriques<br/>renouvelées par jeton]
    end
    subgraph "Session (Partie 4 §5.7)"
        U[Jeton utilisateur<br/>anonyme / mot de passe / X.509] --> D[Droits : lecture ou lecture-écriture]
    end
    K --> U
```

## Endpoints

Un **endpoint** combine une URL, une SecurityPolicy et un mode de sécurité ([Partie 4 §7.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.14)). Par défaut fastua en propose dix-neuf ; `--endpoints` en choisit un sous-ensemble (voir [Configuration](configuration.md#sécurité-et-utilisateurs)).

| Nom pour `--endpoints` | SecurityPolicy | Modes | Proposé par défaut |
|---|---|---|---|
| `none` | None | None | oui |
| `basic256sha256-sign`, `basic256sha256-encrypt` | Basic256Sha256 | Sign, SignAndEncrypt | oui |
| `aes128-sign`, `aes128-encrypt` | Aes128_Sha256_RsaOaep | Sign, SignAndEncrypt | oui |
| `aes256-sign`, `aes256-encrypt` | Aes256_Sha256_RsaPss | Sign, SignAndEncrypt | oui |
| `ecc-nistp256-aesgcm-sign`, `…-encrypt` | ECC_nistP256_AesGcm | Sign, SignAndEncrypt | oui |
| `ecc-nistp256-chachapoly-sign`, `…-encrypt` | ECC_nistP256_ChaChaPoly | Sign, SignAndEncrypt | oui |
| `ecc-nistp384-aesgcm-sign`, `…-encrypt` | ECC_nistP384_AesGcm | Sign, SignAndEncrypt | oui |
| `ecc-nistp384-chachapoly-sign`, `…-encrypt` | ECC_nistP384_ChaChaPoly | Sign, SignAndEncrypt | oui |
| `ecc-curve25519-aesgcm-sign`, `…-encrypt` | ECC_curve25519_AesGcm | Sign, SignAndEncrypt | oui |
| `ecc-curve25519-chachapoly-sign`, `…-encrypt` | ECC_curve25519_ChaChaPoly | Sign, SignAndEncrypt | oui |
| `ecc-nistp256-sign`, `ecc-nistp256-encrypt` | ECC_nistP256 (dépréciée) | Sign, SignAndEncrypt | non |
| `ecc-nistp384-sign`, `ecc-nistp384-encrypt` | ECC_nistP384 (dépréciée) | Sign, SignAndEncrypt | non |

Les politiques Basic128Rsa15 et Basic256 (SHA-1), dépréciées par la norme, ne sont volontairement pas proposées.

**Quel mode choisir ?** `None` ne protège rien et ne doit servir qu'en réseau isolé ou pour la découverte. `Sign` garantit l'authenticité et l'intégrité sans cacher les données. `SignAndEncrypt` ajoute la confidentialité ; c'est le choix recommandé. Les politiques ECC AES-GCM sont les plus rapides de fastua (voir [Performance](performance.md)).

## Politiques RSA

### Ce que dit la norme

Les SecurityPolicies sont définies comme profils dans la [Partie 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) et leur utilisation dans UA Secure Conversation dans la [Partie 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7). OpenSecureChannel est protégé par la cryptographie asymétrique (clés RSA des certificats) ; les messages suivants par des clés symétriques dérivées des nonces échangés ([Partie 6 §6.7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.4)).

| Politique | Chiffrement asymétrique | Signature asymétrique | Chiffrement symétrique | Signature symétrique | Dérivation |
|---|---|---|---|---|---|
| Basic256Sha256 | RSA-OAEP (SHA-1) | RSA PKCS#1 v1.5 SHA-256 | AES-256-CBC | HMAC-SHA256 | P_SHA256 |
| Aes128_Sha256_RsaOaep | RSA-OAEP (SHA-1) | RSA PKCS#1 v1.5 SHA-256 | AES-128-CBC | HMAC-SHA256 | P_SHA256 |
| Aes256_Sha256_RsaPss | RSA-OAEP (SHA-256) | RSA-PSS SHA-256 | AES-256-CBC | HMAC-SHA256 | P_SHA256 |

### Ce que fait fastua

- Clés clientes de 2 048 à 4 096 bits acceptées. Le certificat du serveur est RSA 2 048, créé auto-signé s'il manque.
- Renouvellement des jetons, durée de vie, contrôle des numéros de séquence (voir [Transports](transport.md#ce-que-fait-fastua)).
- **Fonctionnement interne** ([`crypto.rs`](../crates/fastua/src/crypto.rs)) : les états internes HMAC-SHA256 (après les blocs `ipad` et `opad`) sont précalculés une fois par clé de canal, et le hachage utilise les instructions SHA matérielles (SHA-NI sur x86, extensions SHA2 sur aarch64). Signature et chiffrement se font en place dans le tampon d'émission. Coût serveur mesuré par Read : environ 290 ns en Sign et 410 ns en SignAndEncrypt.

## Politiques ECC

### Ce que dit la norme

OPC UA 1.05 ajoute des politiques à courbes elliptiques ([Partie 6 §6.8](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.8)). Au lieu de chiffrer les nonces avec RSA, chaque partie envoie une **clé publique éphémère** comme nonce ; le secret partagé est obtenu par ECDH (ou X25519) et les clés sont dérivées par HKDF. Depuis la 1.05.04, les politiques AEAD (AES-GCM, ChaCha20-Poly1305) et les **SecureChannelEnhancements** (signatures de session liées au canal, chaînage du matériau de clé lors des renouvellements) remplacent les premières versions, désormais dépréciées.

### Ce que fait fastua

fastua suit OPC UA 1.05.04 et suivantes, comme open62541 ([`ecc.rs`](../crates/fastua/src/ecc.rs)) :

- **OpenSecureChannel** : signé (ECDSA avec r‖s brut, ou Ed25519), non chiffré. Les nonces sont les clés publiques éphémères (P-256 : 64 octets x‖y, P-384 : 96, X25519 : 32). Le certificat client doit être sur la courbe de la politique. Un certificat par courbe est créé dans le magasin PKI.
- **Clés** : HKDF (SHA-256, SHA-384 pour P-384) sur le secret partagé, avec sel = info = longueur ‖ `opcua-server` ou `opcua-client` ‖ nonce émetteur ‖ nonce récepteur. Le matériau de clé d'entrée est chaîné entre renouvellements (XOR des secrets successifs).
- **Messages** : AES-GCM (128 bits pour P-256 et curve25519, 256 bits pour P-384) ou ChaCha20-Poly1305, étiquette de 16 octets, pas de remplissage. L'IV est l'IV dérivé masqué par le TokenId et le numéro de séquence précédent. En mode Sign, tout le chunk est authentifié. Chaque chunk est scellé et ouvert en place par un seul appel AEAD.
- **Liaison au canal** : le serveur signe sa première réponse OpenSecureChannel avec la signature de la requête du client ; cette signature est le *ChannelThumbprint*, préfixé aux signatures de CreateSession et ActivateSession, qui portent sur les empreintes des certificats plutôt que sur les certificats. L'algorithme de SignatureData est laissé vide.
- **Utilisateurs** : anonyme, X.509 (certificat utilisateur sur la courbe de la politique) et nom d'utilisateur. Quand le client le demande (`ECDHPolicyUri` dans l'AdditionalHeader), CreateSession et ActivateSession renvoient une clé éphémère neuve signée par le serveur (`ECDHKey`). Le mot de passe revient dans un **EccEncryptedSecret** ([Partie 6 §6.8.3](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.8.3)) : signé par la clé applicative du client, chiffré en AEAD avec des clés dérivées par ECDH avec cette clé éphémère et HKDF (étiquette `opcua-secret`), et lié au nonce serveur de la session. Chaque clé éphémère ne déchiffre qu'un secret.
- **Coût** serveur par Read en SignAndEncrypt : environ 135 ns en AES-GCM et 365 ns en ChaCha20-Poly1305 (x86_64).

### Politiques ECC dépréciées

ECC_nistP256 et ECC_nistP384 (OPC UA 1.05.00 à 1.05.03) ne sont proposées que si elles sont listées dans `--endpoints`, pour d'anciens clients. Elles partagent l'OpenSecureChannel, les nonces, HKDF et les clés éphémères ci-dessus, sans les SecureChannelEnhancements :

- **Clés** : HKDF sur le secret de chaque échange (pas de chaînage) : clé de signature ‖ clé de chiffrement ‖ IV, la clé de signature seule en mode Sign.
- **Messages** : comme les politiques RSA : AES-128-CBC + HMAC-SHA256 (P-256) ou AES-256-CBC + HMAC-SHA384 (P-384, signatures de 48 octets), remplissage en mode chiffré.
- **Sessions** : signatures « à la RSA » (certificat ‖ nonce) faites en ECDSA, sans ChannelThumbprint ; l'EccEncryptedSecret est chiffré en AES-CBC, sans étiquette.

## Certificats

### Ce que dit la norme

Un certificat d'application est accepté s'il remonte à une autorité de confiance, est dans sa période de validité, a les bons usages de clé, n'est pas révoqué, et si son ApplicationUri correspond à celle annoncée par le client ([Partie 4 §6.1.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1.3)). La [Partie 12 annexe F](https://reference.opcfoundation.org/GDS/v105/docs/F.1) recommande une disposition de répertoires pour le magasin de certificats.

### Disposition du magasin (`--pki DIR`, défaut `pki`)

```
pki/own/certs/fastua.der          certificat du serveur (RSA 2048, créé auto-signé s'il manque)
pki/own/private/fastua.pk8        clé privée (mode 0600)
pki/own/certs/fastua_<courbe>.der, pki/own/private/fastua_<courbe>.pk8
                                  certificats et clés ECC (nistP256, nistP384, curve25519), créés s'ils manquent
pki/trusted/certs/   pki/trusted/crl/     certificats clients et autorités de confiance, et leurs CRL
pki/issuers/certs/   pki/issuers/crl/     autorités intermédiaires (pas de confiance par elles-mêmes)
pki/rejected/certs/                       certificats clients refusés, nommés par empreinte
pki/users/trusted/certs/  pki/users/issuers/certs/   certificats pour la connexion utilisateur X.509
```

### Flux de confiance

```mermaid
sequenceDiagram
    participant C as Nouveau client
    participant S as fastua
    participant A as Administrateur
    C->>S: OpenSecureChannel avec son certificat
    S->>S: certificat inconnu
    S-->>C: BadCertificateUntrusted
    S->>S: copie dans pki/rejected/certs/<empreinte>.der
    A->>S: mv pki/rejected/certs/X.der pki/trusted/certs/
    C->>S: nouvel essai
    S->>S: répertoire modifié, relu
    S-->>C: canal ouvert
```

- Le serveur relit un répertoire dès que sa date de modification change : **aucun redémarrage** n'est nécessaire pour faire confiance à un client ou ajouter une CRL.
- La validation vérifie la chaîne, la confiance, la période de validité, les usages de clé, l'ApplicationUri et la révocation par CRL. Chaque échec renvoie son code `BadCertificate…` précis (`BadCertificateUntrusted`, `BadCertificateTimeInvalid`, `BadCertificateRevoked`, `BadCertificateUriInvalid`…). Les signatures SHA-1 et MD5 sont refusées.
- `--trust-all-clients` désactive la validation : **réservé au développement**.
- Implémentation : [`pki.rs`](../crates/fastua/src/pki.rs).

## Utilisateurs

### Ce que dit la norme

ActivateSession porte un **UserIdentityToken** ([Partie 4 §7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41), [§5.7.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.3)) : anonyme, nom d'utilisateur et mot de passe, ou certificat X.509 avec une signature prouvant la possession de la clé. Sur un canal qui ne chiffre pas, le mot de passe doit être chiffré avec la clé du serveur selon la politique de sécurité du jeton.

### Ce que fait fastua

| Jeton | Activé par | Droits |
|---|---|---|
| Anonyme | `--anonymous off\|read\|write` (défaut `read`) | selon l'option |
| Nom d'utilisateur et mot de passe | `--users FICHIER` | par utilisateur (`"write": true`) |
| Certificat X.509 | certificat dans `pki/users/trusted/certs/` | `--x509-users read\|write` (défaut `write`) |

Fichier d'utilisateurs :

```bash
echo -n 's3cret' | ./target/release/fastua hash-password   # pbkdf2-sha256$600000$...
```

```json
{ "users": [ { "name": "operator", "password": "pbkdf2-sha256$600000$...", "write": true },
             { "name": "viewer",   "password": "pbkdf2-sha256$600000$..." } ] }
```

- Les mots de passe sont stockés en **PBKDF2-HMAC-SHA256** salé, 600 000 itérations ([`users.rs`](../crates/fastua/src/users.rs)).
- Sur un canal `None` ou `Sign`, le mot de passe doit arriver chiffré avec la clé du serveur, comme l'exige la politique du jeton ; un ancien format avec remplissage après le secret (pile .NET) est accepté. Sur ECC, il arrive dans un EccEncryptedSecret (voir plus haut).
- **Effet des droits** : un utilisateur en lecture seule voit `UserAccessLevel` sans le bit d'écriture, et reçoit `BadUserAccessDenied` sur Write, HistoryUpdate et les méthodes d'alarme qui modifient l'état (Enable, Disable, Suppress, RemoveFromService…).
- **Audit** : chaque création, activation (réussie ou non), fermeture et expiration de session émet un événement d'audit ([Événements](evenements.md)) ; les échecs sont comptés dans `ServerDiagnosticsSummary` ([Espace d'adresses](espace-adresses.md#diagnostics)).

## Tests

- Tests unitaires de [`pki.rs`](../crates/fastua/src/pki.rs) (flux rejeté puis accepté), [`crypto.rs`](../crates/fastua/src/crypto.rs) et [`ecc.rs`](../crates/fastua/src/ecc.rs).
- Interopérabilité en CI ([Conformité](conformite.md)) : toutes les politiques RSA et tous les modes avec la pile .NET de l'OPC Foundation, node-opcua, open62541 et asyncua (dont des clés de 4 096 bits et le flux de confiance) ; toutes les politiques ECC, AEAD et dépréciées, avec le client open62541 (anonyme, X.509, nom d'utilisateur, renouvellement de jeton).
