# Dépendances des modules de Galaris — 31 décembre 2026

## Suivi du 1er janvier 2027 — Cinq nouvelles crates

Core compte 19 crates sur 19 modules, App 12 sur 43 et Bridge 4 sur 36.
Les nouvelles crates Dispatch, Plugin, Documentation, Affine et Samba ne
dépendent directement d’aucun autre module App ou Bridge.

Le relevé statique des références Rust de production entre App et Bridge,
y compris au sein de chaque couche, passe de 88 à 85 paires réciproques
après extraction. Un nouveau relevé pendant les travaux en parallèle en
compte 84. Il reste un groupe de 42 modules reliés par des cycles directs
ou indirects.
Ce relevé exclut les répertoires de tests et ne mesure pas les échanges
dynamiques entre les gestionnaires raccordés au démarrage.

## Suivi du 1er janvier 2027 — Process et bridges

Les trois bibliothèques supplémentaires sont `app.process`, `bridge.n8n`
et `bridge.nextcloud`. Process est indépendant des bridges et utilise les
contrats de Core, Agent, Share et Signals. n8n implémente les capacités
externes de Process. Le bridge Nextcloud se construit avec Core seul.

## Suivi du 1er janvier 2027 — Découplage des traitements

Incident et Signals rejoignent Agent, Audio, Dashboard et Share parmi les
modules App disposant de leur propre crate. Le serveur raccorde les six
adaptateurs d’Image et les trois de Multimedia. Les liens de production
Harnesses → Orchestration, Skill → Orchestration, LLM → MCP et
Orchestration → Chat ont été retirés. Les tests HTTP assemblent les routes
des domaines concernés pour exercer les mêmes opérations.

Document publie ses changements et ne dépend plus de Goal. Topic passe par
des demandes de projection pour joindre Memory. Contact publie les
remplacements de références à destination de Messenger, Conversation,
Work et Calendar. Ces changements ne suppriment pas les autres cycles
de projection, notamment entre Document et Memory et entre Goal et Memory.

## Suivi du 1er janvier 2027 — Incident, Harnesses et Connection

Incident ne dépend plus des types d’Inference. Harnesses utilise le client
HTTP de LLM pour découvrir les modèles. Deux liens directs vers Inference
disparaissent. Les deux appels restants de Harnesses vers Orchestration
ont été traités dans le suivi ci-dessus.

### Connection — propositions de séparation

- **Tests de connexion** (`diagnostics.rs`). Raccorder les diagnostics au
  montage des routes. Conserver la sélection du compte et les contrôles avant
  et après l’appel dans Connection. Les tests de Console, Contact, File Share,
  Messenger et Mail sont les seuls liens directs de production vers ces cinq
  modules. Calendar possède aussi un lien OAuth.
- **Catalogue des outils** (`refresh.rs` et `refresh/index.rs`). Confier la
  reconstruction de l’index et les embeddings au domaine qui gère les outils.
  Après validation d’une écriture, lui transmettre les agents concernés.
  Conserver le rapport retourné lors d’une actualisation explicite.
- **Calendar** (`calendar_oauth.rs`). Séparer le stockage des autorisations
  de l’échange propre au protocole. Préserver la mise à jour des agendas dans
  la même transaction que le changement d’autorisation.
- **Services, Agent et Share**. Définir les données de configuration dont
  Connection a besoin et raccorder les lectures et contrôles des propriétaires
  au montage du serveur. Garder les validations des droits sous les mêmes
  verrous que les écritures. Services et Connection se référencent dans les
  deux sens. Agent et Share ne dépendent pas de Connection.

## Suivi du 31 décembre — suppression de Realtime

Le serveur assemble les règles WebSocket et Inference gère les notifications
du journal des appels LLM. Le cycle direct Inference ↔ Realtime disparaît.
App compte désormais 41 modules, dont 4 ont leur propre crate et 37 restent
compilés dans le serveur.

## Suivi du 31 décembre — 4 crates App sur 42

Agent, Dashboard et Share ont désormais chacun leur manifeste, comme Audio.
Ces quatre crates dépendent uniquement de Core et de bibliothèques externes.
Le tri topologique des 23 manifestes de modules couvre 52 dépendances locales
en production, 60 avec les tests. Les deux graphes sont acycliques.
Les 38 modules App encore compilés dans le serveur restent hors de ce relevé.
Les requêtes SQL peuvent toujours lire les tables d’autres domaines.

## Suivi du 31 décembre — les 19 crates de Core

Storage, Authorize et WebSocket complètent l’extraction des 19 modules Rust.
Le tri topologique des manifestes donne 39 dépendances internes de production
et 43 en incluant les dépendances de test. Les deux graphes sont acycliques.
Les tests de partage du pool SQL et de notifications des paramètres ne créent
plus les chemins inverses Database → HTTP et Authorize → WebSocket.

La compilation et les tests des bibliothèques isolées couvrent Core sans les
sources App et Bridge. Le démarrage d’un serveur Core autonome reste à vérifier.

## Suivi du 31 décembre — User et Params

User regroupe désormais les comptes et les équipes sur les deux couches.
Le cycle User ↔ Team du relevé initial a disparu. Sur le serveur, Authorize
dépend de User. Le chemin inverse a disparu. User, Params, Store et HTTP
compilent sans le répertoire Authorize. WebSocket raccorde les notifications
de Store. L’interface User utilise encore Authorize pour les droits.

Les valeurs par défaut du planificateur et de l’objectif sont locales au
catalogue de Params. Authorize porte les routes d’administration des paramètres.

## Suivi du 31 décembre — isolation de Nextcloud

Le relevé initial ci-dessous et son CSV décrivent l’état avant cette extraction.
Les nombres de cycles et les listes de fichiers sont donc historiques.

Le relevé initial comptait 95 fichiers mentionnant la marque hors des deux
répertoires du bridge. La même recherche dans les sources, les catalogues
et les tests de `back` et `front` ne trouve plus de mention. Le code du
bridge ne contient plus d’import de module App. Les consommateurs directs
restent Messenger, FileShare et Voice, chacun pour sa capacité. Le serveur
compose les déclarations à la compilation. Voir la [décision 0368](../decisions/0368-module-dependencies.md).

## Bilan avant l’isolation du bridge

La migration reste partielle. Sur 98 modules Rust, 13 ont une crate et 85 restent dans le serveur.
[Le tableau des dépendances cycliques](2026-12-31-dependances-modules.csv) recense 764 liens orientés internes au groupe de 69 modules Rust. Il donne pour chacun les fichiers sources et indique si le lien inverse existe aussi. Les 282 lignes marquées « oui » correspondent à 141 paires réciproques. Une ligne marque un lien participant à un cycle. Le supprimer isolément ne suffit pas toujours à séparer les deux modules.

Les quatre extractions de ce lot sont `core.backup`, `core.database`, `core.outbound_https` et `app.audio`.
Le serveur assemble les déclarations de Team, Storage et Audio et fournit les politiques à Authorize.
La validation de la forme d’une adresse électronique est partagée dans Util. Params dépend encore de User pour d’autres opérations.

### Autonomie et cycles du serveur

Les deux liens directs de Core vers App proviennent de `include_str!` dans `core.params`.
Les fichiers concernés sont `app/conversation/work_command/work-objective-default.md` et
`app/orchestration/work/native_plan/planner-default.md`. Pour conserver les propriétaires actuels,
la composition peut fournir les deux textes à Params. Le démarrage autonome de Core reste à vérifier.

En retirant seulement ces deux liens du graphe pour mesurer leur effet, le groupe de 69 modules se sépare.
Un groupe de 61 modules subsiste côté App et Bridge. Un autre réunit sept modules de Core.
Storage sort du groupe cyclique mais dépend toujours de Params pour la lecture de la limite des ressources.
Les quatre couples de Core qui se référencent directement dans les deux sens sont
Authorize et User, HTTP et Params, Params et User, Team et User.
Il faut également couper les boucles indirectes comme `store → websocket → user → store`.
La liste ci-dessous donne tous les liens internes aux groupes détectés pour retrouver les chemins de retour.

### Accès aux adaptations

Conversation et Goal passent maintenant par Messenger pour les appels directs aux bridges de messagerie instantanée.
L’outil `goal_ask_referrer` permet à l’agent de solliciter un référent humain.
Goal conserve ses règles métier et la validation de la reprise du travail. Le transport des questions externes, la capture des réponses et le suivi de livraison passent par Messenger. Le code de Goal lit encore certaines tables de Messenger dans les requêtes de corrélation.
Le bridge Nextcloud gère la signalisation vocale, les sessions OCS, les curseurs de réception et ses libellés de messagerie. Les identifiants persistés des messages et des comptes ont été conservés.
Les appels à Mail, OpenAI, Matrix, Nextcloud et Calendar demandent une analyse par capacité.
Les appels entre bridges, notamment Rig vers OpenAI et OpenRouter vers SystemOne, sont aussi à examiner.
La section sur les points d’appel des bridges identifie les fichiers pour chaque consommateur.

### Interface

Le point d’entrée et le câblage des contributions applicatives se trouvent à la racine de `front/`.
Authorize reçoit la session et les composants de profil. Les types des jetons sont définis dans API.
Le groupe de dix modules lié indirectement par la composition a été séparé en injectant les services de comptes et de pièces jointes, le panneau des tâches et la vue de messagerie. Les imports directs et les chemins statiques via la composition sont désormais acycliques.
La compilation des types de Core et la lecture de ses trois catalogues ont été vérifiées sans App ni Bridge.
Ce contrôle ne démontre ni le démarrage autonome complet ni l’absence de cycles à travers les callbacks.

## Méthode et limites

État du chantier [0368](../decisions/0368-module-dependencies.md). Relevé statique des sources de production. Les références Rust qualifiées, les imports groupés, les inclusions de fichiers et les renvois vers Prompts et Turns complètent la carte du projet. Côté Vue, les chemins applicatifs détectés dans la composition et les motifs de découverte de core complètent les imports de la carte. Les alias, les macros et les liaisons dynamiques peuvent masquer des liens. Les tests sont hors du graphe.

## Crates Rust

- **core** · 12/20 avec manifeste. À extraire — core.authorize, core.http, core.params, core.storage, core.store, core.team, core.user, core.websocket
- **app** · 1/42 avec manifeste. À extraire — app.agent, app.browser, app.calendar, app.chat, app.code, app.code_server, app.connection, app.console, app.contact, app.conversation, app.dashboard, app.dataset, app.dispatch, app.document, app.documentation, app.dream, app.file_share, app.goal, app.harnesses, app.image, app.incident, app.inference, app.lab, app.llm, app.mcp, app.memory, app.messenger, app.multimedia, app.onboarding, app.orchestration, app.plugin, app.process, app.project, app.realtime, app.services, app.share, app.signals, app.skill, app.topic, app.voice, app.work
- **bridge** · 0/36 avec manifeste. À extraire — bridge.affine, bridge.anthropic, bridge.azure_speech, bridge.calendar, bridge.cerebras, bridge.claude_agent, bridge.cohere, bridge.deepseek, bridge.elevenlabs, bridge.fireworks, bridge.google, bridge.groq, bridge.huggingface, bridge.mail, bridge.mammouth, bridge.matrix, bridge.mistral, bridge.models_dev, bridge.n8n, bridge.nextcloud, bridge.nvidia, bridge.ollama, bridge.one_bot, bridge.openai, bridge.openai_messages, bridge.openrouter, bridge.perplexity, bridge.rig, bridge.samba, bridge.sunoapi, bridge.systemone, bridge.telegram, bridge.together, bridge.vscode, bridge.whatsapp, bridge.xai
- **plugins** · 0/0 avec manifeste. Aucun module à extraire.

Les répertoires sans mod.rs ne sont pas comptés comme modules Rust. back/plugins/sample est vide dans ce checkout.

## Backend

972 liens détectés. Groupes de modules mutuellement accessibles — 1.

### Groupe de 69 modules

- `app.agent` → app.connection, app.console, app.dispatch, app.document, app.file_share, app.harnesses, app.image, app.llm, app.memory, app.process, app.services, app.skill, core.authorize, core.http, core.params, core.storage, core.store, core.team, core.user
- `app.browser` → app.agent, app.connection, app.file_share, app.inference, app.messenger, app.services, app.signals, app.work, core.authorize, core.http, core.params, core.storage, core.user
- `app.calendar` → app.agent, app.connection, app.contact, app.inference, app.memory, app.orchestration, app.process, app.services, app.signals, app.work, bridge.calendar, core.authorize, core.http, core.store, core.user, core.websocket
- `app.chat` → app.agent, app.code, app.connection, app.conversation, app.dispatch, app.document, app.dream, app.file_share, app.goal, app.harnesses, app.inference, app.llm, app.messenger, app.orchestration, app.process, app.project, app.services, app.signals, app.topic, app.voice, app.work, bridge.mail, bridge.openai, core.authorize, core.http, core.params, core.storage, core.user, core.websocket
- `app.code` → app.code_server, app.console, app.conversation, app.file_share, app.inference, app.messenger, app.services, app.signals, core.authorize, core.http, core.user, core.websocket
- `app.code_server` → app.connection, app.console, bridge.vscode, core.http, core.user
- `app.connection` → app.agent, app.calendar, app.console, app.contact, app.file_share, app.inference, app.messenger, app.services, bridge.calendar, bridge.mail, core.authorize, core.http, core.store, core.user, core.websocket
- `app.console` → app.connection, app.inference, app.services, core.authorize, core.http, core.store, core.user
- `app.contact` → app.agent, app.calendar, app.connection, app.conversation, app.inference, app.memory, app.messenger, app.orchestration, app.services, app.work, bridge.calendar, core.authorize, core.http, core.params, core.store, core.user, core.websocket
- `app.conversation` → app.agent, app.code, app.console, app.contact, app.dispatch, app.document, app.dream, app.file_share, app.harnesses, app.incident, app.inference, app.llm, app.mcp, app.memory, app.messenger, app.orchestration, app.process, app.services, app.signals, app.topic, app.work, bridge.mail, bridge.openai_messages, core.authorize, core.http, core.params, core.storage, core.user, core.websocket
- `app.dispatch` → app.inference
- `app.document` → app.agent, app.browser, app.connection, app.conversation, app.dream, app.file_share, app.goal, app.image, app.inference, app.memory, app.orchestration, app.plugin, app.process, app.services, app.signals, core.authorize, core.http, core.params, core.storage, core.user, core.websocket
- `app.documentation` → app.inference, app.services
- `app.dream` → app.agent, app.browser, app.contact, app.conversation, app.document, app.file_share, app.image, app.inference, app.memory, app.messenger, app.multimedia, app.orchestration, app.process, app.services, app.signals, app.topic, app.voice, app.work, core.authorize, core.http, core.params, core.storage, core.user, core.websocket
- `app.file_share` → app.agent, app.browser, app.calendar, app.code, app.connection, app.console, app.contact, app.conversation, app.document, app.documentation, app.goal, app.image, app.inference, app.memory, app.messenger, app.orchestration, app.plugin, app.process, app.project, app.services, app.signals, app.skill, app.topic, app.voice, app.work, bridge.affine, bridge.mail, bridge.nextcloud, bridge.samba, core.authorize, core.http, core.params, core.storage, core.user, core.websocket
- `app.goal` → app.agent, app.contact, app.document, app.inference, app.llm, app.memory, app.messenger, app.orchestration, app.process, app.services, app.signals, app.skill, app.work, core.authorize, core.http, core.params, core.user, core.websocket
- `app.harnesses` → app.agent, app.dispatch, app.inference, app.llm, app.mcp, app.orchestration, app.work, bridge.openai_messages, core.authorize, core.http, core.params, core.store, core.user
- `app.image` → app.file_share, app.inference, app.llm, app.work, bridge.fireworks, bridge.google, bridge.huggingface, bridge.mammouth, bridge.openai, bridge.openrouter, core.storage
- `app.incident` → app.inference, core.authorize, core.http, core.params, core.user
- `app.inference` → app.agent, app.contact, app.conversation, app.dream, app.goal, app.harnesses, app.incident, app.lab, app.llm, app.mcp, app.memory, app.messenger, app.orchestration, app.process, app.realtime, app.services, app.signals, app.voice, app.work, bridge.claude_agent, bridge.openai, bridge.rig, bridge.systemone, core.authorize, core.http, core.params, core.storage, core.team, core.user, core.websocket
- `app.lab` → app.agent, app.connection, app.conversation, app.dispatch, app.document, app.harnesses, app.inference, app.llm, app.memory, app.messenger, app.orchestration, app.process, app.services, app.signals, app.skill, app.topic, app.voice, app.work, core.authorize, core.http, core.params, core.user, core.websocket
- `app.llm` → app.agent, app.mcp, app.plugin, app.services, app.signals, bridge.models_dev, bridge.openai, bridge.systemone, core.authorize, core.http, core.params, core.store, core.user
- `app.mcp` → app.agent, app.browser, app.calendar, app.chat, app.code, app.connection, app.console, app.contact, app.conversation, app.document, app.documentation, app.file_share, app.goal, app.inference, app.lab, app.llm, app.memory, app.messenger, app.multimedia, app.orchestration, app.process, app.project, app.services, app.signals, app.skill, app.topic, app.voice, bridge.mail, core.authorize, core.http, core.storage, core.user, core.websocket
- `app.memory` → app.agent, app.contact, app.conversation, app.document, app.documentation, app.dream, app.file_share, app.goal, app.inference, app.llm, app.messenger, app.orchestration, app.process, app.services, app.signals, app.topic, app.work, core.authorize, core.http, core.params, core.storage, core.user, core.websocket
- `app.messenger` → app.agent, app.connection, app.contact, app.conversation, app.dispatch, app.document, app.file_share, app.inference, app.orchestration, app.process, app.services, app.signals, bridge.mail, bridge.matrix, bridge.nextcloud, bridge.one_bot, bridge.telegram, bridge.whatsapp, core.authorize, core.http, core.params, core.storage, core.user, core.websocket
- `app.multimedia` → app.connection, app.document, app.file_share, app.image, app.inference, app.llm, app.mcp, app.memory, app.messenger, app.process, app.services, app.signals, app.work, bridge.elevenlabs, bridge.openrouter, bridge.sunoapi, core.authorize, core.http, core.storage, core.user, core.websocket
- `app.orchestration` → app.agent, app.browser, app.chat, app.connection, app.contact, app.conversation, app.dispatch, app.document, app.dream, app.file_share, app.goal, app.harnesses, app.image, app.incident, app.inference, app.llm, app.mcp, app.memory, app.messenger, app.multimedia, app.process, app.project, app.services, app.signals, app.skill, app.topic, app.work, bridge.claude_agent, bridge.mail, bridge.openai_messages, core.authorize, core.http, core.params, core.storage, core.user, core.websocket
- `app.plugin` → app.services, core.authorize, core.http, core.store, core.user
- `app.process` → app.agent, app.calendar, app.connection, app.contact, app.conversation, app.document, app.file_share, app.goal, app.inference, app.mcp, app.messenger, app.orchestration, app.services, app.signals, app.work, bridge.n8n, core.authorize, core.http, core.params, core.storage, core.user, core.websocket
- `app.project` → app.agent, app.file_share, app.inference, app.orchestration, app.services, app.topic, core.authorize, core.http, core.storage, core.user, core.websocket
- `app.realtime` → app.inference, core.user, core.websocket
- `app.services` → app.agent, app.browser, app.calendar, app.chat, app.connection, app.console, app.conversation, app.dispatch, app.document, app.file_share, app.goal, app.harnesses, app.image, app.incident, app.inference, app.lab, app.mcp, app.memory, app.messenger, app.multimedia, app.orchestration, app.plugin, app.process, app.signals, app.skill, app.topic, app.voice, bridge.mail, core.authorize, core.http, core.params, core.storage, core.store, core.team, core.user, core.websocket
- `app.signals` → app.inference, app.realtime, app.work, core.http, core.store, core.websocket
- `app.skill` → app.agent, app.connection, app.inference, app.orchestration, app.services, core.authorize, core.http, core.params, core.store, core.user
- `app.topic` → app.agent, app.connection, app.conversation, app.document, app.harnesses, app.inference, app.memory, app.messenger, app.services, app.work, core.authorize, core.http, core.user
- `app.voice` → app.agent, app.chat, app.connection, app.conversation, app.inference, app.messenger, app.orchestration, app.services, app.signals, app.topic, bridge.matrix, bridge.nextcloud, bridge.openai, core.authorize, core.http, core.params, core.user, core.websocket
- `app.work` → app.agent, app.conversation, app.document, app.messenger, app.process, app.services, app.signals, core.authorize, core.http, core.user, core.websocket
- `bridge.affine` → app.file_share
- `bridge.calendar` → app.calendar
- `bridge.claude_agent` → app.conversation, app.inference, app.mcp, app.messenger, app.orchestration, app.services, core.storage
- `bridge.elevenlabs` → app.inference, app.llm, app.multimedia, core.http
- `bridge.fireworks` → app.image, app.inference, app.llm
- `bridge.google` → app.image, app.inference, app.llm, core.http
- `bridge.huggingface` → app.image, app.inference, app.llm, core.http
- `bridge.mail` → app.agent, app.connection, app.contact, app.document, app.inference, app.messenger, app.orchestration, app.process, app.services, app.signals, app.work, core.authorize, core.http, core.storage, core.user, core.websocket
- `bridge.mammouth` → app.image, app.inference, app.llm, core.http
- `bridge.matrix` → app.chat, app.conversation, app.inference, app.messenger, app.voice, core.http, core.params
- `bridge.models_dev` → app.llm, core.http
- `bridge.n8n` → app.process, core.authorize, core.http, core.params, core.user
- `bridge.nextcloud` → app.chat, app.connection, app.conversation, app.file_share, app.messenger, app.signals, core.http, core.params
- `bridge.one_bot` → app.connection, app.conversation, app.messenger, app.signals, core.http
- `bridge.openai` → app.image, app.inference, app.llm, app.voice, core.authorize, core.http, core.store, core.user
- `bridge.openai_messages` → app.harnesses, app.inference
- `bridge.openrouter` → app.image, app.inference, app.llm, app.multimedia, bridge.systemone, core.http
- `bridge.rig` → app.inference, app.llm, app.mcp, bridge.openai
- `bridge.samba` → app.file_share, core.storage
- `bridge.sunoapi` → app.inference, app.llm, app.multimedia, core.http
- `bridge.systemone` → app.inference, app.llm, core.http
- `bridge.telegram` → app.connection, app.messenger, core.http
- `bridge.vscode` → app.console, core.http
- `bridge.whatsapp` → app.connection, app.conversation, app.messenger, app.services, core.http, core.params
- `core.authorize` → core.http, core.store, core.user
- `core.http` → core.params
- `core.params` → app.conversation, app.orchestration, core.authorize, core.http, core.store, core.user
- `core.storage` → core.params
- `core.store` → core.websocket
- `core.team` → core.authorize, core.http, core.store, core.user
- `core.user` → core.authorize, core.http, core.params, core.store, core.team
- `core.websocket` → core.authorize, core.http, core.user

### Accès de core à app ou bridge

- core.params → app.conversation — back/core/params/definitions.rs
- core.params → app.orchestration — back/core/params/definitions.rs

### Consommateurs des bridges

Les accès multiples sont à comparer par capacité. Deux gestionnaires de capacités différentes peuvent utiliser le même bridge.

- bridge.affine ← app.file_share
- bridge.calendar ← app.calendar, app.connection, app.contact
- bridge.claude_agent ← app.inference, app.orchestration
- bridge.elevenlabs ← app.multimedia
- bridge.fireworks ← app.image
- bridge.google ← app.image
- bridge.huggingface ← app.image
- bridge.mail ← app.chat, app.connection, app.conversation, app.file_share, app.mcp, app.messenger, app.orchestration, app.services
- bridge.mammouth ← app.image
- bridge.matrix ← app.messenger, app.voice
- bridge.models_dev ← app.llm
- bridge.n8n ← app.process
- bridge.nextcloud ← app.file_share, app.messenger, app.voice
- bridge.one_bot ← app.messenger
- bridge.openai ← app.chat, app.image, app.inference, app.llm, app.voice, bridge.rig
- bridge.openai_messages ← app.conversation, app.harnesses, app.orchestration
- bridge.openrouter ← app.image, app.multimedia
- bridge.rig ← app.inference
- bridge.samba ← app.file_share
- bridge.sunoapi ← app.multimedia
- bridge.systemone ← app.inference, app.llm, bridge.openrouter
- bridge.telegram ← app.messenger
- bridge.vscode ← app.code_server
- bridge.whatsapp ← app.messenger

## Frontend

229 liens détectés. Groupes de modules mutuellement accessibles — 0.

Aucun accès direct de core à app ou bridge détecté.

## Liens de composition du serveur

Les modules qui importent le registre doivent distinguer la déclaration de module des services concrets qui leur sont fournis. Importer le type Module depuis le serveur empêche une extraction directe en bibliothèque.

- app.agent — mod.rs
- app.browser — mod.rs
- app.calendar — mod.rs
- app.chat — mod.rs
- app.code — mod.rs
- app.code_server — mod.rs
- app.connection — mod.rs
- app.console — deployment/legacy.rs, deployment/package.rs, deployment.rs, mod.rs
- app.contact — mod.rs
- app.conversation — mod.rs
- app.dashboard — mod.rs
- app.dataset — mod.rs
- app.document — mod.rs
- app.documentation — mod.rs
- app.dream — mod.rs
- app.file_share — mod.rs
- app.goal — mod.rs
- app.harnesses — mod.rs
- app.image — mod.rs
- app.incident — mod.rs
- app.inference — adapters.rs, audio_transport.rs, call_read/tools.rs, call_reconciliation.rs, contact.rs, decision_execution.rs, embedded_anthropic/gateway.rs, embedded_anthropic/wire.rs, embedded_anthropic.rs, facade/retry.rs, mod.rs, model_admission/decision.rs, model_admission/direct.rs, model_admission/specialist/transcript.rs, model_admission/specialist.rs, model_admission/work.rs, model_admission.rs, probe.rs, process.rs, speech_transport.rs, store/journal/codex_retry.rs, store/journal/decision.rs, store/journal/output_retry.rs, store/journal/profile_fallback.rs, store/journal/tools.rs, store/journal/work_recovery.rs, structured_output.rs, work_calls.rs, worker/arbitration.rs, worker.rs
- app.lab — mod.rs
- app.llm — codex_accounts.rs, mod.rs, profile_admin/catalogue.rs, profile_selection.rs, provider_admin/personal.rs, provider_admin.rs, provider_capacity.rs, provider_catalog.rs, provider_seed.rs, setup_status.rs
- app.mcp — mod.rs
- app.memory — mod.rs
- app.messenger — mod.rs
- app.multimedia — mod.rs
- app.onboarding — mod.rs
- app.orchestration — mod.rs
- app.plugin — mod.rs
- app.process — mod.rs
- app.project — mod.rs
- app.services — administration/deletion.rs, mod.rs
- app.share — mod.rs
- app.skill — mod.rs
- app.topic — mod.rs
- app.voice — mod.rs
- app.work — mod.rs
- bridge.anthropic — mod.rs
- bridge.azure_speech — mod.rs
- bridge.calendar — mod.rs
- bridge.cerebras — mod.rs
- bridge.claude_agent — mod.rs
- bridge.cohere — mod.rs
- bridge.deepseek — mod.rs
- bridge.elevenlabs — mod.rs
- bridge.fireworks — mod.rs
- bridge.google — mod.rs
- bridge.groq — mod.rs
- bridge.huggingface — mod.rs
- bridge.mail — mod.rs
- bridge.mammouth — mod.rs
- bridge.matrix — mod.rs
- bridge.mistral — mod.rs
- bridge.models_dev — mod.rs
- bridge.n8n — mod.rs
- bridge.nextcloud — mod.rs
- bridge.nvidia — mod.rs
- bridge.ollama — mod.rs
- bridge.one_bot — mod.rs
- bridge.openai — mod.rs
- bridge.openrouter — mod.rs
- bridge.perplexity — mod.rs
- bridge.rig — mod.rs
- bridge.samba — mod.rs
- bridge.sunoapi — mod.rs
- bridge.systemone — mod.rs
- bridge.telegram — mod.rs
- bridge.together — mod.rs
- bridge.vscode — mod.rs
- bridge.whatsapp — mod.rs
- bridge.xai — mod.rs

## Points d’appel des bridges dans le backend

- bridge.affine ← app.file_share — back/app/file_share/browser/playback.rs, back/app/file_share/connected.rs, back/app/file_share/connected/operations.rs
- bridge.calendar ← app.calendar — back/app/calendar/diagnostics.rs, back/app/calendar/feeds.rs, back/app/calendar/sync.rs, back/app/calendar/sync/progress.rs
- bridge.calendar ← app.connection — back/app/connection/calendar_oauth.rs
- bridge.calendar ← app.contact — back/app/contact/carddav.rs
- bridge.claude_agent ← app.inference — back/app/inference/embedded_anthropic.rs, back/app/inference/embedded_anthropic/wire.rs
- bridge.claude_agent ← app.orchestration — back/app/orchestration/mod.rs
- bridge.elevenlabs ← app.multimedia — back/app/multimedia/provider.rs
- bridge.fireworks ← app.image — back/app/image/native.rs
- bridge.google ← app.image — back/app/image/dimensions.rs, back/app/image/native.rs
- bridge.huggingface ← app.image — back/app/image/native.rs
- bridge.mail ← app.chat — back/app/chat/interaction_router/answer.rs
- bridge.mail ← app.connection — back/app/connection/diagnostics.rs
- bridge.mail ← app.conversation — back/app/conversation/deep_tools/native/remote.rs
- bridge.mail ← app.file_share — back/app/file_share/catalogue_probe.rs, back/app/file_share/catalogue_resources/preview/providers.rs, back/app/file_share/connected.rs, back/app/file_share/console_browser/mail.rs
- bridge.mail ← app.mcp — back/app/mcp/native.rs, back/app/mcp/native/mail.rs, back/app/mcp/tools/mail.rs
- bridge.mail ← app.messenger — back/app/messenger/diagnostics.rs, back/app/messenger/mail.rs
- bridge.mail ← app.orchestration — back/app/orchestration/tools/mail.rs
- bridge.mail ← app.services — back/app/services/team_directory/approval.rs, back/app/services/team_directory/approval/dispatch.rs, back/app/services/team_directory/approval/principal.rs
- bridge.mammouth ← app.image — back/app/image/native.rs
- bridge.matrix ← app.messenger — back/app/messenger/download.rs, back/app/messenger/external_reply.rs, back/app/messenger/listeners.rs, back/app/messenger/remote.rs
- bridge.models_dev ← app.llm — back/app/llm/provider_pricing.rs, back/app/llm/provider_resources.rs
- bridge.n8n ← app.process — back/app/process/engine_services.rs, back/app/process/external_admission.rs, back/app/process/external_admission/external_inputs.rs, back/app/process/external_cancel.rs, back/app/process/external_dispatch.rs, back/app/process/external_dispatch/files.rs, back/app/process/external_refresh.rs, back/app/process/external_sync.rs, back/app/process/external_worker/monitor.rs, back/app/process/mcp/change/discovery.rs, back/app/process/mod.rs
- bridge.nextcloud ← app.file_share — back/app/file_share/connected.rs
- bridge.nextcloud ← app.messenger — back/app/messenger/archived_accounts.rs, back/app/messenger/download.rs, back/app/messenger/external_reply.rs, back/app/messenger/native_history/talk.rs, back/app/messenger/remote.rs, back/app/messenger/text.rs, back/app/messenger/unread.rs
- bridge.nextcloud ← app.voice — back/app/voice/listeners.rs
- bridge.one_bot ← app.messenger — back/app/messenger/archived_accounts.rs, back/app/messenger/diagnostics.rs, back/app/messenger/directory.rs, back/app/messenger/download.rs, back/app/messenger/external_reply.rs, back/app/messenger/mod.rs
- bridge.openai ← app.chat — back/app/chat/calls/audio.rs, back/app/chat/calls/incoming.rs
- bridge.openai ← app.image — back/app/image/dimensions.rs, back/app/image/native.rs
- bridge.openai ← app.inference — back/app/inference/media.rs, back/app/inference/model_admission.rs
- bridge.openai ← app.llm — back/app/llm/provider_router.rs
- bridge.openai ← app.voice — back/app/voice/browser/profile.rs
- bridge.openai ← bridge.rig — back/bridge/rig/mod.rs
- bridge.openai_messages ← app.conversation — back/app/conversation/execution/external_deep.rs
- bridge.openai_messages ← app.harnesses — back/app/harnesses/external.rs
- bridge.openai_messages ← app.orchestration — back/app/orchestration/work/native_text/external.rs
- bridge.openrouter ← app.image — back/app/image/native.rs
- bridge.openrouter ← app.multimedia — back/app/multimedia/provider.rs
- bridge.rig ← app.inference — back/app/inference/mod.rs
- bridge.samba ← app.file_share — back/app/file_share/browser.rs, back/app/file_share/connected.rs
- bridge.sunoapi ← app.multimedia — back/app/multimedia/provider.rs
- bridge.systemone ← app.inference — back/app/inference/adapters.rs, back/app/inference/decision_execution.rs, back/app/inference/model_admission/decision.rs, back/app/inference/probe.rs
- bridge.systemone ← app.llm — back/app/llm/provider_resources.rs
- bridge.systemone ← bridge.openrouter — back/bridge/openrouter/llm.rs
- bridge.telegram ← app.messenger — back/app/messenger/archived_accounts.rs, back/app/messenger/diagnostics.rs, back/app/messenger/download.rs, back/app/messenger/external_reply.rs, back/app/messenger/listeners.rs
- bridge.vscode ← app.code_server — back/app/code_server/mod.rs
- bridge.whatsapp ← app.messenger — back/app/messenger/archived_accounts.rs, back/app/messenger/download.rs, back/app/messenger/external_reply.rs, back/app/messenger/mod.rs

## Dépendances indirectes via la composition de l’interface

En suivant aussi les imports littéraux à travers les fichiers de front/composition, on retrouve les chemins ci-dessous. Un retour vers le module de départ indique un aller-retour via la composition. Les imports de types et les chargements différés sont inclus. Les globs et les injections à l’exécution restent hors de ce calcul.

Aucun groupe cyclique ni retour au module de départ trouvé sur ces chemins. 44 couples de modules reliés par la composition ont été examinés.

## Références historiques à Nextcloud hors du bridge

Le relevé couvre les fichiers de back et front contenant le nom de la marque, sans distinction de casse, en dehors des dossiers bridge/nextcloud. Il inclut les identifiants persistés, les déclarations, les données, les textes et les tests. Un libellé et un appel de transport ont des effets différents. Les noms propres au protocole comme Talk, HPB et WebDAV peuvent aussi apparaître sans cette chaîne. La recherche ne trouve plus de mention dans Goal ou Conversation.

Les points à traiter concernent notamment la sélection des capacités et des identifiants de connexion, les requêtes d’accès aux fichiers, le rattachement des comptes de messagerie, les schémas de paramètres et les catalogues. Les valeurs enregistrées et les règles d’accès doivent rester compatibles pendant le déplacement des déclarations.

### Tests

- `back/app/chat/tests/inbox_router/mod.rs`
- `back/app/dataset/tests/support/router/postgres/sharing.rs`
- `back/app/dream/tests/media/mod.rs`
- `back/app/file_share/tests/catalogue_resources/preview/mod.rs`
- `back/app/file_share/tests/indexing/mod.rs`
- `back/app/file_share/tests/media/mod.rs`
- `back/app/file_share/tests/tools/mod.rs`
- `back/app/mcp/tests/service_get.rs`
- `back/app/memory/tests/router/browse.rs`
- `back/app/memory/tests/router/chat_media_sources/webdav.rs`
- `back/app/memory/tests/router/dream_sources.rs`
- `back/app/messenger/tests/contact_rebuild/mod.rs`
- `back/app/messenger/tests/download/mod.rs`
- `back/app/messenger/tests/native_history/talk/mod.rs`
- `back/app/messenger/tests/referrer.rs`
- `back/app/messenger/tests/referrer/external.rs`
- `back/app/messenger/tests/router/external_identities.rs`
- `back/app/messenger/tests/router/mod.rs`
- `back/app/messenger/tests/setup_status/mod.rs`
- `back/app/messenger/tests/unread/mod.rs`
- `back/app/multimedia/tests/connected_delivery.rs`
- `back/app/orchestration/tests/work/native_router/claude/writes.rs`
- `back/app/services/tests/administration/mod.rs`
- `back/app/voice/tests/listeners/outgoing/mod.rs`
- `back/core/editorial/tests/unit/fragment/fixtures/corpus.json`
- `back/core/editorial/tests/unit/fragment/fixtures/reference.json`
- `front/app/services/presentation.test.mjs`
- `front/app/work/aiResult.test.mjs`
- `front/browser-tests/chat-home.spec.mjs`
- `front/browser-tests/messaging-network.spec.mjs`
- `front/browser-tests/resource-links.spec.mjs`
- `front/browser-tests/system-services.spec.mjs`
- `front/core/util/resourceUri.test.mjs`

### back/app/connection

- `back/app/connection/messenger_account.rs`
- `back/app/connection/resources.rs`
- `back/app/connection/runtime/protocols.rs`

### back/app/contact

- `back/app/contact/acquisition/decision.rs`
- `back/app/contact/acquisition/detection.rs`
- `back/app/contact/acquisition/detection_cases.json`

### back/app/file_share

- `back/app/file_share/browser.rs`
- `back/app/file_share/browser/playback.rs`
- `back/app/file_share/catalogue_resources/preview/providers.rs`
- `back/app/file_share/connected.rs`
- `back/app/file_share/connected/operations.rs`
- `back/app/file_share/connected_binding.sql`
- `back/app/file_share/discovery.rs`
- `back/app/file_share/live_bindings.sql`
- `back/app/file_share/personal.rs`

### back/app/inference

- `back/app/inference/structured_output/schemas.json`

### back/app/messenger

- `back/app/messenger/agent_archived_attachment.sql`
- `back/app/messenger/archived_accounts.rs`
- `back/app/messenger/catalogue.rs`
- `back/app/messenger/contact_rebuild.rs`
- `back/app/messenger/conversation_evidence.sql`
- `back/app/messenger/diagnostics.rs`
- `back/app/messenger/directory.rs`
- `back/app/messenger/download.rs`
- `back/app/messenger/download.sql`
- `back/app/messenger/external_delivery.rs`
- `back/app/messenger/external_ingress.rs`
- `back/app/messenger/external_ingress/input.rs`
- `back/app/messenger/external_ingress/push.rs`
- `back/app/messenger/external_reply.rs`
- `back/app/messenger/native_history.rs`
- `back/app/messenger/native_history/identities.rs`
- `back/app/messenger/native_history/room_scope.rs`
- `back/app/messenger/native_history/talk.rs`
- `back/app/messenger/native_history/talk/messages.sql`
- `back/app/messenger/remote.rs`
- `back/app/messenger/text.rs`
- `back/app/messenger/unread.rs`

### back/app/services

- `back/app/services/agent_capabilities.rs`
- `back/app/services/assistant_installation.rs`
- `back/app/services/bridge_descriptions.json`
- `back/app/services/definition_update.rs`
- `back/app/services/file_indexing_modes.json`
- `back/app/services/inventory_router/definitions.json`
- `back/app/services/management_read.rs`
- `back/app/services/native_capabilities.rs`

### back/app/voice

- `back/app/voice/listeners.rs`

### back/assets

- `back/assets/service_catalog/index.yaml`
- `back/assets/service_catalog/nextcloud.yaml`
- `back/assets/system_skills/galaris/SKILL.md`

### back/bridge

- `back/bridge/mod.rs`

### back/core/params

- `back/core/params/catalogue.json`
- `back/core/params/definitions.rs`

### back/modules.rs

- `back/modules.rs`

### front/app/index

- `front/app/index/i18n.ts`

### front/app/onboarding

- `front/app/onboarding/i18n.ts`

### front/app/services

- `front/app/services/i18n.ts`

### front/architecture-baseline.json

- `front/architecture-baseline.json`

### front/core/params

- `front/core/params/generatedAccess.ts`
- `front/core/params/i18n.ts`

### front/core/util

- `front/core/util/emoji/awesome.ts`

### front/modules.ts

- `front/modules.ts`
