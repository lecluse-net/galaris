# Consignes de Galaris

[Collaboration](#collaboration) · [Livraison](#livraison) · [Documentation](#documentation) ·
[Architecture](#architecture) · [Agents](#agents) · [Services](#services) ·
[Processus](#processus) · [Ressources](#ressources) · [Chat](#chat) · [Interface](#interface)

## Utilisation

Partir du [guide du dépôt](../../../../AGENTS.md), puis lire la rubrique concernée.
Appliquer les consignes **actives** et la version actuelle des consignes **adaptées**.
Les [demandes ponctuelles et règles remplacées](#historique) ne donnent aucun accord pour un nouveau chantier.

En cas de correction, garder le numéro, la date, le périmètre et le motif. Une consigne
plus récente remplace uniquement ce qu’elle contredit dans le même périmètre.
Un écart dans le code peut être une régression. Vérifier les contrats, les tests et
les décisions, puis signaler les conflits non résolus. Rattacher chaque règle durable
à son guide et laisser les demandes propres à un chantier avec leur tâche.

Les dates sans année sont de 2026 (heure de Paris). R140 désigne deux consignes
distinctes, sur la [relance d’un Work](#travaux-et-reprises) et les [commandes VNC](#desktop-et-vnc).

## Collaboration

Voir les [règles d’accord préalable](../../../../AGENTS.md#mandatory-approval-before-any-initiative)
et les [consignes de suivi](../../../../AGENTS.md#scope-and-instructions).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R001 | 15/11 · 26/12 | Active | L’utilisateur décide du besoin et de la couche responsable. Avant toute initiative supplémentaire, présenter ses effets et obtenir son accord. |
| R177 | 31/12/2026 | Active | Accord préalable — Pour que l’utilisateur garde la maîtrise de ces systèmes, obtenir son accord explicite avant toute intervention sur les mises à jour, les sauvegardes, les restaurations ou DbAdmin, y compris les modifications indirectes lors d’un autre chantier. Les accords antérieurs ne couvrent pas de nouvelles interventions. |
| R002 | 23/12 · 26/12 | Active | Une analyse se limite à l’investigation. Une correction n’ajoute aucune fonctionnalité. |
| R003 | 23/12 · 25/12 | Active | Consigner les instructions et leurs corrections dès réception, avec leur portée et sans données privées. |
| R004 | 23/12 | Active | Expliquer les demandes incompatibles ou irréalisables et demander à l’utilisateur de trancher. |
| R005 | 12/07 · 19/09 | Active | Traiter la cause commune. Éviter les exceptions de code ou de prompt conçues pour un seul exemple. |
| R006 | 11/10 | Active | Vérifier l’hypothèse avant d’engager un chantier important. |
| R007 | 15/11 | Active | Sans demande explicite, ne pas proposer ni ajouter de juge, de score ou de contrôle de dérive d’un Work. |
| R008 | 23/10 | Active | Préserver les modifications parallèles et coordonner les changements de contrats partagés. |

## Livraison

Suivre [le guide du dépôt](../../../../AGENTS.md#repository-production-and-data-protection),
[la préparation des versions](../../galaris-release/SKILL.md) et
[les règles d’installation](installation.md).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R011 | 04/09 | Active | Commiter uniquement sur demande explicite dans le message courant. |
| R012 | 20/09 | Active | Rédiger le titre et le corps du commit en anglais. |
| R013 | 16/09 | Active | N’intervenir en production que sur demande explicite. Préparer les changements en développement et ne jamais éditer les fichiers de production directement. |
| R014 | 24/11 | Active | Utiliser `~/.codex/tmp/assistant/` pour les fichiers temporaires de travail, définir `TMPDIR` si nécessaire et nettoyer ses propres fichiers. |
| R015 | 26/11 | Active | Rester dans la copie de travail courante. Ne pas créer de worktree ni en changer. |
| R017 | 12/10 · 15/10 · 30/12/2026 | Active | Après une erreur signalée, rejouer uniquement les scénarios concernés. Cibler les contrôles sur le changement. Seul l’utilisateur lance `make validate`, ses scripts ou toute orchestration équivalente. |
| R019 | 19/11 | Active | Comparer avant et après à conditions égales. Écarter toute optimisation de prompt qui dégrade la pertinence des réponses. |
| R025 | 12/10 | Adaptée | Pendant les retouches front, inspecter le rendu et tester le comportement modifié sans relancer toutes les suites. |
| R020 | 26/09 | Active | Maintenir `AGENTS.md`, `INSTALL.md` et `CHANGELOG.md` en anglais. |
| R021 | 31/10 | Active | Modifier `CHANGELOG.md` uniquement sur demande. Couvrir les changements depuis la dernière publication selon Keep a Changelog. |
| R022 | 09/12 · 31/12/2026 · 01/01/2027 | Adaptée | À la préparation d’une publication binaire Desktop, incrémenter automatiquement la dernière version Desktop publiée selon SemVer. Aligner manifestes, tag, installateurs et métadonnées. Une version serveur ou un build de test ne change pas la version Desktop. |
| R121 | 27/12 | Active | Maintenir l’intégration continue sur GitHub Actions. L’ancienne configuration GitLab CI est retirée. |
| R023 | 04/09 | Active | Isoler les ressources des instances Compose, notamment noms, réseaux, ports et volumes. Tenir compte de `APP_NAME`. |
| R120 | 27/12 | Active | Garder une base de production commune. Seul `APP_ENV=dev` ajoute les outils de développement. Isoler les tests et leurs bases jetables pour éviter les écarts entre développement et production. Lire les paramètres dans `.env` et ajouter les services facultatifs, notamment SSH et PostgreSQL, par leurs fichiers Compose respectifs. |
| R157 | 30/12 | Active | Accélérer la compilation des tests locaux sans changer les binaires livrés ni la production. Vérifier la réutilisation des couches indépendantes des sources et distinguer tests unitaires et tests du serveur. |
| R124 | 27/12 | Active | Réutiliser les compilations Cargo du serveur et des tests à profil et architecture identiques. Limiter la recompilation au code modifié et à ses dépendants pour raccourcir les mises à jour. |
| R198 | 01/01/2027 | Active | Migration Python vers Rust depuis les sources — La coupure étant obligatoire, le nouveau script doit demander confirmation après la sélection Git si des services Python restent actifs. En cas d’accord, arrêter les anciens services et lancer `make stop` avant la construction. En cas de refus, expliquer l’état des sources et la reprise sans arrêter les services. |
| R024 | 15/12 · 26/12 · 27/12 · 30/12 | Active | Pour maintenir le service, démarrer les nouveaux conteneurs avant de basculer le trafic, puis retirer les anciens. Ne pas bloquer sur une empreinte de la configuration Compose. La mise à jour est prioritaire sur les traitements en cours afin qu’ils ne bloquent pas indéfiniment la bascule. Après vérification du nouveau serveur, arrêter immédiatement l’ancien et reprendre automatiquement les inférences interrompues à partir de leur état durable, sans rejouer les effets déjà engagés. |
| R123 | 27/12 | Active | Permettre les mises à jour sans imposer de version de départ, d’étiquette de déploiement ou de parcours entre branches. Aucun seuil de versions aujourd’hui. Sur demande ultérieure uniquement, une limite de saut de plusieurs versions majeures pourrait concerner deux versions de production publiées, jamais deux branches. |

## Documentation

Suivre [les règles documentaires](documentation.md). Le
[catalogue fonctionnel](../../../../docs/fr/reference/functional-catalogue.md)
et les [langues de l’interface](../../../../front/core/i18n/index.ts) ont des périmètres différents.

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R026 | 02/08 · 09/10 | Active | Garder les README et les guides cohérents avec les fonctionnalités livrées. |
| R027 | 26/09 | Active | Donner un rôle distinct à chaque document et renvoyer à la source commune. |
| R028 | 26/09 | Active | Maintenir le catalogue fonctionnel détaillé des capacités disponibles pour préparer le site. |
| R029 | 27/09 | Active | Sur les pages de référence du site, décrire les capacités actuelles sans les présenter comme des nouveautés. |
| R030 | 13/09 · 27/11 | Active | Utiliser une série commune de captures en anglais sur données synthétiques pour la documentation multilingue. |
| R031 | 17/09 | Active | Respecter la préférence de langue du profil, puis la langue prise en charge du navigateur. Utiliser l’anglais en dernier recours. |
| R032 | 03/09 · 26/09 | Active | Garder le chinois simplifié sélectionnable, les catalogues `en`, `fr` et `zh` à parité et le [README chinois](../../../../README-zh.md). Les guides produit restent bilingues. |
| R033 | 18/07 · 19/09 · 27/09 | Adaptée | Utiliser `AGENTS.md` comme entrée, les skills pour les règles spécialisées et les sources pour régénérer la cartographie. |

## Architecture

Suivre les [règles de dépendance](../../../../_bmad-output/decisions/0368-module-dependencies.md),
le [guide des modules](../../modules/SKILL.md) et les [contrats d’exécution](../../../../_bmad-output/decisions/0365-orchestration-inference.md).
Voir aussi le [passage à Rust](../../../../_bmad-output/decisions/0343-retire-python-server.md).

### Modules et événements

Le [découpage initial](../../../../_bmad-output/decisions/0355-backend-module-boundaries.md) et le [workspace Rust](../../../../_bmad-output/decisions/0358-rust-workspace.md) sont précisés par la décision 0368.

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R034 | 04/12 | Adaptée | Le serveur est en Rust. Préserver les contrats du front ou adapter ensemble les consommateurs concernés lors d’une évolution approuvée. |
| R207 | 01/01/2027 | Active | Organiser les tests Rust par module. Éviter la compilation optimisée du binaire de tests pour réduire le délai avant l’exécution des scénarios ciblés. Chaque crate doit pouvoir exécuter ses tests unitaires et PostgreSQL dans son propre binaire. Conserver les scénarios transversaux dans le serveur et permettre une sélection par module pendant la migration (0358). |
| R173 | 31/12/2026 | Active | Côté serveur et interface, `core` se construit, démarre et fonctionne sans `app` ni `bridge`. Garder la composition applicative hors de `core`. |
| R174 | 31/12/2026 | Active | Éliminer les cycles directs et indirects entre modules, toutes couches confondues, côté serveur et interface. Les dépendances partagées restent possibles. |
| R210 | 02/01/2027 | Active | Pour éliminer les cycles du backend, réunir les protocoles de calendrier dans `app.calendar` et garder Goal et Memory sans dépendance directe dans les deux sens. Le serveur raccorde les contrats de projection (0368). |
| R211 | 02/01/2027 | Active | Goal conserve tout l’historique des cycles. Pour éviter la duplication dans Memory, retirer les projections individuelles de cycles et conserver la fiche de l’objectif avec son suivi courant. Préserver les enseignements indépendants et les travaux sources. Retirer de goal_cycles la colonne memory_item_id, sa clé étrangère et son index. |
| R203 | 01/01/2027 | Active | Éviter les dépendances directes entre Console et Inference, ainsi qu’entre Work et Conversation. Garder les erreurs SSH dans Console et composer les projections de la salle chez leurs consommateurs. |
| R204 | 01/01/2027 | Active | Pour éviter les cycles de messagerie, Messenger et Voice définissent leurs contrats. Le serveur raccorde les bridges. Utiliser les événements pour les échanges et un répondant unique pour chaque opération avec effet. |
| R161 | 30/12/2026 · 31/12/2026 | Adaptée | Dans `back/{core,app,bridge,plugins}/`, viser un module et une crate bibliothèque Rust par sous-répertoire direct, modules internes compris. Appliquer à App le modèle de Core. Résoudre les cycles, tests compris, pour sortir du regroupement provisoire dans le serveur. |
| R160 | 30/12/2026 · 01/01/2027 | Adaptée | Chaque module de `back/{core,app,bridge,plugins}/` regroupe ses tests et données dédiées dans `tests/`, avec `.gitkeep` si vide. Réserver `back/tests/` au serveur et aux moyens communs. Voir [0357](../../../../_bmad-output/decisions/0357-module-tests.md). |
| R158 | 30/12/2026 · 31/12/2026 | Adaptée | Chaque capacité de bridge a un seul gestionnaire. Seul son gestionnaire dans `app` peut appeler directement l’adaptateur. Dans `core`, utiliser un contrat injecté. Les autres appelants passent par la façade du gestionnaire. |
| R175 | 31/12/2026 | Active | Isoler Nextcloud dans son bridge côté serveur et interface, y compris déclarations, réglages, traductions, requêtes et tests. Les consommateurs, dont Goal, passent par le gestionnaire. Vérifier la compilation sans le bridge et préserver les identifiants persistés. |
| R169 | 30/12/2026 | Active | Partager dans `core.util` les fonctions génériques sans autre propriétaire, dont la [détection et le masquage des secrets](../../../../_bmad-output/decisions/0363-text-secrets.md) en texte libre. |
| R170 | 30/12/2026 · 01/01/2027 | Adaptée | Dans `core.events`, définir une constante `module.nom_du_type` commune à l’émission et à l’abonnement. Les notifications en mémoire atteignent tous les abonnés. Une demande avec effet a un seul répondant pour éviter un doublon (R194). Les modules gèrent abonnements, règles et paramètres. Pas de file ni de persistance dans `core.events`. Dream gère le travail différé. |
| R186 | 31/12/2026 | Active | Chaque domaine garde ses notifications et droits WebSocket, dont Inference pour les appels LLM. Le serveur assemble les règles dans `back/main.rs` pour `core.websocket`, sans intermédiaire `app.realtime`. |
| R163 | 30/12/2026 | Adaptée | `app.console` déploie `galaris-exec` et expose les contrats de version signée. `app.code_server` installe et maintient les éditeurs. Relier leurs interfaces à la composition du serveur pour isoler les processus et éviter un cycle. Voir [0359](../../../../_bmad-output/decisions/0359-code-server.md). |
| R168 | 30/12/2026 | Adaptée | Seul `app.code_server` appelle `bridge.vscode`, réservé aux particularités de VS Code. Nommer le service Compose `ide` (R163). |

### Gestion et exécution

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R035 | 03/12 · 04/12 · 30/12 · 01/01/2027 | Adaptée | Utiliser les contrats d’inférence Rust communs aux parcours autorisés, avec une entrée cohérente et un seul résultat terminal par flux (R167). |
| R036 | 14/09 · 04/12 | Active | Isoler moteurs et fournisseurs dans leurs adaptateurs, notamment `bridge.rig` et `bridge.claude_agent`. Garder les appelants génériques. |
| R167 | 30/12/2026 · 31/12/2026 | Active | `app.agent`, `app.llm` et `app.work` gèrent agents, modèles et travaux sans dépendre d’`app.inference`, erreurs, contrats et tests compris. Work et LLM restent aussi indépendants d’`app.orchestration`. Orchestration conduit les tours, construit les prompts et assure la préparation commune. Inference traite les demandes simples et les appels physiques des deux parcours, avec un journal `llm_calls` commun. Retirer `app.harness` après transfert de ses responsabilités (R187 pour `app.harnesses`). |
| R212 | 02/01/2027 | Active | Éliminer les cycles directs et indirects de `app.inference`, tests compris. Conserver les contrats dans Inference et raccorder les répondants métier et les adaptateurs dans le serveur pour éviter les dépendances en retour. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R213 | 02/01/2027 | Active | Éliminer aussi les cycles directs et indirects de `app.orchestration`, y compris dans les tests. Les domaines déclarent les opérations dont ils ont besoin et le serveur les raccorde à Orchestration pour éviter les dépendances en retour. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R214 | 02/01/2027 | Active | Éliminer les cycles directs et indirects de `app.mcp`, tests compris. Raccorder les contrats des consommateurs dans le serveur pour conserver les contrôles d’accès et les transactions de MCP. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R215 | 02/01/2027 | Active | Éliminer les cycles directs et indirects de `app.file_share`, tests compris. Conserver les contrôles d’accès de chaque domaine et les URI opaques. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R216 | 02/01/2027 | Active | Éliminer tous les cycles entre modules backend et frontend, y compris les retours indirects par les tests, les imports groupés, les fichiers inclus et les styles partagés. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R187 | 01/01/2027 | Active | Incident et Harnesses restent indépendants d’Inference. Harnesses gère la liste et la configuration des harnais, sans lancer ni piloter d’exécution (R195). Connection gère les réglages génériques indépendamment des autres domaines (R191). |
| R195 | 01/01/2027 | Active | Orchestration arrête les travaux suspendus et lance la génération de compétences (R187). Après validation, Document signale créations, modifications, suppressions, partages et transferts de propriété. Les consommateurs s’abonnent pour éviter les cycles. |
| R181 | 31/12/2026 | Active | Réserver Agent aux agents, à leur configuration et aux civilités. Sur `agent.created`, Services provisionne les connexions obligatoires. Console réserve le compte intégré à la création HTTP et lance son activation après validation de la transaction. Le serveur injecte le catalogue Harnesses (moteur et état du planificateur) et le générateur de portraits. Share possède l’annuaire des destinataires. Éviter les dépendances directes à Memory, Document, FileShare, LLM, Harnesses, Dispatch et Image, tests compris. |
| R178 | 31/12/2026 | Active | Skill actualise les affectations sur les événements de création, modification et archivage d’un agent, dans la même transaction et le même ordre de verrous. Agent n’appelle pas Skill pour ces opérations. |
| R179 | 31/12/2026 | Active | Goal s’abonne à `agent.created` et crée la rétrospective hebdomadaire dans la même transaction, même lors d’une création déléguée. Agent reste indépendant de Goal, tests compris. Les scénarios HTTP communs relèvent du serveur. |
| R180 | 31/12/2026 | Active | Process interprète la corrélation des appels OpenAI. Orchestration fournit cette capacité à Agent et Janus. Agent reste indépendant de Process, tests compris. |
| R176 | 31/12/2026 | Active | Réserver `app.goal` aux objectifs et à leurs outils MCP. L’agent pose la question au référent via `goal_ask_referrer`. Messenger transmet la question et la réponse (R196). |

### Identité et données

Voir [les règles backend](backend.md), [les référentiels partagés](../../../../_bmad-output/decisions/0354-instance-reference-catalogues.md) et [SeaORM avec SQLx](../../../../_bmad-output/decisions/0356-seaorm-sqlx.md).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R182 | 31/12/2026 · 01/01/2027 | Adaptée | Regrouper utilisateurs et équipes dans User côté serveur et interface. Params possède les prompts par défaut du planificateur et des objectifs Work sans dépendre d’Orchestration ni de Conversation. Pour les droits, voir R183. |
| R183 | 31/12/2026 | Active | User assure connexion et profil personnel sans dépendre d’Authorize. Authorize dépend de User et gère rôles, droits complets et opérations administratives correspondantes. |
| R184 | 31/12/2026 | Active | Core — Pour éviter les dépendances métier, User et Authorize signalent les changements de comptes et d’équipes. Agent et Connection gèrent leurs propres invalidations en réponse. Les préférences du profil restent des données sans lien avec les modules consommateurs. Params ne doit effectuer aucune vérification d’installation ou de services externes. R177 reste applicable aux interventions sur le parcours de mise à jour. |
| R037 | 19/12 | Active | Garder un état actif compact. Réveiller par signal après validation et reprendre depuis l’état durable, sans boucle de lecture SQL. |
| R159 | 30/12/2026 | Active | SeaORM est l’ORM du backend et partage le pool SQLx. Décider avec l’utilisateur, module par module, des lectures en RAM ou en base. Conserver les référentiels déjà partagés, sans conversion générale. |
| R038 | 20/12 · 30/12 · 01/01/2027 | Adaptée | Pour les référentiels retenus en mémoire (R159), charger à la demande via la façade propriétaire. Partager le cache et préserver relecture, isolation et invalidation (R156). |
| R156 | 30/12 | Active | Pour les petits référentiels retenus (R159), un service par notion et un index complet par instance au premier accès, notamment pour agents, utilisateurs, modèles, profils, services, outils et paramètres. Actualiser après validation. Conserver écritures et historique en base, droits séparés, fichiers et rounds hors cache. |
| R039 | 08/08 | Active | Pour les nouvelles colonnes, utiliser des clés primaires entières auto-incrémentées ou UUID. Réserver le suffixe `_id` aux véritables clés étrangères de même type. |

### Base et déploiement

L’accord préalable [R177](#collaboration) s’applique. Voir [la modélisation](../../database/SKILL.md) et [DbAdmin](../../core-dbadmin/SKILL.md).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R172 | 31/12/2026 | Active | Backend — Pour réutiliser DbAdmin dans d’autres projets, maintenir sa propre crate Rust indépendante de Galaris. L’hôte fournit les variables et la configuration en mémoire à l’initialisation. DbAdmin gère les objets PostgreSQL et les jeux de données, sans connaissance des entités applicatives, des caches ou du stockage de configuration. Voir [0367](../../../../_bmad-output/decisions/0367-dbadmin.md). |
| R171 | 31/12/2026 | Active | Backend — Réduire les dépendances de DbAdmin au minimum. Centraliser le chiffrement et le déchiffrement des tokens dans la crate autonome `core.crypto`. Isoler les contrôles de Params pour supprimer le cycle avec DbAdmin. Voir [0366](../../../../_bmad-output/decisions/0366-core-crypto.md). |
| R164 | 30/12/2026 | Active | Backend — Limiter DbAdmin aux structures et aux données de la base. Pour séparer l’administration de la base de celle de son conteneur, exclure de DbAdmin la gestion des conteneurs et des volumes Docker. `core.dbadmin.volume` n’a pas lieu d’exister. |
| R165 | 30/12/2026 | Active | Architecture — Pour garder Galaris indépendant de son déploiement, des scripts externes au backend pilotent l’installation, la mise à jour, le démarrage, l’arrêt, la désinstallation et la supervision (healthchecks et Grafana). Ils appellent au besoin un traitement applicatif, récupèrent son résultat et reprennent la main. Par exemple, DbAdmin fait évoluer le schéma et les données, et l’application peut calculer un état de santé à la demande. Seul l’outillage d’installation et de mise à jour (Dockerfiles, Compose, scripts) connaît la technologie de déploiement. Le backend l’ignore, y compris dans ses commandes CLI et ses bridges. Aucun module Galaris dédié à Docker. La sauvegarde et la restauration partent d’une instance et restent indépendantes du déploiement. Le script de sauvegarde sélectionne les fichiers de données à inclure et ceux à laisser intacts. `core.backup` peut coordonner la sauvegarde en appelant DbAdmin pour la base et en archivant les fichiers selon la sélection du script. |
| R185 | 31/12/2026 | Active | Migration Galaris — Pour conserver DbAdmin générique, vérifier le déchiffrement de la clé de signature dans un script de migration Galaris exécuté avant ou après les changements. Ne pas sonder les tables métier pour identifier une installation. DbAdmin garantit leur création. |
| R040 | 21/08 · 26/12 | Active | Faire converger DbAdmin sans interaction opérateur, de façon idempotente, en préservant les ajouts locaux. |
| R041 | 26/12 | Active | Partir de PostgreSQL réel et du modèle cible. Ne pas conditionner la mise à jour à l’empreinte des fichiers ou à une liste de versions sources. |
| R042 | 06/09 · 26/12 | Active | Si la contrainte `NOT NULL` reste impossible, avertir et poursuivre avec la colonne nullable. Retenter lors de la convergence suivante. |
| R043 | 26/12 | Active | Journaliser les réussites et échecs. Un échec du journal ne change pas le résultat de la synchronisation. |
| R044 | 26/12 | Adaptée | Reprendre depuis les données et le schéma réels. Ne pas réintroduire de suivi DbAdmin en base. Les transmissions entre phases restent en mémoire dans la transaction. L’idée d’un repère JSON n’était pas un mandat. |

## Agents

Voir [l’exécution agentique](../../galaris-agent-execution/SKILL.md), les [responsabilités des modules](#gestion-et-exécution),
[l’inférence au mieux](../../../../_bmad-output/decisions/0352-best-effort-inference.md)
et les [interactions avec l’utilisateur](#chat).

### Résultats et outils

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R046 | 25/12 · 26/12 | Active | [Tous les modules](../../../../AGENTS.md#best-effort-and-limits-across-all-modules). Éliminer les blocages arbitraires. Préserver droits, réglages existants, contraintes techniques réelles et protections contre les plantages et blocages démontrés. Tout nouveau paramètre et toute limite nouvelle ou plus stricte, y compris en jetons ou en durée, exigent l’accord explicite de l’utilisateur. Sans limite autorisée, l’inférence peut durer indéfiniment, avec renouvellement du bail et annulation. |
| R047 | 10/12 · 26/12 | Active | Conserver tout résultat exploitable. Un jugement automatisé peut seulement avertir. Préserver les véritables erreurs, les droits et l’annulation. |
| R048 | 26/12 | Active | Réutiliser le résultat et le reçu d’un outil réussi. Ne pas rejouer l’outil pour juger son résultat, même si les données ont changé depuis. |
| R049 | 10/12 | Adaptée | Tolérer le HTML imparfait et le normaliser quand le contenu reste exploitable. Respecter les profils éditoriaux, les droits et l’isolation du rendu. |
| R050 | 23/12 | Active | Lier le Work à son agent. Isoler contexte, mémoire, fichiers, compétences et outils entre agents, y compris en parallèle. |
| R051 | 23/12 | Active | Qualifier les outils concernés individuellement sur des scénarios représentatifs avec les arguments et résultats réellement présentés au modèle. |
| R052 | 19/11 | Adaptée | Quand le parcours prépare le prompt, placer identité, personnalité, fiche de poste et règles dans les instructions système, puis activité, contexte autorisé, historique et message courant. Respecter les sessions directes. |
| R153 | 30/12 | Active | `app.tools` met en cache `get_tools` et `get_skills` par agent et destination Chat ou Work, sans reconstruction par conversation ou exécution. Ajouter VNC et son guide au seul Chat autorisé après lecture du cache (`has_vnc` faux par défaut). Tester réutilisation, isolation, invalidation sur changement et les deux états VNC. |
| R154 | 30/12 | Active | Orchestration choisit le modèle selon le profil, récupère outils et compétences et prépare les prompts système et utilisateur. La couche basse exécute et renvoie le flux. Le Chat affiche les blocs sans reconstruire le catalogue. |
| R155 | 30/12 | Active | Seule Orchestration choisit et appelle Rig ou Claude Agent. Les autres domaines passent par le contrat commun. |
| R057 | 23/12 · 30/12 · 01/01/2027 | Adaptée | Claude Deep utilise le service commun avec la [destination Chat](../../../../back/app/orchestration/execution/catalogue.rs) (R153). Lier chaque accord à la soumission et à son propriétaire. Une opération propre au Work exige un équivalent Deep autorisé. |
| R058 | 23/12 | Active | Dans Deep, conserver l’ordre des messages reçus pendant une réponse et retrouver l’échange en cours après rechargement. |
| R059 | 23/12 | Adaptée | Afficher activité, outils, durée et coûts disponibles. En [Deep](../../../../back/app/conversation/execution/deep_stream.rs), garder le flux privé en fichiers protégés et les événements de reprise en base. Vérifier les droits de lecture du demandeur. |
| R060 | 24/08 | Active | Réserver le champ de réponse finale au texte terminé. Garder les fragments provisoires dans le suivi du flux. |
| R061 | 23/11 | Adaptée | Conserver l’appel et sa comptabilité indépendamment de la [rétention des traces détaillées](../../../../back/app/inference/tests/trace_retention/mod.rs). |
| R062 | 25/09 | Active | L’[agent proposé à l’initialisation](../../../../back/app/agent/tests/defaults/mod.rs) reste modifiable et supprimable. Ne pas le rétablir lors d’une synchronisation ultérieure. |

### Travaux et reprises

Pour les commandes du Chat, voir le [contrat de relance](../../../../back/app/orchestration/work/progress/control/conversation.rs).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R056 | 07/12 | Adaptée | Nommer l’unité d’exécution Work. Conserver les contrats de compatibilité et le nom des tâches métier de Project. |
| R208 | 01/01/2027 | Active | Project émet une demande de lancement pour un Work soumis depuis une tâche. Orchestration inscrit le lancement dans la file durable, sans dépendance de Project vers Orchestration. Un rattachement de Work existant ne déclenche pas de lancement. |
| R054 | 05/07 · 23/12 · 29/12 · 01/01/2027 | Adaptée | Lors d’une reprise, utiliser le point durable si le pilote le permet. Distinguer levée de pause, attente automatique et relance explicite (R141). Ne pas relancer indistinctement les descendants. |
| R055 | 22/08 | Active | Ne jamais relancer spontanément un Work terminé, même après un redémarrage ou un événement tardif. |
| R141 | 29/12 | Active | À la demande explicite de l’utilisateur, poursuivre le Work ou le round s’il est en pause et lancer une nouvelle tentative dans tout autre état, même après un succès ou des actions abouties. Conserver droits et historique. Pour la reprise automatique, voir R055. |
| R140 | 29/12 | Active | **Work.** Après un échec sans point de reprise exploitable, repartir de la demande initiale sur relance explicite. Ni une ancienne inférence ni un journal vide ne prouvent qu’une reprise est possible ou qu’une action a eu lieu. Préserver droits, historique et protection contre les doublons. |
| R125 | 27/12 | Active | À demande, droits et état identiques, l’origine d’un Work peut enrichir le prompt sans changer l’exécution ni la reprise. Tester directement cette indépendance. |
| R132 | 28/12 | Adaptée | Pour [Claude Agent et Fireworks](../../../../back/app/orchestration/tests/work/native_router/claude.rs), transmettre au fournisseur le choix d’appels séquentiels de la passerelle. Conserver intégralement les résultats d’outils et vérifier les reçus, même après pause. |
| R134 | 28/12 | Active | Pendant l’attente d’un accord navigateur, maintenir uniquement la session concernée si la demande et son propriétaire restent actifs. Revérifier la page avant l’action et rétablir l’expiration normale hors attente. |
| R143 | 29/12 | Active | Transmettre le sujet de la demande aux Works liés, même en échec, sans écraser un choix explicite ni relancer l’exécution. |
| R151 | 29/12 | Active | Tester isolément Rig et Claude Agent avec planificateur, `image_read`, pause et reprise. Distinguer simulations et inférences réelles et vérifier le résultat livré. |

### Diagnostic

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R127 | 28/12 | Active | Si l’estimation du prompt dépasse la fenêtre configurée, avertir avant envoi en indiquant les deux valeurs en jetons. Sans maximum positif, ne rien supposer, même pour un modèle connu. L’estimation ne justifie ni refus ni troncature. |
| R139 | 28/12 | Active | En cas de modèle manquant, préciser l’usage à configurer et l’emplacement du réglage. |
| R142 | 29/12 | Active | Journaliser en base les échecs inattendus des rounds, outils, appels LLM et inférences même après récupération. Couvrir Work et conversations (Rig et Claude) et appels directs. Exclure les annulations demandées et les erreurs de configuration. |
| R149 | 29/12 | Active | Expliquer à l’utilisateur l’échec et sa cause connue. Si elle reste inconnue, le dire et préciser l’étape en échec. Conserver ce diagnostic dans le message et le détail du round, même après relance, reprise ou action. Ne rien inventer ni divulguer de privé. |

## Services

Voir les [services et outils MCP](../../galaris-process-services/SKILL.md),
[les connexions](connections.md), [les permissions](../../back-conventions/SKILL.md)
et [la messagerie](../../galaris-messaging-bridges/SKILL.md).
La [décision 0368](../../../../_bmad-output/decisions/0368-module-dependencies.md#administration-générique-des-services-et-des-connexions)
décrit les contrats des services. Pour les capacités de Process, voir [R194](#processus).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R191 | 01/01/2027 | Active | `app.services` et `app.connection` administrent respectivement les services et les connexions. Les garder séparés sauf nécessité. Chaque service a son module, avec ses outils et les particularités de ses connexions. `app.tools` possède les contrats et catalogues Chat et Work, `app.messenger` les outils Mail et `app.rest` le transport REST. |
| R192 | 01/01/2027 | Active | Après validation, `app.connection` signale uniquement le passage d’une connexion existante d’active à inactive ou l’inverse. Aucun signal de disponibilité à la création, à la suppression, à état inchangé ou pour l’administration des services. |
| R209 | 01/01/2027 | Active | Centraliser dans Connection les demandes d’accès aux connexions, y compris celles des fournisseurs LLM. Dès qu’une connexion devient indisponible, refuser toutes ses autorisations en attente et réveiller les traitements concernés. Un retour de la connexion ne réouvre aucune demande. Ne pas solliciter Goal pour autoriser une inférence. Dream traite ses inférences simples en arrière-plan sans solliciter l’utilisateur. Conserver les protections d’accès aux données. |
| R193 | 01/01/2027 | Active | Un signal distinct demande le rafraîchissement du catalogue d’un service dont les outils changent, même à disponibilité inchangée. |
| R206 | 01/01/2027 | Active | Dans Work, rendre visibles et utilisables les outils MCP externes des connexions actives autorisées de l’agent. Leur absence du catalogue empêchait leur découverte et leur appel. Respecter les permissions et approbations de chaque outil. |
| R200 | 01/01/2027 | Active | Garder Goal, Skill, Lab et Calendar indépendants. Messenger reçoit les demandes d’approbation par événement, choisit le canal autorisé et compose le message. Tester MCP par demande avec réponse, indépendamment du rafraîchissement. Éliminer les cycles Services–Connection pour séparer leurs crates. |
| R063 | 28/11 · 23/12 | Active | Réduire les champs obligatoires, tolérer les approximations non ambiguës et ignorer les arguments sans effet. Préserver cible, révision, accord et effet demandé. Expliquer les erreurs réelles au modèle. |
| R064 | 23/12 · 24/12 | Active | Utiliser les capacités de `file_share` pour chaque ressource, sans déduire les droits du fournisseur, du schéma ou du pilote. |
| R065 | 22/12 | Active | Pour les ressources internes, conserver les URI canoniques dans les contenus produits. Éviter les URL du serveur et les chemins locaux. Ne pas réécrire les URI externes opaques. |
| R066 | 25/11 | Active | Utiliser le `service_code` exact pour la sélection explicite par l’agent. Résoudre le compte autorisé et le conserver entre accord et exécution. |
| R067 | 15/10 | Active | Gérer OAuth et les secrets dans la connexion appropriée. Les outils consomment cette connexion. |
| R068 | 27/09 | Active | Un jeton utilisateur reste limité aux privilèges actuels du propriétaire. Respecter aussi les restrictions et la validité propres au jeton. |
| R069 | 26/11 | Active | Préserver au moins un administrateur lors des retraits de rôles et suppressions de comptes, y compris en concurrence. |
| R070 | 24/08 | Active | Appliquer les permissions des catégories de compétences dans le périmètre de l’agent concerné. |
| R071 | 23/10 | Adaptée | Les compétences personnelles restent propres à l’agent. Garder des outils distincts de découverte, lecture et administration déléguée dans le [catalogue natif](../../../../back/app/services/native_capabilities.rs). |
| R072 | 29/10 | Active | Afficher les permissions avec leurs contrôles multi-états et leur valeur courante, y compris l’héritage lorsqu’il s’applique. |
| R074 | 13/08 | Active | Dans la [console des agents](../../../../back/assets/system_skills/galaris/SKILL.md), interdire l’élévation de privilèges. Obtenir l’autorisation humaine d’appeler une API Internet si la demande ne l’ordonne pas déjà. |
| R075 | 25/10 | Active | Réserver les essais de réception d’une messagerie aux agents ayant une connexion correspondante. |
| R076 | 25/10 | Active | Quand un contact Galaris est résolu, transmettre son identité et son libellé de référence. Garder les identifiants du réseau pour le transport. |

## Processus

Voir le [moteur natif](../../../../docs/fr/dev/native-processes.md),
[le périmètre v2](../../../../_bmad-output/decisions/0353-process-execution-compatibility.md),
[les capacités du moteur](../../../../_bmad-output/decisions/0368-module-dependencies.md#capacités-du-moteur-de-processus)
et [l’éditeur](../../../../front/app/process/components/NativeProcessEditor.vue).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R205 | 01/01/2027 | Active | Process crée les définitions et suit les runs. Il émet des demandes asynchrones et conserve les résultats. Pour éviter les cycles, le lancement décrit les droits accordés sans dépendre du producteur. Le module app.process_runner prépare les demandes de code pour le bac à sable, Services traite le REST et le bridge n8n porte le protocole et le diagnostic. |
| R202 | 01/01/2027 | Active | Migrations métier — Chaque domaine porte et déclare ses migrations. Document prend en charge le passage de document_type à document_format, y compris les contraintes conservées dans les définitions, révisions et exécutions de Process, afin de garder le moteur générique. |
| R201 | 01/01/2027 | Active | Process — Le transport vers le runner appartient au crate app.process_runner. Pour éliminer les cycles, Services prépare les appels REST à leur exécution, Inference calcule les consommations, Conversation fournit les liens et Work, Conversation et Lab signalent les références à conserver. Regrouper le SQL du moteur dans sa persistance et supprimer les mécanismes de compatibilité des formats jamais publiés. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R077 | 01/10 · 11/10 | Active | Réserver Process aux processus métier. L’état d’un outil, sa durée ou ses reprises ne justifient pas de l’envelopper dans un processus. |
| R078 | 26/12 · 01/01/2027 | Adaptée | Employer les concepts Galaris. Préserver les définitions v2 et leur format XML existant (R199). La conformité BPMN n’est pas un objectif produit. |
| R199 | 01/01/2027 | Active | Process n’ayant jamais été publié, seul `galaris.bpmn/v2` est pris en charge. Un seul ordonnanceur pour toutes les activités, y compris les suites REST, sans conversion v1. |
| R189 | 01/01/2027 | Active | Goal et Calendar signalent chaque cycle ou échéance à lancer. Les abonnés déclenchent le Work ou le Process configuré. |
| R188 | 01/01/2027 | Active | Après admission, Process reste autonome si l’événement Calendar ou l’objectif disparaît ou si le Work d’origine évolue. Conserver provenance, droits à l’admission, protections de Process et annulation explicite. |
| R194 | 01/01/2027 | Active | Pour rester générique et extensible, Process demande ses capacités par événements asynchrones typés avec réponse. Les abonnés assurent préparation conversationnelle, documents, permissions, REST, inférence et transport du code vers le bac à sable. Messenger pose les questions et le bridge n8n gère son protocole. |
| R197 | 01/01/2027 | Active | Les domaines abonnés gardent leur SQL et rendent des données typées, sans module `process_integration`. Services gère droits et comptes REST. Process conserve le résultat nécessaire à la reprise. |
| R081 | 15/10 · 07/11 | Adaptée | Déclarer les variables sur le processus. Les nœuds référencent les variables utilisées et chaque exécution possède ses valeurs. |
| R082 | 07/11 | Active | Début et IF ne définissent pas de sortie variable. Fin ne définit pas d’entrée variable. Préserver les sélections de résultats des fins effectivement atteintes. |
| R083 | 17/10 | Active | Masquer les états sans objet dans les nœuds Début et Fin de l’éditeur. Conserver le suivi des exécutions. |
| R084 | 28/11 | Active | Dans une modale de nœud, présenter dans l’ordre les champs pertinents du titre, du traitement, des acteurs, des variables puis les instructions et champs spécifiques. |

## Ressources

Voir [les responsabilités des domaines](resources.md), [les formats éditoriaux](editorial.md),
[les interactions documentaires](../../../../front/browser-tests/document-conversation.spec.mjs)
et [le contexte temporel](../../../../_bmad-output/decisions/0286-informational-memory-agenda.md).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R085 | 30/10 | Active | Entre souvenirs équivalents, privilégier les [sources de référence](../../../../back/app/memory/deduplication.rs) disponibles et autorisées. |
| R086 | 24/11 | Active | Résoudre la version courante accessible pour le rappel ordinaire. Préserver les versions explicitement demandées, les historiques et les instantanés d’exécution. |
| R087 | 30/10 | Active | Conserver la référence du contact et consulter sa [projection actuelle](../../../../back/app/memory/contact_projection.rs) sous les droits en vigueur. |
| R088 | 30/07 | Adaptée | Refléter le travail réel de Dream jusqu’à la fin des opérations, liens compris. Suivre les [phases et reçus](../../../../front/app/dream/types.ts) actuels sans rétablir l’ancien compteur global. |
| R089 | 22/07 | Active | Ne pas imposer à un correspondant externe une validation en mémoire dans une interface à laquelle il n’a pas accès. Préserver les consentements existants. |
| R090 | 15/10 · 13/11 | Active | Pour les documents et arborescences, charger la nouvelle donnée puis appliquer les différences. Conserver les branches, la sélection et la vue qui restent accessibles. |
| R091 | 24/10 | Active | Ouvrir le panneau de conversation d’un document sur action explicite. Retrouver la dernière conversation pertinente uniquement si elle reste accessible. |
| R092 | 20/10 | Active | En consultation, masquer les commandes d’édition, y compris contextuelles. Permettre l’ouverture des objets au clic. |
| R093 | 19/11 | Active | Dans l’éditeur documentaire, distinguer sélection au clic et navigation par Ctrl+clic. Préserver le plein écran lors de la navigation. |
| R094 | 20/11 | Active | Dans les cartes mentales, sélectionner le nœud quand on clique sur son contenu. Conserver les interactions au clavier et les dialogues de confirmation. |
| R095 | 14/11 | Adaptée | Pour Agenda et Memory, appliquer l’horizon et le nombre d’événements [configurés](../../../../back/core/params/catalogue.json), sans plafond fixe de sept éléments. |

## Chat

Voir les [conversations](../../../../docs/fr/architecture/flows/conversations.md),
[la messagerie](../../../../docs/fr/architecture/flows/messaging.md) et les
[catalogues Chat et Work](#résultats-et-outils). Pour les explications d’échec, voir [R149](#diagnostic).

### Échanges et historique

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R196 | 01/01/2027 | Active | Interactions agentiques — Relier les modules par événements pour garder le dialogue humain indépendant de l’exécution. L’outil de questionnement (`ask_question`) émet les questions du modèle. Messenger gère de façon générique les questions et le rattachement des réponses (texte libre, boutons dont les autorisations, pièces jointes). Work suspend et reprend le run. Réutiliser par événements la capacité de décision de `app.inference` pour éviter de créer un module dédié à ce stade. Le domaine compétent conserve le contrôle des droits. Pour permettre la reprise après redémarrage, persister la question et libérer le worker pendant l’attente. Utiliser le même circuit pour les clarifications, Goal, Process et les autorisations, y compris sur les canaux externes selon leurs capacités. Vérifier les réponses ambiguës, les questions simultanées, les fichiers et l’annulation. Précision du 01/01/2027 — Libérer également le callback Claude embarqué afin de permettre le redémarrage pendant l’attente. Rapprocher par décision les messages externes sans citation pour que l’interlocuteur puisse répondre naturellement. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md#interactions-humaines-et-décisions). |
| R190 | 01/01/2027 | Active | Messenger publie `messenger.response_requested` dans la transaction du message. Conversation s’y abonne et appelle la pile agentique, y compris en reprise. |
| R096 | 13/11 | Active | Préserver le brouillon de chaque conversation lors de la navigation et du rechargement. Éviter qu’un envoi tardif efface une nouvelle saisie. |
| R097 | 23/08 | Active | Conserver le contenu reçu lors de l’assemblage du flux. Éviter les écrasements, les pertes et les doublons à la reconnexion. |
| R098 | 24/08 | Active | Ouvrir la discussion sur les derniers messages. Préserver la position de lecture pendant la consultation de l’historique. |
| R099 | 21/08 · 24/09 | Adaptée | Réserver la surcharge de sujet au prochain envoi puis la vider. Reprendre le sujet du message humain pour sa réponse. Préserver le classement des entrées et les choix explicites. |
| R100 | 22/08 | Active | Réserver la lecture vocale des messages aux agents qui disposent de la synthèse vocale. |
| R126 | 28/12 | Active | Pour tout historique de conversation injecté, appliquer « Messages récents par session » (`MESSENGER_SESSION_MAX_MESSAGES`, 24 par défaut), sans doublon. En Deep, compter deux messages par paire complète. Dans le Chat natif, sélectionner les derniers messages éligibles, avec 8 000 caractères par message par défaut. Les deux limites sont réglables dans Préférences → Mémoire. Respecter les valeurs enregistrées et garder le journal complet et le message courant. |
| R162 | 30/12/2026 | Active | Dans l’historique transmis aux agents, conserver rôles, horodatage avec décalage UTC local, contacts autorisés et références de fichiers. Distinguer les tours et auteurs sans modifier le journal ni élargir les accès. |
| R166 | 30/12/2026 | Active | En Chat et Deep, réserver les en-têtes horodatés à l’historique du modèle. Enlever leurs copies du flux et de la réponse avant affichage ou réinjection. Identifier chaque humain interne par son ID et son nom complet configuré, même sans fiche contact. |
| R131 | 28/12 · 31/12 | Active | Dans le Chat natif en mode Conversation, [un nouvel envoi](../../../../_bmad-output/decisions/0029-unified-conversation-rounds.md) interrompt l’inférence et en lance une nouvelle avec le contexte actualisé, sans pause manuelle ni HTTP 409 lié à la génération. Ne pas rejouer les actions effectuées. |
| R135 | 28/12 | Adaptée | Afficher les Works des échanges depuis le plus ancien message chargé et leurs descendants, tous états confondus. Hors période, ajouter pour les gestionnaires les Works de l’agent en cours ou en attente automatique, hors pauses manuelles, échecs et succès. Respecter les droits et exclure les travaux supprimés. |
| R136 | 28/12 | Active | Rappeler et injecter les souvenirs autorisés dans les rounds texte et audio du Chat selon les réglages, hors Work. Montrer les éléments transmis et les recherches `memory://` dans le détail. Résoudre les identifiants seuls avec l’agent du round. |
| R137 | 28/12 | Active | Afficher les réponses du Chat natif au fil du flux, y compris avec les compétences partagées ou Projet actifs. |
| R138 | 28/12 | Active | Si le modèle de conversation manque, indiquer dans la langue de l’interface quel usage configurer dans le profil de l’agent et où le trouver (R139). |
| R128 | 28/12 | Active | Expliquer les échecs du fournisseur même sans étape de réflexion (R149). Utiliser le statut HTTP et les codes disponibles, sans exposer de réponse brute ni déduire une cause précise du seul statut. |
| R152 | 29/12 | Active | En Chat direct, vérifier les participants à l’admission de la tentative et réutiliser cette décision pour éviter les conflits de verrou. Garder les contrôles propres aux outils et ressources. |

### Pièces jointes

Voir le [composant partagé](../../../../front/core/util/components/ResourceAttachments.vue) et les [tests d’aperçu](../../../../front/browser-tests/attachment-previews.spec.mjs).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R101 | 14/12 · 01/01/2027 | Active | Réutiliser le [sélecteur de ressources](../../../../front/composition/resources/resourcePicker.vue) pour les pièces jointes internes. |
| R102 | 10/09 | Active | Afficher sous le document les pièces jointes absentes de son contenu pour permettre leur consultation et, si autorisé, leur retrait. |
| R103 | 06/09 | Active | Préserver les aperçus et le plein écran des formats 3D pris en charge dans les différents lecteurs. |
| R104 | 23/12 | Active | Maintenir téléchargement et ouverture dans un onglet quand le format les permet. Exclure les URL de bibliothèques CDN de la liste des pièces jointes. |
| R105 | 23/12 | Active | Utiliser le navigateur isolé pour produire une miniature fidèle des pages HTML, scripts compris. Respecter les restrictions de chargement en vigueur. |
| R106 | 23/12 | Adaptée | Dans les aperçus automatiques, afficher le HTML statique et présenter le HTML scripté en carte avec miniature. Préserver le lecteur isolé à l’ouverture et le contrat des applications documentaires. |
| R107 | 23/12 | Active | Traiter les références CDN redondantes des bibliothèques déjà fournies par Galaris dans le rendu interne. Préserver la source pour un usage externe sans imposer cette adaptation au modèle. |
| R144 | 29/12 | Active | Dès sa publication dans le salon, le fichier est [lisible](../../../../back/app/file_share/managed/directory.rs) par l’agent destinataire, y compris lors des échanges suivants. Actualiser le cache des droits à la publication et le consulter à la lecture. Respecter la révocation sans accorder de droit d’écriture. |
| R150 | 29/12 | Active | Proposer `image_read` dans Chat, Deep, Work et MCP. Accepter directement l’URI lisible sans `file_read` préalable et reconnaître les fournisseurs nommés compatibles OpenAI pour la vision. Respecter les droits sur la ressource et les connexions. |

### Desktop et VNC

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R145 | 29/12 · 31/12/2026 | Active | `make build-desktop` compile. `make start-desktop` lance le dernier binaire local sans compilation ni installation du `.deb`. Garder une seule instance et le profil habituel pour éviter une seconde identité VNC. |
| R140 | 28/12 | Active | **VNC.** L’icône à droite des onglets Desktop donne accès au choix du mode de partage, à toutes les commandes et aux erreurs. |
| R146 | 29/12 | Active | Configurer VNC uniquement dans Desktop. Les outils sont réservés au Chat privé autorisé, sans seconde activation dans Services et connexions. Un Work, même issu de ce Chat, ne peut ni les voir ni les appeler. |
| R129 | 28/12 · 29/12 | Adaptée | Pour une capture ponctuelle, l’agent utilise `chat_screenshot`. Le menu Desktop remplace la commande à gauche de l’appel. Pendant le partage autorisé, l’agent peut demander des images et piloter la souris selon ses droits. |
| R130 | 28/12 | Active | En complément du contrôle manuel, l’agent du Chat privé peut démarrer et arrêter le partage via MCP, quel que soit le modèle, uniquement si l’utilisateur l’autorise dans Desktop. |
| R147 | 29/12 | Active | Lorsque VNC est proposé, signaler le partage dans le prompt système et fournir le skill dédié. Utiliser les outils pour agir et signaler les refus, sans présenter une intention comme une action. |
| R148 | 29/12 | Active | Dès le premier appel, regrouper les outils `vnc_*` dans une seule entrée VNC du détail de conversation. |

## Interface

Suivre [les contrôles partagés](frontend.md), [le guide Vue et Quasar](../../front-ui-conventions/SKILL.md)
et [la palette Solaire](../../../../docs/fr/dev/palette-solaire.md).

| Réf. | Dates | Statut | Consigne |
|---|---|---|---|
| R122 | 27/12 · 31/12 · 01/01/2027 | Adaptée | Réserver la racine de `front/` aux points d’entrée et à la configuration. Mettre les utilitaires génériques dans `front/core/util/` et assembler les contributions métier dans `front/composition/` pour garder Core autonome (R173). |
| R108 | 20/06 · 22/08 · 27/11 | Active | Afficher le dollar sous la forme `$` dans toutes les langues avec [formatDollars](../../../../front/core/util/dollars.ts). |
| R109 | 22/07 | Active | Fermer les modales au clic sur le fond. Utiliser les paramètres de pagination partagés pour les listes paginées. |
| R110 | 19/11 | Active | Ouvrir la modale au-dessus de la vue d’origine et préserver son état, y compris pour les détails d’un Work ou d’un tour de conversation. |
| R111 | 01/08 · 02/08 · 17/09 | Active | Adapter les tableaux et listes aux petites largeurs. Permettre le retour à la ligne pour éviter le défilement horizontal de la page. |
| R112 | 27/11 | Active | Réserver le coin supérieur droit du titre au menu utilisateur. Placer les actions sous le titre ou près du contenu concerné. |
| R113 | 27/11 | Active | Conserver les boutons standard remplis avec ombre légère, les icônes de tableau sans bordure et les actions légères des cartes. |
| R114 | 23/08 | Adaptée | Préserver le chargement progressif au défilement dans les fils et panneaux qui l’utilisent. L’[accueil du chat](../../../../front/app/chat/pages/index.vue) dispose désormais de listes paginées. |
| R115 | 27/09 | Active | Dans la liste concernée, laisser la commande de nouvelle conversation sur une ligne distincte et éviter de couper les noms au milieu d’un mot. |
| R116 | 30/10 | Active | Dans le navigateur de fichiers et sa boîte de dialogue, masquer les libellés de type documentaire. Conserver les informations nécessaires aux lecteurs et aux actions du fichier. |
| R117 | 13/11 | Active | Placer la recherche textuelle de liste au-dessus des éléments pour préserver la disposition de l’élément sélectionné. |
| R118 | 19/11 | Active | Dans les cartes mentales, conserver l’épaisseur des bordures entre les états normal et sélectionné. |
| R119 | 10/09 | Active | Utiliser le gris neutre `gray` de la palette Solaire. |
| R133 | 28/12 | Active | Dans Chat et Permissions, présenter les choix dans l’ordre « Toujours autoriser », « Autoriser », « Interdire », « Toujours interdire ». |

## Historique

Ces demandes sont limitées à leur chantier d’origine (**Ponctuelle**) ou ont été
supplantées (**Remplacée**). Conserver leur trace sans rétablir les anciens comportements.

| Réf. | Dates | Statut | Portée d’origine |
|---|---|---|---|
| R009 | 23/12 | Ponctuelle | Le plan numéroté en Markdown concernait uniquement l’intégration de Claude Agent. |
| R010 | 18/12 | Ponctuelle | La simplification des demandes de permission concernait la configuration locale de Codex. Elle n’autorise ni action externe ni modification des permissions du produit. |
| R016 | 07/12 · 08/12 | Ponctuelle | Le worktree demandé pour la deuxième migration Rust était une exception limitée à ce chantier. R015 reste en vigueur. |
| R018 | 23/10 | Ponctuelle | L’exécution demandée le 23 octobre ne constitue pas une dérogation permanente à R017. |
| R045 | 20/08 · 21/08 · 07/11 | Ponctuelle | Les dispenses de migration concernaient des fonctionnalités alors non diffusées. Protéger les installations existantes. |
| R079 | 26/12 | Ponctuelle | La priorité de stabilisation de décembre ne donne pas carte blanche pour commencer un nouveau chantier. |
| R053 | 14/06 | Remplacée | L’ancien lecteur des employés ne définit plus le contrat des agents. Utiliser le profil et les instructions du parcours actuel (R052). |
| R073 | 12/11 · 01/01/2027 | Remplacée | L’autorisation par défaut de l’ancien `ask_question` ne s’étend pas à l’outil actuel. Pour les questions et les droits, voir R196. |
| R080 | 11/10 · 07/11 · 26/12 | Remplacée | L’exclusivité historique de n8n est dépassée. Les processus natifs et les workflows externes coexistent. |

À la demande de l’utilisateur, le relevé initial du 26 décembre 2026 réunit les références R001 à R119,
issues des échanges du 13 juin au 26 décembre 2026. La collecte est partielle. Les références
renvoient au relevé privé sans publier les identifiants, titres ou contenus des échanges.
