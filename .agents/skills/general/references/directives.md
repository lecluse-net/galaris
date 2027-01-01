# Référentiel des consignes de développement de Galaris

Le 26 décembre 2026, l’utilisateur a demandé de constituer ce référentiel et
d’appliquer les consignes retrouvées dans les guides et skills tant qu’elles restent
pertinentes. La première édition reprend les fiches R001 à R119 du relevé local
des échanges du 13 juin au 26 décembre 2026. La collecte reste partielle.
Les dates sont celles des messages sources (jour/mois de 2026, heure de Paris).
Les références R permettent de retrouver les fils dans le relevé privé, sans publier
leurs identifiants, leurs titres ni leur contenu.

## Utilisation

Partir du [guide du dépôt](../../../../AGENTS.md). Lire les sections qui concernent
le comportement demandé et suivre les liens vers les contrats et les skills.
Une consigne décrit le résultat attendu. Elle ne prouve pas sa mise en œuvre et
ne donne pas l’autorisation d’élargir un chantier.

- **Active** — appliquer dans le périmètre indiqué.
- **Adaptée** — appliquer la formulation actuelle de la ligne. Le contexte a changé.
- **Ponctuelle** — conserver la portée de la demande d’origine. Aucun accord réutilisable.
- **Remplacée** — conserver la trace du changement sans rétablir l’ancien comportement.

Pour chaque nouvelle directive durable, ajouter une référence stable avec sa date,
son périmètre et le guide concerné. En cas de correction, garder le numéro, dater la
modification et indiquer ce qui change. Laisser les consignes propres à un chantier
avec sa tâche. Si un écart de code peut être une régression, ne pas en déduire une
abrogation. Vérifier la décision et les tests, puis signaler tout conflit non résolu.

[Collaboration](#collaboration) · [Livraison](#livraison) · [Documentation](#documentation) ·
[Architecture](#architecture) · [Agents](#agents) · [Services](#services) ·
[Processus](#processus) · [Ressources](#ressources) · [Chat](#chat) · [Interface](#interface)

## Collaboration

Voir les [règles d’accord préalable](../../../../AGENTS.md#mandatory-approval-before-any-initiative)
et les [consignes de suivi](../../../../AGENTS.md#scope-and-instructions).

| Réf. | Dates | Statut | Portée et consigne |
|---|---|---|---|
| R001 | 15/11 · 26/12 | Active | Proposer toute initiative supplémentaire avec ses effets. L’utilisateur décide du besoin et de la couche responsable avant toute mise en œuvre. |
| R177 | 31/12/2026 | Active | Accord préalable — Pour que l’utilisateur garde la maîtrise de ces systèmes, obtenir son accord explicite avant toute intervention sur les mises à jour, les sauvegardes, les restaurations ou DbAdmin, y compris les modifications indirectes lors d’un autre chantier. Les accords antérieurs ne couvrent pas de nouvelles interventions. |
| R002 | 23/12 · 26/12 | Active | Respecter la nature de la demande. Une analyse n’autorise pas à coder. Une correction de bugs n’autorise pas de fonctionnalité supplémentaire. |
| R003 | 23/12 · 25/12 | Active | Consigner chaque instruction dès réception, avec sa portée et ses corrections. Préserver la confidentialité. |
| R004 | 23/12 | Active | Signaler les demandes incompatibles ou irréalisables et clarifier avec l’utilisateur ce qui doit prévaloir. |
| R005 | 12/07 · 19/09 | Active | Traiter la cause commune. Éviter les règles de prompt ou de code écrites spécialement pour faire réussir un exemple. |
| R006 | 11/10 | Active | Vérifier l’hypothèse avant d’engager un chantier important fondé sur elle. |
| R007 | 15/11 | Active | Sans demande explicite, ne pas proposer ni ajouter de juge, de score ou de contrôle de dérive d’un Work. |
| R008 | 23/10 | Active | Préserver les modifications des sessions parallèles. Coordonner les changements qui touchent leurs contrats. |
| R009 | 23/12 | Ponctuelle | Le plan numéroté en Markdown concernait uniquement l’intégration de Claude Agent. |
| R010 | 18/12 | Ponctuelle | La simplification des demandes de permission concernait la configuration locale de Codex. Elle n’autorise ni action externe ni modification des permissions du produit. |

## Livraison

Suivre [le guide du dépôt](../../../../AGENTS.md#repository-production-and-data-protection),
[la préparation des versions](../../galaris-release/SKILL.md) et
[les règles d’installation](installation.md).

| Réf. | Dates | Statut | Portée et consigne |
|---|---|---|---|
| R011 | 04/09 | Active | Commiter uniquement sur demande explicite dans le message courant. |
| R012 | 20/09 | Active | Rédiger le titre et le corps du commit en anglais. |
| R013 | 16/09 | Active | N’intervenir en production que sur demande explicite. Préparer les changements en développement et ne jamais éditer les fichiers de production directement. |
| R014 | 24/11 | Active | Utiliser `~/.codex/tmp/assistant/` pour les fichiers temporaires de travail, définir `TMPDIR` si nécessaire et nettoyer ses propres fichiers. |
| R015 | 26/11 | Active | Rester dans la copie de travail courante. Ne pas créer de worktree ni en changer. |
| R016 | 07/12 · 08/12 | Ponctuelle | Le worktree demandé pour la deuxième migration Rust était une exception limitée à ce chantier. R015 reste en vigueur. |
| R017 | 12/10 · 15/10 · 30/12/2026 | Active | Choisir des contrôles ciblés. Pour corriger des erreurs signalées, rejouer uniquement les scénarios concernés afin d’éviter la relance de toute une suite. Seul l’utilisateur lance `make validate`, ses scripts ou toute orchestration équivalente. |
| R018 | 23/10 | Ponctuelle | L’exécution demandée le 23 octobre ne constitue pas une dérogation permanente à R017. |
| R019 | 19/11 | Active | Comparer avant et après à conditions égales. Pour les prompts, préserver la pertinence et écarter une optimisation qui la dégrade. |
| R020 | 26/09 | Active | Maintenir `AGENTS.md`, `INSTALL.md` et `CHANGELOG.md` en anglais. |
| R021 | 31/10 | Active | Modifier le changelog uniquement sur demande. Préparer alors une synthèse conforme à Keep a Changelog couvrant la période depuis la publication précédente. |
| R022 | 09/12 · 31/12/2026 | Adaptée | Incrémenter automatiquement la version à la préparation de chaque nouvelle publication binaire Desktop pour éviter de réutiliser un numéro. Depuis 0.4.0, passer à 0.4.1 pour un correctif ou à 0.5.0 pour une nouveauté. Aligner manifestes, tag, installateurs et métadonnées. Le cycle Desktop est indépendant de celui du serveur. Les builds de test ne changent pas la version. |
| R023 | 04/09 | Active | Isoler les ressources des instances Compose, notamment noms, réseaux, ports et volumes. Tenir compte de `APP_NAME`. |
| R198 | 01/01/2027 | Active | Migration Python vers Rust depuis les sources — La coupure étant obligatoire, le nouveau script doit demander confirmation après la sélection Git si des services Python restent actifs. En cas d’accord, arrêter les anciens services et lancer `make stop` avant la construction. En cas de refus, expliquer l’état des sources et la reprise sans arrêter les services. |
| R024 | 15/12 · 26/12 · 27/12 · 30/12 | Active | Pour maintenir le service, démarrer les nouveaux conteneurs avant de basculer le trafic, puis retirer les anciens. Ne pas bloquer sur une empreinte de la configuration Compose. La mise à jour est prioritaire sur les traitements en cours afin qu’ils ne bloquent pas indéfiniment la bascule. Après vérification du nouveau serveur, arrêter immédiatement l’ancien et reprendre automatiquement les inférences interrompues à partir de leur état durable, sans rejouer les effets déjà engagés. |
| R123 | 27/12 | Active | Permettre les mises à jour sans imposer de version de départ, d’étiquette de déploiement ou de parcours entre branches. Aucun seuil de versions aujourd’hui. Sur demande ultérieure uniquement, une limite de saut de plusieurs versions majeures pourrait concerner deux versions de production publiées, jamais deux branches. |
| R124 | 27/12 | Active | Réutiliser les compilations Cargo du serveur et des tests à profil et architecture identiques. Limiter la recompilation au code modifié et à ses dépendants pour raccourcir les mises à jour. |
| R157 | 30/12 | Active | Accélérer la compilation des tests locaux sans modifier les binaires livrés ni le fonctionnement en production. Vérifier la réutilisation des couches indépendantes des sources et distinguer un test unitaire d’un test qui exige le serveur. |
| R120 | 27/12 | Active | Garder une base de production commune. Seul `APP_ENV=dev` ajoute les outils de développement. Isoler les tests et leurs bases jetables pour éviter les écarts entre développement et production. Lire les paramètres dans `.env` et ajouter les services facultatifs, notamment SSH et PostgreSQL, par leurs fichiers Compose respectifs. |
| R121 | 27/12 | Active | Le dépôt a migré sur GitHub. Maintenir l’intégration continue dans GitHub Actions et retirer l’ancienne configuration GitLab CI. |
| R025 | 12/10 | Adaptée | Pendant les retouches front, vérifier le rendu et cibler les contrôles sur le comportement modifié. Ne pas relancer toutes les suites à chaque ajustement. |

## Documentation

Suivre [les règles documentaires](documentation.md). Le
[catalogue fonctionnel](../../../../docs/fr/reference/functional-catalogue.md)
et les [langues de l’interface](../../../../front/core/i18n/index.ts) ont des périmètres différents.

| Réf. | Dates | Statut | Portée et consigne |
|---|---|---|---|
| R026 | 02/08 · 09/10 | Active | Garder les README et les guides cohérents avec les fonctionnalités livrées. |
| R027 | 26/09 | Active | Donner un rôle distinct à chaque document et renvoyer à la source commune pour les informations partagées. |
| R028 | 26/09 | Active | Maintenir le catalogue fonctionnel détaillé comme inventaire des capacités disponibles, utilisable pour préparer le site. |
| R029 | 27/09 | Active | Sur les pages de référence du site, décrire les capacités actuelles sans les présenter comme des nouveautés. |
| R030 | 13/09 · 27/11 | Active | Utiliser une série commune de captures en anglais sur données synthétiques pour la documentation multilingue. |
| R031 | 17/09 | Active | Respecter la préférence de langue du profil, puis la langue prise en charge du navigateur. Utiliser l’anglais en dernier recours. |
| R032 | 03/09 · 26/09 | Active | Maintenir le chinois simplifié sélectionnable et la parité des catalogues de l’interface en `en`, `fr` et `zh`. Préserver le [README chinois](../../../../README-zh.md). Les guides produit restent bilingues. |
| R033 | 18/07 · 19/09 · 27/09 | Adaptée | Garder `AGENTS.md` comme point d’entrée et les règles spécialisées dans les skills. Régénérer la cartographie depuis ses sources. |

## Architecture

Voir [les modules](../../modules/SKILL.md), [le backend](backend.md),
[la modélisation](../../database/SKILL.md) et [DbAdmin](../../core-dbadmin/SKILL.md).
Les décisions [0343](../../../../_bmad-output/decisions/0343-retire-python-server.md)
et [0335](../../../../_bmad-output/decisions/0335-unified-rust-agent-inference.md)
décrivent le passage à Rust et la façade d’inférence.

| Réf. | Dates | Statut | Portée et consigne |
|---|---|---|---|
| R172 | 31/12/2026 | Active | Backend — Pour réutiliser DbAdmin dans d’autres projets, maintenir sa propre crate Rust indépendante de Galaris. L’hôte fournit les variables et la configuration en mémoire à l’initialisation. DbAdmin gère les objets PostgreSQL et les jeux de données, sans connaissance des entités applicatives, des caches ou du stockage de configuration. Voir [0367](../../../../_bmad-output/decisions/0367-dbadmin.md). |
| R171 | 31/12/2026 | Active | Backend — Réduire les dépendances de DbAdmin au minimum. Centraliser le chiffrement et le déchiffrement des tokens dans la crate autonome `core.crypto`. Isoler les contrôles de Params pour supprimer le cycle avec DbAdmin. Voir [0366](../../../../_bmad-output/decisions/0366-core-crypto.md). |
| R034 | 04/12 | Adaptée | Le serveur actif est en Rust. Préserver les contrats utilisés par le front ou adapter ensemble les consommateurs concernés lors d’une évolution approuvée. |
| R035 | 03/12 · 04/12 | Adaptée | Utiliser les contrats d’inférence communs du moteur Rust. Conserver une entrée cohérente et un résultat terminal pour les différents parcours autorisés, sans figer trois modes historiques. |
| R036 | 14/09 · 04/12 | Active | Isoler les particularités des fournisseurs et des harnais dans leurs adaptateurs. Garder les appelants génériques. |
| R037 | 19/12 | Active | Conserver l’état actif compact et réveiller les traitements par signaux après validation. Garantir la reprise depuis l’état durable sans boucles de lecture SQL. |
| R038 | 20/12 | Active | Charger les petits ensembles et paramètres à la demande via la façade propriétaire. Partager le cache, permettre sa relecture et préserver isolation et invalidation. |
| R167 | 30/12/2026 | Active | Pour isoler la gestion de l’exécution, réserver `app.agent`, `app.llm` et `app.work` à la gestion des agents, des modèles et des travaux. Précision du 31/12/2026 pour supprimer le cycle Agent–Inférence : `app.agent` ne dépend pas de `app.inference`, y compris pour ses erreurs et ses tests. Interdire toute dépendance de `app.work` et `app.llm` envers `app.inference` et `app.orchestration`, y compris dans les contrats de gestion. `app.orchestration` conduit les tours agentiques. `app.inference` porte les appels simples, les appels physiques des deux parcours et leur journal commun `llm_calls`. Pour garder l’inférence simple, placer toute construction de prompt et toute préparation commune aux deux parcours dans `app.orchestration`. Redistribuer les responsabilités de `app.harness` puis le supprimer. Isoler les moteurs dans `bridge.rig` et `bridge.claude_agent` et les spécificités de tous les fournisseurs dans leurs bridges. Voir la [décision 0365](../../../../_bmad-output/decisions/0365-orchestration-inference.md), qui précise les décisions 0360 et 0362. |
| R163 | 30/12/2026 | Adaptée | Backend — Pour éviter une dépendance circulaire, `app.console` déploie `galaris-exec` et expose les contrats de version signée. `app.code_server` pilote l’installation et la maintenance des éditeurs. Relier les modules à la composition du serveur, en conservant les processus isolés et leurs interfaces. Voir [0359](../../../../_bmad-output/decisions/0359-code-server.md). |
| R168 | 30/12/2026 | Adaptée | Éditeur — Seul `app.code_server` appelle `bridge.vscode`, réservé aux particularités de VS Code. Nommer le service Compose `ide` pour expliciter son rôle. Voir [0359](../../../../_bmad-output/decisions/0359-code-server.md). |
| R164 | 30/12/2026 | Active | Backend — Limiter DbAdmin aux structures et aux données de la base. Pour séparer l’administration de la base de celle de son conteneur, exclure de DbAdmin la gestion des conteneurs et des volumes Docker. `core.dbadmin.volume` n’a pas lieu d’exister. |
| R165 | 30/12/2026 | Active | Architecture — Pour garder Galaris indépendant de son déploiement, des scripts externes au backend pilotent l’installation, la mise à jour, le démarrage, l’arrêt, la désinstallation et la supervision (healthchecks et Grafana). Ils appellent au besoin un traitement applicatif, récupèrent son résultat et reprennent la main. Par exemple, DbAdmin fait évoluer le schéma et les données, et l’application peut calculer un état de santé à la demande. Seul l’outillage d’installation et de mise à jour (Dockerfiles, Compose, scripts) connaît la technologie de déploiement. Le backend l’ignore, y compris dans ses commandes CLI et ses bridges. Aucun module Galaris dédié à Docker. La sauvegarde et la restauration partent d’une instance et restent indépendantes du déploiement. Le script de sauvegarde sélectionne les fichiers de données à inclure et ceux à laisser intacts. `core.backup` peut coordonner la sauvegarde en appelant DbAdmin pour la base et en archivant les fichiers selon la sélection du script. |
| R187 | 01/01/2027 | Active | Backend — Pour séparer configuration, suivi des incidents et traitement, ni `app.incident` ni `app.harnesses` ne doivent dépendre de `app.inference`. Harnesses gère la liste des harnais et leur configuration. Pour séparer le catalogue de l’exécution, il ne doit rien lancer ni piloter une exécution. Connection gère la configuration générique des connexions et doit devenir indépendant des autres domaines applicatifs. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R186 | 31/12/2026 | Active | WebSocket — Pour supprimer le cycle entre Inference et Realtime, chaque domaine garde ses notifications et ses règles d’accès. `app.inference` gère celles des appels LLM. Le serveur assemble les règles dans `back/main.rs` et les transmet à `core.websocket`. Supprimer le module intermédiaire `app.realtime`. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R185 | 31/12/2026 | Active | Migration Galaris — Pour conserver DbAdmin générique, vérifier le déchiffrement de la clé de signature dans un script de migration Galaris exécuté avant ou après les changements. Ne pas sonder les tables métier pour identifier une installation. DbAdmin garantit leur création. |
| R184 | 31/12/2026 | Active | Core — Pour éviter les dépendances métier, User et Authorize signalent les changements de comptes et d’équipes. Agent et Connection gèrent leurs propres invalidations en réponse. Les préférences du profil restent des données sans lien avec les modules consommateurs. Params ne doit effectuer aucune vérification d’installation ou de services externes. R177 reste applicable aux interventions sur le parcours de mise à jour. |
| R183 | 31/12/2026 | Active | Serveur — User doit permettre la connexion et la gestion du profil personnel sans dépendre d’Authorize. Authorize dépend de User et gère les rôles, les droits complets et les opérations administratives qui les exigent. Cette séparation évite le cycle entre identité et autorisation. |
| R182 | 31/12/2026 | Active | Core — Regrouper les équipes et les utilisateurs dans User, côté serveur et interface, pour supprimer leur dépendance mutuelle. Rendre Params autonome. Les valeurs par défaut des prompts du planificateur et des objectifs de travail appartiennent à Params, sans référence à Orchestration ni à Conversation. Examiner le sens des dépendances entre User et Authorize avant de modifier la répartition des contrôles de droits. |
| R181 | 31/12/2026 | Active | Agent — Réserver le module aux agents, à leurs configurations et aux civilités. Exclure la gestion de leurs documents, connexions et autres objets. Services provisionne les connexions obligatoires sur `agent.created`. Console réserve le compte intégré à la création HTTP et ne lance son activation qu’après validation de la transaction. Éviter les dépendances directes à Memory, Document, FileShare, LLM et Harnesses, y compris dans les tests. Injecter les opérations de configuration des moteurs pour supprimer le cycle Agent–Harnesses. Harnesses définit les caractéristiques des moteurs. Agent passe par le catalogue injecté pour reconnaître le moteur et afficher l’état du planificateur sans dépendre de Dispatch. Share porte l’annuaire des destinataires. Le serveur injecte le générateur de portraits pour que la gestion des avatars reste indépendante du module Image. Les modules propriétaires réagissent aux événements et fournissent les capacités de configuration à la composition du serveur. |
| R180 | 31/12/2026 | Active | Agent et Process — Éviter la dépendance directe d’Agent vers Process, tests compris. Process interprète la corrélation des appels OpenAI. L’orchestration fournit cette implémentation à Agent et Janus. |
| R179 | 31/12/2026 | Active | Agent et Goal — Garder Agent indépendant de Goal. Pour éviter le cycle entre ces modules, Goal s’abonne à la création d’un agent et prend en charge la rétrospective hebdomadaire dans la même transaction, y compris lors des créations déléguées. Isoler aussi les tests pour éviter de recréer ces dépendances. Les scénarios HTTP qui vérifient ensemble Agent et ses abonnés relèvent des tests du serveur. |
| R178 | 31/12/2026 | Active | Agent et Skill — Utiliser les événements du cycle de vie des agents pour que Skill mette à jour ses affectations à la création, à la modification et à l’archivage. Agent ne doit pas appeler Skill pour ces opérations. Préserver la transaction et l’ordre des verrous. |
| R170 | 30/12/2026 | Active | Événements — Définir chaque nom de signal `module.nom_du_type` dans une constante de chaîne de caractères. Utiliser la même constante à l’émission et à l’abonnement pour éviter qu’une faute de frappe ou un renommage partiel rompe la liaison. Le code des modules installe les abonnements. Diffuser le contexte en mémoire à tous les abonnés, sans arrêt de propagation, règles, file ni persistance dans core.events. Chaque module conserve ses propres paramètres et actions compatibles. Dream gère les travaux différés. |
| R169 | 30/12/2026 | Active | Backend — Placer dans `core.util` les fonctions simples et génériques qui ne relèvent naturellement d’aucun module existant. La détection et le masquage des secrets dans le texte libre y sont partagés pour permettre leur utilisation hors du traitement HTML. Voir [0363](../../../../_bmad-output/decisions/0363-text-secrets.md). |
| R161 | 30/12/2026 · 31/12/2026 | Adaptée | Backend — Pour isoler les modules et accélérer les compilations et tests locaux, viser la correspondance exacte « un sous-répertoire direct = un module = une crate bibliothèque Rust » dans `back/{core,app,bridge,plugins}/`, y compris les modules internes. Le regroupement des modules cycliques dans le serveur prévu par [0358](../../../../_bmad-output/decisions/0358-rust-workspace.md) est transitoire. Résoudre les cycles pour permettre chaque extraction. Le 31 décembre 2026, l’utilisateur valide l’architecture des modules de Core comme référence pour App. Appliquer à App la même séparation en crates et vérifier l’absence de cycles en production et dans les tests. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R160 | 30/12/2026 | Active | Backend — Chaque module de core, app ou bridge possède son propre répertoire tests/ à la racine du module, même sans test. Y regrouper les tests et leurs données dédiées pour éviter leur dispersion dans le code de production. Voir [0357](../../../../_bmad-output/decisions/0357-module-tests.md). |
| R159 | 30/12/2026 | Active | SeaORM est l’ORM du backend avec SQLx. Décider avec l’utilisateur module par module des lectures en RAM ou en base pour éviter une refonte massive. Voir la décision 0356. |
| R158 | 30/12/2026 · 31/12/2026 | Adaptée | Backend — Un sous-répertoire direct par module, même interne, dans `back/{core,app,bridge,plugins}/`. Pour isoler les intégrations, chaque capacité de bridge a un gestionnaire unique. Seul le gestionnaire dans `app` peut appeler directement cette adaptation. Un gestionnaire dans `core` passe par un contrat injecté. Les autres appelants utilisent la façade du gestionnaire. Voir [0355](../../../../_bmad-output/decisions/0355-backend-module-boundaries.md) et [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R173 | 31/12/2026 | Active | Backend et frontend — Pour rendre `core` autonome, il doit pouvoir se construire, démarrer et fonctionner sans `app` ni `bridge`. Garder la composition applicative hors de `core`. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R174 | 31/12/2026 | Active | Backend et frontend — Pour permettre l’isolation de chaque module, supprimer les dépendances cycliques directes et indirectes entre modules, toutes couches confondues. Les dépendances partagées restent possibles. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R175 | 31/12/2026 | Active | Backend et frontend — Réserver au bridge Nextcloud les détails de cette intégration. Pour éviter tout couplage direct, les modules consommateurs passent par le gestionnaire de chaque capacité. Goal ne doit avoir aucun lien direct avec Nextcloud. Le 31/12/2026, inclure les déclarations, paramètres, traductions, requêtes spécifiques et jeux de test. Vérifier la compilation sans le répertoire du bridge et préserver les identifiants persistés. |
| R176 | 31/12/2026 | Active | Objectifs — Limiter app.goal à la gestion des objectifs et à leurs outils MCP, dont `goal_ask_referrer` appelé par la pile agentique. L’agent pose la question, le référent répond. Les interactions de messagerie passent par Messenger. |
| R156 | 30/12 | Active | Chaque module expose un service par notion peu volumineuse. Charger toute la liste à la première demande et partager son index en RAM entre tous les utilisateurs de l’instance pour éviter les requêtes répétées. Agents, utilisateurs, modèles, profils, services, outils et paramètres sont concernés. Écritures et historique en base, actualisation après validation. Exclure fichiers et rounds. |
| R039 | 08/08 | Active | Pour les nouvelles colonnes, utiliser des clés primaires entières auto-incrémentées ou UUID. Réserver le suffixe `_id` aux véritables clés étrangères de même type. |
| R040 | 21/08 · 26/12 | Active | Faire converger DbAdmin sans interaction opérateur, de façon idempotente, en préservant les ajouts locaux. |
| R041 | 26/12 | Active | Partir de PostgreSQL réel et du modèle cible. Ne pas conditionner la mise à jour à l’empreinte des fichiers ou à une liste de versions sources. |
| R042 | 06/09 · 26/12 | Active | Si la contrainte `NOT NULL` reste impossible, avertir et poursuivre avec la colonne nullable. Retenter lors de la convergence suivante. |
| R043 | 26/12 | Active | Journaliser les réussites et échecs. Un échec du journal ne change pas le résultat de la synchronisation. |
| R044 | 26/12 | Adaptée | Reprendre depuis les données et le schéma réels. Ne pas réintroduire de suivi DbAdmin en base. Les transmissions entre phases restent en mémoire dans la transaction. L’idée d’un repère JSON n’était pas un mandat. |
| R045 | 20/08 · 21/08 · 07/11 | Ponctuelle | Les dispenses de migration concernaient des fonctionnalités alors non diffusées. Protéger les installations existantes. |

## Agents

Voir [l’exécution agentique](../../galaris-agent-execution/SKILL.md),
[le catalogue Deep](../../../../_bmad-output/decisions/0351-claude-deep-tool-catalogue.md),
[l’inférence au mieux](../../../../_bmad-output/decisions/0352-best-effort-inference.md)
et [le cycle du Work](../../../../_bmad-output/decisions/0336-work-domain.md).

| Réf. | Dates | Statut | Portée et consigne |
|---|---|---|---|
| R046 | 25/12 · 26/12 | Active | [Tous les modules](../../../../AGENTS.md#best-effort-and-limits-across-all-modules). Laisser passer les traitements légitimes. Conserver les contraintes effectives du protocole, de l’outil ou du stockage et les protections contre un plantage ou blocage incontrôlé démontré. Un seuil d’usage ne suffit pas. Respecter les réglages existants. Éliminer les blocages arbitraires. Seul l’utilisateur peut autoriser explicitement un nouveau paramètre ou une limite, y compris un budget de jetons ou un délai. Une inférence sans limite autorisée peut durer indéfiniment, avec renouvellement du bail et annulation. Extension à tout le backend pour éviter les erreurs et arrêts injustifiés. |
| R047 | 10/12 · 26/12 | Active | Conserver tout résultat exploitable. Un jugement automatisé peut seulement avertir. Préserver les véritables erreurs, les droits et l’annulation. |
| R048 | 26/12 | Active | Réutiliser le résultat et le reçu d’un outil réussi. Ne pas rejouer l’outil pour juger son résultat, même si les données ont changé depuis. |
| R049 | 10/12 | Adaptée | Tolérer le HTML imparfait et le normaliser quand le contenu reste exploitable. Respecter les profils éditoriaux, les droits et l’isolation du rendu. |
| R050 | 23/12 | Active | Lier le Work à son agent. Isoler contexte, mémoire, fichiers, compétences et outils entre agents, y compris en parallèle. |
| R051 | 23/12 | Active | Qualifier les outils concernés individuellement sur des scénarios représentatifs avec les arguments et résultats réellement présentés au modèle. |
| R052 | 19/11 | Adaptée | Dans les parcours qui construisent ces prompts, transmettre identité, personnalité, fiche de poste et règles dans les instructions système. Garder activité, contexte autorisé, historique et message courant dans leur ordre. Respecter le contrat propre des sessions directes. |
| R053 | 14/06 | Remplacée | L’ancien lecteur des employés ne définit plus le contrat des agents. Utiliser le profil et les instructions du parcours actuel (R052). |
| R054 | 05/07 · 23/12 | Adaptée | Reprendre au point durable prévu quand le pilote le permet. Distinguer levée de pause, nouvelle tentative et attente automatique. Ne pas relancer indistinctement tous les descendants. |
| R140 | 29/12 | Active | Sur relance manuelle d’un travail échoué sans point de reprise exploitable, repartir de la demande initiale. Un HTTP 409 persistait parce que la présence d’une ancienne inférence ou d’un journal vide était assimilée à une reprise possible ou à un effet. Vérifier la possibilité de reprendre et tenir compte des opérations réellement effectuées. Conserver l’historique, les droits et la protection contre les effets en double. |
| R141 | 29/12 | Active | Permettre une relance explicite dans la pile agentique pour tout Work ou round, quel que soit son état, même après un succès. Poursuivre une exécution en pause. Dans tous les autres cas, conserver l’historique et lancer une nouvelle tentative à la demande de l’utilisateur, y compris si des actions ont déjà abouti. Conserver les permissions et distinguer cette commande de la reprise automatique (R055). |
| R055 | 22/08 | Active | Un travail terminé ne se relance pas spontanément, y compris après un redémarrage ou un événement tardif. |
| R056 | 07/12 | Adaptée | Employer Work pour l’unité d’exécution. Le renommage historique ne justifie pas de casser les contrats de compatibilité ni de renommer les tâches métier de Project. |
| R057 | 23/12 | Adaptée | Claude Deep utilise le catalogue d’outils et de compétences de Claude Work. Lier chaque accord à la soumission et à son propriétaire. Les opérations propres au Work exigent un équivalent Deep autorisé. |
| R058 | 23/12 | Active | Dans Deep, conserver l’ordre des messages reçus pendant une réponse et retrouver l’échange en cours après rechargement. |
| R059 | 23/12 | Adaptée | Afficher l’activité, les outils, la durée et les coûts disponibles. Pour [Deep](../../../../back/app/conversation/execution/deep_stream.rs), conserver le flux privé dans les fichiers protégés et les événements de reprise en base. Respecter les droits de lecture du demandeur. |
| R060 | 24/08 | Active | Réserver le champ de réponse finale au texte terminé. Garder les fragments provisoires dans le suivi du flux. |
| R061 | 23/11 | Adaptée | Conserver l’enregistrement de l’appel et sa comptabilité. Distinguer cet historique de la [rétention des traces détaillées](../../../../back/app/inference/tests/trace_retention/mod.rs). |
| R062 | 25/09 | Active | L’[agent proposé à l’initialisation](../../../../back/app/agent/tests/defaults/mod.rs) reste modifiable et supprimable. Ne pas le rétablir lors d’une synchronisation ultérieure. |
| R125 | 27/12 | Active | Tester la pile agentique directement avec des tests dédiés. À demande, droits et état identiques, la provenance du Work peut fournir du contexte au prompt, mais ne doit modifier ni l’exécution ni la reprise. Cette règle évite qu’un même échec soit récupérable selon le seul point d’entrée. |
| R127 | 28/12 | Active | Dans la [pile agentique](../../galaris-agent-execution/SKILL.md), avertir avant l’envoi si la taille estimée du prompt dépasse la fenêtre de contexte renseignée pour le modèle. Afficher l’estimation et la limite configurée en jetons pour faciliter le diagnostic d’une erreur de paramétrage. Si le maximum est absent ou non positif, ne rien supposer, même pour un modèle reconnu par le catalogue. L’estimation ne justifie ni blocage ni troncature. |
| R132 | 28/12 | Adaptée | Corriger l’échec récurrent des [Work exécutés via Claude Agent et Fireworks](../../../../back/app/orchestration/tests/work/native_router/claude.rs). Transmettre au fournisseur le choix d’appels d’outils séquentiels déjà fait par la passerelle. Préserver les résultats volumineux des outils dans leur intégralité, y compris après une pause, sans perdre la vérification des reçus. |
| R134 | 28/12 | Active | Pendant une demande d’autorisation du navigateur, maintenir uniquement la session concernée tant que la demande et son propriétaire restent actifs. Revérifier la page avant l’action et conserver l’expiration normale hors attente. |
| R139 | 28/12 | Active | Quand l’exécution agentique doit sélectionner un modèle non renseigné, signaler explicitement l’usage manquant et où le configurer. Un échec générique de lancement ou de commande masque la cause réelle. |
| R142 | 29/12 | Active | Pour identifier et corriger les bugs, consigner dans le journal des échecs en base chaque opération qui échoue alors qu’elle aurait dû réussir. Couvrir les travaux et les conversations avec Rig et Claude, ainsi que les appels LLM directs, même hors exécution agentique. Journaliser les échecs des rounds eux-mêmes, des outils, des appels LLM et des inférences, même si une reprise ou la suite de l’exécution réussit. Exclure les annulations demandées et les échecs dus à un mauvais paramétrage. |
| R143 | 29/12 | Active | Rétablir l’affectation des sujets aux Works. Le classement du Chat excluait les messages à l’origine d’un Work, même terminé en erreur. Transmettre le sujet de la demande aux travaux liés sans écraser un choix explicite ni relancer leur exécution. |
| R151 | 29/12 | Active | Isoler les scénarios de la pile agentique, exercer Rig et Claude Agent avec le planificateur, `image_read`, la pause et la reprise. Distinguer les tests à réponses simulées des inférences réelles et vérifier le résultat livré. Des tests unitaires réussis laissaient passer des échecs en cours de conversation. |

## Services

Consulter [les services et outils MCP](../../galaris-process-services/SKILL.md),
[les connexions](connections.md), [les permissions](../../back-conventions/SKILL.md)
et [la messagerie](../../galaris-messaging-bridges/SKILL.md).

| Réf. | Dates | Statut | Portée et consigne |
|---|---|---|---|
| R195 | 01/01/2027 | Active | Backend — Orchestration arrête les travaux suspendus et lance la génération de compétences. Harnesses reste chargé de la configuration. Document émet les événements de création, modification, suppression, partage et transfert de propriété après validation. Les consommateurs s’abonnent pour éviter les dépendances cycliques. Voir la décision 0368. |
| R194 | 01/01/2027 | Active | Backend — Garder le moteur Process générique et extensible. Les demandes de capacités passent par des événements asynchrones qui transportent leurs données et rendent un résultat. Messenger pose les questions. Les abonnés assurent la préparation conversationnelle, les opérations documentaires, les permissions, les services REST, l’inférence et le transport du code vers le bac à sable. Le protocole n8n appartient à son bridge. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R200 | 01/01/2027 | Active | Services — Découpler Goal, Skill, Lab et Calendar. Les approbations émettent une demande à Messenger qui choisit le canal autorisé et compose le message. Conserver les tests MCP par demande avec réponse, indépendamment du rafraîchissement. Éliminer les cycles entre Services et Connection pour permettre leur extraction en crates séparées. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R193 | 01/01/2027 | Active | Backend — Permettre de signaler un changement du catalogue d’outils au niveau du service pour le rafraîchir, notamment après l’ajout d’un outil distant. Ce signal est indépendant de la disponibilité des connexions. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R192 | 01/01/2027 | Active | Backend — Pour informer les domaines de la disponibilité d’une connexion, `app.connection` publie un événement après validation de la transaction si une connexion existante passe d’inactive à active ou inversement. Les opérations administratives sur les services, la création ou la suppression de connexions et les modifications sans changement d’état ne déclenchent pas cet événement. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R191 | 01/01/2027 | Active | Backend — Pour éviter les dépendances réciproques, réserver `app.services` et `app.connection` à l’administration générique des services et des connexions respectivement. Conserver ces deux modules séparés sauf si leur fusion s’avère nécessaire. Chaque service possède son module, avec ses outils et les spécificités de ses connexions. Les contrats et catalogues Chat et Work appartiennent à `app.tools`, les outils Mail à `app.messenger` et le transport REST à `app.rest`. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R063 | 28/11 · 23/12 | Active | Réduire les champs obligatoires, tolérer les approximations non ambiguës et ignorer les arguments sans effet. Préserver cible, révision, accord et effet demandé. Expliquer les erreurs réelles au modèle. |
| R064 | 23/12 · 24/12 | Active | Utiliser les capacités de `file_share` pour chaque ressource, sans déduire les droits du fournisseur, du schéma ou du pilote. |
| R065 | 22/12 | Active | Pour les ressources internes, conserver les URI canoniques dans les contenus produits. Éviter les URL du serveur et les chemins locaux. Ne pas réécrire les URI externes opaques. |
| R066 | 25/11 | Active | Utiliser le `service_code` exact pour la sélection explicite par l’agent. Résoudre le compte autorisé et le conserver entre accord et exécution. |
| R067 | 15/10 | Active | Gérer OAuth et les secrets dans la connexion appropriée. Les outils consomment cette connexion. |
| R068 | 27/09 | Active | Un jeton utilisateur reste limité aux privilèges actuels du propriétaire. Respecter aussi les restrictions et la validité propres au jeton. |
| R069 | 26/11 | Active | Préserver au moins un administrateur lors des retraits de rôles et suppressions de comptes, y compris en concurrence. |
| R070 | 24/08 | Active | Appliquer les permissions des catégories de compétences dans le périmètre de l’agent concerné. |
| R071 | 23/10 | Adaptée | Les compétences personnelles restent propres à l’agent. Le [catalogue natif](../../../../back/app/services/native_capabilities.rs) distingue désormais découverte, lecture et administration déléguée. Ne pas rétablir un outil unique. |
| R072 | 29/10 | Active | Afficher les permissions avec leurs contrôles multi-états et leur valeur courante, y compris l’héritage lorsqu’il s’applique. |
| R073 | 12/11 | Remplacée | L’autorisation par défaut visait l’ancien outil `ask_question`. Les questions et choix actuels ont des contrats distincts. Aucune autorisation générale ne s’en déduit. |
| R074 | 13/08 | Active | Dans la [console des agents](../../../../back/assets/system_skills/galaris/SKILL.md), interdire l’élévation de privilèges. Obtenir l’autorisation humaine d’appeler une API Internet si la demande ne l’ordonne pas déjà. |
| R075 | 25/10 | Active | Réserver les essais de réception d’une messagerie aux agents ayant une connexion correspondante. |
| R076 | 25/10 | Active | Quand un contact Galaris est résolu, transmettre son identité et son libellé de référence. Garder les identifiants du réseau pour le transport. |

## Processus

Voir [le moteur natif](../../../../docs/fr/dev/native-processes.md),
[les parcours existants](../../../../_bmad-output/decisions/0353-process-execution-compatibility.md)
et [l’éditeur](../../../../front/app/process/components/NativeProcessEditor.vue).

| Réf. | Dates | Statut | Portée et consigne |
|---|---|---|---|
| R199 | 01/01/2027 | Active | Process — Le module n’a jamais été publié. Conserver uniquement les graphes v2 et leur ordonnanceur commun, sans conversion v1 ni moteur parallèle pour les suites REST. |
| R197 | 01/01/2027 | Active | Process — Éliminer les cycles sans créer de module process_integration. Les domaines abonnés répondent avec des données typées et gardent leurs propres requêtes SQL. Services gère les autorisations et les comptes des activités REST. Process conserve le résultat nécessaire à la reprise. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R189 | 01/01/2027 | Active | Goal et Calendar — Émettre un événement à chaque cycle ou échéance à lancer. Les abonnés déclenchent le Work ou le Process configuré pour séparer la planification de l’exécution. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R188 | 01/01/2027 | Active | Process — Dès son admission, une exécution est autonome. La disparition de l’événement Calendar ou de l’objectif et l’évolution du Work d’origine ne doivent pas empêcher son lancement. Conserver la provenance, les droits à l’admission, les protections propres à Process et l’annulation explicite. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R077 | 01/10 · 11/10 | Active | Réserver Process aux processus métier. L’état d’un outil, sa durée ou ses reprises ne justifient pas de l’envelopper dans un processus. |
| R078 | 26/12 | Active | Employer les concepts Galaris. Conserver les définitions et le format d’échange existants sans imposer la conformité BPMN comme objectif produit. |
| R079 | 26/12 | Ponctuelle | La priorité de stabilisation de décembre ne donne pas carte blanche pour commencer un nouveau chantier. |
| R080 | 11/10 · 07/11 · 26/12 | Remplacée | L’exclusivité historique de n8n est dépassée. Les processus natifs et les workflows externes coexistent. |
| R081 | 15/10 · 07/11 | Adaptée | Déclarer les variables sur le processus. Les nœuds référencent les variables utilisées et chaque exécution possède ses valeurs. |
| R082 | 07/11 | Active | Début et IF ne définissent pas de sortie variable. Fin ne définit pas d’entrée variable. Préserver les sélections de résultats des fins effectivement atteintes. |
| R083 | 17/10 | Active | Masquer les états sans objet dans les nœuds Début et Fin de l’éditeur. Conserver le suivi des exécutions. |
| R084 | 28/11 | Active | Dans une modale de nœud, présenter dans l’ordre les champs pertinents du titre, du traitement, des acteurs, des variables puis les instructions et champs spécifiques. |

## Ressources

Voir [les responsabilités des domaines](resources.md), [les formats éditoriaux](editorial.md),
[les interactions documentaires](../../../../front/browser-tests/document-conversation.spec.mjs)
et [le contexte temporel](../../../../_bmad-output/decisions/0286-informational-memory-agenda.md).

| Réf. | Dates | Statut | Portée et consigne |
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
| R095 | 14/11 | Adaptée | Respecter l’horizon et le nombre d’événements configurés dans [les paramètres](../../../../back/core/params/catalogue.json) pour le contexte Agenda et Memory. L’ancien plafond fixe de sept éléments est remplacé. |

## Chat

Voir [les conversations](../../../../docs/fr/architecture/flows/conversations.md),
[la messagerie](../../../../docs/fr/architecture/flows/messaging.md),
[les pièces jointes](../../../../front/core/util/components/ResourceAttachments.vue)
et [les aperçus](../../../../front/browser-tests/attachment-previews.spec.mjs).

| Réf. | Dates | Statut | Portée et consigne |
|---|---|---|---|
| R196 | 01/01/2027 | Active | Interactions agentiques — Relier les modules par événements pour garder le dialogue humain indépendant de l’exécution. L’outil de questionnement (`ask_question`) émet les questions du modèle. Messenger gère de façon générique les questions et le rattachement des réponses (texte libre, boutons dont les autorisations, pièces jointes). Work suspend et reprend le run. Réutiliser par événements la capacité de décision de `app.inference` pour éviter de créer un module dédié à ce stade. Le domaine compétent conserve le contrôle des droits. Pour permettre la reprise après redémarrage, persister la question et libérer le worker pendant l’attente. Utiliser le même circuit pour les clarifications, Goal, Process et les autorisations, y compris sur les canaux externes selon leurs capacités. Vérifier les réponses ambiguës, les questions simultanées, les fichiers et l’annulation. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md#interactions-humaines-et-décisions). |
| R190 | 01/01/2027 | Active | Messenger — Émettre une demande de réponse sans appeler la pile agentique. Raccorder le traitement de la demande par abonnement pour garder la messagerie indépendante du moteur. Voir [0368](../../../../_bmad-output/decisions/0368-module-dependencies.md). |
| R096 | 13/11 | Active | Préserver le brouillon de chaque conversation lors de la navigation et du rechargement. Éviter qu’un envoi tardif efface une nouvelle saisie. |
| R097 | 23/08 | Active | Conserver le contenu reçu lors de l’assemblage du flux. Éviter les écrasements, les pertes et les doublons à la reconnexion. |
| R098 | 24/08 | Active | Ouvrir la discussion sur les derniers messages. Préserver la position de lecture pendant la consultation de l’historique. |
| R099 | 21/08 · 24/09 | Adaptée | Réserver la surcharge de sujet au prochain envoi puis la vider. Reprendre le sujet du message humain pour sa réponse. Préserver le classement des entrées et les choix explicites. |
| R100 | 22/08 | Active | Réserver la lecture vocale des messages aux agents qui disposent de la synthèse vocale. |
| R101 | 14/12 | Active | Réutiliser le [sélecteur de ressources](../../../../front/core/util/composition/resources/resourcePicker.vue) pour les pièces jointes internes. |
| R102 | 10/09 | Active | Afficher sous le document les pièces jointes absentes de son contenu pour permettre leur consultation et, si autorisé, leur retrait. |
| R103 | 06/09 | Active | Préserver les aperçus et le plein écran des formats 3D pris en charge dans les différents lecteurs. |
| R104 | 23/12 | Active | Maintenir téléchargement et ouverture dans un onglet quand le format les permet. Exclure les URL de bibliothèques CDN de la liste des pièces jointes. |
| R105 | 23/12 | Active | Utiliser le navigateur isolé pour produire une miniature fidèle des pages HTML, scripts compris. Respecter les restrictions de chargement en vigueur. |
| R106 | 23/12 | Adaptée | Pour la présentation automatique des pièces HTML, distinguer contenu statique affichable et contenu scripté présenté en carte avec miniature. Préserver l’ouverture explicite dans le lecteur isolé et le contrat distinct des applications documentaires. |
| R107 | 23/12 | Active | Traiter les références CDN redondantes des bibliothèques déjà fournies par Galaris dans le rendu interne. Préserver la source pour un usage externe sans imposer cette adaptation au modèle. |
| R126 | 28/12 | Active | Rétablir la sélection des derniers messages éligibles du Chat natif après le dépassement de contexte provoqué par sa suppression le 27/12. Rendre les deux limites réglables dans Préférences → Mémoire, avec 24 messages et 8 000 caractères par message par défaut. Réutiliser exclusivement le réglage existant « Messages récents par session » (MESSENGER_SESSION_MAX_MESSAGES), sans doublon. Appliquer ce nombre partout où Galaris injecte un historique de conversation, y compris dans Deep en comptant deux messages par paire complète (24 messages pour 12 paires). Respecter les valeurs enregistrées et conserver le journal complet et le message courant. |
| R162 | 30/12/2026 | Active | Restaurer dans les historiques transmis aux agents les repères temporels et les métadonnées du backend Python pour distinguer les tours et leurs auteurs. Conserver les rôles, le décalage UTC local, les contacts autorisés et les références de fichiers, sans modifier le journal ni élargir les accès. |
| R166 | 30/12/2026 | Active | Chat et Deep — Réserver les en-têtes horodatés à l’historique transmis au modèle. Purger les en-têtes reproduits par l’agent dans le flux et la réponse pour éviter de les afficher ou de les réinjecter. Identifier chaque auteur humain interne par son ID utilisateur et son nom complet configuré, sans dépendre de la présence d’une fiche contact. |
| R128 | 28/12 | Active | Dans le Chat, expliquer les échecs du fournisseur dans le message et le détail du round, même sans étape de réflexion. Utiliser le statut HTTP et les codes connus disponibles, sans exposer de réponse brute ni déduire une cause précise du seul statut. |
| R129 | 28/12 · 29/12 | Adaptée | Dans Desktop, l’agent demande les captures ponctuelles via l’outil MCP `chat_screenshot`. Supprimer la commande de partage à gauche de l’appel dans le Chat, car le menu Desktop pilote déjà le partage. Pendant le partage autorisé, l’agent doit pouvoir demander des images à sa convenance et piloter la souris selon ses droits. |
| R130 | 28/12 | Active | Comme pour les appels audio, permettre à l’agent de démarrer et d’arrêter le partage par ses outils MCP, en complément du bouton manuel. Seul l’utilisateur rend cette possibilité disponible dans Desktop. Sans cette autorisation locale, l’agent ne peut pas lancer de partage. Cette action relève de l’agent du chat privé, indépendamment du modèle utilisé. |
| R140 | 28/12 | Active | Dans Desktop, rendre toutes les commandes VNC et les erreurs accessibles depuis l’icône à droite des onglets. Le clic direct sur le contrôle ne permettait pas de choisir le mode de partage. |
| R145 | 29/12 · 31/12/2026 | Active | Compiler Desktop pendant le développement avec `make build-desktop`. Pour éviter les délais au démarrage, `make start-desktop` lance le dernier binaire local sans compilation ni installation du .deb. Conserver le profil Galaris habituel et une seule instance, car un profil séparé génère une deuxième identité pour le même service VNC. |
| R146 | 29/12 | Active | Configurer le partage VNC exclusivement dans Desktop. Son autorisation rend les outils disponibles à l’agent du chat privé sans seconde activation dans Services et connexions. Réserver ces outils à la conversation autorisée. Un Work, même lancé depuis cette conversation, ne doit ni les voir ni les appeler. |
| R147 | 29/12 | Active | Quand les outils VNC sont proposés dans le chat privé, signaler le partage disponible dans le prompt système et fournir le skill dédié. L’agent doit utiliser les outils pour agir et signaler les refus, afin de ne pas présenter une intention comme une action exécutée. |
| R148 | 29/12 | Active | Dans les détails de conversation, regrouper les appels vnc_* en une seule entrée VNC dès le premier appel pour éviter les longues listes de manipulations du bureau. |
| R149 | 29/12 | Active | Toujours expliquer à l’utilisateur ce qui a échoué et pourquoi, dans la mesure des informations disponibles. Dans le Chat, conserver cette précision dans le message et le détail du round, même après une relance, une reprise ou une action exécutée. Le message générique masquait une cause déjà connue. Si elle reste inconnue, indiquer l’étape en échec et le dire explicitement. Ne rien inventer ni exposer de contenu privé. |
| R131 | 28/12 · 31/12 | Active | En mode Conversation du Chat natif, [un nouvel envoi avant la réponse](../../../../_bmad-output/decisions/0029-unified-conversation-rounds.md) est normal. Interrompre l’inférence en cours et en démarrer une nouvelle qui tient compte du nouveau message, sans Pause manuelle ni conflit HTTP 409 dû à la génération. Conserver le contexte sans rejouer les actions déjà réalisées. |
| R135 | 28/12 | Adaptée | Reprendre la règle Python du panneau Chat. Depuis le plus ancien message chargé en mémoire, afficher les travaux liés aux échanges et leurs descendants quel que soit leur statut. Pour les gestionnaires, ajouter les travaux de l’agent en cours ou en attente automatique, même hors de cette période. Exclure de cet ajout les pauses manuelles, les échecs et les succès. Préserver les droits et exclure les travaux supprimés. |
| R136 | 28/12 | Active | Rétablir le rappel et l’injection des souvenirs pour les rounds de conversation texte et audio, absents du Chat natif. Montrer les items transmis et les recherches explicites sur `memory://` dans le détail du round. Conserver les réglages et les droits en vigueur. Cette injection ne concerne pas les Works. Dans le Chat, utiliser l’agent du round pour charger le contenu des souvenirs dont seuls les identifiants sont enregistrés, afin d’éviter les cartes vides. |
| R137 | 28/12 | Active | Rétablir l’affichage progressif des réponses pendant les rounds de conversation du Chat natif. Le texte arrivait en bloc à la fin du round, notamment avec les compétences partagées ou Projet actifs. |
| R138 | 28/12 | Active | Quand le Chat refuse un envoi faute de modèle de conversation, expliquer dans la langue de l’interface quel usage du profil de l’agent est à configurer et où le trouver. Le diagnostic HTTP 409 générique ne permettait pas d’identifier le réglage manquant. |
| R144 | 29/12 | Active | Tout fichier publié dans le salon est automatiquement lisible par l’agent destinataire avec les droits du partage, y compris au cours des échanges suivants. Actualiser le cache des droits à la publication et utiliser ce cache à la lecture. Les outils de [lecture des fichiers](../../../../back/app/file_share/managed/directory.rs) refusaient les fichiers partagés sans propriété directe. Respecter la révocation du partage, sans accorder de droit d’écriture. |
| R150 | 29/12 | Active | Exposer `image_read` dans le Chat et Deep comme dans Work et MCP. Accepter directement l’URI d’une image lisible sans exiger `file_read`. Le catalogue de conversation excluait cet outil et la sélection du modèle de vision ignorait les fournisseurs nommés compatibles OpenAI. Conserver les droits sur la ressource et les connexions. |
| R152 | 29/12 | Active | Dans le Chat direct, vérifier la composition de la conversation à l’admission de la tentative, puis réutiliser cette décision. Un verrou concurrent pouvait faire échouer les lectures d’images. Garder les droits propres aux outils et aux ressources distincts de ce contrôle. |
| R153 | 30/12 | Active | En mode agentique, le service Tools fournit get_tools et get_skills par agent et destination Chat ou Work. Mettre les deux listes en cache, tester leur isolation, leur réutilisation et leur actualisation au changement de configuration. Aucun appelant ne reconstruit ces listes selon le contexte. Seule exception, ajouter les outils et le guide VNC après le cache pour le Chat autorisé (has_vnc faux par défaut). |
| R154 | 30/12 | Active | La couche agentique haute choisit le modèle selon le profil, récupère les outils et skills, prépare les prompts système et utilisateur. La couche basse exécute les entrées préparées et renvoie le flux. Le Chat affiche les blocs sans construire le catalogue. Séparer ces responsabilités pour isoler les échecs. |
| R155 | 30/12 | Active | Seule la couche haute de la pile agentique sélectionne Rig ou Claude Agent et transmet la demande au moteur bas niveau. Les autres domaines passent exclusivement par le contrat commun, afin de rester indépendants du moteur. |

## Interface

Suivre [les contrôles partagés](frontend.md), [le guide Vue et Quasar](../../front-ui-conventions/SKILL.md)
et [la palette Solaire](../../../../docs/fr/dev/palette-solaire.md).

| Réf. | Dates | Statut | Portée et consigne |
|---|---|---|---|
| R108 | 20/06 · 22/08 · 27/11 | Active | Afficher le dollar sous la forme `$` dans toutes les langues avec [formatDollars](../../../../front/core/util/dollars.ts). |
| R109 | 22/07 | Active | Fermer les modales au clic sur le fond. Utiliser les paramètres de pagination partagés pour les listes paginées. |
| R122 | 27/12 | Active | Ranger le code frontend commun dans `front/core/util/` afin de garder la racine de `front/` pour la configuration et les points d’entrée. |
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
| R133 | 28/12 | Active | Dans le Chat et dans Permissions, présenter les choix d’autorisation dans l’ordre « Toujours autoriser », « Autoriser », « Interdire », « Toujours interdire » pour regrouper les accords et les refus, avec les choix permanents aux extrémités. |
