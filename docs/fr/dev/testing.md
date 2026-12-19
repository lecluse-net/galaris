<p align="right"><strong>Français</strong> · <a href="../../en/dev/testing.md">English</a></p>

# Tester un comportement et connaître la portée du résultat

Une suite verte signifie que ses scénarios passent avec leurs dépendances et leurs
données. Elle ne garantit pas toutes les interactions possibles. Choisir le test en
fonction de la panne que l'on veut détecter, puis vérifier un effet observable.

## Partir du métier, module par module

Le [catalogue fonctionnel](functional-tests.md) relie les responsabilités métier aux suites
existantes. Ce sont les points de départ d’une modification, pas une certification exhaustive.
La [comparaison File Share MCP/répertoire](file-share-navigation.md) distingue la preuve
d'instrumentation sur fixtures et les campagnes avec un vrai harnais et un vrai modèle.
Pour chaque évolution, écrire « dans cette situation, cet acteur peut faire cette action et
retrouve ce résultat », avec le refus ou l’effet interdit lorsque pertinent.

Chercher ensuite la preuve existante. Renforcer un scénario ou paramétrer ses variantes avant
d’en créer un autre. Garder les tests de domaine dans leur module et les parcours transversaux
dans `back/tests/` ou `e2e/specs/`; aucun déplacement massif ni framework BDD n’est nécessaire.
Un parcours d’intégration conserve les vrais services, schémas, autorisations et écritures ;
les doubles remplacent les fournisseurs, transports et déclenchements autonomes.

Un petit viewport est une condition d’usage : créer une compétence ou modifier un document
doit fonctionner. Ce n’est pas une raison d’imposer une rangée de boutons, une marge ou une
couleur historique. Vérifier une géométrie seulement lorsqu’elle prouve un usage, comme une
table imprimée sans contenu coupé ou une commande qui reste accessible au défilement.
Les préférences de thème et les styles explicitement enregistrés dans un document restent
des données fonctionnelles ; les pixels des contrôles d’édition ne le sont pas.

Un échec n’autorise pas à recopier le résultat actuel comme nouvelle attente. Expliquer la
garantie, reproduire la panne, puis distinguer défaut du produit, fixture incorrecte et contrat
volontairement modifié. Les nouveaux parcours restent collectés par les commandes et jobs CI
existants. Leur réussite doit être requise avant fusion ; le YAML local ne prouve pas à lui seul
que la protection de branche distante est activée.

## Décider de la couverture frontend

Un test permanent protège une garantie durable. Une demande rapide ou un nouvel écran
n'impose pas un nouveau test à chaque modification. La durée de la demande ne détermine
pas le risque : un petit correctif de sauvegarde peut exiger une protection, une série de
retouches de boutons peut rester une vérification visuelle.

| Nature du changement | Vérification attendue |
|---|---|
| Forme d'un bouton, marge, couleur locale, icône, libellé ou regroupement visuel | Inspecter le rendu et réutiliser les contrôles existants ; ne pas ajouter ni étendre un test automatisé pour cette retouche |
| Premier jet d'une page et ajustements successifs de disposition | Vérifier visuellement chaque itération ; garder la composition provisoire hors des assertions permanentes |
| Règle métier, droits, validation, sauvegarde, conservation d'un brouillon, erreur ou réponse tardive | Renforcer la couverture existante, ou ajouter un scénario ciblé si la garantie manque |
| Guideline commune documentée : modales, pagination, i18n ou frontière mobile/desktop | Centraliser une couverture réutilisable qui détecte la violation de la règle dans son périmètre |

Les protections fonctionnelles se construisent dès que leur contrat est établi, même si
la disposition de la page évolue encore. Les unités exécutent la logique et l'état ; elles
ne recherchent pas une classe CSS ou un fragment de template pour figer un bouton. Éviter
les snapshots complets qui transforment le premier jet en contrat implicite.

Pour les modales, partir de `front/browser-tests/dialogs.spec.mjs` : fermeture par fond,
bouton accessible, annulation sans validation et réouverture. Étendre ce scénario commun
si la garantie manque. Les conventions structurelles documentées, comme l'en-tête partagé
ou l'interdiction d'options empêchant la fermeture par fond, peuvent être vérifiées par un
contrôle lint/AST couvrant les composants concernés. Ce contrôle ne remplace pas le clic
réel qui prouve la fermeture. Une règle visuelle commune explicite peut être protégée au
niveau partagé ; cela ne justifie pas de figer la couleur ou la forme de chaque bouton.

Préférer le composant commun et les variantes paramétrées à un test par page ou par modale.
Ajouter un scénario consommateur seulement s'il comporte un risque distinct, comme un
brouillon à préserver ou une confirmation destructive. Avant tout ajout, nommer la panne
durable détectée et chercher sa couverture existante. Lors de la reprise d'anciens tests,
retirer les assertions esthétiques locales et consolider les doublons en indiquant la
contrainte abandonnée et où les garanties restantes sont protégées. Ne pas supprimer un
test de droits ou de données parce qu'il vérifie aussi un détail de présentation.

Le nettoyage des scénarios frontend retire cinq cas : les deux comparaisons de l'habillage
de la barre d'édition selon l'ordre de chargement CSS, les deux contrôles du fond et du
remplissage des cadres de miniatures HTML, et la répétition sombre du parcours carte/ZIP.
Il abandonne aussi les couleurs locales, alignements, ratio arbitraire du lecteur PDF,
icônes de boutons/statuts et interdictions de couper un mot de description dans les scénarios
mixtes. Ces préférences ne sont plus des contrats automatisés.

Les parcours carte/ZIP, insertion de pièces jointes, lecture média et ouverture PDF restent
dans `document-resources.spec.mjs`. La barre flottante et la mise en forme au clavier restent
dans `editor-toolbar.spec.mjs` et `mobile-editor-toolbar.spec.mjs`. Le décodage, les lectures
bornées et les proportions peintes du graphe restent dans `document-thumbnails.spec.mjs`
et `thumbnail-fit.spec.mjs` ; les tests de génération des miniatures conservent proportions
et transparence. `dialogs.spec.mjs` conserve fermeture, annulation et réouverture. Les tests
unitaires de logique, stores, caches et autorisations ne sont pas supprimés.

## Commandes

Toutes les exécutions utilisent les conteneurs. Les tests backend et les parcours E2E
créent leurs propres bases PostgreSQL.

| Besoin | Commande | Preuve apportée |
|---|---|---|
| Backend ciblé | `make tests ARGS=messenger` | Tests Rust correspondant au filtre |
| Bibliothèque Memory | `make tests-rust-memory` | Recherche, filtres, autorisations, agenda et reprise du nettoyage |
| Agenda et connexions | `make tests-rust-calendar` | Droits du répertoire, fournisseurs et synchronisation |
| DbAdmin | `make tests-rust-dbadmin` | Convergence, conservation des secrets internes et reprise des jeux de données |
| Régressions du backend | `make tests-rust-quick` | Inventaire des tests ignorés par défaut et scénarios critiques de la CI |
| Couverture des lignes Rust | `make tests-rust-coverage` | Parcours rapides instrumentés avec LLVM, par domaine et par fichier |
| Couverture du lot principal Rust | `make tests-rust-coverage ARGS=--main` | Même sélection de tests Rust que `make tests`, y compris Chromium et les bases DbAdmin dédiées |
| Inférence des agents | `make tests-rust-agent` | Requêtes avec fournisseurs simulés, Chat et Work |
| Backend | `make tests` | Serveur Rust avec PostgreSQL éphémère |
| Typage, unités frontend et catalogues | `make typecheck` | cargo check, vue-tsc, tests Node rapides, cohérence i18n |
| Composants Vue dans Chromium | `make tests-front-components` | DOM réel, événements, styles calculés et requêtes HTTP interceptées explicitement |
| Composants ciblés | `make tests-front-components ARGS='chat.spec.mjs voice.spec.mjs'` | Même environnement, scénarios sélectionnés |
| Efficacité de la porte TypeScript | `make tests-front-tooling` | Des fautes injectées dans des copies sont effectivement rejetées |
| Application complète | `make tests-e2e` | Frontend de production, API historique, PostgreSQL et WebSocket sur Chromium, Firefox et WebKit |
| Façade agentique et interface assemblée | `make tests ARGS=--agent-browser` | Chromium par défaut, autres moteurs via `AGENT_BROWSER=firefox` ou `AGENT_BROWSER=webkit`, Vue, serveur Rust, accord dans Chat, exécution Work, Socket.IO et journaux sur disque avec un modèle simulé |
| Frontières de modules | `make architecture-check` | Cartographie actuelle et contrats statiques |
| Collecte navigateur | `make tests-focus-gates` | Les deux configurations acceptent un test ordinaire et rejettent `test.only` |

La commande frontend `npm test`, exécutée dans le conteneur, collecte les `*.test.mjs`.
Le test coûteux de l'outillage est un `*.check.mjs`, lancé séparément par la CI et
`make quality`. Les nouveaux scénarios de composants sont des `*.spec.mjs` : leur cible
Make et leur job CI sont obligatoires, ils ne sont pas collectés par Node.

## Choisir la bonne couche

- **Unité** : exécuter la fonction, le module TypeScript complet ou le store réel. Substituer
  les frontières nécessaires, puis vérifier sortie, état, requête et absence d'effet interdit.
- **PostgreSQL**. Utiliser une transaction SQLx annulée en fin de test pour une règle locale.
  Pour la concurrence et la reprise, valider les écritures, ouvrir une autre connexion et
  relire l’état durable dans la base jetable.
- **HTTP**. Exercer les refus et les succès via le routeur Axum. Quand le résultat dépend
  d’un worker, vérifier également son démarrage et l’effet qu’il produit.
- **Composant navigateur** : monter le vrai composant avec Vue, Quasar, Pinia, i18n et les
  services réels. Les fixtures remplacent les réponses HTTP, pas les fonctions testées.
  Une requête API non prévue fait échouer le test. Tester clavier, fermeture, droits,
  chargements retardés, révisions et disposition aux largeurs pertinentes.
- **Contrat statique** : réserver AST, configuration évaluée ou catalogues parsés aux
  exigences effectivement structurelles. Trouver `v-if`, une classe CSS ou un commentaire
  ne démontre pas un comportement à l'écran.

L'environnement de composants est isolé sur un réseau Docker interne, sans backend,
sans port hôte et sans compte externe. Le microphone de test est synthétique. Les événements
Socket.IO de ces tests sont injectés dans les écouteurs enregistrés par l'application :
seuls les E2E valident également le transport réseau. La navigation du banc de composants
utilise un routeur mémoire ; les parcours complets valident le routage de production.

Le script détruit uniquement son projet et ses volumes. Les traces d'échec, captures,
rapports HTML et logs sont conservés sous `artifacts/front-components/<projet>/`.
Le code est copié dans un répertoire temporaire au lancement pour éviter les rechargements
provoqués par des éditions concurrentes. Les dépendances sont installées dans un volume Docker.

## Bridges et qualité IA

Les parcours avec des fournisseurs réels exigent une installation de test isolée, des comptes dédiés et une autorisation explicite. Les outils liés aux anciennes interfaces internes ont été retirés. Vérifiez les effets persistés avec les API publiques et consignez les cas non exercés.

Les évaluations déterministes d'agents et de mémoire protègent le pipeline, les règles,
l'isolation et les formats. Leurs réponses contrôlées ne mesurent pas la pertinence générale
d'un modèle réel. Les évaluations réelles du Lab restent une qualification distincte des
tests déterministes de ses formulaires, autorisations et publications.

## Couverture et régressions

La CI automatique exécute `make tests-rust-quick` avec le profil Rust `local`.
Elle lance les tests ordinaires du binaire, ceux du client Claude épinglé face à
un fournisseur local et une sélection sur PostgreSQL jetable. Elle couvre le registre
`_bmad-output/regressions.json`, les consommateurs d’événements, les droits sur les ressources,
la reprise du journal mémoire et le refus d’écriture sur un montage réellement en lecture
seule. Un serveur MCP local retient l’accusé de réception après une écriture. Après
expiration du délai et redémarrage du routeur, une nouvelle demande portant le même
identifiant doit préserver le résultat incertain et le compteur d’écritures à un.
La sélection vérifie aussi la reprise d’une commande Deep après interruption,
l’annulation d’un Process selon les droits actuels et le masquage des données
privées dans les messages d’erreur d’un Work. Une prévisualisation WebDAV ouvre
le premier client HTTP du processus. Elle vérifie les droits, la version du fichier
et le refus de servir des octets remplacés. Après un refus de reprise faute de clé,
un second exécuteur autorisé doit pouvoir récupérer le travail immédiatement,
même si la première connexion tarde à rejoindre le pool.
La déconnexion d’un client Chat est testée en HTTP et lors de l’ouverture d’une
transaction de lecture. Avec une seule connexion PostgreSQL disponible, le lecteur
suivant doit pouvoir choisir son niveau d’isolation et relire le flux.
Le test des droits MCP exige une bibliothèque de compétences et un espace de
fichiers jetables. Il vérifie le transfert après approbation, la conversion PDF
et l’autorisation d’une génération payante avec un fournisseur simulé.
Les champs `rust_scope` précisent les limites de la preuve actuelle. Les mutations
historiques et les anciens seuils Python ne mesurent plus le serveur Rust.

Sur les machines GitHub neuves, le contrôle rapide désactive la compilation
incrémentale avec `CARGO_INCREMENTAL=0` et limite la compilation du binaire de
tests à une tâche avec `RUST_TEST_BUILD_JOBS=1`. Les dépendances du serveur
restent compilées en parallèle. En développement, le profil local conserve son
cache. Le lanceur affiche le pic mémoire des étapes de compilation
lorsque le conteneur le fournit. Si le compilateur est arrêté, vérifier la limite
mémoire, l’espace d’échange disponible et les événements de mémoire du conteneur.

Lors des lots PostgreSQL, le lanceur prépare une base de référence avec DbAdmin.
Chaque scénario `postgres_` du lot s’exécute dans son propre processus sur une
copie vierge. Cette isolation vaut aussi pour les producteurs et consommateurs
d’événements. Un échec est signalé et les scénarios suivants gardent leur état
initial. La suite d’authentification arrête le serveur après les sondes HTTP
pour que ses tâches de fond ne publient aucun événement pendant les tests
d’observation. Les contrôles DbAdmin conservent leurs bases dédiées.

Le lanceur compare les tests ignorés du binaire compilé aux suites qui préparent leurs
dépendances. Un nouveau test PostgreSQL ordinaire porte le préfixe `postgres_`.
Pour un prérequis particulier, enregistrer la sélection dans `back/tests/rust-suites.sh`
et vérifier la cible correspondante. `make tests-rust-project` inclut les droits sur le
répertoire. `make tests-rust-checkout` fournit OpenSSH pour la console Work et les
dépôts Code. Le même scénario Code vérifie le refus lorsque la console est injoignable
dans le lot principal, puis l’ouverture et l’aperçu avec le serveur SFTP jetable
dans le lot dédié. Ce scénario ne compte qu’une fois dans l’inventaire. La CI complète
ajoute aussi `make tests-rust-auth` et `make tests-rust-console-admin`. Le benchmark du
journal reste volontaire. Un test attendu doit s’exécuter exactement une fois.

Pour mesurer les parcours de la CI automatique, lancer `make tests-rust-coverage`.
L’option `ARGS=--main` étend la mesure aux tests Rust du lot principal avec le profil
local instrumenté, y compris le navigateur privé et les cinq bases DbAdmin. Les sondes
HTTP et SQL exécutées hors du binaire par `make tests` restent distinctes de la mesure.
Pour isoler une règle, utiliser par exemple `make tests-rust-coverage ARGS=postgres_work_budget_`.
Un filtre DbAdmin prépare chaque base dédiée requise. Le parcours avec navigateur
requiert `ARGS=--main`. Les suites de première inscription et OpenSSH restent distinctes.
Après succès, ouvrir `domains.csv` et `lines.lcov` dans le répertoire indiqué sous
`artifacts/rust-coverage/`. La colonne `scope` identifie la sélection rapide (`quick`),
le lot principal (`main`) ou le filtre choisi.

Le dénominateur contient les lignes instrumentables du serveur compilé hors tests,
y compris les fichiers à zéro passage. Le numérateur compte les lignes correspondantes
exécutées par le binaire de tests. La préparation de la base par le serveur, les scripts SQL
seuls, les dépendances et les fonctions propres aux tests sont exclus. Comparer des sélections
identiques. Ce taux porte sur les lignes de la sélection indiquée. Il ne donne ni la couverture
des branches, ni celle de toutes les suites, ni une garantie sur un fournisseur réel.

## Qualification des modèles et des bridges

Le client Claude épinglé communique avec un fournisseur local simulé. Les scénarios
vérifient les requêtes sortantes et les effets durables, notamment après un refus du
fournisseur. Consulter les [paramètres des fournisseurs](provider-parameters.md) pour
les contrats des modèles. Une qualification externe reste liée à la version et au
compte réellement testés.

## Activation sur GitLab

Le distant `perso/genial` utilise GitLab. `.gitlab-ci.yml` fournit les contrôles de typage/build,
tests, sécurité, restauration et upgrade. Il exige un runner Shell dédié portant le tag
`galaris-quality`, avec Docker Compose, Make, Bash, Git et jq ; Python et Node restent dans
Docker. Une planification GitLab ajoute les essais de charge. La qualification manuelle d'une
release exige l'image précédemment déployée et ne déploie rien. Les workflows GitHub restent
utilisables pour un miroir.

Un Maintainer doit activer `only_allow_merge_if_pipeline_succeeds`, refuser les pipelines
ignorés et réserver les changements de `main` aux fusions validées. Le 11 septembre 2026, la
lecture distante montrait ce premier réglage désactivé et les pushes Maintainer autorisés.
GitLab a validé la syntaxe ; le compte Developer ne peut pas activer ces réglages ni simuler
un pipeline sur `main`. La présence du YAML ne vaut pas activation.
