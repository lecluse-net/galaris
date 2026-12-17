# Façade d’exécution agentique

Statut `in-progress` · Moteur Rust en cours de qualification depuis le 15 décembre 2026.

**Premier critère de réception.** Depuis Work puis Conversation, lancer la même demande,
observer une attente d’accord, répondre, se reconnecter et retrouver le résultat.
Une seule modification doit être constatée dans le domaine cible, même après un doublon
de commande ou une coupure. Le test doit pouvoir piloter ce parcours par les mêmes
opérations Rust que l’application, sans connaître le SDK, les tables ou le worker.

## Périmètre du moteur

La v1 décrit la cible interne du moteur. La migration se fait par parcours.
Les contrats HTTP et WebSocket des clients existants restent stables. Un format
admis par le schéma peut dépasser les capacités d’un adaptateur. Celui-ci doit
alors refuser explicitement la demande avant tout effet.

La [façade Rust](../../back/app/agent/execution/mod.rs) expose le contrat. La composition du serveur lui
fournit les ports d’inférence, d’outils et de persistance. Work et Conversation
restent responsables de l’admission métier, de la préparation du contexte, de la
fraîcheur de la demande, de l’application du résultat et de sa livraison. Le Dispatcher
et le Planner interviennent en amont si nécessaire. Une feuille de plan est une demande
indépendante. Le harnais ne décide ni de la route ni du modèle.

Le code offre déjà les [types de sortie](../../back/app/harness/contracts.rs),
les [producteurs et séquences](../../back/app/harness/events.rs), la
[validation de l’inférence](../../back/app/harness/inference.rs) et le
[journal durable](../../back/app/llm/store.rs). Les admissions
[Work](../../back/app/work/execution.rs) et
[Conversation](../../back/app/conversation/execution.rs) associent chacune leur preuve
et leur transaction. Conserver cette atomicité pendant la migration. Un commit de domaine
qui échoue ne doit laisser aucun appel exécutable. La façade masquera ces différences
aux consommateurs sans créer de deuxième ordonnanceur.

Dans le cadre des décisions [0335](../decisions/0335-unified-rust-agent-inference.md)
et [0337](../decisions/0337-retire-managed-harnesses.md), `app.harness` garde
la validation des flux techniques et `app.harnesses` la sélection des cibles
externes. Le contrat exposé à l’application appartient à `app.agent`.
Les harnais managés retirés restent exclus.

## Contrat v1

Les noms du SDK, le stockage, les baux et le transport restent privés.

- Le [schéma JSON v1](agent-execution-v1/schema.json) décrit les champs et unions
  de chaque requête et réponse. Les objets sont fermés, sauf les données métier
  explicitement libres. Les invariants entre plusieurs messages sont décrits ici.
- Les [quatre dialogues complets](agent-execution-v1/examples.json) montrent les
  données échangées dans l’ordre. `approval` suit un renommage avec accord et
  reconnexion. `standalone` suit une extraction structurée puis une commande périmée.
  `work` et `conversation` ajoutent deux parcours d’orchestration avec Dispatcher.
- Le [contrôle de contrat](agent-execution-v1/check.cjs) vérifie les exemples
  et des formats invalides. La qualification du moteur nécessite aussi les tests Rust.

La [décision 0340](../decisions/0340-agent-execution-journal.md) décrit le périmètre
implémenté. Le chemin direct prend en charge les inférences sans outils et le
harnais interne versionné. Work et Conversation lient le profil à la transaction
de leur domaine, y compris pour Claude, les endpoints OpenAI Messages gérés,
Deep, les images reçues et les tours issus des messageries externes. Le protocole
de pilotage en direct de Deep reste propre à Conversation.

Process, Goal, Lab, les traitements de fond et les API HTTP existantes
utilisent des adaptateurs privés de la façade. Ils partagent le journal des
runs. Le domaine d’origine conserve ses droits de lecture et de commande.
Les appels multimédias spécialisés passent par la façade pour réserver et
régler leurs appels physiques. Les médias gardent leur protocole de livraison
et la voix temps réel garde son cycle de session.
Les demandes de clarification créées après la fin d’une inférence
restent gérées par le domaine appelant.

Le [parcours Chromium](../../docs/fr/dev/functional-tests.md) se lance avec
`make tests ARGS=--agent-browser`. Il contrôle la réouverture d’une demande
d’accord dans Chat, la création unique de la tâche autorisée, puis un Work
routé vers `EXEC` et sa notification. Seul le fournisseur du modèle est simulé.
Les tests Rust couvrent séparément les pertes de worker et le chemin `PLAN`.

### 1. Appels et retours

Chaque requête et réponse porte `version: 1`, `type` et `request_id: UUID`.
Chaque réponse reprend le `request_id` de sa requête. Dans les tableaux, `?`
marque un champ facultatif, `[]` une liste. L’absence et la liste vide ont un sens
distinct. `null` n’est admis que dans les valeurs JSON métier qui le prévoient.
Identifiants UUID en minuscules non nuls, révisions et séquences positives à partir
de 1, compteurs entiers de 0 à 2⁵³−1, durées en millisecondes et dates UTC RFC 3339.
Les références opaques ne donnent aucun droit.

| Appel Rust | Champs de requête après l’enveloppe | Succès |
|---|---|---|
| `submit(ctx, Submit)` | Voir §3 | `admission` durable |
| `get(ctx, Get)` | `execution_id` | `snapshot` cohérent |
| `observe(ctx, Observe)` | `execution_id, after?` | Flux de `event` à partir du curseur exclusif |
| `command(ctx, Command)` | `execution_id, expected_revision, action, attempt_id?` | `receipt` |
| `respond(ctx, Respond)` | `execution_id, expected_revision, wait_id, answer` | `receipt` pour l’action `respond` |

Les cinq appels peuvent retourner `error`. L’ouverture d’une observation retourne
un flux ou une erreur. Un flux déjà ouvert peut se terminer sur une erreur de
lecture. Cela ne détermine jamais le résultat de l’exécution. `get` lit un état
déjà produit. Il n’existe pas de deuxième mode d’exécution synchrone.

`ctx` est construit par le serveur. Il lie l’identité authentifiée, la portée,
le propriétaire métier, l’autorité, les références de configuration et la transaction
d’admission si nécessaire. Vérifier les droits à chaque lecture, à la reprise et
avant effet. Ne jamais accepter de preuve d’autorité déclarée dans un prompt ou
dans un corps JSON. Aucune entrée ne reçoit de clé fournisseur, de jeton de
continuation ou de checkpoint natif. Une projection UI doit filtrer les contenus
selon sa propre audience.

### 2. Identités et garanties

| Identité | Ce qu’elle désigne | Quand la changer |
|---|---|---|
| `request_id` | Une demande adressée à la façade. Clé d’idempotence pour les trois écritures. | Nouvelle intention. Réutiliser exactement la même clé et le même contenu après un délai réseau. |
| `execution_id` | Le suivi durable retourné à l’appelant par l’admission. | Nouvelle admission ou rejeu explicite. Stable lors des reprises. |
| `call_id` | Le producteur. Au niveau agent, égal à `execution_id`. Au niveau LLM, un envoi physique. | Chaque nouvel envoi facturable a sa propre identité, même en cas de repli. |
| `attempt_id` | Une tentative d’exécution agentique. | Reprise après clôture de la tentative. Un renouvellement de bail conserve la tentative. |
| `proposal_id` | Une proposition du modèle. | Nouvelle proposition, même avec des arguments identiques. |
| `operation_id` | Une opération concrète sur une cible et un compte donnés. | Conserver en reprise. Changer si la cible ou les arguments changent. |
| `wait_id` | Une seule attente répondable ou automatique. | Nouvelle attente. Jamais réutilisé après résolution. |
| `revision` | Version des décisions et de l’état de contrôle. | Changement d’état, d’attente ou d’action disponible. Les fragments n’invalident pas une commande. |
| `sequence`, `block_id`, `cursor` | Ordre local au producteur, bloc de contenu, position opaque dans la lecture de l’exécution. | Indépendants. Plusieurs fragments ont le même bloc. Le curseur n’est jamais incrémenté par le client. |

La clé d’écriture est unique dans la portée stable du demandeur et du domaine.
Après vérification d’accès, retrouver le reçu **avant** de vérifier la révision.
Comparer l’opération et le contenu initial normalisé, ordre des listes compris.
Même clé et requête identique donnent le même reçu, même après redémarrage.
Même clé et contenu divergent donnent `conflict`. Deux commandes différentes sur
la même révision ne peuvent pas engager deux transitions concurrentes incompatibles.
La décision, la consommation de l’attente et le départ durable associé sont atomiques.
Après purge des données, une clé encore susceptible d’être rejouée doit rester
reconnaissable ou être refusée. La durée de conservation est à fixer avant bascule.

### 3. Entrée `submit`

L’orchestration `agent_run` se place au-dessus des deux niveaux techniques.
Seul ce niveau passe par le Dispatcher. L’appelant fournit `agent_id` et
`origin` (`work` ou `conversation`) avec `content.prompts`. Le serveur vérifie
l’origine contre le contexte authentifié, résout le profil complet, les cibles,
les capacités et les catalogues. Les deux origines passent par le Dispatcher,
y compris pour une décision déterministe sans inférence. Les routes sont bornées
par la politique effective. `plan` est réservé à Work. `end` est réservé à une
conversation autorisant le silence. Une clarification utilise une attente typée.

Dans les modes directs, l’identifiant du modèle est `content.llm.id`. Il n’y a
aucun second sélecteur `llm_id` au sommet. Les identifiants de corrélation
internes ne servent jamais à modifier cette sélection.

| Champ | Type ou choix | Règle |
|---|---|---|
| `level` | `agent_run`, `agent_call` ou `llm_call` | Orchestration, boucle directe ou inférence autonome. |
| `agent_id, origin` | Entier positif, origine vérifiée | Obligatoires et réservés à `agent_run`. |
| `start` | `immediate` ou `prepared` | Une demande préparée n’appelle aucun modèle avant `start`. |
| `purpose` | Texte non blanc, 120 caractères maximum | Finalité traçable, sans pouvoir d’autorisation. |
| `target_ref` | Référence opaque | Obligatoire et réservée à `agent_call`. Désigne la cible de harnais sélectionnée et sa révision. |
| `context_ref?` | Référence opaque | Contexte déjà autorisé, par exemple continuité de session. Valider sa compatibilité avant utilisation. |
| `required_capabilities?` | Liste de codes distincts | Toute capacité indispensable absente entraîne `unsupported`. Aucun changement silencieux de harnais. |
| `content` | `{ llm, prompts, tools, skills }` | Quatre blocs en mode direct. Uniquement `prompts` en `agent_run`. |
| `output` | Union ci-dessous | Forme souhaitée. Récupérer le contenu exploitable même si sa forme est imparfaite. |
| `limits` | Plafonds ci-dessous | Les limites effectives sont les plus restrictives entre le domaine, la configuration et la demande. |
| `fallback?` | Même type que `content.llm` | Modes directs uniquement. Modèle secondaire explicite, sous politique autorisée uniquement. Absent, aucun changement de modèle. |

**Contenu commun**

- `llm = { id, temperature?, top_p?, max_output_tokens?, reasoning_effort? }`.
  Identifiant de modèle configuré entier positif, température de 0 à 2, top_p de
  0 à 1. Effort parmi `none, minimal, low, medium, high, xhigh, max` si supporté.
  L’effort choisi par le Dispatcher reste une décision distincte.
- `prompts[]` ordonné. Chaque bloc porte un discriminant `kind`.
  `system {parts}`, `history {role, author_ref, parts}` avec rôle `user | assistant`,
  `context {source, parts}`, `current {parts}`, `tool_call {proposal}` ou
  `tool_result {proposal_id, parts, is_error}`. Une seule demande courante.
  Chaque résultat d’outil correspond à une proposition antérieure. Préserver la
  chronologie, y compris les messages composés d’une pièce seule.
- `parts[]` non vide. Chaque élément est `{kind: text, text, format}` avec
  `plain | html | markdown`, ou `{kind: resource, resource}`. Une ressource porte
  `{uri, revision?, media_type?}`. Le domaine vérifie l’URI canonique et les droits.
  Les formats acceptés ne changent pas le profil HTML des champs éditoriaux.
- `tools[] = {name, description, arguments_schema, result_schema?}`. Noms uniques.
  `skills[] = {code, revision, instructions}` ou `{code, revision, source}`.
  Le serveur fige la projection autorisée et sa version. Aucun catalogue implicite.
- `limits = {model_calls, tool_calls, parallel_tools?, context_tokens?, output_bytes?,
  duration_ms?, idle_ms?, deadline_at?, cost_usd?}`. Au moins un appel modèle
  autorisable, zéro outil exécutable pour `llm_call`, même avec des définitions
  d’outils. Une reprise conserve les compteurs et l’échéance. Le plafond monétaire
  est une chaîne décimale positive ou nulle, par exemple `"0.025"`.

| `output.kind` | Autres champs |
|---|---|
| `text` | `format: plain / html / markdown` |
| `json` | `name, schema, mode: native / tool / prompted` |
| `registered` | `contract, mode: tool / prompted, context?` pour un contrat versionné connu du serveur |
| `decision` | `questions[]` avec `key, instructions, criteria`. Chaque critère associe une clé autorisée à une description. |
| `media` | `media_type` attendu. La sortie contient des références de ressources. |

Valider les schémas métier localement avant admission, avec résolution de références
bornée et sans chargement réseau. Un format non disponible doit être signalé.
Un HTML mal formé reste du contenu. Réparer sans inventer ni redemander une simple
mise en forme au modèle. Une donnée essentielle manquante bloque seulement l’effet
qui en dépend.

### 4. Réponses immédiates

| `type` | Champs après l’enveloppe | Interprétation |
|---|---|---|
| `admission` | `execution_id, revision, level, state` | État initial `prepared` ou `queued`. Le reçu initial ne garantit aucun départ. |
| `receipt` | `execution_id, revision, action, status, successor_id?` | `accepted` pour une décision enregistrée, `unchanged` si la situation demandée est déjà acquise. `successor_id` obligatoire uniquement pour `replay`. |
| `snapshot` | `execution_id, revision, level, cursor, status, latest?, blocks[], usage` | Vue cohérente au curseur indiqué. `latest` conserve le dernier résultat avec son producteur et sa séquence, même si une tentative suivante est active. |
| `error` | `problem, execution_id?, current_revision?` | Refus ou échec d’un appel à la façade. N’exposer identité et révision que si elles sont lisibles. |
| `event` | `execution_id, revision, cursor, event` | Observation détaillée au §6. |

`status = {state, attempt_id?, actions[], waits[], stop_confirmation?}`.
`actions` indique les commandes actuellement disponibles pour cet appelant.
Les réponses permises sont portées par les attentes. Une indication d’interface
est revérifiée au moment de l’action. `blocks[]` contient les blocs texte courants
`{producer, block_id, format, text, complete}`. Un changement de tentative ne concatène
jamais les réponses de deux tentatives. Les mesures de la vue sont celles de
l’exécution entière au moment de la lecture.

### 5. Commandes, états et interactions

`command(execution_id)` contrôle une exécution. Le contrôle durable d’un Work cible
le Work dans son domaine, même sans exécution en cours. Work bloque les nouveaux
départs du périmètre, relaie pause, reprise ou arrêt aux exécutions concernées
et agrège les reçus. Une reprise ne libère ni une attente d’accord ni une
dépendance non résolue. Annulation, arrêt forcé et réessai restent distincts.
La conclusion d’un appel ne détermine pas à elle seule l’état de l’arbre.

| `command.action` | Quand l’utiliser | Effet attendu |
|---|---|---|
| `start` | `prepared` | Passer en file sous les droits courants. |
| `pause` | `queued, running, waiting` | Fermer les nouveaux départs dès acceptation. Si nécessaire passer par `pausing`, puis `paused`. Conserver toutes les attentes. |
| `resume` | `paused` ou `interrupted` reprenable | Lever la pause ou reprendre au dernier point sûr. Retourner en attente si un autre motif subsiste, sinon en file. |
| `stop` | Tout état non terminal | Fermer les départs, passer si nécessaire par `stopping` puis `cancelled`. La confirmation distante reste distincte. |
| `replay` | Inférence autonome terminale, si autorisée | Créer une autre exécution liée, sous une nouvelle admission. Jamais de rejeu générique d’une mutation agentique. |

L’état `running` a une seule tentative active. `waiting` exige au moins une
attente. `paused` peut cumuler plusieurs attentes. `interrupted` garde un point
de reprise à examiner. Les états `completed, cancelled, failed` sont immuables.
La tentative indiquée par `attempt_id`, si fournie, doit encore être la tentative
visée. Une commande acceptée gagne contre tout départ non encore engagé.
Les effets déjà engagés restent à observer. `stop_confirmation` vaut `requested`,
`confirmed` ou `unknown` lorsque pertinent. Une confirmation absente ou inconnue
ne permet aucun remplacement concurrent dangereux.

| `wait.kind` | Champs en plus de `wait_id` | `respond.answer` |
|---|---|---|
| `approval` | `operation_id, summary, allow_remember, expires_at?` | `{kind: approval, decision: approve / deny, remember?}` |
| `clarification` | `questions[{question_id, text, choices?}], expires_at?` | `{kind: clarification, answers[{question_id, value}]}` |
| `capacity` | Aucun | Réveil par l’ordonnanceur uniquement. |
| `reconciliation` | `operation_id` | Résolution par preuve du connecteur ou du domaine uniquement. |
| `dependency` | Aucun | Réveil par l’événement authentifié du propriétaire uniquement. |

Les identifiants de questions sont uniques. Répondre une seule fois à chaque question
attendue, dans les choix proposés s’ils existent. Un accord est lié côté serveur
à l’opération, au demandeur, au décideur habilité, à la connexion, au compte,
à la cible, aux arguments, à la révision et aux préconditions. Le résumé doit
permettre une décision éclairée sans exposer de secrets. Aucune substitution
d’arguments dans la réponse. `remember` vaut faux par défaut et n’est accepté
à vrai que si la politique le permet. Un accord ne lève aucune pause indépendante.

Une décision après expiration, révocation, remplacement ou arrêt n’engage rien.
Un refus certain est retourné au modèle si la suite est autorisée. Une mutation
sans reçu reste à réconcilier avant tout nouveau départ. Le précontrôle métier,
les clarifications du Dispatcher avant admission, les amendements et remplacements
restent chez l’appelant.

### 6. Événements et sorties

`observe` suit **l’exécution**. Le flux de chaque **producteur** contient zéro à
plusieurs messages, puis une conclusion unique. Les changements d’état sont des
notifications de contrôle hors de ce flux. Une attente peut donc clore une tentative
sans fermer l’observation. Un appel préparé ou annulé avant départ n’invente aucun
résultat de modèle. Le suivi se termine après publication de l’état terminal et
des conclusions acquises. Un abonné tardif peut les relire.

| `event.kind` | Champs | Sens |
|---|---|---|
| `message` | `producer, sequence, message: AIMessage` | Activité intermédiaire. |
| `result` | `producer, sequence, result: AIResult` | Conclusion technique définitive pour ce producteur. |
| `state` | `status` | Nouvelle projection de contrôle. Aucun effet à exécuter. |

Producteur d’orchestration `{level: agent_run, call_id, attempt_id, origin}`.
Producteur agent `{level: agent_call, call_id, attempt_id}`. Producteur physique
`{level: llm_call, call_id, parent?: {call_id, attempt_id}}`. Le serveur établit
la filiation. L’observation normale d’un agent retourne sa projection agentique.
Les détails des appels enfants restent réservés aux inspections autorisées.
Pour l’inférence seule, un repli produit un autre flux physique. Le dernier
résultat retenu et l’état terminal font foi pour l’appelant.

| `AIMessage.kind` | Contenu |
|---|---|
| `text` | `block_id, format, mode: delta / snapshot, complete, text`. Ajouter ou remplacer le bloc. `complete` clôt ce bloc uniquement. |
| `media` | `resource` autorisée |
| `progress` | `text` de suivi |
| `dispatch` | `decision` uniquement pour `agent_run`. La route `exec` ou `plan` porte un effort `standard` ou `high`. La route `end` n’a pas d’effort. La source vaut `policy` ou `model`. |
| `proposal` | `proposal = {proposal_id, name, arguments}`. Aucune exécution implicite. |
| `effect` | `effect = {operation_id, proposal_id, name, status, receipt_ref?}` pour l’agent et l’orchestration |
| `wait` | `wait` décrit au §5, pour l’agent et l’orchestration |

Une opération peut être `not_dispatched, pending_approval, rejected, confirmed,
unknown`. La confirmation exige un reçu. Le domaine vérifie sa provenance et sa
correspondance exacte. Une erreur reçue après un départ possible ne suffit pas
à établir un rejet. Le texte du modèle ne prouve aucun effet ni aucune livraison.

| Champ de `AIResult` | Valeurs et portée |
|---|---|
| `outcome` | `completed, waiting, paused, interrupted, cancelled, failed`. Un appel physique ne peut être ni en attente ni en pause après sa conclusion. |
| `completeness` | `complete, partial, none`. Mesure uniquement la présence de contenu de référence. `none` exclut `parts` et `structured_output`. Les autres valeurs exigent au moins un des deux. Un échec ne vaut jamais résultat complet. |
| `dispatch?` | Décision retenue, obligatoire sur `agent_run` terminé avec succès, interdite aux niveaux directs. La conserver pour une lecture sans historique. |
| `parts?, structured_output?` | Contenu de référence et valeur JSON normalisée. Un résultat composé uniquement de propositions est possible. |
| `proposals[], effects[], waits[]` | Trois listes distinctes. Les deux dernières sont vides pour un modèle seul. Une conclusion `waiting` exige au moins une attente. |
| `usage, duration_ms` | Mesures du producteur. Un résultat agent agrège les appels distincts depuis l’admission, reprises incluses. |
| `problem?, finish_reason?, model_id?` | Problème obligatoire en cas d’échec, motif de fin et modèle effectif obligatoire pour un appel physique. |

Une conclusion `completed`, `failed` ou `cancelled` ne garde aucune attente
active ni opération en attente d’accord. Une issue d’effet inconnue interdit
`completed`. Un échec peut conserver du contenu partiel. Une proposition seule
peut terminer un appel modèle avec `none`. Une décision `end` ne livre ni contenu,
ni proposition, ni effet. Dans le parcours `plan`, la conclusion atteste la remise
de la décision à Work. Le domaine reste responsable du plan et de ses feuilles.

Vérifier que la décision finale correspond à la décision publiée pour la tentative,
que l’origine est identique à l’admission et que les blocs gardent leur format.
Un fragment HTML reste une donnée à filtrer avant affichage. Un bloc fermé ne
reçoit plus de fragment. La conclusion est toujours la réponse de référence.

`usage = {model_calls, tool_calls, token_quality, cost_quality, input_tokens?,
output_tokens?, reasoning_tokens?, cache_read_tokens?, cache_write_tokens?, cost_usd?}`.
Qualités indépendantes `exact, estimated, partial, unknown`. Une valeur inconnue
est absente. Ne pas additionner au total une sous-catégorie déjà incluse. Le
journal des appels physiques fait foi. Les compteurs des messages, tentatives,
instantanés et travaux ne s’ajoutent jamais entre eux. Une correction comptable
tardive actualise la lecture sans réécrire la conclusion ni relivrer le résultat.

### 7. Pannes, relecture et compatibilité

- `problem = {code, message, recovery, path?, retry_after_ms?}`. Le code est
  stable, le message expurgé est destiné au diagnostic, le chemin désigne un
  champ JSON. Les consommateurs décident à partir des données typées.
- Entrées et droits — `invalid_request, unsupported_version, unsupported, forbidden,
  not_found, subscription_denied, model_not_found`.
- Concurrence et reprise — `conflict, stale_revision, wait_closed, cursor_expired,
  outcome_unknown, effect_unknown`.
- Exécution — `unavailable, quota, budget_exhausted, request_limit,
  output_retries_exhausted, deadline, provider, protocol, invalid_output, storage`.
- `recovery` indique `none` (aucun automatisme), `refresh` (relire l’état),
  `same_request` (renvoyer la même clé et le même contenu) ou `reconcile`
  (rechercher une preuve). Aucun de ces codes n’autorise à répéter un effet incertain.
- Sans curseur, lire depuis le début si disponible. Si le début ou le curseur
  demandé a expiré, retourner `cursor_expired`, appeler `get`, remplacer la vue
  puis suivre après `snapshot.cursor`. Garantir une jonction atomique entre
  relecture et direct. Un curseur est lié à une exécution et une portée de lecture.
  Dédupliquer les messages et résultats par producteur et séquence, les états
  par exécution et révision. Aucun ordre global entre appels parallèles.
- Une perte de connexion ne commande rien. Un client lent peut être déconnecté
  avec un diagnostic de reprise. La conclusion est publiée après fermeture bornée
  du flux du harnais. Résultat absent, doublé, suivi d’un message ou fermeture
  bloquée produisent une seule conclusion en échec de protocole.
- Figer le schéma et les dialogues de référence à l’adoption. Les objets étant
  fermés, tout ajout de champ ou de variante exige une nouvelle version explicite.
  Continuer à lire les anciennes versions tant que des demandes ou des preuves
  s’y réfèrent. Refuser toute version inconnue avant effet. Ne jamais interpréter
  implicitement un état inconnu comme une réussite.

#### Où vont les données d’un run ?

Un Work, un round ou un appel direct peut produire beaucoup de texte. **À nombre
d’appels, de décisions et d’effets identique, la taille et le découpage du texte ne
doivent pas faire grossir les données d’exécution dans PostgreSQL.** Cela vaut aussi
pour les champs JSON de la tentative, du Work et du round.

| Support | Données conservées | Exemple du renommage |
| --- | --- | --- |
| PostgreSQL | Identités, propriétaire, état, révision, bail, commandes, attentes, reçus d’effet, références et coûts par appel physique. Chaque champ est borné. | La demande d’accord a été résolue. Le reçu de l’opération permet de vérifier que le renommage a eu lieu. |
| Fichiers du run | Entrée figée, journal de reprise, blocs de texte, sorties d’outils nécessaires et résultat final. Les médias existants gardent leur URI. | Le texte de la demande d’accord et le contenu du résultat restent consultables selon les droits du lecteur. |
| RAM du serveur actif | État courant et fenêtre des derniers événements partagée par les abonnés. Plafonds par run et pour le serveur. | Deux écrans suivent le même renommage sans créer deux journaux. Un lecteur lent rattrape le flux depuis le fichier. |

**Un run correspond à un `execution_id`.** Un Work peut en piloter plusieurs. Une
reprise conserve cet UUID. Une nouvelle tentative ouvre son propre journal. Un rejeu
explicite crée un autre run. Les appels physiques gardent leur `call_id`.

```text
data/runs/<execution_id>/
├── input.json                 Entrée du run
├── <attempt_id>.ndjson        Journal par lots
└── <attempt_id>.result.json   Conclusion et références
```

Ces noms de fichiers sont proposés pour le serveur. L’application et les tests
continuent à utiliser `get` et `observe`. La façade reconstitue `AIMessage` et
`AIResult` à la lecture. Elle contrôle les droits sur le direct et la relecture. Le
chemin du fichier reste privé.

#### Du premier fragment au résultat confirmé

```text
Harnais → lots de texte → journal du run
                               ↓ lot durable
                          RAM partagée → observe
                               ↑
Reconnexion → fichier si besoin ┘

Résultat durable → validation SQL → conclusion unique
```

1. **Pendant le flux**, un seul rédacteur ordonne les événements par tentative. Il
   regroupe les ajouts de texte compatibles avant d’attribuer les séquences. Il
   enregistre le nouveau suffixe ou un véritable remplacement du bloc. Dès qu’un lot est
   durable, les abonnés le reçoivent depuis la RAM. Le curseur ne dépasse jamais ce lot.
2. **À la reprise**, la façade raccorde la relecture au direct sans saut ni doublon. Une
   fin de fichier incomplète reste invisible. Si la fenêtre de relecture a expiré, le
   client reçoit `cursor_expired`, relit `get` et reprend après le nouveau curseur. La
   reconnexion ne relance aucun modèle.
3. **À la clôture**, le serveur rend le résultat durable puis valide sa référence,
   l’état et les compteurs en base sous le bail courant. Ensuite seulement, il publie la
   conclusion. Un fichier isolé ne prouve ni le succès ni l’exécution d’un outil. Si le
   disque est plein, le serveur signale `storage` et préserve les reçus déjà acquis.
4. **Après clôture**, la purge peut retirer les fragments devenus inutiles. Elle
   conserve les blocs encore référencés par un résultat, une attente ou une reprise. Un
   message livré appartient à la conversation et doit survivre à la purge du journal.
   Les captures brutes de diagnostic restent désactivées par défaut.

**Test à prévoir.** Faire produire au modèle simulé la même réponse en 10 puis en
10 000 fragments, à durée et actions identiques. Vérifier la même réponse
reconstruite, aucune requête SQL par fragment et une seule opération confirmée.
Couper le serveur après un lot confirmé puis entre la création du résultat et la
transaction de clôture. Vérifier la reprise dans les deux cas.

#### Contraintes de stockage et de migration

La [décision 0097](../decisions/0097-durable-inference-lifecycle.md) décrit le journal
SQL historique. La [décision 0335](../decisions/0335-unified-rust-agent-inference.md)
exige une reprise sans nouvelle génération et une comptabilité par appel physique.
Préserver ces garanties et les lecteurs des anciens runs avant toute bascule.

- **Limiter les copies à chaque niveau.** Remplacer les contenus volumineux de
  la [demande et de la tentative](../../back/app/llm/store.rs), des
  [appels et événements](../../back/app/llm/store/journal.rs) et des projections
  [Work](../../back/app/work/native_plan/finish.rs) et
  [Conversation](../../back/app/conversation/execution.rs) par des références
  internes vérifiables. Couvrir aussi les champs texte libres, erreurs et métadonnées.
  Conserver en SQL les colonnes utiles aux filtres et aux contrôles. Adapter les
  consommateurs du contenu comme [Goal](../../back/app/work/goal_outcome.rs).
  Une liste de runs et le calcul des coûts ne doivent ouvrir aucun fichier.
- **Éviter les traces redondantes.** Stocker une seule fois les données stables du
  producteur. Pour les ajouts successifs, écrire uniquement les nouveaux octets.
  Lorsqu’une conclusion reprend un bloc inchangé, référencer son contenu.
  Ne pas journaliser chaque notification de progression. Exclure les secrets.
  Séparer la durée du rejeu, la durée de vie du résultat et le diagnostic facultatif.
  Borner les octets par run, les files d’attente, la mémoire totale et l’espace disque.
- **Garder les commandes disponibles.** Les fragments n’entraînent aucune écriture,
  lecture ou notification SQL propre au flux. Le bail et les droits restent contrôlés
  indépendamment du débit. Une tentative déchue ne peut ni publier ni clôturer le run.
  Une attente, une pause ou un résultat exigent que le contenu référencé soit durable
  avant de valider la transition en base. Les décisions et reçus restent idempotents.
- **Récupérer après incident.** Rendre l’entrée durable avant l’admission SQL.
  Après un crash, vérifier l’intégrité des références et la dernière limite de lot
  valide. Isoler les fichiers sans transaction correspondante. Un contenu requis
  absent ou corrompu entraîne `storage`, sans nouvelle génération ni réémission
  automatique d’un effet. Sauvegarder et restaurer ensemble la base et les fichiers
  requis. Tester la restauration après purge du journal de diffusion.
- **Mesurer avant de fixer les seuils.** Comparer le journal actuel et le nouveau
  chemin avec les mêmes entrées synthétiques, durées et abonnés. Relever les requêtes
  SQL, les octets en base et sur disque, le pic mémoire, le délai du premier texte,
  le délai de diffusion au 95e centile et la durée de reconnexion. La garantie de
  relecture limite la vitesse de publication à celle des lots rendus durables.

### 8. Vérifier la proposition

Depuis la racine du dépôt, avec le conteneur frontend actif, utiliser le validateur
Ajv déjà installé. Cette commande vérifie les formes, des contre-exemples et les
corrélations des quatre dialogues synthétiques.

```bash
dir=project/plans/agent-execution-v1
cmp "$dir/schema.json" back/app/agent/execution/wire/schema.json &&
cmp "$dir/examples.json" back/app/agent/execution/wire/examples.json &&
jq -n --slurpfile schema "$dir/schema.json" --slurpfile examples "$dir/examples.json" \
  '{schema:$schema[0],examples:$examples[0]}' | docker compose exec -T frontend node -e "$(cat "$dir/check.cjs")"
```

Le schéma ne prouve pas l’unicité des identifiants dans le temps, l’autorité,
la validité des ressources, les transitions concurrentes ou la conservation après
crash. Ces contrôles s’exécutent dans le moteur et ses domaines. Les tests de
contrat Rust devront charger les mêmes exemples et exercer les deux sens de
sérialisation avant le premier raccordement.

### 9. Conditions de migration

1. Valider les cinq appels, les identités, les attentes et la politique de version.
   Décider des durées de conservation, plafonds de charge et garanties de reprise
   par cible avant d’annoncer une capacité. Recenser séparément les extensions
   Deep en direct, voix temps réel et paramètres fournisseurs non représentés.
2. Implémenter la façade et ses tests de conformité. Brancher en premier les
   traitements existants via des adaptateurs, sans deuxième exécution ni double écriture.
3. Migrer les consommateurs et leurs tests par parcours. Qualifier Work et
   Conversation, puis Process, Goal, Lab, API, médias, tâches de fond et passerelles.
   Conserver leurs contrats externes. Pour chaque ancien champ, garantir une
   correspondance, une migration explicite ou un refus documenté.
4. Vérifier qu’aucun consommateur métier ne contourne la façade. Garder les tests
   propres aux adaptateurs et à la persistance. Ne changer le moteur interne
   qu’après preuve de compatibilité et de reprise des états ouverts.

## Piloter le modèle pendant un test de harnais

Le scénario choisit le vrai harnais et remplace uniquement le fournisseur LLM.
Le test parle à la façade. Le harnais reste responsable des prompts, de la boucle
et des outils. Le fournisseur synthétique répond dans le protocole attendu par
le harnais et conserve les requêtes observées. Injecter directement un `AIResult`
contournerait précisément le comportement à vérifier.

Pour Claude Code, lancer le binaire épinglé avec un serveur Anthropic Messages
sur la boucle locale. Le [serveur de test](../../back/bridge/claude_agent/tests/model.rs)
permet de programmer des fragments texte et des propositions d’outil et de compter
les générations indépendamment de `count_tokens`. La reprise de session peut ainsi
vérifier le lien entre `tool_use` et `tool_result` dans le dialogue réellement envoyé.
Le test d’interruption garde un flux ouvert et observe sa fermeture.

Pour qualifier ensuite le chemin complet, placer le fournisseur synthétique derrière
la passerelle Galaris et vérifier le journal des appels physiques. Un test branché
directement sur le CLI ne qualifie ni cette passerelle ni la comptabilité.

Pour Rig, le [serveur de test Chat Completions](../../back/app/llm/rig/scripted.rs)
vérifie dans l’ordre le modèle, le mode streaming et le contenu de chaque requête.
Il accepte jusqu’à 16 générations prévues et 1 Mio par requête. Chaque étape
peut fournir des fragments de texte, demander un outil ou échouer après avoir
annoncé l’usage. La clôture du scénario vérifie aussi les erreurs survenues
dans la tâche HTTP. Le [parcours Chat avec accord](../../back/app/chat/message_router/tests/directory_http/approval.rs)
vérifie le lien entre l’appel et son résultat après reprise, puis compte les
tâches réellement créées. Le [parcours direct](../../back/app/agent/execution/tests.rs)
contrôle la facturation lors de la reconnexion.

Les faux identifiants, scripts de réponse et adresses locales restent dans les tests.
Un appel inattendu doit faire échouer le scénario sans aucun repli externe.

## Premier parcours de qualification

Utiliser le modèle scripté derrière le port fournisseur, les vrais services
d’autorisation et de documents, et PostgreSQL jetable. Les tests pilotent les
cinq opérations publiques. Les assertions portent aussi sur le document effectivement
persisté. Aucun drapeau de test ni commande d’injection d’événement dans la façade.

| Étape | Observation attendue depuis Work puis Conversation |
|---|---|
| Soumettre deux fois la même demande | Même admission et une seule première proposition. |
| Observer la demande d’accord | Tentative 1 close en attente, titre inchangé. |
| Se déconnecter, relire et répondre deux fois | Une décision, même appel logique, tentative 2, une seule mutation. |
| Couper après écriture avant retour du reçu | Retrouver la preuve exacte ou rester en réconciliation. Aucun second renommage. |
| Relire après conclusion | Même résultat, aucun appel ni envoi supplémentaire. Vérifier séparément la livraison de Conversation et l’état de Work. |
| Variante avec révocation avant accord | Aucune écriture, aucun changement de compte, diagnostic explicite. |

Commencer par le trajet sans outil et le rattrapage du résultat. Ajouter ensuite
l’attente et les coupures ci-dessus. Rejouer enfin les mêmes assertions avec les
adaptateurs réels retenus. Documenter séparément les garanties de Deep, de la voix
et des endpoints externes avant de les annoncer comme prises en charge.
