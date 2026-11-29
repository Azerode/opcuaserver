# Documentation de fastua

fastua est un serveur OPC UA écrit de zéro en Rust, conçu pour la latence la plus basse possible et une empreinte minimale. Cette documentation explique **ce que fait** chaque fonctionnalité (vue fonctionnelle), **comment elle est construite** (vue technique) et **quelle partie de la norme OPC UA** elle met en œuvre.

## Par où commencer

| Vous voulez… | Lisez |
|---|---|
| Comprendre OPC UA et le vocabulaire utilisé ici | [Glossaire et rappels OPC UA](glossaire.md) |
| Lancer le serveur et décrire vos variables | [Configuration et exploitation](configuration.md) |
| Comprendre comment le serveur est construit | [Architecture](architecture.md) |
| Sécuriser les échanges, gérer certificats et utilisateurs | [Sécurité](securite.md) |
| Savoir ce que fastua implémente de la norme | [Conformité et tests](conformite.md) et la carte ci-dessous |
| Connaître les chiffres de performance et leur origine | [Performance](performance.md) |

## Sommaire

1. [Glossaire et rappels OPC UA](glossaire.md)
2. [Architecture](architecture.md) : threads, chemin d'une requête, organisation du code
3. [Configuration et exploitation](configuration.md) : fichiers de namespace, rechargement à chaud, options, Docker
4. [Transports et encodages](transport.md) : UA TCP, SecureChannel, HTTPS, JSON
5. [Sécurité](securite.md) : politiques RSA et ECC, PKI, authentification des utilisateurs
6. [Espace d'adresses](espace-adresses.md) : namespace 0, objet Server, diagnostics
7. [Services](services.md) : Discovery, Session, View, Attribute, Method
8. [Abonnements](abonnements.md) : Subscriptions et MonitoredItems
9. [Événements](evenements.md) : EventFilter, audit, événements serveur
10. [Historique](historique.md) : HistoryRead, HistoryUpdate, persistance
11. [Agrégats](agregats.md) : les 37 fonctions de la Partie 13
12. [Alarmes et conditions](alarmes.md) : alarmes de seuil et de non-normalité, acquittement, mise en sommeil, dialogues
13. [Performance](performance.md) : mesures, techniques, expériences écartées
14. [Conformité et tests](conformite.md) : profils, tests d'interopérabilité, ce qui n'est pas couvert

## Carte de la norme

La norme OPC UA est publiée par l'OPC Foundation sous la référence **OPC 10000-x** (reprise par l'IEC sous **IEC 62541-x**). Chaque « Partie » couvre un sujet. Les liens de cette documentation pointent vers la version **1.05** en ligne, sur [reference.opcfoundation.org](https://reference.opcfoundation.org/), consultable gratuitement.

| Partie | Sujet | Ce que fastua en implémente | Page |
|---|---|---|---|
| [Partie 1](https://reference.opcfoundation.org/Core/Part1/v105/docs/) | Vue d'ensemble et concepts | Base de tout le reste | [Glossaire](glossaire.md) |
| [Partie 2](https://reference.opcfoundation.org/specs/OPC-10000-2/full) | Modèle de sécurité | SecureChannel, authentification applicative et utilisateur | [Sécurité](securite.md) |
| [Partie 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/) | Modèle d'espace d'adresses | Nœuds, attributs, références, types | [Espace d'adresses](espace-adresses.md) |
| [Partie 4](https://reference.opcfoundation.org/Core/Part4/v105/docs/) | Services | Discovery, SecureChannel, Session, View, Attribute, Method, MonitoredItem, Subscription | [Services](services.md), [Abonnements](abonnements.md) |
| [Partie 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) | Modèle d'information (namespace 0) | Les 5 477 nœuds standard, objet Server, diagnostics | [Espace d'adresses](espace-adresses.md) |
| [Partie 6](https://reference.opcfoundation.org/Core/Part6/v105/docs/) | Correspondances (encodages, transports, sécurité) | UA Binary, UA JSON, UA TCP, UA Secure Conversation, HTTPS, ECC | [Transports](transport.md), [Sécurité](securite.md) |
| [Partie 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) | Profils | Profil serveur « Standard 2017 UA Server » annoncé (auto-évalué) | [Conformité](conformite.md) |
| [Partie 8](https://reference.opcfoundation.org/Core/Part8/v105/docs/) | Data Access | AnalogItemType, EURange, deadband en pourcentage | [Configuration](configuration.md), [Abonnements](abonnements.md) |
| [Partie 9](https://reference.opcfoundation.org/Core/Part9/v105/docs/) | Alarmes et conditions | Alarmes de seuil exclusives, OffNormal, dialogues, mise en sommeil, branches | [Alarmes](alarmes.md) |
| [Partie 11](https://reference.opcfoundation.org/Core/Part11/v105/docs/) | Accès historique | Historique des valeurs et des événements, HistoryUpdate | [Historique](historique.md) |
| [Partie 12](https://reference.opcfoundation.org/GDS/v105/docs/) | Discovery et services globaux | Disposition du magasin de certificats (annexe F) | [Sécurité](securite.md) |
| [Partie 13](https://reference.opcfoundation.org/Core/Part13/v105/docs/) | Agrégats | 37 fonctions d'agrégat, AggregateFilter | [Agrégats](agregats.md) |
| Partie 14 | PubSub | Non implémenté | [Conformité](conformite.md) |

## Conventions de cette documentation

- Les noms définis par la norme (services, types, attributs, codes de statut) restent en anglais, tels qu'ils apparaissent dans la spécification et dans les clients OPC UA : `Read`, `MonitoredItem`, `BadNodeIdUnknown`…
- Les références de section sont notées **Partie N §x.y** et renvoient à la version 1.05. Les commentaires du code citent parfois la numérotation 1.04 (par exemple Partie 4 §5.12 pour les MonitoredItems, devenus §5.13 en 1.05) : le contenu est le même.
- Chaque page de fonctionnalité suit le même plan : **En bref** (à quoi ça sert), **Ce que dit la norme**, **Utilisation**, **Fonctionnement interne**, **Limites**, **Tests**.
- Les fichiers source cités sont dans [`crates/fastua/src`](../crates/fastua/src).
