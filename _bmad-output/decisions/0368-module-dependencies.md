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
