# 0368 — Dépendances acycliques et autonomie des modules

Décision du 31 décembre 2026. Elle précise les décisions [0355](0355-backend-module-boundaries.md),
[0358](0358-rust-workspace.md) et [0365](0365-orchestration-inference.md).
Elle définit la cible de la migration. Des cycles subsistent dans le code actuel.

## Dépendances entre modules

Le backend et le frontend doivent chacun former un graphe orienté sans cycle.
Plusieurs modules peuvent partager une dépendance. Aucun module ne doit dépendre
de lui-même par l’intermédiaire d’un ou de plusieurs autres modules. Un réexport
par le registre ne supprime pas la dépendance envers l’implémentation réexportée.

## Autonomie de core

En l’absence des répertoires `app` et `bridge`, `core` doit pouvoir se construire,
démarrer et assurer ses propres fonctions. Cela exclut aussi les fichiers métier
inclus à la compilation et les contributions applicatives obligatoires au démarrage.
La composition applicative reste hors de `core`. Elle peut fournir des adaptateurs
à travers les contrats génériques de `core`.

## Un gestionnaire par capacité de bridge

Le module gestionnaire choisit et utilise l’adaptation spécifique. Tous les autres
consommateurs passent par sa façade. Un gestionnaire dans `app` peut appeler le
bridge directement. Un gestionnaire dans `core` utilise le contrat injecté.
Le câblage des adaptateurs ne donne aucun droit d’appel aux autres modules.

Par exemple, `app.chat` passe par `app.messenger` pour Telegram. Un même bridge
LLM peut proposer plusieurs capacités. `app.llm` gère les adaptations de catalogue
et de configuration, tandis que `app.inference` gère les appels physiques.
Chaque capacité conserve un seul gestionnaire. Les contrats doivent permettre
cette répartition sans cycle entre le gestionnaire et le bridge.

## Objectifs et messagerie

La pile agentique peut appeler l’outil MCP `goal_ask_referrer` de `app.goal`.
Ce module vérifie les règles propres à l’objectif. Il passe par `app.messenger`
pour transmettre la question au référent et recevoir sa réponse.
Aucun lien direct entre Goal et Nextcloud n’est admis. Toute connaissance
spécifique à Nextcloud appartient au bridge correspondant, côté serveur et interface.

## Une crate par module Rust

Les quatre répertoires `back/core/`, `back/app/`, `back/bridge/` et `back/plugins/`
regroupent les modules. La cible s’applique aussi aux modules techniques internes.

**Un sous-répertoire direct = un module Galaris = une crate bibliothèque Rust.**

Le manifeste `Cargo.toml` se trouve à la racine du module. Par exemple,
`back/core/crypto/` correspond à la crate de `core.crypto`. Son sous-répertoire
`tests/` appartient à cette même crate.

Le regroupement historique dans `galaris-backend` est une étape de migration.
Résoudre les cycles permet d’extraire les modules et de les compiler et tester
séparément. Le serveur conserve un exécutable unique.

### Core au 31 décembre 2026

Les 19 modules de Core ont chacun leur crate. Le serveur lie leurs bibliothèques
et conserve son montage de tests et de couverture. WebSocket utilise Authorize
pour les droits des abonnés. Database établit les abonnements PostgreSQL et
signale les connexions et déconnexions aux observateurs. Store traite les
invalidations des caches. WebSocket garde les règles de diffusion aux clients.

Le test de partage du pool SeaORM appartient à HTTP, qui adapte `AppState`.
Le test HTTP des paramètres avec notifications WebSocket et le test du
catalogue de droits de tous les modules relèvent du serveur assemblé.
Les dépendances de test entre crates Core respectent le même ordre acyclique.

## Contexte des appels OpenAI à Agent et Janus

Le 31 décembre 2026, le contrat `SystemContext` de `app.agent` remplace la
dépendance directe envers `app.process`. L’orchestration associe la requête
générique à `AgentCorrelation` pour les deux routes. Process reste propriétaire
des identifiants, de la reconnaissance des messages techniques et du contrôle
d’accès à l’exécution. Agent conserve l’ordre des messages et retire uniquement
les messages système reconnus par le contexte fourni.

## Isolation de Nextcloud, 31 décembre 2026

Le serveur et l’interface doivent chacun pouvoir se construire sans leur
répertoire `bridge/nextcloud`. Les identifiants de protocole et de paramètres,
les droits, les curseurs et les preuves de livraison existants restent compatibles.

Le serveur découvre les capacités déclarées dans `capabilities.json` à la
compilation. Le bridge fournit les adaptations de messagerie par interrogation
des salons et de fichiers WebDAV, les définitions de service, les paramètres
et les fragments SQL propres au protocole. Seuls des fichiers du dépôt
contribuent à la construction des requêtes. Les données d’exécution restent
liées par paramètres. Les déclarations sont composées avant l’exécution.

Messenger garde la validation des comptes, la livraison et la transmission
des observations à Conversation. FileShare gère les opérations de fichiers.
Voice fournit le moteur média existant à travers une interface et conserve
la décision d’accepter un appel. Le bridge ne dépend d’aucun de ces modules.
Le nouveau câblage ne change ni les permissions ni les choix de l’utilisateur.

L’interface charge les paramètres et droits du bridge à la composition.
Le générateur d’accesseurs produit un fichier séparé par bridge déclarant des
paramètres. Les traductions et la marque appartiennent au même répertoire.

## Utilisateurs, équipes et paramètres, 31 décembre 2026

Les équipes, leurs membres et leur ordre relèvent de User. Le serveur regroupe
les modèles et privilèges dans la déclaration de ce module. Le sous-répertoire
interne de gestion des équipes conserve les routes et les contrats existants.
L’interface intègre la gestion des équipes aux utilisateurs et conserve le
raccourci `/team` vers l’onglet des équipes. Les contributions des agents
restent fournies par Agent.

Params possède les valeurs par défaut de `ai.planner-system-prompt` et
`ai.work-objective-system-prompt`. Les consommateurs demandent les paramètres
par leur clé. Conserver les textes et leur normalisation préserve les empreintes
et les personnalisations existantes.

## Configuration des moteurs dans Agent

Le 31 décembre 2026, pour supprimer la dépendance réciproque avec Harnesses,
Agent définit dans son catalogue les opérations de sélection d’un moteur,
de lecture de ses capacités et d’affectation à la création. Le serveur injecte
les implémentations de Harnesses au démarrage. L’affectation conserve la
transaction de création, les droits de l’acteur et les invalidations du cache.

## Identité et droits sur le serveur

Le 31 décembre 2026, User devient une crate autonome pour l’identité, les
sessions, le profil personnel et les équipes. La connexion et la modification
du profil fonctionnent sans rôle. Authorize utilise les identités de User,
implémente les contrôles de droits et porte les routes administratives des
comptes, des équipes et des paramètres. Les URL restent inchangées.

À la composition, le serveur fournit à User la résolution du rôle de session
et la protection du dernier administrateur. Les contrôles restent dans la
transaction de l’opération. User ne consulte pas les tables de droits.

HTTP, Params et Store deviennent aussi des crates. Params fournit le catalogue
intégré et accepte le catalogue assemblé au démarrage. Store expose les
notifications d’invalidation auxquelles WebSocket se raccorde.

Le 31 décembre 2026, Harnesses regroupe aussi dans chaque déclaration de moteur
la prise en charge du planificateur, de l’effort élevé et des appels de modèles.
Dispatch applique les règles de routage à ces caractéristiques. Agent reçoit
uniquement la reconnaissance du moteur et l’indicateur du planificateur par
le catalogue injecté. La disponibilité du moteur reste vérifiée séparément.

## Changements de comptes et d’équipes

Le 31 décembre 2026, User fournit deux événements pour préparer les
invalidations des comptes et des appartenances aux équipes. Authorize utilise
les mêmes événements pour les opérations administratives. Agent et Connection
déclarent les tables qu’ils possèdent. Les abonnés ajoutent leurs invalidations
sans effectuer d’écriture. Store envoie une notification transactionnelle et
invalide les caches locaux après validation. Une annulation reste sans effet.

User conserve les préférences comme données typées du profil. Les modules
consommateurs interprètent ces valeurs. Params doit rester indépendant des
contrôles d’installation et des prérequis propres aux services externes.

## Identité de signature pendant une migration

Le 31 décembre 2026, Galaris enregistre le script `back/migrations/signing_key.rs`
dans `after_convergence` avant la validation de la transaction. La migration depuis Python exige une clé déchiffrable
avant toute modification, sans sonder les tables métier. La synchronisation
native lit la clé après l’expansion du schéma. Sur une base vierge, le
jeu de données obligatoire initialise la clé. Une valeur présente
mais illisible interrompt la migration sans remplacement.

Le contrôle final des secrets avant nettoyage du fichier `.env` reste une
commande de déploiement dans `back/migrations/internal_secrets.rs`. La lecture
du fichier Browser reste indépendante des transactions de convergence.
Le moteur DbAdmin ne connaît ni ces secrets ni les modules de Galaris.

Le 31 décembre 2026, Share reprend la requête de l’annuaire des destinataires
utilisée par Connection, Document, Process et Project. La présence dans cet
annuaire ne confère aucun droit. Pour les portraits générés depuis le navigateur,
le serveur adapte Image au contrat de tentative défini par Agent. Agent garde
les contrôles de droits et de version avant chaque admission et avant publication.
Les appels au fournisseur restent postérieurs à la validation de la transaction.
