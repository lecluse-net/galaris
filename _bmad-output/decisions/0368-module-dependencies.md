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

## Interactions humaines et décisions

Cible adoptée le 1er janvier 2027 pour dissocier le dialogue humain, la décision
et l’exécution. Les événements relient les modules dans les deux sens.

1. Pour demander une précision, le modèle appelle un outil de questionnement
   (`ask_question`). Cet outil publie la question et la forme
   de réponse attendue. Orchestration assure son exécution comme pour les
   autres outils. Le domaine qui requiert une autorisation publie directement
   sa demande dans le même circuit.
2. Messenger reçoit la demande, formate et envoie le message, puis publie
   la mise en attente. Work suspend l’exécution concernée. La question et le
   tour à poursuivre sont persistés pour libérer le worker et reprendre après
   un redémarrage sans réémettre la question.
3. Messenger utilise le même mécanisme de questionnement et de rapprochement
   des réponses quel que soit le domaine demandeur. Il prend notamment en
   charge le texte libre, les choix fermés présentés sous forme de boutons
   (dont les autorisations) et les demandes de pièces jointes. Un clic
   identifie la question et le choix. Pour déterminer à quelle question
   répond un message entrant, le cas échéant, Messenger publie une demande
   de décision avec le message, les références des pièces jointes, le contexte
   des interactions en attente et la structure de réponse attendue.
4. Le traitement de cet événement réutilise la capacité de décision à choix
   fermés de `app.inference`. Le résultat est transmis par événement à
   Messenger avec la référence de la demande initiale. Aucun module de
   décision supplémentaire n’est prévu à ce stade.
5. Si une réponse est identifiée, Messenger publie son contenu avec la référence
   de l’interaction, en conservant le texte, le choix ou les références des
   pièces jointes. Work reprend l’exécution correspondante avec cette réponse.
   Un message indépendant suit le parcours conversationnel habituel.
   Pour une autorisation, le domaine responsable vérifie les droits et applique
   la décision humaine avant toute action. Le LLM ne confère aucun droit.
6. Les clarifications du planificateur, Goal, Process et les autorisations
   utilisent le même événement de demande. Messenger adapte la présentation au
   canal. En conversation externe privée, une réponse citée doit provenir du
   compte et du destinataire associés à la question. Un choix numéroté permet
   de répondre sur les canaux textuels. Sans citation, Messenger enregistre le
   message avant de solliciter une décision, puis vérifie que la question et
   le destinataire restent valides. Une réponse ambiguë ou indépendante suit
   le circuit conversationnel ordinaire.
7. Pour Claude embarqué, la suspension clôt le callback après validation de
   la transaction. La nouvelle session retrouve les appels vérifiés et leur
   résultat dans son historique, y compris la réponse à la question.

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

### App et Bridge au 2 janvier 2027

Les 44 modules de `back/app` et les 35 modules de `back/bridge` ont chacun
une bibliothèque dans le workspace Cargo. Le serveur lie les bibliothèques
et conserve la composition des modules. L’extraction reste progressive.
Pour les modules encore partagés, `lib.rs` expose les parties autonomes,
et `mod.rs` assemble dans le serveur les parties qui utilisent encore ses
types, notamment les implémentations des contrats d’exécution.

Les adaptateurs d’images Google, OpenAI et Mammouth utilisent les types de
requête et de dimensions publiés par Image. Les messages Anthropic et les
trames Claude Agent utilisent les erreurs publiées par Inference. Les tests
des protocoles autonomes peuvent aussi s’exécuter depuis leur bibliothèque.

LLM publie les profils, les contrats de gestion et les fonctions de catalogue.
Inference publie les contrats des adaptateurs de texte, de synthèse vocale,
de transcription et le protocole des embeddings. Les bibliothèques des
fournisseurs implémentent ces contrats. Le serveur associe les profils aux
adaptateurs et raccorde OpenRouter à System One et Hugging Face au moteur
d’embeddings. Hugging Face garde la sélection de la route et du protocole.
OpenAI conserve encore côté serveur la gestion des abonnements et le temps réel.

Onboarding assemble son état dans sa bibliothèque. Le serveur lui fournit
les lectures de configuration du chat et de la messagerie. Skill et Services
exposent leurs propres lectures. Messenger publie le type des fichiers reçus
et partage la conversion des fichiers Nextcloud entre historique et polling.
Telegram expose dans sa bibliothèque le décodage entrant, le découpage des
envois et le polling. Le raccordement aux comptes reste côté serveur.

### Process et premiers bridges au 1er janvier 2027

`app.process` utilise Core, Agent, Share et Signals. Les adaptateurs
s’abonnent aux demandes de Process lors de la composition du serveur.
`bridge.n8n` dépend de Process pour les contrats du moteur externe.
`bridge.nextcloud` ne dépend que de Core parmi les modules Galaris.

`app.process_runner` est un module applicatif autonome. Il répond aux demandes
de code et de localisation du runner isolé. Le protocole HTTPS et les reçus
restent dans ce module. Le service d’exécution reste indépendant du serveur.

Process conserve le graphe courant, les transitions et la persistance de ses
propres données. Services prépare chaque appel REST au moment de la demande.
Inference agrège les consommations des exécutions visibles. Conversation associe
les salons aux exécutions. Pour la rétention, Work, Conversation et Lab indiquent
les références protégées dans la transaction en cours. Les réponses aux
événements permettent au moteur de poursuivre sans importer ces domaines.
Les migrations métier restent dans le domaine propriétaire. Ainsi, Document
convertit les contraintes de format dans les définitions de processus, leurs
révisions et les instantanés des exécutions.
Les graphes acceptés utilisent le format v2 et les sélections passent par les
profils de modèles. Le module n’a jamais été publié.

Le serveur lie ces bibliothèques en production. Le banc de tests du
serveur conserve les scénarios qui assemblent plusieurs domaines, les
abonnements et les fixtures partagées. Les tests autonomes s’exécutent
également dans les crates concernées.

Cargo résout les chemins locaux avant le lancement de `build.rs`. Pour une
distribution qui omet un bridge déclaré comme découvert, la construction
Docker retire sa déclaration et son entrée du verrou dans la seule copie de
compilation. Les versions et sommes de contrôle des dépendances du registre
restent verrouillées. Les capacités et les adaptations SQL sont toujours
déterminées par le répertoire du bridge installé.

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

Le 31 décembre 2026, Agent, Dashboard et Share rejoignent Audio dans les
modules App dotés de leur propre crate. Le serveur assemble dans
`back/modules.rs` les contributions de ces trois modules et conserve le
raccordement de l’assistant d’installation à Agent. Chaque module reste
propriétaire de ses déclarations et ne dépend que de Core et de bibliothèques
externes pour compiler.

Le 31 décembre 2026, le serveur reprend dans `back/main.rs` l’assemblage
du registre WebSocket. La suppression de `app.realtime` élimine son cycle
avec `app.inference`. Inference émet les notifications des appels LLM dans
la transaction du journal et fournit la règle qui vérifie les droits du
destinataire au moment de la diffusion. `core.websocket` conserve le
transport et applique les règles reçues au démarrage.

Le 1er janvier 2027, Incident définit ses propres erreurs d’inspection et
Services les traduit à la frontière des appels d’outils. Harnesses interroge
le catalogue des modèles via le client HTTP de LLM. Ces deux changements
suppriment les imports directs d’Inference dans Incident et Harnesses.
Harnesses gère la liste des harnais et leur configuration. Il ne doit rien
lancer ni piloter une exécution, y compris demander l’arrêt d’un travail en pause.
La configuration des connexions appartient à Connection. Le 1er janvier 2027,
le sens des dépendances est fixé de Services vers Connection. Connection définit
les projections du catalogue nécessaires à ses opérations. Le serveur fournit
les implémentations de Services, les définitions d’outils, le transport OAuth
de Calendar et le modèle d’indexation d’Inference. Les tests qui assemblent
plusieurs routeurs utilisent la composition du serveur.

Services conserve la normalisation des schémas et les lectures verrouillées
des services. Connection garde la vérification des titulaires, les paramètres
locaux et la gestion des comptes. Le rafraîchissement demande au catalogue
les outils autorisés après revérification des comptes distants. Connection
indexe le résultat et vérifie que le modèle utilisé est toujours celui configuré
avant de valider les vecteurs.

Le 1er janvier 2027, le serveur utilise la bibliothèque Rust
`galaris-app-connection`. Ses dépendances applicatives se limitent à Agent,
Share et Tools. Le fichier `back/app/connection/server.rs` conserve la
déclaration du module, de ses modèles et de ses privilèges. Le serveur
de test compile les mêmes sources avec les tests d’intégration du module.

## Administration générique des services et des connexions

Le 1er janvier 2027, `app.services` et `app.connection` sont réservés respectivement
à l’administration générique des services et des connexions. Chaque service possède
son propre module. Il y définit et implémente ses outils ainsi que les paramètres
et comportements propres à ses connexions. Par exemple, `app.image` porte
`image_generate` et `app.multimedia` ses propres outils multimédias.

Le 1er janvier 2027, les contrats communs et les catalogues Chat et Work
rejoignent `app.tools`. La composition fournit les déclarations, les réglages
des connexions et les compétences. Le cache reste indexé par agent et par
destination. Une déclaration ne vaut jamais autorisation d’exécution.
`app.messenger` possède les outils Mail et `app.rest` l’outil et le transport
REST. Services sélectionne les comptes et vérifie les autorisations avant de
confier au transport les paramètres et les fichiers autorisés.

Le 1er janvier 2027, Services confie à Messenger la validation des propositions
Mail, leur exécution et la décision de conserver une copie du message envoyé.
Le journal garde le même format. Services revérifie l'autorisation avant et
après les effets externes. Pour Desktop, le serveur relie la route WebSocket
aux contrats de contrôle et d'observation. Chat vérifie la session, l'onglet
et les droits de l'utilisateur. Services conserve la file des demandes du relais.

Le 1er janvier 2027, Goal, Skill, Calendar et Lab définissent les lectures
et les autorisations dont ils ont besoin. Le serveur les relie aux politiques
de Services au démarrage. Chaque contrôle utilise la transaction de l'appelant.
Goal déclare la question au référent et les droits requis pour la rétrospective.
Skill verrouille son compte de gestion. Calendar sélectionne ses comptes et
résout leurs paramètres. Lab distingue l'autorisation de lancer ou poursuivre
une opération de l'enregistrement de son résultat. Services conserve le journal
des approbations et la vérification des politiques communes.

Les deux modules génériques ne dépendent pas des services concrets. Cette séparation
évite de devoir les modifier à chaque ajout d’un outil ou d’un type de connexion.

`app.services` et `app.connection` restent séparés. Une fusion reste possible
si un besoin concret la rend nécessaire.

Le 1er janvier 2027, Goal, Skill, Lab et Calendar restent indépendants les uns
des autres. Pour une rétrospective, Goal vérifie les sources et la période.
MCP transmet les éléments validés à Skill qui vérifie les droits sur la
compétence et conserve la gestion transactionnelle des fichiers. Lab consulte
les codes des compétences partagées via le catalogue fourni par la composition.

Les demandes d’approbation passent par l’événement de questionnement de
Messenger. Le journal conserve la proposition scellée et le droit de décider.
Messenger reçoit la présentation autorisée, choisit la destination privée
admissible et compose les boutons. Le lien avec le message et le message
lui-même sont validés dans la même transaction.

Le diagnostic MCP d’un service ou d’une connexion utilise une demande avec
un répondant unique dans le serveur. L’administration contrôle les droits
avant et après le test. Le test ne modifie ni la disponibilité de la connexion
ni le catalogue enregistré.

Connection confie aussi les diagnostics Calendar, CardDAV, Console, File Share,
Mail et Messenger à des répondants typés. Messenger choisit le transport Mail
selon le titulaire du compte. Une modification de l’autorisation OAuth Calendar
invalide les synchronisations concernées dans la transaction du changement.

La composition du serveur fournit à Services les lecteurs de traces de
Conversation et Voice. Chaque lecteur reçoit le périmètre autorisé et conserve
ses règles de divulgation. Lors de l’écriture du libellé d’un service, Memory
réconcilie les titres dans la même transaction, sans diffusion d’événement
d’administration.

### Disponibilité d’une connexion

Le 1er janvier 2027, le changement de disponibilité d’une connexion existante
est signalé aux domaines consommateurs. Après validation de la
transaction, `app.connection` signale la connexion concernée et son nouvel état
lors d’une activation ou d’une désactivation. Chaque abonné gère les conséquences
pour son domaine.

Créer une connexion, même active, supprimer une connexion, même active, ou
conserver le même état ne produit aucun événement de disponibilité. Les actes
d’administration des services restent également internes au module concerné.

### Accès de Document aux politiques des outils

Le 1er janvier 2027, Document déclare ses outils de révision, de partage,
de graphique, d'affichage et de consultation des analyses. File Share déclare
les outils de fichiers et `dataset_query`. Le catalogue de Services utilise
ces déclarations. Le serveur fournit à Document les contrôles de portée et
de compte dans la transaction de l'appelant. Pour les sources de Process,
la lecture et la consultation des métadonnées restent toutes deux requises.
Tools porte l'état de la demande d'approbation en conversation. Seule la
politique effective décide si cette demande est nécessaire.

### Catalogue des outils d’un service

Le 1er janvier 2027, un signal distinct permet de demander le rafraîchissement
du catalogue d’outils du service concerné. Par exemple, un service distant peut
proposer un nouvel outil alors que les connexions restent actives. Le signal
identifie le service et ne nécessite aucune modification de ses connexions.

## Autonomie de Process après admission

Le 1er janvier 2027, Process cesse de consulter Calendar, Goal et Work
pour confirmer l’origine d’une exécution déjà admise avant son envoi à n8n.
Supprimer l’événement ou l’objectif, ou terminer le travail d’origine, ne
révoque plus cette demande. Process conserve les références d’origine pour
la traçabilité, contrôle ses propres droits et ressources et respecte les
annulations explicites. Work reste consulté lors de l’admission et pour
rattacher une nouvelle attente.

## Événements de déclenchement

Le 1er janvier 2027, Goal émet `goal.cycle_due` pour un cycle prêt à
démarrer et Calendar émet `calendar.trigger_due` pour une échéance.
Le serveur abonne les gestionnaires de lancement via `core.events`.
Chaque abonné utilise la cible configurée pour demander à Process ou à
l’orchestration de Work de créer l’exécution. Le lancement et son reçu
sont enregistrés dans la même transaction. Une reprise retrouve la même
exécution grâce à l’identifiant du cycle ou du déclencheur.

Messenger émet `messenger.response_requested` pour les demandes de réponse
internes et externes, y compris les reprises. Le serveur abonne Conversation
avant la reprise du journal. Conversation prépare le tour et appelle la pile
agentique. Messenger conserve le journal, les identités et les contrôles
de canal. Les abonnés interviennent dans la transaction du message pour que
le reçu et la demande de réponse restent cohérents.

## Capacités du moteur de processus

Le 1er janvier 2027, le moteur Process exprime les opérations externes par
des demandes asynchrones typées. Le serveur abonne les domaines qui réalisent
ces opérations. Messenger reçoit la question et confirme sa livraison.
La réponse humaine reprend ensuite la tentative enregistrée. Conversation
lit les messages et persiste le dossier. Document traite les données et les
pièces jointes. Inference choisit la configuration du modèle et gère
l’appel. Le bridge n8n assure les échanges avec le moteur distant.
Le code s’exécute exclusivement dans le bac à sable indépendant.

Dans `core.events`, une demande avec effet possède un répondant unique pour
éviter de lancer deux opérations. Les notifications existantes conservent
leurs abonnés multiples. Le résultat peut être un reçu de prise en charge.
L’attente d’un humain ou d’un traitement long reste persistée et corrélée à
l’exécution. Une réservation REST rend une opération consommable une fois,
après validation de la transaction. En cas de perte du worker après envoi,
le résultat reste incertain jusqu’à sa réconciliation.

Les contrats de capacité et leurs erreurs appartiennent à Process. Work
résout les liens des activités et Inference indique les appels encore en
cours. File Share interprète les URI et ouvre les flux. Services traduit
les commandes, établit les autorisations REST et compare les comptes
avec le reçu au moment de l’envoi. Les abonnés renvoient des données
au moteur. Le serveur assure leur branchement sans module intermédiaire.

Le 1er janvier 2027, Goal et Calendar utilisent la même admission. Leur clé
d’événement déduplique le lancement. Le moteur conserve le contexte
d’autorisation et suit le run sans relire le producteur. Le module
`app.process_runner` traduit les données de l’activité en requête pour le
bac à sable. Services répond à une demande REST unique pour lier les
comptes ou préparer un envoi. Le bridge n8n déclare son code et ses clés de
configuration, vérifie les identifiants distants et produit le diagnostic.

## Configuration, exécution et événements métier du 1er janvier 2027

Orchestration porte les routes d’arrêt des travaux suspendus d’un agent et
de demande de génération de compétence. Harnesses expose la configuration et
la lecture des blocages. Le serveur lui fournit la disponibilité du moteur.
Il raccorde aussi l’authentification MCP du catalogue de modèles et le
consentement de Chat aux captures d’écran. Image et Multimedia choisissent
leurs fournisseurs à travers leurs propres interfaces. Le serveur enregistre
les adaptations des bridges au démarrage.

Document signale la création, la modification, la suppression, le changement
de partage d’un document ou d’un dossier et le transfert de propriété.
Les notifications PostgreSQL ne contiennent que des références pour les
nouveaux canaux internes. Elles sont livrées après validation et peuvent être
perdues pendant une déconnexion. Memory conserve donc sa reprise périodique.
Les modifications qui attendaient déjà le suivi des objectifs continuent
d’attendre le traitement local après validation, sans le répéter sur les
autres serveurs. Goal reçoit la demande et conserve l’ordre du suivi puis
de l’indexation.

Pour Topic, les lectures et écritures de projection sont confiées à Memory
dans la transaction d’origine. Contact fait intervenir les gestionnaires des
références lors d’une fusion ou d’un oubli. Un échec annule l’opération avec
les changements associés.

Incident et Signals ont chacun leur crate. Les tests de Signals qui nécessitent
plusieurs domaines appartiennent aux tests d’intégration du serveur.

## Dispatch, Plugin, Documentation, Affine et Samba — 1er janvier 2027

Chaque module dispose de sa crate. Dispatch choisit le mode de routage et
Orchestration construit le format de sortie attendu par Inference. Le serveur
raccorde le catalogue de Services à Plugin pour conserver les mêmes règles
de lecture, de compatibilité et de détection des conflits.

Documentation demande à Services si l’index est nécessaire, puis à Inference
le modèle configuré. Ces deux demandes passent par Core Events dans la
transaction de l’indexeur. La clé et la fonction de calcul proviennent du
même modèle pour toute la durée du lot.

Affine et Samba décodent les chemins avec Core Util. Samba décrit les entrées
distantes et vérifie leur identité avant modification. FileShare traduit ces
entrées et déclare les opérations disponibles.

## Console, Work et messageries — 1er janvier 2027

Console renvoie ses propres erreurs de commande et de diagnostic. Les
consommateurs les traduisent à la frontière des outils. Console ne dépend
donc plus des contrats d’Inference.

Conversation définit les rounds visibles. Work définit l’arbre des travaux.
Chat assemble les deux projections pour les panneaux de travaux et de
documents. Le serveur fait de même pour la demande de Process. Pendant
la classification, Conversation attend la mise à jour des travaux liés
dans sa transaction avant de modifier les rounds. Cet ordre conserve
l’ordre de verrouillage.

Pour Telegram, WhatsApp, OneBot, Matrix et Mail, Messenger choisit la
capacité et le serveur raccorde le répondant à la requête Core Events.
Voice possède les demandes d’écoute et d’appel Matrix. Les bridges
transmettent les messages entrants à la façade de Messenger. Une demande
d’envoi conserve son identifiant de livraison et n’a qu’un répondant.
Les preuves de session restent liées au compte d’origine et sont
revérifiées par l’adaptateur dans la transaction du demandeur. Les
fabriques de routes HTTP et les fonctions de démarrage des workers
sont injectées à la composition.

## Browser — 1er janvier 2027

La crate `galaris-app-browser` expose le rendu, la recherche web et les sessions.
Le serveur raccorde ses demandes typées aux domaines concernés. File Share
enregistre chaque partie de capture dans la transaction du reçu, avec le même
identifiant dérivé de l’opération et du numéro de partie. Messenger consulte
les décisions et demande les autorisations dans la transaction qui verrouille
le responsable de l’agent. Browser conserve la politique réseau.

Work fournit la langue de la recherche, les propriétaires encore actifs et
les abonnements aux changements d’état. Browser s’abonne avant de vérifier
les propriétaires et conserve un seul abonnement par Work pour ses onglets.
Le serveur convertit les erreurs de Browser pour les consommateurs d’Inference.

## Catalogue models.dev, Code Server, OpenAI Messages et PDF — 1er janvier 2027

LLM fournit à la crate `galaris-bridge-models-dev` le transport HTTP et les
fonctions de normalisation des ressources. Le bridge conserve le décodage
du catalogue public, la fusion des métadonnées et le cache. La découverte,
la lecture d’un modèle et le calcul des tarifs utilisent la même instance.

Le test HTTP de Code Server utilise directement le client HTTP local pour
vérifier le refus d’une installation sans authentification. Il peut ainsi
s’exécuter sans le transport des fournisseurs d’Inference.

Harnesses transmet les trois délais et les trois limites de taille configurés
au transport OpenAI Messages. Le bridge définit le type de ces paramètres.
Les capacités désactivées et le parallélisme restent dans Harnesses.

File Share demande le nombre de pages et le texte des PDF déjà autorisés via
Core Events. Le serveur raccorde ces demandes à Image, qui garde les outils
de lecture, les emplacements de rendu et l’annulation. File Share distingue
toujours un PDF invalide d’une erreur de lecture.

## Tests intermodules et transport System One — 1er janvier 2027

Les tests de Documentation demandent le modèle par le même événement que
l’indexeur. Le serveur assemble les scénarios qui combinent Dispatch avec
Orchestration et Inference ou Plugin avec Document. Les points d’entrée
des tests gardent leur nom pour les sélections ciblées du lanceur.

Le bridge System One définit le format des questions, des réponses et des
données de consommation échangées avec System One et OpenRouter. Inference
construit les choix à partir des candidats et conserve la provenance du
résultat, y compris pour une réponse textuelle. Pour le catalogue, LLM
fournit le client authentifié, la lecture JSON et la normalisation des modèles.
Le bridge applique les règles du fournisseur pour les modalités et les
serveurs sans catalogue.

## Tests des fournisseurs et du parcours de configuration — 1er janvier 2027

Les tests LLM et Rig sélectionnent les profils, les protocoles et les
fonctions de préparation dans les registres du serveur. Le bridge Azure
Speech vérifie la lecture et le cache des voix. LLM vérifie la configuration
du profil enregistré.

Inference vérifie que le pilote audio utilise le protocole enregistré.
Le bridge Hugging Face vérifie les types concrets et le refus des requêtes
sans jeton. Le serveur raccorde les adresses locales des tests d’embeddings
et assemble le scénario de fournisseur signé qui vérifie aussi Onboarding.

## Lancement de Work depuis Project et accès croisés — 1er janvier 2027

Pour une nouvelle soumission liée à une tâche, Project vérifie les droits sur
la tâche et émet `project.launch_work` si le Work doit démarrer. Orchestration
inscrit la demande dans la file durable existante avec le demandeur et le rôle
sélectionné. La création, le lien et la mise en file utilisent la même transaction.
Le worker ne voit la demande qu’après validation de cette transaction.
Un brouillon en pause et un simple rattachement ne lancent rien.

Project demande séparément le rattachement, le rapport et la vérification des
droits sur les Works cités dans le rapport. Le serveur raccorde chaque demande
à un seul répondant. Les autorisations et les calculs restent chez leur propriétaire.

Console partage le décodage des chemins avec Code et File Share. Avant
l’affichage d’un dépôt, Code demande à Conversation de vérifier le tour courant.
Conversation demande à Topic de verrouiller le sujet avant de verrouiller le tour.
Ces demandes conservent les verrous de la transaction appelante.

## Accès aux tours de Conversation — 1er janvier 2027

Contact, Dream, Memory, Topic et Voice demandent à Conversation les opérations
sur les tours. Lab et File Share lui demandent les données visibles. File Share
conserve les références dans ses reçus et Conversation vérifie les droits sur
les éléments cités. Services sollicite Conversation pour les approbations Deep
et les autorisations en cours.

Le serveur raccorde chaque demande à un seul répondant. Les requêtes qui
empruntent une transaction gardent la connexion et les verrous de l’appelant.
Les décisions sur les droits, la validité du bail et la projection du résultat
restent dans Conversation, y compris pour les demandes d’Inference, de MCP et
d’Orchestration.

## Calendar et projection des objectifs — 2 janvier 2027

Calendar fournit au bridge les conversions entre iCalendar et les événements
Google et Microsoft Graph lors de la construction du fournisseur. Le bridge
garde le transport et la sélection des champs distants. Les tests de transport
utilisent les mêmes conversions via la composition de test du serveur.

Pour la projection des objectifs, le serveur raccorde le contrat de Memory aux
lectures et aux écritures de Goal. Goal conserve les requêtes SQL et les
verrous. Memory conserve le rendu et la réconciliation des projections dans
la transaction appelante, avec la même taille de lot pour les rapports.

### Fusion de Calendar et indépendance de Goal et Memory — 2 janvier 2027

À la demande de l’utilisateur, cette décision remplace le raccordement du
codec décrit ci-dessus. Le sous-module `app.calendar::provider` regroupe le
transport et les protocoles de calendrier. Il utilise directement le codec
iCalendar. Contact réutilise le transport pour CardDAV. Pour vérifier le
contact d’un événement, Calendar émet `calendar.validate_contact`. Le serveur
raccorde Contact sur la connexion de l’appelant.

Goal émet `goal.stage_changes` dans la transaction qui modifie un objectif ou
un cycle. Le serveur raccorde un seul répondant pour inscrire les projections.
En cas de rollback, la mise en file et la notification disparaissent ensemble.
Après validation d’une modification de Document, le serveur transmet les
identifiants concernés à Goal puis réunit les références à projeter.

Goal fournit les lectures des objectifs actifs et des cycles. Memory utilise
les relations fournies par le serveur pour la reconstruction, les liens et
l’indexation dans le même instantané PostgreSQL. Aucun des deux modules
n’importe l’autre.

### Retrait des comptes rendus de cycles de Memory — 2 janvier 2027

Memory conserve une fiche par objectif avec sa description et son suivi.
Les rapports individuels, leurs preuves et leurs verdicts restent dans Goal.
Le contrat de projection ne lit plus les cycles ni les résultats de Work.
Les URI de cycles et les références servant aux rétrospectives restent valides.

Au démarrage de Memory et lors de la reconstruction des sources, les anciennes
projections privées de type `goal_cycle` suivent le chemin d’oubli interne,
une transaction par fiche. Le retrait des liens associés ne modifie ni les
cycles d’origine ni les connaissances acquises séparément.

DbAdmin retire `goal_cycles.memory_item_id`, sa clé étrangère et son index
unique. La fiche de l’objectif reste liée par `goals.memory_item_id`.

### Dépendances d’Inference — 2 janvier 2027

Les contrats des appels physiques restent dans `app.inference`. Le serveur
raccorde les adaptateurs de transport, les preuves des tours et les outils
à ces contrats. Rig conserve le dialogue avec les fournisseurs. Les demandes
métier typées ont chacune un seul répondant. Les domaines propriétaires
vérifient toujours les droits et les baux dans la transaction de l’appelant.
Les notifications restent des événements.

Le serveur raccorde aussi le catalogue LLM à l’authentification des services
et à la gestion des identifiants du fournisseur. Ce raccordement supprime
les chemins indirects qui revenaient à Inference par le catalogue.
Les scénarios qui assemblent plusieurs domaines résident chez les consommateurs.
La recherche de cycles couvre les imports de production et ceux des tests.

### Accès de Memory et Document aux fonctions de Dream — 2 janvier 2027

Pour supprimer les dépendances réciproques avec Dream, le serveur raccorde
deux contrats définis par les consommateurs. Memory reçoit la fonction qui
fournit le fragment SQL de Dream et réévalue les droits à chaque lecture.
Document reçoit les fonctions de rendu des miniatures pour les instantanés,
les pièces jointes et les liens. Il conserve les contrôles d’accès et de
révision avant publication. Les tests utilisent les mêmes raccordements.

### Dépendances d’Orchestration — 2 janvier 2027

Chaque domaine qui sollicite Orchestration déclare dans `execution_port.rs`
les seules signatures et données nécessaires à son parcours. Le serveur
raccorde chaque interface à un fournisseur unique dans `orchestration_bindings.rs`.
Le compilateur vérifie les signatures, les types associés et les durées de vie.
Les appels conservent la transaction de l’appelant et les erreurs du fournisseur.
Les opérations réservées aux tests sont raccordées uniquement dans ce contexte.

La préparation commune des prompts reste dans Orchestration. Les demandeurs
utilisent le contrat `PromptBuilder` déjà employé par Inference. Pour un tour
de conversation, la liaison du profil et la soumission utilisent la même
transaction. Les preuves d’exécution restent interprétées par leur propriétaire.
Le contrôle du graphe couvre les imports directs et groupés, avec et sans tests.

### Dépendances de MCP — 2 janvier 2027

Conversation déclare les opérations MCP qu’elle utilise pour les outils natifs,
les reçus et la présentation des traces. Multimedia demande à MCP de verrouiller
l’identité du titulaire du jeton dans la transaction en cours. Le serveur
raccorde ces contrats dans `mcp_bindings.rs`. MCP conserve la vérification des
droits et des preuves. Les services utilisent leur propre contrat de fournisseur.

Calendar, Chat, Messenger, Project et Skill utilisent des contrats réservés aux
tests pour exercer les implémentations réelles de MCP. Le corpus de documentation
commun aux scénarios réside dans les fixtures partagées du serveur.

### Dépendances de File Share — 2 janvier 2027

File Share déclare dans `providers.rs` les opérations de lecture, de transfert
et d’autorisation dont il a besoin. Le serveur raccorde chaque contrat à son
propriétaire dans `file_bindings.rs`. Les domaines conservent leurs requêtes,
leurs contrôles d’accès et la transaction fournie par l’appelant. File Share
conserve le traitement des URI et la présentation des ressources.

Les tests intégrés de Process accèdent aux fichiers et aux décisions des
autres domaines via `tests/journey_ports.rs`. Le serveur raccorde ces contrats
aux implémentations réelles uniquement pour les tests. Les tests de Skill
dans File Share utilisent le même mécanisme pour leur bibliothèque synthétique.

### Dépendances de Services — 2 janvier 2027

Services déclare dans `providers.rs` les opérations nécessaires au catalogue,
aux délégations et au traitement des approbations. Le serveur les raccorde
aux domaines propriétaires dans `service_bindings.rs`. Les appels conservent
la transaction en cours. Les domaines fournissent leurs schémas et vérifient
les droits sur leurs ressources. Pour la conversion PDF, Image demande à
Services de revérifier l’autorisation et d’enregistrer le reçu dans la
transaction de publication.

Les scénarios intégrés de Services utilisent les implémentations de Calendar, Code,
Conversation, MCP et Messenger par des contrats réservés aux tests.

### Dépendances de Memory, Document, Chat et Inference — 2 janvier 2027

Contact, Calendar et Document déclarent les opérations qu’ils demandent à
Memory. Le serveur raccorde ces contrats dans `file_bindings.rs`. Contact
conserve la suppression des références dans la transaction d’oubli de Memory.
Document demande aussi à Image l’extraction du texte des PDF en transmettant
le signal d’annulation.

Voice demande à Chat la négociation du transport et le traitement audio.
Le serveur adapte le transport aux appels des salons. Voice conserve la
session et son bail. Les tests de Conversation et Messenger assemblent leurs
routes HTTP via la fixture commune du serveur.

Inference déclare les opérations de transport des messages Anthropic et
de reconnaissance des spécialités compatibles. Le serveur raccorde ces
contrats aux bridges dans `inference_bindings.rs`.

### Dépendances de Work, Voice et des tests intégrés — 2 janvier 2027

Pour vérifier une conversation avant un remplacement, Work demande à Messenger
de relire la cible et l’état du canal. Pour réparer un lien, Work demande à
Document de retrouver la création existante. Le serveur raccorde ces contrats
dans `work_bindings.rs`. Work conserve la décision et la transaction.

Voice définit les événements et les paramètres des appels en temps réel.
Le serveur sélectionne le transport OpenAI dans `voice_bindings.rs`.
Les tests de messagerie utilisent les adaptateurs de Messenger et les mêmes
pairs HTTP locaux que les tests des bridges.

Les scénarios de réponse du référent sont hébergés dans les tests de Goal,
qui les compilait déjà. Les exemples de dialogue utilisés par Inference et
Orchestration sont partagés dans `back/tests/backend/fixtures/execution_wire.json`.
Le test de nettoyage de Document accède à la déclaration de Memory par le
contrat de test de Document.

### Dépendances frontend — 2 janvier 2027

Chat et Project utilisent la même feuille de style dans
`front/core/util/conversationBackground.css`. Le test des paramètres de prompts
qui charge les réglages de Harnesses réside dans ce module. Les tests qui
assemblent des domaines et leur composition résident dans `front/composition/tests`.
Cette séparation couvre aussi les chargements par URL relative et les styles
externes des composants Vue.

La composition découvre les types de fournisseurs LLM, le diagnostic des Work
et les choix de paramètres des Services, puis les enregistre auprès des trois
modules. Ces derniers exposent chacun leur contrat et ne chargent plus leur
propre fournisseur par `import.meta.glob`. Le chargement des choix de paramètres
reste différé jusqu’à leur consultation.

## Catalogue initial de LLM — 2 janvier 2027

LLM définit le contrat `InitialCatalog`. Le serveur y associe le profil
OpenRouter, ses huit modèles et les treize sélections du profil initial.
L’action DbAdmin de LLM utilise ce contrat à la création des tables.
Le bridge conserve les données du fournisseur et dépend des types de LLM.
