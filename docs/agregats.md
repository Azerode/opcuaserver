# Agrégats

## En bref

Un **agrégat** résume l'historique d'une variable sur des intervalles de temps : « la moyenne du niveau par tranche de 10 minutes sur la journée », « le temps passé à l'arrêt par heure », « le pourcentage de valeurs de bonne qualité ». Le serveur fait le calcul et ne renvoie qu'une valeur par intervalle, ce qui évite de transférer toutes les valeurs brutes.

fastua implémente **37 fonctions d'agrégat** de la Partie 13, utilisables de deux façons :

- en lecture d'historique : HistoryRead avec **ReadProcessedDetails** ;
- en temps réel : un MonitoredItem avec un **AggregateFilter** reçoit une valeur agrégée à la fin de chaque intervalle.

Les agrégats portent sur des variables historisées ([Historique](historique.md)).

## Ce que dit la norme

| Sujet | Norme |
|---|---|
| Objets AggregateFunction, configuration | [Partie 13 §4.2](https://reference.opcfoundation.org/Core/Part13/v105/docs/4.2), [§4.2.2](https://reference.opcfoundation.org/Core/Part13/v105/docs/4.2.2) |
| Utilisation des services (intervalles, bornes, qualité) | [Partie 13 §5](https://reference.opcfoundation.org/Core/Part13/v105/docs/5) |
| Définition de chaque agrégat | [Partie 13 §5.4.3](https://reference.opcfoundation.org/Core/Part13/v105/docs/5.4.3) (par exemple [Average §5.4.3.5](https://reference.opcfoundation.org/Core/Part13/v105/docs/5.4.3.5), [TimeAverage §5.4.3.6](https://reference.opcfoundation.org/Core/Part13/v105/docs/5.4.3.6), [Total §5.4.3.8](https://reference.opcfoundation.org/Core/Part13/v105/docs/5.4.3.8)) |
| AggregateFilter | [Partie 4 §7.22](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22) |

## Les fonctions

Elles sont des objets `AggregateFunctionType` sous `Server/ServerCapabilities/AggregateFunctions` et `Server/ServerCapabilities/HistoryServerCapabilities/AggregateFunctions` : un client découvre ce qui est supporté en parcourant ces dossiers.

| Famille | Fonctions | À quoi ça sert |
|---|---|---|
| Interpolation | Interpolative | Valeur interpolée au début de chaque intervalle |
| Moyennes | Average, TimeAverage, TimeAverage2 | Moyenne simple des valeurs, ou pondérée par le temps (2 : en ne comptant que les données de bonne qualité dans la durée) |
| Totaux | Total, Total2 | Intégrale dans le temps (par exemple un débit en volume) |
| Extrêmes | Minimum, Maximum, MinimumActualTime, MaximumActualTime, Range, et leurs variantes 2 | Plus petite et plus grande valeur, avec ou sans leur horodatage réel, et l'écart (2 : en incluant les valeurs interpolées aux bornes) |
| Comptage | Count, AnnotationCount, NumberOfTransitions | Nombre de valeurs, d'annotations, de changements d'état |
| États | DurationInStateZero, DurationInStateNonZero | Temps passé à 0 ou non (marche / arrêt) |
| Début et fin | Start, End, Delta, StartBound, EndBound, DeltaBounds | Première et dernière valeur de l'intervalle et leur différence, avec ou sans les bornes interpolées |
| Qualité | DurationGood, DurationBad, PercentGood, PercentBad, WorstQuality, WorstQuality2 | Temps et pourcentage de données bonnes ou mauvaises, pire statut |
| Statistiques | StandardDeviationSample, StandardDeviationPopulation, VarianceSample, VariancePopulation | Écart-type et variance |

## Calcul d'un intervalle

- **Intervalles** : `[début, début + intervalle)`, le dernier plus court (bit `Partial`) si la plage n'est pas un multiple de l'intervalle. Un intervalle de traitement de 0 donne un seul intervalle pour toute la plage. Si la fin est avant le début, les intervalles remontent le temps depuis le début.
- **Bornes et interpolation** : chaque intervalle voit ses valeurs brutes et les valeurs juste avant et juste après. Les valeurs aux bornes sont interpolées (linéairement pour les nombres, en escalier pour les booléens et le texte), et extrapolées comme Uncertain après la dernière valeur (`UseSlopedExtrapolation` choisit l'extrapolation linéaire).
- **Qualité** : `TreatUncertainAsBad`, `PercentDataGood` et `PercentDataBad` (en nombre de valeurs pour les agrégats de comptage, en durée pour les agrégats pondérés par le temps) décident entre Good, Uncertain (`UncertainDataSubNormal`) et Bad. Un intervalle sans données donne `BadNoData`.
- **Bits de statut** : les résultats portent le bit historien Calculated ou Interpolated, et MultiValue quand un minimum ou un maximum apparaît plusieurs fois.
- **Configuration par défaut** du serveur : TreatUncertainAsBad, 100 % / 100 %, extrapolation en escalier. Une configuration avec `PercentDataGood + PercentDataBad < 100` est refusée (`BadAggregateConfigurationRejected`).

## HistoryRead avec ReadProcessedDetails

- Un agrégat par nœud demandé (`BadAggregateListMismatch` sinon).
- Par nœud : `BadAggregateNotSupported` pour une fonction inconnue, `BadAggregateInvalidInputs` pour un agrégat numérique sur une String.
- Au plus 10 000 intervalles par appel, avec points de continuation pour la suite.
- Tout intervalle de traitement, en avant ou en arrière, avec une `AggregateConfiguration` choisie par le client ou celle du serveur.

## AggregateFilter sur les MonitoredItems

- L'item doit porter sur une variable **historisée** (`BadMonitoredItemFilterUnsupported` sinon), car les valeurs viennent de son historique : **chaque écriture compte**, pas seulement les valeurs échantillonnées.
- Les intervalles sont alignés sur le `StartTime` demandé (maintenant s'il est absent). Un résultat est mis en file une fois son intervalle terminé.
- L'item est échantillonné dix fois par intervalle, donc un résultat part au plus un dixième d'intervalle en retard.
- L'`AggregateFilterResult` renvoie l'heure de début, l'intervalle et la configuration retenus.

## Fonctionnement interne

[`aggregates.rs`](../crates/fastua/src/aggregates.rs) :

- Le calcul se fait **en place sur l'anneau d'historique**, sous son verrou : aucune copie de la fenêtre et aucune allocation par intervalle.
- L'interpolation aux bornes d'un intervalle est une recherche dichotomique ; les aires pondérées par le temps sont sommées à la volée.
- Les calculs se font en `f64` ; les résultats sont reconvertis dans le type de la variable quand l'agrégat renvoie une valeur de ce type (Minimum, Start…).
- Coûts mesurés (x86_64, 100 valeurs par intervalle) : Average 4,8 ns par valeur, TimeAverage 8,2 ns par valeur.

## Tests

- Tests unitaires de [`aggregates.rs`](../crates/fastua/src/aggregates.rs) (découpage des intervalles, agrégats de base et de qualité, règles de configuration) et [`tests/history.rs`](../crates/fastua/tests/history.rs).
- En CI : asyncua (Average, Maximum), node-opcua (Maximum), la pile .NET (Count).
