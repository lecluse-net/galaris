<p align="right"><strong>Français</strong> · <a href="../../en/dev/testing-reliability.md">English</a></p>

# Fiabilité du Chat et de l’exécution agentique

Le workflow `Quality` automatique lance les contrôles rapides. Pour exercer les parcours navigateur en CI, lancez le workflow manuellement avec `full` activé. En local, `make tests-e2e` exécute ces parcours et `make quality` lance la suite qualité complète.

## Parcours navigateur

Avec `RELEASE_DIR` sur un lot autonome Rust, `make tests-e2e` lance Chromium,
Firefox et WebKit sur les deux images identifiées dans le lot. Le scénario
reprend une autorisation dans Chat après rechargement, crée une tâche et
vérifie la livraison du résultat Work par Socket.IO, puis les données et fichiers
persistés. Seul le fournisseur de modèle est simulé.

Sans `RELEASE_DIR`, la même suite construit les images locales. Chaque navigateur dispose de son réseau interne, de PostgreSQL, de ses propres volumes et de données synthétiques. Le compte de test est créé par SQL avant le démarrage du serveur. Playwright vérifie aussi la localisation, le proxy, le nettoyage HTML et la conservation de la conversation lors d’une mise à jour PWA. Les scénarios qui nécessitaient des routes de test injectées ne font plus partie de cette recette. Voir la [décision 0343](../../../_bmad-output/decisions/0343-retire-python-server.md).

## Concurrence et contrats

Les parcours d’intégration utilisent PostgreSQL jetable, des connexions distinctes et des transactions réelles pour observer les verrous et les écritures concurrentes.

Chaque lancement backend possède également son propre projet Compose. Les tests
couvrent la prise unique d’un round ou d’un travail, l’arrêt brutal d’un processus
après commit et l’expiration du lease avec ou sans effet déjà commencé.
Un ancien propriétaire ne peut plus construire, finaliser ou faire échouer le round
repris par un autre worker. Les tests de Process vérifient également qu'un callback
ou snapshot tardif, même avec le même statut terminal, ne remplace pas son résultat.
Une publication lente doit laisser avancer la génération et converger vers un
snapshot cumulatif sans accumuler une file de fragments.
La conformité partagée est exercée sur les adapters
Internal, Hermès et OpenAI Messages avec leur I/O simulée. Ajouter un driver impose
d’ajouter son cas de conformité. Les partitions exhaustives d’une réponse Unicode
vérifient également l’accumulation frontend et la déduplication ; le reset est
testé avec redelivery d’un ancien fragment.

## Ajouter une protection après un incident

1. Décrire le déclencheur, l’état durable, la séquence d’événements et le résultat attendu.
2. Reproduire l’échec avant de modifier le runtime avec des données entièrement synthétiques ;
   ne pas recopier puis anonymiser des données de production.
3. Tester la règle au niveau unité/contrat et ajouter un parcours navigateur si l’erreur était visible.
4. Piloter les étapes par événements ou barrières ; éviter les sleeps arbitraires.
5. Vérifier le résultat après rechargement et les effets durables, pas seulement l’émission d’un événement.

Pour étendre la couverture : ajouter les crashes de processus aux points de commit,
les callbacks externes ambigus, les scénarios plan/enfants, les sessions longues et
des évaluations de fournisseurs réels séparées et budgétées. Un test au port du
contrôleur ne prouve pas ces propriétés à lui seul.
