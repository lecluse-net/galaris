<p align="right"><strong>Français</strong> · <a href="../../en/dev/make-commands.md">English</a></p>

# Catalogue des commandes Make

À la racine du dépôt, `make` et `make help` affichent les onze commandes de
l’application. `make help-dev` liste les outils de développement et les tests.
Pour la première installation, suivez le [guide d’installation](../admin/installation.md).

## Exploitation

| Commande | Rôle |
|---|---|
| `make help` | Afficher cette sélection. |
| `make install` | Préparer la configuration, les secrets et le port (8484 par défaut). Utiliser `INSTALL_PORT` pour automatiser le choix. |
| `make start` | Initialiser une nouvelle installation ou relancer les conteneurs existants. |
| `make stop` | Arrêter les services en conservant les conteneurs et les données. |
| `make update` | Mettre à jour en ligne une installation active compatible. Une migration nécessite une installation déjà arrêtée. |
| `make log` | Suivre les journaux. Ajouter `SERVICE=backend`, `SERVICE=frontend`, `SERVICE=search`, `SERVICE=browser-executor` ou `SERVICE=ssh-executor` pour cibler un service. Le raccourci `make logs-back` équivaut à `make log SERVICE=backend`. |
| `make health` | Interroger la disponibilité de l’API, de PostgreSQL et des traitements de fond via la passerelle ou le frontend. |
| `make restart` | Enchaîner un arrêt et un démarrage. |
| `make uninstall` | Retirer les services et les réseaux. Choisir séparément la suppression des volumes, des images locales et des conteneurs orphelins. |
| `make save` | Sauvegarder PostgreSQL et `/data` sauf `/data/files`. Les services actifs sont brièvement arrêtés puis relancés. |
| `make restore FILE=<archive>` | Restaurer hors ligne et laisser les services arrêtés. `make restore <archive>` est également accepté. |

`make health` passe par le port interne 8484 du service qui reçoit le trafic.
La commande renvoie un code non nul si le service est inaccessible, si la réponse
est invalide ou si un contrôle échoue, même en mode dégradé. Vérifiez ensuite
`make log SERVICE=backend`. La sonde locale ne vérifie pas le proxy TLS externe.

`make update VERSIONS` liste les tags puis les branches sans déployer.
`VERSION=<référence>` sélectionne les sources. Hors développement,
`RELEASE_DIR=<dossier>` déploie des images qualifiées sans reconstruction.
Conservez ce dossier et les images pour la sauvegarde et la restauration.
Sauvegardez `/data/files` séparément avec rsync.

**`make uninstall FORCE` accepte les trois suppressions sans confirmation et
efface définitivement les données des volumes gérés par Compose.** Les images
avec un tag explicite et le cache partagé sont conservés.

## Reconstructions manuelles

Ces commandes modifient les données de l’installation active. Utilisez
`make rebuild-memory-index ARGS='--all'` pour demander un recalcul complet en arrière-plan.
Pour limiter la reconstruction des liens à une mémoire, utilisez
`make rebuild-memory-links ARGS='--item-id UUID'`.

| Commande | Rôle |
|---|---|
| `make rebuild-source-memory` | Réparer les projections Agent et Goal. `--all` les actualise toutes, `--recreate` renouvelle leurs UUID. |
| `make rebuild-messenger-contacts` | Reconstituer les mémoires de contacts depuis le journal Messenger. |
| `make rebuild-memory-index` | Mettre en file la reconstruction de l’index sémantique. |
| `make rebuild-memory-links` | Réconcilier les liens mémoire dérivés. |

## Scripts de maintenance

Consultez `bash bin/maintenance.sh --help` pour les opérations de maintenance.

| Action de `bin/maintenance.sh` | Rôle |
|---|---|
| `status-executor` | Afficher l’état de l’exécuteur SSH et vérifier sa santé. |
| `backup-executor` | Sauvegarder les répertoires personnels, les clés et le registre SSH dans `backups/`. |

Pour [Desktop](desktop.md), utilisez `bash bin/desktop.sh` avec `install`,
`build`, `package` (Linux) ou `package-windows`.

## Développement

Les commandes de `tooling/make/dev.mk` s’utilisent depuis la racine du dépôt.
Utilisez `make help-dev` pour la liste complète, classée par thème.

| Cible | Rôle |
|---|---|
| `build` | Construire les images sans modifier les conteneurs. |
| `status` | Inspecter les conteneurs, avec filtre `SERVICE` facultatif. |
| `restart-service` | Redémarrer uniquement le service indiqué par `SERVICE`, sans reconstruire. |
| `check-search` | Tester la recherche avec quatre requêtes publiques réelles. |
| `sync-db` | Synchroniser schéma et données sans redémarrage en développement. |
| `generate-accessors` | Générer les accesseurs TypeScript à partir du serveur Rust sans synchroniser la base. |
| `upgrade-deps-back` | Actualiser le verrou Cargo avec la version de compilation. |
| `upgrade-deps-front` | Actualiser et installer les dépendances npm. |
| `tests-desktop` | Vérifier les parcours Electron en environnement isolé. |
| `project-context` | Régénérer les cartographies du projet et des menus frontend depuis le code, hors ligne. |
| `project-context-check` | Vérifier la fraîcheur des cartographies du projet et des menus. |
| `docs-prepare` | Régénérer les cartes et vérifier le corpus FR/EN hors ligne avant validation. |
| `docs-check` | Vérifier cartes, sources documentaires et liens sans régénération. |
| `docs-update` | En développement, préparer la documentation puis vérifier le corpus actif et synchroniser sa recherche textuelle. |
| `architecture-baseline` | Actualiser les baselines de dette après revue du diff ; seules ces deux sorties JSON sont inscriptibles. |
| `architecture-check` | Vérifier cartographie, frontières et tests d'architecture. |
| `qualify-lab` | Lancer un exercice Lab explicitement budgété ou comparer des runs ; `ARGS`, `LAB_ACCESS_TOKEN`. |
| `benchmark-operating-knowledge` | En développement, figer ou exécuter une comparaison appariée du guide opérationnel ; `ARGS='--max-cost 5 [--run]'`. Preuves sous `artifacts/`. |
| `qualify-matrix` | Envoyer un texte/fichier synthétique dans un salon Matrix de test explicitement autorisé. |

Les diagnostics de gestion utilisent le service `rust-backend`.
Voir [Tester les comportements](testing.md).

## Validation et livraison

| Cible | Rôle |
|---|---|
| `typecheck` | Cargo check, vue-tsc, tests unitaires frontend et parité i18n. |
| `lint` | Clippy pour Rust et lint frontend. |
| `format-check` | Vérifier le formatage Rust avec rustfmt. |
| `tests`, `tests-rust` | Construire le serveur Rust et tester ses sondes HTTP sur PostgreSQL jetable. |
| `typecheck-python`, `lint-python`, `format-check-python` | Vérifier les types, le lint et le formatage de l’archive Python. |
| `tests-python` | Tests Python avec PostgreSQL éphémère ; sélection via `ARGS`. |
| `tests-recovery` | Sélection de tests de reprise, reçus durables, retries et propriété des tentatives. |
| `tests-harness-contracts` | Contrats de harnais, adaptateurs et intégration travail. |
| `tests-providers` | Contrats fournisseurs sans appels API externes. |
| `tests-load` | Charge mixte locale WebRTC, HTTP et fichiers avec maintien du lease. |
| `tests-browser` | Tests unitaires de l'exécuteur navigateur. |
| `tests-executor` | Concurrence du registre SSH et permissions Unix réelles. |
| `tests-front-tooling` | Vérifier que le contrôle TypeScript refuse le code invalide. |
| `tests-front-components` | Interactions des vrais composants Vue/Quasar dans un navigateur isolé. |
| `tests-processes` | Qualification du moteur Process, du Lab, du lancement et de l’éditeur. |
| `tests-processes-e2e` | Parcours Process sur l’application isolée dans Chromium, Firefox et WebKit. |
| `tests-focus-gates` | Vérifier que les configurations Playwright refusent les tests focalisés. |
| `tests-e2e` | Parcours navigateur et mises à jour PWA dans une stack isolée. |
| `tests-update` | Vérifier installation, configuration conservée, mises à jour et échecs avec Docker simulé. |
| `tests-backup` | Exercer `make save/restore` avec Docker et PostgreSQL isolés, contrôle d'intégrité et exclusion rsync. |
| `tests-documentation` | Vérifier le lanceur documentaire hors ligne, puis son confinement dans de vrais conteneurs. |
| `tests-install` | Installer réellement une copie isolée avec volumes neufs, vérifier la disponibilité HTTP et la conservation des conteneurs après stop/start. Port de test : `INSTALL_TEST_PORT=18484` par défaut. |
| `tests-validation-source` | Vérifier la conservation et l'empreinte des changements non committés lors de la validation. |
| `tests-coverage` | Exécuter la couverture backend, produire les rapports et appliquer les seuils. |
| `coverage-check` | Contrôler les rapports de couverture existants et les branches modifiées. |
| `tests-mutations` | Vérifier des mutations ciblées sur des copies jetables des sources. |
| `regression-check` | Vérifier les liens entre régressions et rapports de tests/mutations réussis. |
| `quality` | Enchaîner les contrôles locaux ; certains nécessitent la stack de développement active. |
| `validate` | Qualifier un instantané isolé, incluant les changements non committés, sans stack de développement. |
| `security-check` | Scanner dépendances, secrets et code sensible. |
| `dependencies-audit` | Produire le [rapport de dépendances et versions](security-validation.md) de tous les sous-projets ; `FAIL_ON=HIGH` par défaut, `ALL_VERSIONS=1` pour les versions transitives, images locales avec `IMAGES='image1 image2'`. |
| `tests-dependencies-audit` | Vérifier la découverte, les rapports et les échecs scanner/registre sur des cas synthétiques. |
| `tests-restore` | Répéter la restauration DB, fichiers et clés sur des données isolées. |
| `tests-upgrade` | Répéter une mise à jour isolée depuis `UPGRADE_PREVIOUS_IMAGE` ou `UPGRADE_FROM`. |
| `build-release` | Construire/exporter les images immuables de `RELEASE_REF` (HEAD committé par défaut). |
| `tests-release` | Qualifier les images de production exactes de `RELEASE_DIR`. |

`validate` et `quality` ont des environnements et des étapes différents. Avant publication sans
CI, utiliser `make validate` et lire son rapport ; `make quality` n'est pas un substitut.

## Périmètre des vérifications

`quality` est conservée pour les contrôles sur l'environnement de développement existant.
`validate` fige les sources et lance les contrôles dans un environnement isolé, dont les
contrats des harnais. La qualification des SDK embarqués se lance séparément avec
`make tests-embedded-harness-image`. `quality` et `validate` ne sont pas des alias.

Les cibles de test servent aux contrôles ciblés, à la CI ou à la qualification des releases. Une cible appelée par une autre reste utile pour
relancer un contrôle isolément.

Les commandes documentaires hors ligne ne passent ni par le Compose applicatif ni par son
`.env` : elles analysent un instantané filtré des sources et n'écrivent que les sorties
attendues. Détails dans [Tests et typage](README.md) et décision
[0137](../../../project/decisions/0137-offline-documentation-toolchain.md).
