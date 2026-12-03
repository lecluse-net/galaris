<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/flows/process.md">English</a></p>

# Flux des outils et processus

L'inspection native et `file_read` sur l’URI du run partagent l'état opérationnel persisté : activités,
attentes, dernière activité et commandes disponibles. Les runs, leurs variables et leurs
fichiers héritent des droits du processus parent ; la connexion `process`
conserve l'administration globale. Le filtrage précède comptage/pagination et couvre enfants
et métriques. Voir la [décision 0198](../../../../project/decisions/0198-process-run-data-and-files.md).

Le catalogue humain `/processes/catalogue` réunit définitions natives et externes. Les droits,
la recherche, le moteur et l’archivage sont filtrés en SQL avant le comptage et la pagination.
Seule la page demandée reçoit les compteurs et la dernière exécution, sans BPMN ni données
d’exécution. Les runs natifs héritent des droits de la définition ; les runs externes gardent
le périmètre de leurs agents lanceurs. Le compteur de réponses humaines compte les runs actifs
avec une question Process en attente ou une dernière tentative humaine en attente, sans
confondre une ancienne tentative terminée avec une attente courante.

Les [activités humaines](../../dev/native-processes.md) utilisent exclusivement la messagerie.
Process persiste l'attente et appelle un port injecté ; Conversation envoie une interaction
Messenger, retrouve les attentes du participant et interprète ses messages et fichiers.
Le résultat validé et le reçu de réponse sont atomiques ; aucun formulaire Process ne reçoit
de réponse humaine. Voir la [décision 0192](../../../../project/decisions/0192-process-human-interactions-through-messaging.md).

Le moteur natif ajoute le [profil de données v2](../../dev/native-processes.md) :
registre `variables` déclaré sur le processus, partagé par les activités et boucles,
sélections `inputs`/`outputs` autorisées par type d'étape, entrées du processus dérivées du
Début racine, défauts au lancement
et validation des mises à jour partielles avant intégration. Seules les entrées sélectionnées
sont transmises et seules les sorties sélectionnées peuvent être intégrées. Les valeurs
restent dans `process_runs.data`, liées aux fichiers par
`process_run_files`, sans Dataset. Les références de
fichiers passent entre activités sans transfert ; les octets ne sont demandés que pour
une opération explicite via File Sharing. Le profil historique v1 reste interprété tel quel.
Les phases de calcul utilisent le port de runner et un worker Monty neuf. Une activité
Python isolée utilise le superviseur distant via TLS. Galaris associe chaque capacité
MCP/REST déclarée à l'invocation et consigne son intention et son reçu. La qualification
sur une VM dédiée et le runtime `runsc` est suivie dans le plan BPMN.

Un appel d’outil retourne directement une sortie structurée. Les workflows métier, par exemple
ceux gérés dans n8n, utilisent un `ProcessRun` durable afin que l’agent puisse attendre,
reprendre, annuler et analyser sans garder une requête ouverte. La maintenance technique
reste dans son module : le rafraîchissement du catalogue utilise les fonctions Python de
`app.services` et ne crée aucun Process.

Pour ajouter un logiciel tiers, lire le
[guide d'intégration des moteurs externes](../../dev/process-engines.md).
Le registry et les workers acceptent plusieurs moteurs simultanément ;
chaque définition choisit le sien via son Service.

```text
Agent runtime
   → catalogue app.services / toolset MCP
   → outil @mcp_tool
   → app.process (définition + run + événement + job de démarrage)
   → registry d’engine
      ├── bridge.n8n
      ├── moteur BPMN natif Galaris
      └── fake engine de test
   → callback ou refresh périodique
   → transition durable + output/error nettoyé
   → résolution de la tâche d’attente éventuelle
```

Pour une activité d’outil d’un Process natif, le moteur conserve
l’intention et le reçu métier. Rust ouvre le contexte Task avec son bail et
sa tentative dans un seul commit. Le worker revérifie l’état d’arrêt et la
preuve de possession de Process avant de contacter le Service. À la reprise,
un reçu déjà acquis ne relance pas l’outil. Rust l’applique au contexte Task,
clôt la tentative et libère son bail dans la même transaction.

## Découverte par l’agent

Le serveur MCP écarte avant validation les arguments sans effet dans le contexte de
l’appel. Par exemple, le Chat lance `task_run` sans les options de délégation et
`file_create` tire son nom d’une URI de fichier exacte. La portée et l’autorisation
s’appuient sur les arguments applicables. Les paramètres requis, les cibles ambiguës
et les préconditions d’écriture restent validés. Un refus avant l’exécution de l’outil
permet à l’agent de poursuivre. Claude compare les arguments applicables et les valeurs
par défaut lors d’une reprise. Un appel rejeté sans effet peut être soumis de nouveau
sous les droits courants. Dans une tâche Pydantic AI ou Claude, le serveur MCP enregistre
un accusé durable pour les opérations non idempotentes, y compris celles des services
MCP externes. Il le lie à l’agent, à la tâche, à l’outil et à l’identifiant de l’opération.
Il le valide avec la transaction de l’outil lorsqu’il la contrôle, ou dès réception d’une
réponse MCP sans erreur avant de la transmettre au harnais. Après une interruption,
le harnais vérifie l’autorisation de la tentative et consulte l’accusé avant toute inférence.
L’accusé confirme la réponse et permet de poursuivre. Pour vérifier l’état de la ressource,
l’agent utilise une lecture sous ses droits courants. Pour les appels autorisés au point
de passage commun, l’admission de l’envoi est enregistrée dans la transaction qui vérifie
le bail de la tâche et consomme, le cas échéant, l’accord humain. Après remplacement du
bail, le harnais reprend l’appel original dont l’envoi n’a pas été admis. Il réutilise
son identifiant et ses arguments, vérifie l’autorisation courante et retrouve la demande
d’accord existante avant toute nouvelle requête au modèle. Les outils dont l’autorisation se
prépare dans leur domaine suivent leur contrat de reprise propre. Une lecture ou opération idempotente
interrompue peut être relancée. Un effet non idempotent sans preuve reste en suspens et
bloque les écritures. Pendant la tentative,
`file_info` peut consulter les métadonnées de la cible exacte d’un `file_create` incertain
si l’outil est déjà autorisé. Cette lecture ne tient pas lieu de reçu de création.
Lorsqu’un accusé MCP manque, les deux harnais peuvent consulter une preuve fournie par
le connecteur. Pour l’envoi, la réponse et le transfert Mail, le journal d’envoi existant
lie l’opération à son compte. Un envoi déjà confirmé localement suffit. Un envoi incertain
peut être confirmé par le Message-ID dans le dossier Envoyés du même compte. La reprise
revérifie la liaison et les droits, puis restitue un reçu technique. Le chemin normal
d’envoi ajoute cette liaison à l’écriture existante, sans requête SQL ou réseau supplémentaire.
Si un worker s’arrête après la création d’un Document ou d’un Dataset natif, Pydantic AI
et Claude retrouvent le reçu de la première révision par la clé enregistrée avec la ressource.
Les deux harnais comparent les arguments applicables et leurs valeurs par défaut si le modèle
repropose cette création. La clé lie l’agent, la tâche et l’opération MCP. La reprise revérifie
`file_create` et le droit de lecture avant de restituer ce reçu et de rattacher la ressource à la tâche
si nécessaire. Une création introuvable ou inaccessible laisse l’effet incertain.
Si une erreur survient après l’appel de création alors que le worker est actif,
le serveur MCP vérifie le même reçu avant de répondre. Il restitue l’URI vérifiée
et retente le rattachement à la tâche. Si le reçu reste introuvable ou inaccessible,
la création reste en suspens et le harnais empêche une seconde écriture.
La création native et la demande de rattachement sont enregistrées ensemble. Si
le rattachement échoue durablement, le scheduler des tâches reprend la demande
sous les droits courants, y compris après la fin de la tâche. La réparation
conserve l’URI d’origine et respecte les ressources retirées ou remplacées.

Pour un processus natif v2, `process_prepare` conserve les entrées collectées
dans `ConversationRound.process_preparations`, sous le périmètre room/agent/participant.
Une inférence `conversation.process_inputs` propose les valeurs, recherches et questions ;
le contrôleur consulte Memory et les fichiers autorisés avant de demander ce qui manque.
Les types, dates, droits et MIME sont revérifiés sur le contrat courant. Toute entrée
sélectionnée par Début doit être fournie ou avoir un défaut, indépendamment de `nullable`.
Un ProcessRun `waiting` est créé dès que le lancement est demandé, sans job de démarrage ni
activité. La collecte revérifie les réponses existantes selon la définition courante et
expose les entrées manquantes dans l'état opérationnel et les travaux en cours de l'agent.
Le dossier complet libère ce même run vers `queued`, après l'autorisation de lancement et
un dernier contrôle sur la définition courante. La reprise expose le dossier aux messages
suivants ; annulation, changement de sujet et résultat tardif ne le lancent pas.
L'analyse est liée au message canonique et au participant : relecture, contrôle des types et
complément de valeurs dans ce même contexte restent déterministes. Les métadonnées d'une URI
sont mutualisées dans un lot, puis revérifiées à l'appel suivant. Une intention simple déjà
évaluée avec toutes ses valeurs fige l'autorisation sans seconde inférence ; un ajout ou un
changement de paramètres après cette analyse conserve le contrôle final de périmètre.
Voir la [décision 0270](../../../../project/decisions/0270-conversation-process-input-dossiers.md).

Avant un nouveau lancement via `process_start_conversation`, Conversation fige les
invocations demandées dans une autorisation liée au message réellement admis. Le serveur
contrôle processus, paramètres et nombre d'exécutions ; une reprise retrouve le même run.
Cette vérification n'est appelée ni pour une réponse à une activité ni pour une conversation
sans lancement. Elle reçoit la demande originale du dossier et les derniers runs réels
du participant pour résoudre « relance-le ». Une occurrence compte seulement les lancements
identiques demandés dans le message courant, jamais les exécutions historiques.
Voir la [décision 0195](../../../../project/decisions/0195-conversation-process-launch-permissions.md)
pour les limites de l'interprétation assistée et le périmètre des outils concernés.

Le service `process` regroupe les fonctions de découverte, lancement et suivi et les commandes
natives de définition, activités et débogage, sous les droits propres du processus.
Voir le [profil BPMN](../../dev/native-processes.md). L’inventaire du prompt est produit depuis la même
projection que le serveur MCP ; il ne cite donc aucune fonction inactive, incompatible avec le
runtime, désactivée ou retirée du scope de la tâche.

Si `file_list`, `file_read` et `process_start` sont toutes autorisées, le prompt ajoute les
identifiants, libellés et descriptions des seules définitions affectées à l’agent. Jusqu’à dix
définitions, elles sont toutes injectées sans classement sémantique. Au-delà, la demande courante
classe l’ensemble avec le modèle vectoriel multilingue configuré et le prompt reçoit exactement les
dix premières, sans seuil d’exclusion ; une panne ou une absence de modèle utilise un classement
lexical déterministe. La compétence système `galaris` explique ensuite le workflow détaillé. La présence
du package ne vaut jamais autorisation sur une définition : `list_for_agent`, `get_for_agent` et
`start_process` filtrent ou revalident l’affectation durable.

Partage de fichiers liste les définitions sous `galaris://processes/` et les exécutions sous
`galaris://processes/runs/`. Les collections filtrent les droits avant de paginer.
`file_read` prend une URI retournée par le catalogue. Pour une définition native,
l’URI est `galaris://processes/<code>`. Pour un workflow externe, elle conserve la forme
`galaris://process/<workflow-id>`. La lecture fournit le `workflow_id` de lancement.
Le lancement relève de `process_start` en tâche ou de `process_start_conversation` dans le Chat.

Le contrôleur conversationnel utilise la même projection avec son lanceur spécialisé
`process_start_conversation`. Le catalogue est donc injecté lorsque `file_list`, `file_read`
et ce lanceur sont effectivement visibles. Le lanceur spécialisé force l’exécution asynchrone,
lie le run au round et confie sa notification terminale au lien durable de conversation.
Un Process affecté qui correspond à l’action demandée a une priorité absolue sur la création ou
l’amendement d’une tâche. Lorsque plus de dix définitions sont affectées et qu’un doute subsiste sur
la projection, le modèle consulte `file_list` et `file_read` avant d’utiliser une tâche.

Dans l'interface Chat, la liste latérale des exécutions ne parcourt pas tous les runs historiques
de la room. Elle part du plus ancien message actuellement chargé, résout les rounds visibles, puis
réunit leurs `ConversationProcessLink` et les runs liés à l'arbre de tâches issu de ces rounds.

Les feuilles planifiées gardent les opérations de lancement et d’analyse. Quand le plan
sélectionne `process_start`, il inclut `file_list` et `file_read` pour retrouver le processus.
Les fonctions sélectionnées par le planner sont disponibles immédiatement. Les autres fonctions autorisées restent dans le toolset interne
avec `defer_loading` et deviennent accessibles via `search_tools`. La projection MCP commune
continue d’appliquer les désactivations de fonctions et les contraintes du runtime avant cette
découverte.

Le planner reçoit toujours le manifeste exhaustif des noms. `app.services.catalog` dérive sa version
depuis le même serveur MCP effectif. `app.services.tool_search_service` enrichit ce manifeste par une
recherche hybride FTS + pgvector sur des métadonnées publiques bornées. Les embeddings sont
mutualisés par empreinte de définition, jamais par agent ; à chaque requête, les empreintes
candidates proviennent exclusivement du catalogue effectif de l’agent, du runtime et de la tâche.
Une fiche vectorielle périmée ne confère donc aucun droit. Sans modèle vectoriel ou en cas de
panne sémantique, la recherche devient lexicale ; le manifeste exhaustif reste disponible.

Les mutations de connexion et de paramètres déclenchent une réconciliation ciblée des
catalogues concernés. Une simple modification d’autorisation est persistée et résolue sans
nouvelle découverte distante ; la recherche réconcilie les définitions nouvellement visibles.
L’index conserve des définitions, pas des droits : le catalogue effectif et ses permissions
sont recalculés à la découverte et revérifiés à l’appel.

Le bouton **Actualiser les outils** de l’écran Connexions lance la réconciliation administrative
complète. Une seule opération :

1. crée les connexions internes intégrées encore manquantes ;
2. reconstruit le catalogue effectif de chaque agent et interroge à nouveau ses serveurs MCP ;
3. réindexe les définitions publiques et recalcule leurs embeddings ;
4. supprime les fiches qui ne sont plus observées uniquement si tous les agents et toutes les
   sources ont répondu.

Une source distante indisponible rend le résultat partiel et interdit donc l’élagage global. Les
fiches historiques peuvent rester stockées, mais elles demeurent inéligibles tant que leur
empreinte n’appartient pas au catalogue effectif courant. L’ancien endpoint
`POST /connections/sync-integrated` est un alias déprécié ; le contrat courant est
`POST /connections/refresh-tools`.

Chaque agent reçoit une connexion `process` active avec la portée `personal`. Les fonctions
`process_admin_*` vérifient la portée de la connexion à chaque appel. Les portées `team` et `all`
nécessitent une délégation explicite. La découverte et la synchronisation des moteurs, ainsi que
l’association d’un workflow externe, exigent `all`.

Les outils `chat_round_get` et `voice_turn_get` du service Chat exigent une autorisation
explicite et la portée de gestion déléguée sur Services. Ils inspectent l’état durable, la trace
d’exécution et les appels LLM d’un tour textuel ou vocal complet dans cette portée.

La frontière commune des outils retire les clés inconnues d’un schéma fermé avant validation
et autorisation. Elle ajoute un avis `galaris.tool-arguments/v1` sans modifier la sortie métier
ni les objets imbriqués. Les arguments obligatoires et valeurs invalides restent bloquants ;
le consentement humain porte sur l’appel corrigé. Voir
[0164](../../../../project/decisions/0164-tolerant-tool-arguments.md).

## Démarrage

1. L’outil valide ses arguments et les droits de l’appelant ; les secrets du moteur
   sont résolus côté serveur par le bridge, sans être rendus au modèle.
2. `app.process` vérifie la définition et construit un snapshot de lancement.
3. Une clé explicite d’idempotence ou une empreinte de contenu empêche les doublons dans la
   fenêtre configurée.
4. Le run `queued` et son `ProcessStartJob` sont écrits avant l’appel distant.
5. Le worker démarre l’engine avec un `correlation_id` et un callback token propres au run.

Lorsqu’un accord est nécessaire, Services réserve son exécution différée dans
PostgreSQL. La réponse immédiate de l’outil ne clôt pas l’accord. Avant
l’effet, Rust relit sous verrou le permis, son responsable, la fonction
de la connexion, ainsi que l’objectif et la pause de la tâche liée.
Si les paramètres ont changé depuis la préparation, le worker relit la
configuration avant toute exécution. Seul un changement de la configuration
signée invalide l’accord, pas un changement de libellé du Service.
Les questions d’accord et les réveils sont traités sous bail. Un worker
dont le bail a expiré ne peut plus acquitter la livraison ni modifier
le travail repris par un autre.
Rust conserve le reçu chiffré, distingue une exécution sans résultat connu
d’un échec confirmé et empêche un second résultat de remplacer le premier.

## Progression et fin

Un processus de travail supervisé distinct de l'API exécute les jobs et les
rafraîchissements périodiques. Le canal Unix privé remonte les notifications
à l'API qui applique les règles de visibilité WebSocket. La lecture HTTP ou
MCP utilise l'état déjà persisté.

Un engine renvoie un snapshot par callback ou par `refresh_run`. Chaque événement est ajouté
à `process_run_events`, puis la transition est validée par la matrice commune. Les payloads,
sorties et erreurs passent par le sanitizer et sa limite de taille.

Les états `success`, `error` et `cancelled` sont terminaux. Un callback tardif est journalisé
mais ne rouvre pas le run. Un `event_id` externe rend la redelivery idempotente. Lorsqu’une
tâche attend le process, seule l’entrée dans un état terminal résout cette attente.
La garde précède toute mutation du résultat, y compris pour un nouveau callback portant
le même statut terminal. Un rafraîchissement recharge l'état sous verrou après l'appel réseau.

## Corrélation des appels LLM et Agent

Un Process qui appelle directement les gateways LLM OpenAI Chat Completions, OpenAI Responses ou
Anthropic doit identifier son `ProcessRun`. Le contrat accepte, par ordre d'autorité :

1. le UUID canonique dans `X-Galaris-Process-Run-Id` ou `galaris_process_run_id` ;
2. le couple externe `galaris_workflow_id` + `galaris_engine_run_id`, résolu par `app.process`
   sous le scope Agent de l'appelant ;
3. le `process_run_id` figé dans les données de la tâche lorsque le Process a déclenché un appel
   d'Agent et que les appels LLM bas niveau proviennent ensuite de cette tâche.

Chaque appel direct porte `purpose=process.exec` et une FK `LLMCall.process_run_id`. Un appel LLM
appartenant à la tâche déclenchée par le Process conserve cumulativement sa tâche, sa tentative et son
ProcessRun ; son purpose reste alors `agent.exec`, car la tâche possède l'inférence tandis que le
ProcessRun en exprime la provenance. Le service LLM redérive le ProcessRun depuis la tâche pour le
harnais interne comme pour les runtimes externes et refuse un identifiant explicite divergent.

Avant de contacter le provider, les routes API vérifient que le ProcessRun appartient au scope
Agent du token et ajoutent l'événement d'observation `llm.called` ou `agent.called`. Le service de
persistance vérifie de nouveau l'existence du ProcessRun et sa cohérence avec l'Agent. Les détails
du run listent ensuite tous les `LLMCall` portant ce `process_run_id`.

## Projection vers Memory

Dream exécute `memory.project_process` sans LLM et hors du chemin d'exécution. Une définition
affectée devient une mémoire privée et source-managed. Seule la sortie assainie d'un
run `success` est conservée en mémoire : l'entrée, le snapshot brut, les erreurs et secrets
ne sont jamais projetés. La sortie est de nouveau filtrée puis bornée à 12 000 caractères.

Le résultat porte un lien `result_of` vers sa définition. La projection conserve les 20 dernières
réussites par agent et processus; les plus anciennes sont oubliées sans toucher aux `ProcessRun`
canoniques. Les suppressions et réaffectations sont réconciliées par les reçus Dream idempotents.

## Annulation

- Un run encore `queued` peut être annulé localement avec son job de départ.
- Un run distant passe par `cancelling`, puis attend la confirmation `cancelled`, `success` ou
  `error` de l’engine.
- Une nouvelle demande sur un état terminal retourne l’état existant.

Les runs `cancelling` restent dans le polling, y compris après une erreur réseau lors
de la demande d'annulation. Toute sortie terminale résout son éventuelle tâche d'attente.
Le marqueur durable `await_resolved_at` n'est écrit qu'après cette résolution et le fan-in
du parent. Un callback dupliqué, un refresh ou le passage périodique reprend une résolution
interrompue sans modifier le résultat terminal ni réexécuter le Process.

## Déclencheurs de calendrier

Le bridge Calendar enregistre dans une transaction le curseur et tous les reçus découverts.
Chaque reçu contient un snapshot chiffré de l'action et utilise un lease récupérable pour
son dispatch. Chaque échéance utilise une clé d’idempotence stable et admet le processus choisi
ou une tâche si l’événement n’a pas de processus. Les outils agenda prennent le `process_code`
pour programmer un processus natif. Le serveur résout ce code dans les processus accessibles à
l’agent et conserve la référence interne. La reprise utilise les reçus locaux. Voir l’ADR 0067
pour les limites de reprise historiques et le [flux Agenda](calendar.md) pour l’admission et le suivi.

## Fichiers

Les entrées fichier d'un process sont des URI canoniques `app.file_share` et peuvent donc venir de
la console, de Nextcloud, de Mail, de Messenger, de HTTPS ou d'un autre provider
autorisé. Le snapshot conserve cette URI et le vrai nom fourni par les métadonnées source. Le
bridge reçoit une URL de téléchargement temporaire rattachée au run ; lors de son appel, Galaris
matérialise la ressource de manière bornée et la supprime après la réponse. Il ne reçoit ni secret
provider ni chemin arbitraire de l’hôte, et aucune copie locale préalable n'est requise. Voir
[Médias et ressources](media-resources.md).

Les opérations immédiates de `app.file_share` manipulent des URI canoniques et streament avec une
taille et un timeout bornés. Elles ne créent pas artificiellement un `ProcessRun`. Un provider qui
expose une conversion, un export ou un transfert réellement asynchrone doit en revanche créer un
Process durable, rendre sa référence de résultat comme URI après succès et conserver les mêmes
règles d'idempotence, d'annulation et d'état terminal que les autres engines.

## Points d’entrée à lire

- Contrats d’engine : `back/app/process/engine.py` et `registry.py`.
- Persistance et matrice : `back/app/process/models.py`, `process_service.py`.
- Outils : `back/app/process/mcp.py` et `back/app/services/mcp_loader.py`.
- Adaptateur n8n : `back/bridge/n8n/`.
## Preuve d'arrêt pour un remplacement

Le propriétaire Process enregistre un bloqueur et un coordinateur auprès du propriétaire
Tâche. `coordinate_replacement` demande l'arrêt des runs du périmètre admis et relit ceux
en cours d'annulation. Un échec ne dispense pas de tenter l'arrêt des autres runs.
Un terminal logique avec `remote_may_continue=true` bloque toujours le successeur.
La lecture `refresh_run(..., confirm_terminal_stop=True)` peut confirmer tardivement le
terminal physique du run exact, sans changer son état logique ni sa sortie immuable et sans
relancer l'effet. Absence de référence distante, erreur réseau ou réponse non terminale
conserve l'incertitude. Le reçu d'observation est conservé par Process.
Voir [0170](../../../../project/decisions/0170-execution-scope-and-durable-controls.md).
