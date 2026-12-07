<p align="right"><strong>Français</strong> · <a href="../../en/dev/native-processes.md">English</a></p>

# Profils BPMN natifs et contrats de données

Les campagnes du Lab conservent leurs entrées synthétiques dans `app.dataset`,
via sa façade publique : `dataset_id`, révision et URI `data://`. Elles ne créent
pas de Document. À l'admission, les droits sont vérifiés et les cas sont figés.
La FK native `lab_process_campaigns.dataset_id` est additive ; l'ancienne FK
nullable `dataset_document_id` préserve les campagnes existantes. Une contrainte
impose exactement une source. Voir la décision
[0225](../../../project/decisions/0225-process-lab-native-datasets.md).

## Propriété des ressources

Le BPMN courant est stocké directement dans `process_definitions.bpmn_xml`.
Process possède ses révisions (`process_definition_revisions`) et autorise ses ressources
avant de déléguer les droits à `app.share`. `process_definition_grants` reste une source
historique de migration, sans écriture métier. Créer, modifier, partager ou restaurer une définition
ne crée ni ne modifie de Document. Les Documents sont du HTML et les Datasets du JSON.
Les lancements figent le BPMN, le graphe et la révision sans référence documentaire.

<a id="bpmn-model-projection"></a>

### Import et conservation du XML BPMN

L’éditeur de processus affiche le diagramme du processus sélectionné.
**Télécharger le BPMN** fournit le fichier enregistré en entier, y compris
lorsqu’un fichier historique ne peut pas être affiché.

L’API `/api/processes/internal` accepte un graphe ou le champ `xml` sur
`POST /validate`, `POST /definitions` et `PUT /definitions/{code}`. Le processus
sélectionné dans le fichier doit pouvoir être exécuté. Le document enregistré
conserve les processus voisins, les collaborations, les diagrammes et les
extensions. `process_ref` sélectionne un processus lorsque le fichier en
contient plusieurs. Les révisions historiques restent téléchargeables et la
restauration exige un processus exécutable.

Le backend valide le document BPMN avec les schémas officiels BPMN 2.0.2
et BPMN DI. Une erreur de schéma indique le fichier et la ligne. L’image
backend contient les cinq schémas vérifiés par empreinte à sa construction.
[Schémas officiels de l’OMG](https://www.omg.org/spec/BPMN/2.0.2)

L’édition d’une collaboration contrôle aussi le document
complet avant de créer une révision. Si un document historique déclenche un
diagnostic de schéma, le fichier reste téléchargeable pour être corrigé puis soumis à l’API.

Les flux de séquence relient des nœuds du même processus ou sous-processus.
Le contrôle exclut notamment les messages et les
sous-processus événementiels comme extrémités. Un flux du niveau parent
peut atteindre le début ou partir de la fin d’un sous-processus ordinaire.
Lorsque les deux formes figurent sur le même plan BPMN DI, le sous-processus
doit être déplié et les dimensions de l’événement doivent toucher sa bordure.
Un document sans ces formes reste vérifié sur sa structure. Une modification
du document principal peut conserver une violation historique de ces règles
tant qu’elle n’en crée pas de nouvelle. Les fichiers BPMN fournis avec un
nouveau modèle sont aussi vérifiés.

Un chemin par défaut doit désigner une sortie du nœud qui le déclare. Une
activité dont une sortie est conditionnelle doit avoir au moins une autre
sortie. Une expression portée par le chemin par défaut est conservée dans
le XML importé et ignorée lors du routage. Les sorties d’un événement de
début et des passerelles parallèles ou événementielles ne peuvent pas porter
de condition.
[BPMN 2.0.2, § 8.4.13, § 10.5.2 et § 10.6.6](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=125)

### Projection d’exécution

Le XML issu d’un graphe exécutable est contrôlé à sa génération. Lorsque
l’éditeur remplace le graphe dans un document existant, il contrôle aussi
le résultat complet avant l’enregistrement. Les imports XML directs dans
cette projection passent les schémas BPMN 2.0.2 et BPMN DI avant la
compilation. Le contrôle porte sur le document complet, y compris les
processus voisins. Les révisions historiques
peuvent toujours être restaurées et exécutées si elles compilent.

Un document peut contenir plusieurs processus et leurs collaborations. À
l’import, `process_ref` désigne l’identifiant XML du processus à éditer et à
exécuter. Si le document contient plusieurs processus dont un seul avec
`isExecutable="true"`, ce dernier est choisi par défaut. Pour un document
ambigu, l’API demande un choix explicite. L’identifiant est conservé dans
`galaris:processRef` à la racine de la version enregistrée.

La lecture de la projection d’exécution expose aussi `declared_executable`
pour le processus sélectionné. La valeur `false` couvre un processus déclaré
non exécutable et un processus public. L’éditeur ouvre alors le modèle BPMN.
Le moteur les écarte des nouveaux lancements, y compris des admissions
par Message. Une exécution déjà créée continue avec son instantané.
Pour un processus privé sans déclaration, la valeur est `null` et le
lancement manuel historique reste disponible. Les débuts Signal
exigent une déclaration exécutable. [BPMN 2.0.2, tableau 10.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=175)

L’enregistrement du graphe conserve les autres processus et leurs éléments
partagés. Les positions du processus sélectionné proviennent en priorité de
son propre diagramme. Ses annotations et les diagrammes de collaboration
restent dans le XML. La suppression d’un élément encore référencé par une
collaboration est refusée. Le moteur exécute le processus sélectionné.

`GET /api/processes/internal/definitions/{code}/collaborations` liste la révision,
les processus et messages locaux, ainsi que les collaborations, leurs participants
et leurs flux de message. `PATCH …/collaborations/{id}` crée ou modifie une
collaboration avec `expected_revision`, `participants` et `message_flows`. Les
éléments omis sont conservés. Un participant peut référencer un processus
via `process_ref` ou représenter un participant externe sans processus visible.
Les références `source_ref` et `target_ref` d’un flux doivent désigner deux
participants différents ou des éléments admissibles qui leur appartiennent.
L’édition résout les activités et événements importés depuis les fichiers de
la révision. Deux participants peuvent référencer le même processus. Quand un
flux vise une activité de ce processus partagé, ses deux extrémités doivent
permettre d’identifier une seule paire de pools différents.
La validation et l’enregistrement d’un modèle XML appliquent aussi ces règles
aux collaborations. Un événement intermédiaire avec une seule définition Message
peut avoir un flux dans le sens correspondant à sa déclaration. Un événement
émetteur Multiple peut utiliser plusieurs flux de message. Un nouveau document est
contrôlé dans son ensemble. L’enregistrement d’une révision conserve les
connexions historiques invalides qui n’ont pas changé. Les références
qualifiées par un import BPMN restent dans le document. Si un outil a omis le
participant principal dans le XML, la validation accepte un seul processus dessiné
hors des pools explicites dans le diagramme de la collaboration.
[BPMN 2.0.2, § 7.6.2, § 9.3 et § 10.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=71)

Pour joindre des fichiers BPMN, fournissez `imports` lors de la validation,
de la création ou de la mise à jour du processus via l’API. Les clés de `imports` sont les emplacements des
fichiers et leurs valeurs contiennent le XML. `location` désigne le fichier
principal et vaut `process.bpmn` par défaut. Les chemins relatifs sont résolus
depuis le fichier qui déclare chaque import. Le schéma exige un attribut
`location`. Il peut contenir une URI d’espace de noms si la même URI sert de
clé dans `imports`. La recherche suit les imports directs
et indirects. Elle contrôle les types des cibles et les connexions des
collaborations, dont les participants des événements et activités importés.
La révision conserve l’emplacement principal et le contenu des fichiers
atteints par les imports. Une mise à jour qui omet `imports` reprend les
fichiers de la révision courante. Si elle omet `location`, elle reprend son
emplacement. Modifier un fichier importé suffit à créer une nouvelle
révision. La lecture du processus et le détail d’une révision
exposent les sources enregistrées. Le détail indique aussi les fichiers
ajoutés, retirés ou modifiés depuis cette révision. La restauration et
l’instantané de lancement reprennent les sources de la révision concernée.
Le moteur résout les définitions d’événements, les messages, les signaux,
les erreurs et les `ItemDefinition` depuis ces sources. Une collaboration
peut relier des processus provenant de fichiers différents. Les deux
révisions doivent pouvoir résoudre la collaboration via leurs imports.
Le moteur reprend ou démarre le destinataire désigné par la référence
qualifiée. Les travaux Send et Receive peuvent déduire le Message d’un
flux importé si sa déclaration est unique. Lorsqu’un processus déclare
`definitionalCollaborationRef`, le moteur utilise les flux de cette
collaboration. La corrélation distingue les
clés homonymes de collaborations importées. Les signaux utilisent
l’espace de noms de leur déclaration et les expressions des minuteurs
référencés utilisent le langage de leur fichier.
L’éditeur multifichier et les imports WSDL et XSD restent à qualifier.
[BPMN 2.0.2, § 8.2.2 et § 15.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

Un flux peut se raccorder à la bordure d’un pool. Pour une réception
dans une exécution existante, le moteur cherche les attentes actives
du Message du flux, y compris sur les bordures et dans les sous-processus
événementiels. Il livre le message si une seule attente correspond à
son type et à sa corrélation. Si aucune ou plusieurs attentes correspondent,
il conserve le message pour une tentative ultérieure. Si plusieurs réceptions
peuvent recevoir le même Message dont au moins une peut démarrer le processus,
le moteur utilise les flux reliés directement à ces réceptions pour écarter
celles qui attendent ce Message d’autres participants. Le démarrage automatique
requiert une seule réception instanciante après ce filtrage.
L’extrémité d’un flux peut désigner le pool destinataire même si
deux pools référencent le même processus. Le démarrage automatique
mémorise alors le participant. Une exécution en attente doit avoir
sélectionné ce participant pour recevoir le message.
[BPMN 2.0.2, § 10.5.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=269)

Si l’émetteur déclare une `operationRef`, le moteur compare sa référence
qualifiée à celle des réceptions possibles. Deux opérations peuvent donc
utiliser le même Message et le même participant émetteur. L’opération doit
déclarer le Message dans son interface BPMN locale ou importée. La livraison
conserve cette référence et vérifie sa présence dans le modèle destinataire.
L’édition du graphe préserve la référence et sa déclaration dans le document
XML. La livraison suit le flux de la collaboration interne.
[BPMN 2.0.2, définition des événements Message](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=300)

`POST /api/processes/internal/definitions/{code}/runs` accepte
`bpmn_participant` avec `namespace`, `collaboration` et `id` pour choisir
le participant au lancement. Le participant doit référencer le processus
de la révision et appartenir à sa collaboration de définition si elle est
déclarée. La relance conserve le participant. Une même clé d’idempotence
ne peut pas désigner deux participants différents.

Les listes `remove_participants` et `remove_message_flows` retirent les éléments
désignés et leurs objets BPMN DI. Une même requête peut retirer les éléments
qui se référencent entre eux. Une référence conservée bloque l’enregistrement.
Les modifications suivent les droits et l’historique de la définition.
Un flux dessiné dans l’éditeur est enregistré avec son tracé BPMN DI.
Le placement graphique des éléments créés par l’API seule reste à qualifier.

La projection expose les conversations, sous-conversations et appels dans
`conversation_nodes`, ainsi que `conversation_links` et `conversation_associations`.
Un appel renvoie `called_collaboration_ref` et ses associations de participants.
Une association doit relier un participant de la collaboration ou de la conversation
globale appelée à un participant référencé par l’appel. Ce contrôle tient compte
des espaces de noms et s’applique aussi aux modèles importés.
Les clés déclarées sur un nœud restent dans le XML et la projection les signale
par `correlation_key_ids`. Une conversation globale figure parmi les
collaborations avec `kind: "globalConversation"`.
[BPMN 2.0.2, § 9.3.1 et 9.5.4](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=147)

Le même `PATCH` crée ou modifie les nœuds via `conversation_nodes` et les liens via
`conversation_links`. Renseignez `parent_ref` avec l’identifiant local d’une
sous-conversation lors de la création d’un enfant. Le regroupement se règle
avec `participant_refs` et `message_flow_refs`. Une liste vide efface les
références correspondantes. Un champ omis conserve son contenu. Un lien relie
exactement un nœud de conversation à un participant,
une activité ou un événement de la collaboration. `remove_conversation_nodes`
et `remove_conversation_links` retirent les éléments et leurs objets BPMN DI
après vérification des références conservées. La validation multifichier
contrôle les cibles des appels, des liens et des associations de participants
dans le XML. La création visuelle des hexagones et l’édition structurée
des associations restent à qualifier.
[BPMN 2.0.2, § 9.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=153)

Le champ `correlation` de la lecture expose les propriétés de corrélation,
leurs expressions `messagePath`, les clés et leurs conteneurs, ainsi que les
abonnements par processus et leurs expressions `dataPath`. Les références
indiquent l’identifiant et l’espace de noms. Une expression hérite du langage
du document si elle omet son propre langage. Une modification du graphe
conserve ces déclarations dans le XML et laisse les abonnements à la fin du
processus, après les flux. Le moteur résout les clés locales de la
collaboration et des conversations qui couvrent le flux. Le contenu est
exposé au `messagePath` XPath 1.0 sous la racine `message` et dans
`$payload`. Les objets utilisent des éléments `field` identifiés par
l’attribut `name`, et les listes des éléments `item`. L’expression peut
lire un champ imbriqué, par exemple `string($payload/field[@name="order"]/field[@name="number"])`.
Un message doit renseigner tous les champs d’au moins une clé.
L’émetteur et le destinataire conservent les valeurs lors du premier échange.
Un message ultérieur peut compléter la conversation avec une autre clé.
Lorsqu’un participant déclare un abonnement, ses `dataPath` XPath 1.0
lient les valeurs aux données courantes de son processus.
Le moteur privilégie une attente avec une clé déjà renseignée et revérifie
la correspondance sous verrou. La livraison reste en attente si le destinataire
est absent ou ambigu. Un début Message, un travail Receive instanciante ou
une passerelle événementielle peut enregistrer la clé dès l’admission.
Une relance restaure les clés des messages acceptés si les flux et leurs
déclarations sont compatibles avec la révision courante. La projection
des données XML selon le schéma importé et les collaborations appelées
restent à qualifier.
Voir [BPMN 2.0.2, § 8.4.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=101).

L'action DbAdmin `app.process.native_definition_storage` transfère les anciennes
définitions, leurs révisions et leurs droits par lots transactionnels. Elle détache
l'ancien FK documentaire et archive les sources uniquement après copie. Un échec
conserve les sources du lot ; le rejeu ne duplique ni historique ni droits. L'ancien
champ nullable `document_id` reste réservé à cette reprise de migration.

## Profil typé v2

Les nouvelles définitions de l'éditeur utilisent `galaris.bpmn/v2`. Les profils sont figés
dans les snapshots : enregistrer ou convertir une définition ne modifie pas un run admis.
La conversion d'une définition v1 est explicite et initialise des listes à configurer.

Le graphe racine déclare un registre unique `variables`. Les activités et les corps
FOR/WHILE utilisent ce registre et ne déclarent aucune variable locale. Chaque variable contient
`name`, `type`, `nullable` et un `default` typé facultatif. Noms dupliqués, défauts mal typés
et défauts nuls notnull sont refusés à la sauvegarde. Les valeurs suivent l'enveloppe
`{"type":"int","value":7}`. Le codec commun prend en charge les scalaires, `array`, `object`
et les références métier. `Agent`, `User`, `Team`, `Service`, `Connection`, `Model` et `Skill`
portent un identifiant entier positif ; `Topic`, `Conversation` et `VoiceSession` un UUID.
`Work`, `Goal`, `GoalCycle`, `Contact`, `ConversationRound`, `VoiceConversation` et `CodeWorkspace`
emploient leurs URI `galaris://` existantes (`work`, `goal`, `goal_cycle`, `contact`, `text`, `voice`, `code`).
`Process` utilise `galaris://process/<code>`, `ProcessRun` utilise
`galaris://processes/runs/<uuid>` et `Memory` utilise `memory://<uuid>`.
Les conteneurs sont récursifs et chaque élément reste typé. Le sélecteur humain masque
les types techniques demandés ; cette présentation ne change pas le format des références.

`date` contient une date civile valide sous forme de chaîne `AAAA-MM-JJ`, sans heure ni fuseau
(par exemple `{"type":"date","value":"2000-02-29"}` pour une naissance). `datetime` contient
une chaîne `AAAA-MM-JJTHH:mm:ss` avec un suffixe `Z` ou un décalage `±HH:mm` obligatoire ;
les fractions de seconde sont facultatives (1 à 6 chiffres). Les valeurs conservent leur fuseau
et leur représentation, sans conversion implicite. Les dates impossibles et les heures sans
fuseau sont refusées aux mêmes frontières que les autres valeurs typées, y compris les réponses humaines.

Chaque déclaration peut ajouter `label` (200 caractères) et `description` (4 000 caractères)
en texte brut. Ces métadonnées expliquent le sens métier au contrôleur et apparaissent sur
les cartes du run ; `name` reste la clé technique stable. Elles ne modifient pas le codec des valeurs.

Les listes `inputs` et `outputs` des nœuds autorisés référencent des noms de ce registre,
jamais des déclarations. Début et IF n'ont aucune sortie variable ; Fin n'a aucune entrée variable.
Les entrées du processus sont exactement les `inputs` du Début racine, sans liste indépendante
sur le graphe. Les sorties sont déduites des sélections des nœuds Fin racines, sans liste
indépendante. Le run retourne seulement les sorties des Fin effectivement atteintes.
Une liste vide ne transmet aucune variable. Les références inconnues
ou dupliquées sont refusées à la sauvegarde, y compris dans les corps de boucle. Le lancement
accepte uniquement les entrées sélectionnées du processus ; sa sortie expose uniquement ses
sorties sélectionnées et renseignées. Les autres valeurs restent visibles dans les données du run.
Chaque activité reçoit ses entrées sélectionnées et peut modifier uniquement ses sorties
sélectionnées, y compris après post-traitement. Les mappages adaptent les paramètres externes
sans créer de variable locale. Le résultat `decision` d'un IF reste exclusivement technique ;
il ne modifie aucune variable métier, même une variable du registre portant ce nom.
Les sélections du processus et de ses étapes sont figées dans le snapshot de lancement.

Une déclaration `Document` accepte `document://<uuid>` ou `data://<uuid>` et peut préciser
son code dans `document_format` (`text`, `data` ou un autre format installé). Une déclaration `File` peut préciser `mime_type`, exact
ou par famille (`image/*`). Les contraintes ne conviennent qu'à leur type respectif.
La validation syntaxique et des défauts intervient à la sauvegarde. Au lancement et avant
les écritures, Process vérifie les métadonnées via File Sharing avec l'identité de l'exécutant,
sans télécharger le contenu. Les références ordinaires ne donnent jamais de droits supplémentaires.
Les défauts s'appliquent une seule fois au lancement. Toutes les entrées sélectionnées par
le Début racine doivent être fournies ou avoir un défaut déclaré, même si elles sont nullables.
Le serveur refuse un lancement incomplet avant de créer un run. Les autres variables sans
valeur restent absentes et pourront être renseignées par une activité. Un null explicite
exige `nullable` et n'utilise jamais le défaut. Une mise à jour omise conserve la valeur courante.
False, zéro et vides sont conservés ; les entiers restent dans la plage exacte ±(2^53−1).
Le codec borne taille/profondeur et refuse les clés JSON dupliquées et les conversions implicites.

En conversation, `process_prepare` conserve un dossier par processus et participant,
avec un run `waiting` dès que le lancement est demandé, sans activité ni job de démarrage.
Le contrat est figé sur ce run ; la collecte complète puis autorisée démarre ce même identifiant.
L'état opérationnel et les travaux en cours de l'agent indiquent les entrées encore attendues.
Une inférence structurée extrait les réponses et pièces jointes,
réutilise les valeurs acquises et propose les recherches puis les questions manquantes.
Le contrôleur recherche dans Memory et les fichiers autorisés et convertit les formats si nécessaire.
Un null ne remplace pas une information inconnue : hors défaut explicite, l'absence doit être
confirmée par les mots du participant. Annulation et changement de sujet ne lancent rien.
Le dossier complet rejoint l'autorisation de lancement existante ; les relances utilisent
l'historique réel et comptent les occurrences dans le message courant seulement.
Les entrées déjà complètes ou couvertes par défaut peuvent passer directement au lanceur.
Pour un dossier prêt, omettre `input` au lancement réutilise les valeurs typées persistées,
y compris les null imbriqués. Les validations de types et les relectures du même message ne
demandent pas d'inférence supplémentaire ; seuls les cas d'intention ou de périmètre à
réévaluer conservent le contrôle IA. Le service Process calcule lui-même les entrées manquantes
et interdit d'initialiser les variables non sélectionnées par Début depuis cette collecte.

Dans le run en attente, un utilisateur ayant le droit de lancement, le contrôle du processus
et la gestion de son agent lanceur peut compléter chaque entrée sélectionnée directement.
`PATCH /api/processes/internal/runs/{id}/inputs` reçoit `values`, `expected_revision` et
`start` (faux par défaut). Le dépôt d'un fichier utilise
`POST /api/processes/internal/runs/{id}/inputs/{name}/file` avec `upload` et la révision en query.
Les types, MIME et droits des ressources sont validés sans IA ; les fichiers déposés appartiennent
au run. L'enregistrement n'exécute rien. Une action Démarrer explicite libère ce même run complet ;
son rejeu identique ne crée pas de second job. Une révision dépassée renvoie 409 sans écraser
le brouillon. L'agent relit les contributions depuis le run ; une ancienne autorisation IA ne
couvre jamais ces nouvelles valeurs. Ces entrées initiales sont distinctes des activités humaines
en cours d'exécution, dont les réponses restent exclusivement dans Messenger.

Pendant une collecte, `file_search` peut rejouer une recherche identique pendant 30 secondes
dans le même message canonique. Les droits et versions des résultats sont revérifiés ;
`refresh=true` force une nouvelle recherche après un changement connu. Un nouveau message
invalide ce contexte. Les conversions PDF/image réutilisent un résultat seulement pour les mêmes
octets source, nom, format, page et destination, avec contrôle vivant de la source et du résultat.
File Sharing garde au plus 200 reçus par agent ; les conversions expirent après 30 jours.

La provenance d'entrée est conservée séparément dans `ProcessRun.input_provenance` et son
journal. Le champ est différé au niveau ORM ; les vues ordinaires des runs, leurs événements,
les dossiers conversationnels et les prompts n'embarquent pas cet audit. Il contient des
références/versions et des empreintes, sans copie des valeurs ou des documents, ni appel IA
supplémentaire. Les métadonnées de fichiers déjà validées et les reçus de conversion sont réutilisés.
Les propositions scalaires gardent leur origine agent/conversation ; aucune source Memory précise
n'est inventée lorsque cette filiation n'est pas établie.

`GET /api/processes/internal/runs/{id}/inputs/provenance?name=...` lit une seule variable.
`history=true` ajoute une page d'historique (`page_size=50`, maximum 500 ; curseur `before`).
L'agent peut aussi utiliser `file_read` sur
`galaris://processes/runs/<uuid>/input-provenance/<nom-encodé>`, sans nouvel outil MCP.
Les lectures exigent les droits du parent et le périmètre de l'agent lanceur. Les sources
indisponibles ou révoquées sont masquées ; l'historique borne les vérifications à 16 références
distinctes par réponse, avec deux secondes maximum par vérification. Les anciens runs ne
reçoivent aucune provenance reconstituée arbitrairement.

Les lancements MCP `process_start` et `process_start_conversation` acceptent des entrées JSON
ordinaires, par exemple `input={"age": 27, "scan": "file://<uuid>"}`. Process les convertit
selon les variables sélectionnées par Début, avant les défauts et les contrôles de fichiers.
Les enveloppes historiques scalaires restent acceptées ; `typed_values: true` sélectionne
explicitement le transport typé, y compris pour les objets. Sans cet indicateur, un objet
contenant `type` et `value` reste un objet métier. L'autorisation conversationnelle fige aussi
cet indicateur. Un refus avant création d'un run peut être suivi d'une demande explicite de
réessai ; la reprise d'un run déjà créé n'autorise pas un nouveau lancement.

Le moteur prépare et fige les entrées locales, contrôle les sorties avant intégration,
puis écrit atomiquement le delta fonctionnel dans `process_runs.data`, les liens dans
`process_run_files` et son reçu dans `process_runs.execution_state`.
Les travaux IA remettent leurs résultats
avec `process_activity_complete(output={...}, message="...")` : les valeurs JSON ordinaires
sont converties et validées selon les variables du processus, indépendamment du texte final du driver.
Un objet vide n'apporte aucune modification. Les anciennes réponses JSON
typées restent acceptées. Les humains répondent par la messagerie. Les écritures
directes des données typées du run sont refusées. Un reçu d'intégration permet la reprise sans réexécution ;
les changements disjoints sont préservés et les conflits d'une variable sont explicites.

Les prompts IA portent un contrat JSON figé avec les noms, types, contraintes et valeurs
typées des seules entrées sélectionnées, ainsi qu'un indicateur explicite pour les valeurs
non initialisées. Les fichiers et documents gardent leurs URI canoniques, y compris dans
les conteneurs ; les paramètres préparés sont ajoutés séparément si un mappage les transforme.
Les sorties attendues indiquent leurs noms exacts, types, nullabilité, sous-type documentaire
et MIME éventuels, sans présenter les défauts comme résultats à produire. Ce contrat est
conservé dans le prompt de la tentative et dans l'objectif du travail agentique. Les IF en
LLM simple réutilisent le même prompt préparé, avec seulement un résultat de contrôle booléen
et aucune sortie métier. Sans outils, une URI reste une référence et ne vaut pas lecture du contenu.

`process_activity_question(variables=["age"])` sélectionne des noms du registre du processus,
sans créer de nouvelles déclarations, et ouvre une demande au lanceur humain authentifié, dans la
conversation d'origine. L'attente appartient à l'activité ; aucune travail auxiliaire n'est
créée. Le travail IA existante est suspendue pour raison `input`, puis reprend avec la réponse.
Le contexte de reprise associe explicitement la question et sa réponse typée. Une nouvelle
formulation pour les mêmes variables restitue la réponse déjà reçue sans créer d'attente ;
une nouvelle `question_key` stable demande volontairement une nouvelle réponse et reste
identique lors des retries. Des variables différentes
permettent de demander d'autres informations dans la même activité.
Les réponses précédentes restent des reçus de l'activité : un réessai d'une ancienne clé
ou une réponse identique ne modifie jamais la question suivante. L'historique local est borné
à 2 Mo et n'est pas transmis aux activités suivantes. Découverte, livraison et retrait
contrôlent l'identité de la question, en plus de celle de la tentative.
Le lanceur du processus porte les échanges humains dans sa conversation d'origine, même
si l'activité est exécutée par un autre agent ; la réponse réveille le travail de cet exécutant.
`process_respond` reçoit des valeurs JSON ordinaires comme `{"age": 27}` ;
Conversation les valide et les convertit en valeurs typées avant de contrôler les fichiers.
`typed_values: true` permet les enveloppes historiques, notamment pour les objets ; un objet
JSON ordinaire contenant `type` et `value` reste sinon un objet métier.
La réponse et le reçu Messenger sont atomiques, y compris pour les doublons et les réponses
arrivées avant la fin du tour IA. Une pause utilisateur reste prioritaire. Chaque
question est corrélée et idempotente. L'activité termine après la reprise et la remise
des résultats. Le contexte en lecture seule contient aussi les données du run.
Les rôles inutilisés ne bloquent pas le lancement.
Les anciennes travaux d'attente inertes sont retirées lors de l'observation du run ou de la
réponse ; la question et sa référence restent conservées, sans nouvelle exécution.

Après un tour réussi, la finalisation conserve le nettoyage de l'identité et du checkpoint
effectué par la façade Agent. Le rafraîchissement des réponses concurrentes applique les
changements locaux aux données fraîches au lieu de restaurer l'ancien checkpoint.
La réponse humaine déclenche un nouveau tour du harnais sur le même travail ; un checkpoint
interrompu ou en attente d'autorisation conserve sa politique de reprise et ses reçus.
Après une perte de transport, observer le résultat de l'ancien tour ne signifie pas que
ce tour a lu la réponse reçue entre-temps. Le marqueur d'attente conserve l'identité du
tour qui a posé la question ; sa réconciliation laisse un nouveau tour prêt à utiliser
la réponse. Un résultat explicitement remis après consommation de la réponse peut terminer
dans le même tour. Le retrait asynchrone d'une ancienne demande ne ferme pas la suivante,
même après un échec de transport et un rollback.
À l'admission du tour, le travail recharge sous son lease les données et la révision courantes
avant d'appliquer ses changements locaux. Une réponse arrivée pendant la préparation du
contexte ne provoque donc pas de conflit de version ; une pause humaine concurrente interdit
le départ du tour.

`config.input_mapping` prépare les noms locaux avec des feuilles `{"$expr":"data.source"}`.
MCP et REST adaptent explicitement les valeurs aux contrats externes. `external_output`
associe la réponse brute (`result`) aux noms déclarés. `external_output_typed: true` indique
explicitement que ce mapping fournit déjà des enveloppes typées ; les objets métier ordinaires
contenant des clés `type` et `value` restent sinon des objets. REST utilise `service_code` et `request`
avec la façade Services existante et l'agent exécutant ; les erreurs HTTP sont conservées.
Les appels d'enfants typés transmettent les entrées locales ; les autres contrats reçoivent
leur JSON ordinaire. Les prédécesseurs activés convergent sans gateway imposée, y compris
après des splits imbriqués ; une branche IF non choisie ne bloque pas la convergence.
Les fichiers conservent leur URI source : aucun transfert automatique n'accompagne le
passage entre travaux. Un lien ne confère aucun droit sur la ressource.

Une passerelle parallèle explicite (`parallelGateway`) consomme le plus ancien
jeton de chaque flux entrant, puis émet un jeton sur chaque sortie. Le moteur
conserve les arrivées excédentaires pour les prochains franchissements. Une
passerelle peut synchroniser et diviser le flux au même franchissement.
L’import BPMN sans extension Galaris applique cette sémantique. Les passerelles
Galaris historiques sans direction de convergence explicite conservent la
sémantique enregistrée. [BPMN 2.0.2, §13.4.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

Une passerelle exclusive BPMN traite chaque arrivée indépendamment. Elle évalue
les expressions formelles XPath 1.0 dans l’ordre des références `outgoing`,
ou dans celui des `sequenceFlow` si ces références sont absentes. Elle suit
le premier flux dont la condition est vraie. Le flux désigné par `default`
sert de repli et sa condition éventuelle est ignorée. Le run signale une
erreur si aucune condition ne correspond et qu’aucun repli n’est défini.
Les expressions lisent les variables courantes du processus. La passerelle
doit avoir plusieurs entrées ou plusieurs sorties, et une direction
explicite doit correspondre à ces flux. Les IF historiques gardent leurs
expressions et leur comportement.
[BPMN 2.0.2, §13.4.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

Une passerelle inclusive BPMN évalue chaque condition XPath et ouvre tous
les flux dont la condition est vraie. Le flux par défaut couvre le cas
où aucune condition ne correspond. En convergence, elle attend si un
jeton actif peut atteindre une entrée vide sans pouvoir atteindre une entrée
déjà alimentée, le tout sans traverser la passerelle et dans la même
occurrence de portée. Lorsqu’elle peut avancer, elle consomme le plus ancien
jeton de chaque entrée alimentée. La même passerelle peut synchroniser puis
bifurquer. [BPMN 2.0.2, §13.4.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

Les activités avec plusieurs sorties peuvent porter des conditions XPath
sur leurs `sequenceFlow` et déclarer un flux de repli par l’attribut BPMN
`default`. Le moteur évalue les conditions après l’intégration des
sorties, y compris après l’achèvement du dernier passage d’une activité
multi-instance. Toutes les sorties sans condition et celles dont la
condition est vraie reçoivent un jeton. Le flux par défaut s’applique
seulement quand aucune autre sortie ne correspond. Sa condition éventuelle
est ignorée. Un échec d’évaluation ou l’absence de sortie applicable
fait échouer le routage avant toute admission de branche.
[BPMN 2.0.2, §8.4.13 et §13.3.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

Les nouvelles définitions de l’éditeur et les imports BPMN ordinaires utilisent
la sémantique de jetons BPMN. Chaque arrivée sur une activité l’active.
Les flux qui reviennent vers l’amont restent des `sequenceFlow` ordinaires et
peuvent former un cycle dans leur portée. Utilisez un événement intermédiaire
Timer pour attendre avant le passage suivant. Les définitions historiques
conservent les convergences implicites et le réglage de pause du retour au IF.
La sémantique de la portée est figée dans l’instantané d’exécution.
[BPMN 2.0.2, tableau 7.2 et §13.3.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

Un événement intermédiaire None termine immédiatement son occurrence et suit
ses flux de séquence. Un événement Link émetteur transmet son jeton à l’unique
Link récepteur de même nom dans sa portée. Plusieurs Link émetteurs peuvent
viser ce récepteur. Le moteur conserve les données et la portée du jeton et
tient compte du lien lors d’une convergence inclusive. Le XML conserve les
références à des définitions Link locales ou partagées. Le saut reste implicite
dans le diagramme et dans le BPMN exporté.
[BPMN 2.0.2, §10.5.4](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=296)

La validation BPMN vérifie le sens des flux de séquence aux deux
événements Link, leur nom commun et l’unicité du récepteur dans la portée.
Le modèle et le moteur résolvent une définition fournie par un import BPMN
dans son document. La projection exécutable distingue deux définitions qui
ont le même identifiant et des espaces de noms différents. L’éditeur préserve
les références et les fichiers importés à l’enregistrement, et **Valider**
utilise les dépendances de la révision ouverte sans enregistrer le brouillon.
Ses références explicites doivent correspondre aux définitions des événements
du rôle opposé dans la même portée de processus. Le contrôle
s’appuie sur ces rôles et sur le schéma XML. La description des champs
`sources` et `target` du tableau 10.98 fait l’objet d’une demande de correction.
[BPMN 2.0.2, §10.5.4, §10.5.5 et §11.6.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=288)
[Signalement OMG BPMN21-232](https://issues.omg.org/issues/BPMN21-232)

Les `intermediateCatchEvent` Timer et Message peuvent être importés depuis du
XML BPMN sans extension Galaris. Le moteur accepte une passerelle événementielle
exclusive qui attend deux événements ou plus dans ce XML. Le profil v2 prend
aussi en charge les signaux nommés historiques et les bordures Error.
Un timer accepte une durée, une date ou un cycle ISO 8601. Le profil v2 peut
utiliser une entrée `datetime` comme échéance.
Un `tFormalExpression` XPath 1.0 peut aussi calculer l’un de ces trois
résultats. L’expression retourne une chaîne ISO 8601. Les variables XPath
reçoivent les valeurs de la portée au moment de l’armement. Le moteur fige
l’échéance ou le curseur du cycle dans l’attente ou l’abonnement de la portée.
Une reprise utilise ce résultat enregistré. L’éditeur écrit l’expression dans
le `timeDate`, `timeDuration` ou `timeCycle` BPMN correspondant.
[BPMN 2.0.2, table 10.101](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=303)

Un événement Message référence la déclaration BPMN par son espace de noms et
son identifiant XML, y compris lorsque sa définition d’événement est partagée.
L’API `POST /api/processes/internal/runs/{id}/events` accepte un `event_id` et
un `message_ref` contenant `namespace` et `id`. Les signaux historiques utilisent
`name` et `correlation`. Une attente peut fixer la corrélation à partir d’une
entrée `string` dans `correlation_variable`. Les valeurs et l’échéance absolue
sont figées dans l’occurrence. La passerelle arme ses attentes simultanément,
puis seule l’attente gagnante se poursuit. Un délai écoulé prime sur un signal
reçu ensuite.

Les événements intermédiaires Signal et les fins Signal utilisent le QName de
leur déclaration `<signal>`. À la fin de l’occurrence émettrice, la transaction
enregistre une livraison pour chaque occurrence déjà en attente de ce QName.
Les occurrences de la même exécution et d’autres exécutions sont éligibles
dans le périmètre du propriétaire de la définition, de l’agent de lancement et
du demandeur. Une livraison est réglée avec son reçu sous le verrou de l’exécution
destinataire. Un signal enregistré avant l’échéance peut gagner contre un Timer
dans une passerelle événementielle, même s’il est consommé après l’échéance.
Les attentes armées après l’émission ne reçoivent pas le signal. Un Signal de
bordure s’abonne pendant l’activité et un début Signal de sous-processus
événementiel s’abonne pendant sa portée englobante. Un Signal déjà enregistré
retarde la fermeture de sa portée jusqu’au traitement de la livraison. Le mode
interruptif arrête l’activité ou la portée, tandis que le mode non interruptif
ouvre une branche indépendante. Un début Signal à la racine crée une exécution
par début correspondant dans chaque définition active et déclarée exécutable. Le moteur
enregistre les destinations lors de l’émission et revérifie le propriétaire,
les droits et le déclencheur de la révision courante lors de l’admission. La
création, le reçu de livraison et le démarrage en file partagent la même
transaction. Un début manuel peut coexister avec ces déclencheurs. Une
relance conserve le Signal d’origine si le début l’accepte encore. Un Signal
associé par `structureRef` à un `itemDefinition` peut transporter une valeur
par une association directe entre le port de l’événement et une `property`
du processus. La valeur
est enregistrée avec la livraison. Un type incompatible n’active pas l’attente
liée à la variable et n’admet pas un début lié. L’éditeur crée ces événements
avec une déclaration sans données, nouvelle ou déjà présente dans le document.
Les associations de données Signal sont configurées à l’import XML. Elles
partagent le contrat typé des Messages et suivent les mêmes règles pour les
transformations et affectations XPath.
[BPMN 2.0.2, définition de l’événement Signal](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=301)

Un événement de début Multiple à la racine accepte les Messages et les Signaux. Chaque réception admissible démarre une exécution et écrit la donnée dans la propriété associée à la sortie correspondante.

Avec `parallelMultiple="true"`, le moteur attend tous les déclencheurs du même
début avant de créer l’exécution. Chaque reçu est conservé en base. Une
nouvelle arrivée rejoint le plus ancien groupe compatible de la même révision,
du même début et de la même identité de lancement, y compris le participant
quand il est déterminé par le flux. Un groupe reçoit au plus un événement par
déclencheur. Les valeurs de corrélation communes aux Messages doivent
coïncider. Une révision ou un archivage efface les groupes incomplets.
L’exécution terminée peut être relancée avec
l’ensemble des déclencheurs sauvegardés tant que sa révision est courante.
Il reste à couvrir l’association de ce début avec un groupe de démarrage
d’une Conversation.
[BPMN 2.0.2, § 10.5.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=270)

Un `intermediateThrowEvent` Message ou un `sendWork` peut reprendre
automatiquement un `intermediateCatchEvent` ou un `receiveWork` relié par un
`messageFlow`. Les types se combinent dans la même collaboration. Un travail
peut déclarer `messageRef` ou le déduire d’un flux qui désigne un message unique.
Chaque participant exécute son processus sélectionné dans sa copie de la même
collaboration BPMN. Le moteur fige les références dans les deux exécutions.
La livraison exige le même propriétaire, le même agent de lancement et le
même demandeur. Si les deux événements utilisent `correlation_variable`, leurs
valeurs doivent correspondre. Le moteur conserve le message si l’attente n’est
pas encore armée ou si le destinataire reste ambigu. Le moteur enregistre la
livraison avec la reprise de l’attente. Une passerelle événementielle exclusive
peut arbitrer entre un travail Receive et un minuteur. Un travail multi-instance
émet ou attend un message par instance. Un travail Receive de premier niveau
avec `instantiate="true"` et sans flux de séquence entrant crée son exécution
à la réception du message. Elle consomme ce message dès son démarrage et rend
la donnée associée disponible pour l’activité suivante. Les opérations externes
restent à implémenter.
[BPMN 2.0.2, § 10.3.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=187)

Une passerelle événementielle exclusive de premier niveau avec
`instantiate="true"` et sans flux de séquence entrant peut démarrer le
processus sur un Message ou un Signal. Elle a au moins deux
branches. Une branche commence par un travail Receive, une attente Message ou une attente Signal. Une seule branche s’exécute et sa donnée est disponible
avant la suite du flux. Si plusieurs branches acceptent le même Signal, la
première dans l’ordre des flux sortants dont la donnée est compatible démarre.
Avec `eventGatewayType="Parallel"`, le premier message crée l’exécution et
les autres branches restent en attente. Selon BPMN, ces branches sont exclusivement
des réceptions de messages de la même Conversation. Les flux peuvent déclarer des clés
BPMN ou utiliser la valeur de corrélation configurée sur leurs émetteurs.
Avec les clés BPMN, l’admission et la reprise des branches d’une même
passerelle se font sous un verrou commun. Une clé partagée déjà renseignée
doit correspondre et aucune autre valeur partagée ne doit contredire
l’exécution. Les messages peuvent compléter l’exécution avec d’autres clés.
Une relance rejoue les messages acceptés avec leurs règles de corrélation
si la dernière version peut les accepter.
[BPMN 2.0.2, § 13.4.4](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=467)

Lorsque plusieurs événements de début Message d’un même processus participent
à une Conversation déclarée avec ses `messageFlowRef` et ses clés, le premier
message lance une exécution. Les suivants ouvrent leurs flux dans cette même
exécution tant qu’elle est active et que leur clé de Conversation concorde.
Un flux peut pointer vers le début ou vers la bordure de son pool. Dans ce
dernier cas, le moteur utilise le Message déclaré sur le flux ou sur
l’émetteur pour trouver une réception unique. Le regroupement se fait par
pool destinataire. Deux pools qui partagent le même processus démarrent
des exécutions distinctes, même si la clé de Conversation est identique.
Le moteur enregistre aussi les messages reçus avant l’initialisation du run et
ouvre leurs flux après le premier début.
Le routage vérifie aussi les autres clés déjà renseignées et le modèle figé.
Une relance rejoue les messages de début déjà acceptés si la révision courante
les accepte. Les groupes de passerelles instanciantes dans une seule Conversation restent à traiter.
[BPMN 2.0.2, § 13.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=456)

Un `messageFlow` vers un `startEvent` Message de premier niveau utilise le même
mécanisme d’admission. Le destinataire doit être une définition active de la même collaboration
et du même propriétaire. L’agent et le demandeur de l’émetteur doivent pouvoir la
lancer. Le message attend si la définition est absente ou si plusieurs copies
actives correspondent. La création du run, la demande de démarrage et le reçu de
livraison sont enregistrés ensemble. Une entrée déclenchée par message peut coexister avec un
début manuel. Une définition qui propose uniquement des débuts Message attend
une livraison avant de démarrer.
[BPMN 2.0.2, § 10.5.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=268)

Un début Message dans un sous-processus événementiel s’abonne pendant
l’activité de sa portée englobante. La livraison et l’admission du
sous-processus partagent la même transaction. En mode interruptif, le moteur
arrête les activités de cette portée avant de lancer le traitement du message.
En mode non interruptif, chaque nouveau message correspondant peut ouvrir
une instance tant que la portée reste active. La donnée scalaire reçue peut
être liée à une propriété BPMN.
[BPMN 2.0.2, sous-processus événementiels](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=204)

Un début Multiple dans un sous-processus événementiel arme les Messages,
Signaux et échéances Timer dans chaque portée englobante.
Un déclencheur suffit en mode Multiple. En mode Parallel Multiple, le moteur
conserve les reçus dans l’exécution et attend un reçu de chaque déclencheur.
Le dernier reçu admet une seule occurrence du sous-processus. En mode
interruptif, l’arrêt de la portée commence à cette admission. En mode non
interruptif, les reçus excédentaires peuvent former un nouveau jeu tant que
la portée reste active. La sortie de la portée efface les reçus incomplets.
Un Message accepté avant le déclenchement renvoie `pending_scope_start: true`
avec l’identifiant de l’occurrence qui a armé l’abonnement. Le début
enregistre les déclencheurs qui l’ont activé et applique leurs données.
L’édition structurée des déclencheurs, les combinaisons avec Error,
Escalation ou Compensation restent ouverts.
[BPMN 2.0.2, § 10.5.2, tableau 10.86](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=274)

Dans le flux normal, un événement intermédiaire Multiple reçoit un Message,
un Signal ou une échéance Timer. Il laisse passer le jeton
au premier déclencheur admissible. Avec `parallelMultiple="true"`, ses
reçus restent associés au jeton jusqu’à l’arrivée de tous les déclencheurs.
Le moteur applique les données reçues et reprend le
flux une fois. Une passerelle événementielle exclusive d’un processus
actif garde ses autres branches ouvertes tant que l’attente parallèle est
incomplète. Si une autre branche gagne, les reçus partiels sont abandonnés.
Les débuts par passerelle événementielle, l’édition structurée restent à couvrir pour ces réceptions.
[BPMN 2.0.2, § 10.5.4 et § 10.6.6](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=279)

Un événement intermédiaire émetteur Multiple peut combiner Message, Signal,
Escalation et Compensation. Chaque jeton publie les résultats de son
occurrence. Les livraisons, les demandes de compensation et les reçus
d’escalade sont persistés avec l’état de l’occurrence. Un flux de message
invalide empêche toute émission de cette occurrence. Le jeton poursuit le
flux après les compensations synchrones et les accusés d’escalade attendus.
Un gestionnaire d’escalade interruptif arrête la portée et ferme le chemin
normal. Le résultat Link peut reprendre le flux au Link récepteur du même
nom dans la portée courante. L’émetteur garde uniquement ses flux de
séquence entrants. Le nom d’un groupe local peut être modifié depuis le
récepteur. L’import et l’export conservent les résultats, leurs associations et
les références de définition. Le diagramme affiche le pentagone plein dans
le double cercle. Les réceptions combinées avec Link, les associations
partielles et l’édition structurée des résultats
restent à couvrir.
[BPMN 2.0.2, tableau 10.89](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=282)

Un `boundaryEvent` Message reçoit un message pendant l’activité désignée
par `attachedToRef`. Avec `cancelActivity="true"`, le moteur arrête cette
activité et ses descendants avant d’ouvrir la branche de bordure. Avec
`cancelActivity="false"`, le flux de bordure et le flux normal peuvent
progresser indépendamment dans le profil BPMN. L’attente disparaît à la fin
de l’activité. Une association directe peut affecter la valeur scalaire reçue
à une propriété du processus.
[BPMN 2.0.2, événements de bordure](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=283)

Une bordure Multiple peut combiner Message, Signal et Timer.
Un déclencheur suffit en mode Multiple. En mode Parallel Multiple, chaque
occurrence de l’activité conserve ses propres reçus jusqu’à l’arrivée de
tous ses déclencheurs. Avec `cancelActivity="true"`, le dernier reçu
déclenche l’arrêt de cette occurrence et de ses descendants. En mode non
interruptif, le flux normal continue et la bordure peut s’activer de
nouveau tant que l’activité reste active. L’achèvement de l’activité
désarme la bordure et retire ses reçus incomplets. Le diagramme distingue
les deux marqueurs et l’inspecteur permet de modifier l’interruption.
La composition avec Error, Escalation, Cancel et Compensation, l’édition
structurée des déclencheurs restent à couvrir.
[BPMN 2.0.2, tableau 10.90](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=286)

Une fin Message émet le message pour chaque jeton qui l’atteint. Le processus
continue tant qu’un jeton reste actif. La fin Message simple accepte un flux de
message sortant par collaboration. Une fin Multiple peut émettre plusieurs
Messages pour un même jeton. Chaque port d’entrée correspond au
résultat occupant la même position dans le XML. Les associations continuent
à référencer les ports par identifiant. Un flux sans `messageRef` peut déduire
le Message de son destinataire si la déclaration est unique. Plusieurs résultats
peuvent utiliser le même Message et le même flux. Chaque résultat a sa propre
livraison et conserve ses données. Si les résultats utilisent des opérations
différentes ou mêlent une opération déclarée et une opération absente, chaque
flux doit identifier un seul cas à la réception. La livraison vérifie cette
sélection dans le modèle destinataire.
Le moteur valide tous les flux avant d’enregistrer les émissions. Une fin
Multiple peut aussi émettre des Signaux et des Escalades, chacun avec ses
propres données. Le moteur enregistre ces résultats dans la même transaction.
Un Signal destiné à un sous-processus de la portée courante retarde la
fermeture jusqu’à sa livraison. Une Escalade peut déclencher un gestionnaire
local interruptif ou non, ou remonter à l’appelant. Le moteur attend alors
son acquittement avant de terminer le jeton. Une fin Multiple peut associer
une Erreur à des Messages ou Signaux. Elle enregistre les émissions et le
détail typé de l’Erreur ensemble, puis interrompt la portée selon les règles
habituelles. Le gestionnaire ou l’appelant reçoit le détail dans le reçu
d’erreur. Un résultat Terminate peut accompagner des Messages ou Signaux. Il
n’a pas de port de données. Le moteur enregistre les émissions, interrompt
la portée courante et attend la confirmation de l’arrêt des activités. Un
sous-processus ainsi terminé rend la main à son parent. Un résultat Cancel
peut accompagner des Messages ou des Signaux à la fin d’une transaction à
compensation locale. Les émissions sont enregistrées avant l’interruption.
La bordure Cancel prend le relais quand les activités ont confirmé leur arrêt
et que les compensations sont terminées. La reprise conserve les résultats
déjà émis. Une fin Multiple peut aussi combiner Messages ou Signaux avec une
Compensation ciblée ou diffusée aux activités achevées dans la portée. Les
émissions et l’admission des gestionnaires sont enregistrées ensemble. La
fin attend les gestionnaires des demandes avec `waitForCompletion` et peut
terminer son jeton pendant une compensation asynchrone. Une Escalade locale
non interruptive peut être traitée pendant cette compensation. Lorsque
l’Escalade peut interrompre la portée ou remonte à l’appelant, le moteur la
conserve et attend les compensations engagées avant de la transmettre. Les
fins qui combinent Compensation avec Error, Cancel ou Terminate arrêtent
d’abord les activités actives. Le moteur réunit les compensations demandées
et celles que l’interruption déclenche, élimine les doublons et attend les
gestionnaires avant de poursuivre. Terminate ne déclenche que les demandes
explicites. Lorsque Terminate accompagne Cancel dans une transaction, le
moteur confirme une seule fois l’arrêt des activités, exécute la compensation
prévue par Cancel et ouvre la bordure d’annulation. Lorsque Terminate
accompagne une Erreur, l’interruption arrête aussi la portée de Terminate et
l’Erreur poursuit sa propagation avec ses données. Les combinaisons avec
plusieurs Erreurs, avec Cancel et Error ou avec une Escalade et un autre
résultat interruptif restent à traiter.
[BPMN 2.0.2, § 10.5.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=275)

Un travail Send ou un événement Message émetteur peut lire une propriété du
processus par `dataInputAssociation`. Un travail Receive, un événement Message
intermédiaire récepteur ou un début Message peut écrire une propriété par
`dataOutputAssociation`. La propriété, le port et la déclaration `Message` référencent le même
`itemDefinition`. Le moteur déduit la variable de la propriété. Il accepte
`xs:string`, `xs:boolean`, `xs:integer`, `xs:double` et les objets dont le
`structureRef` qualifié référence un espace de noms d’un import XSD.
Un `itemDefinition` et un port avec `isCollection="true"` utilisent
une variable tableau. Chaque élément est contrôlé selon le type déclaré.
L’import et la référence qualifiée restent dans le BPMN. Le moteur valide
la forme des valeurs typées et vérifie le type déclaré entre les participants.
L’émetteur doit avoir une valeur avant l’envoi. Le moteur la conserve avec le
message et écrit la variable destinataire avant la suite de la séquence. L’API
de signal accepte aussi une `payload` typée pour un message adressé à un run.
Une `transformation` XPath 1.0 peut relier des définitions de types
différentes. En entrée, zéro, une ou plusieurs propriétés peuvent servir de
sources. Un travail Send attend les sources déclarées qui manquent. Un
événement émetteur traite l’association au moment du déclenchement.
En sortie, l’expression lit le port du message ou les propriétés accessibles.
`getProcessProperty('nom')` lit une propriété locale, `getDataInput('nom')`
accède au port émetteur et `getDataOutput('nom')` lit le port récepteur.
Les `assignment` XPath 1.0 s’exécutent dans l’ordre après la transformation
éventuelle. Chaque expression `to` sélectionne la destination de l’association
ou un seul de ses champs ou éléments existants. Une affectation peut
initialiser toute la destination pour permettre aux suivantes d’en modifier
des champs. Les objets imbriqués suivent la représentation `field` et `item`
décrite pour la corrélation. Le résultat doit correspondre au type déclaré.
Le XML conserve les expressions, préfixes et identifiants après édition.
Les autres cibles XPath en portée, la validation des champs par un schéma
externe et les autres accesseurs de contexte restent à implémenter.
[BPMN 2.0.2, § 10.4.2 et § 10.4.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=250)
Quand toutes les occurrences actives sont en attente d’événement, le prochain passage
du planificateur est fixé à la première échéance ou réactivé par un signal reçu.

Un `sequenceFlow` v2 peut déclarer `galaris:loopReturn` dans `extensionElements`.
Son équivalent JSON est `loop_return: {amount, unit}`. Il constitue l’unique sortie
de la dernière étape du traitement et revient vers un IF à deux branches. La branche
Vrai est l’unique entrée du traitement et toutes ses branches convergent avant le
retour. La convergence ordinaire et le placement automatique ignorent le retour.

`amount` est un entier positif ou nul. `unit` accepte `seconds`, `minutes`, `hours`,
`days`, `weeks` et `months`. Les mois utilisent le calendrier UTC avec report au
dernier jour du mois si nécessaire. Le moteur enregistre l’échéance sur la prochaine
occurrence du IF dans la transaction qui termine le traitement. Le planificateur
réutilise les attentes persistées et le IF relit les variables au prochain test.
Voir la [décision 0321](../../../project/decisions/0321-process-if-loop-returns.md).

### Événement de fin Terminate

Un `endEvent` avec `terminateEventDefinition` agit dès le premier jeton reçu.
L’import accepte la définition locale et la référence à une définition globale
du même document. L’export écrit une définition locale. Le moteur enregistre
les occurrences à arrêter en bloquant leurs nouvelles admissions et leurs
résultats tardifs, puis attend la confirmation de l’arrêt des effets actifs.
Cette attente reprend après un redémarrage du moteur.

À la racine, cet événement termine l’exécution. Dans un sous-processus, il
arrête le corps courant et rend la main à son parent. Une instance parallèle
d’une activité multi-instance constitue sa propre portée. Une instance arrêtée
par Terminate ne contribue ni au seuil des instances achevées ni au tableau de
sortie. Les autres portées continuent. L’événement ne déclenche aucune
compensation et ne sélectionne aucune donnée de sortie.

### Débuts et fins implicites

Dans le profil à jetons BPMN, une portée dépourvue d’événement de début émet un
jeton sur chaque élément de flux sans séquence entrante. Si la portée ne
contient aucun événement de fin, les éléments sans sortie consomment leur
jeton à leur achèvement. La portée se termine lorsque tous les chemins et
gestionnaires actifs se sont terminés. Si une portée contient un début ou une
fin explicite, elle doit contenir au moins un événement de chaque type.

À la racine, un processus peut déclarer plusieurs débuts sans déclencheur.
Le lancement direct fournit alors `start_event_id`. L’API valide uniquement les
entrées du début choisi. L’identifiant est conservé avec la révision du run et
réutilisé à la relance. Chaque run émet des jetons sur les sorties de son seul
début. Depuis le Chat, l’événement choisi fait partie du dossier persistant,
du contrôle d’autorisation et du lancement du run. Deux débuts du même
processus peuvent avoir des dossiers distincts dans un même échange.

Une activité d’appel peut sélectionner le début sur chacun de ses flux
entrants. Le moteur utilise le flux qui a apporté le jeton et fige ce choix
dans le run enfant. L’export conserve le `targetRef` BPMN vers l’activité
d’appel et représente cette sélection dans `galaris:calledStartEvent`, une
extension du flux. Une référence `calledElement` conserve son nom et son
espace de noms à l’export. Le moteur résout un Process dans le document de
l’appelant ou ses imports directs et indirects. Le run enfant hérite de la
révision de l’appelant et conserve le XML du processus choisi. Un fichier
importé résout ses propres dépendances depuis son emplacement. Les appels
imbriqués suivent ces mêmes règles après modification du modèle ou reprise du
moteur. Les erreurs et les annulations suivent la relation entre l’activité
et son run enfant. Les codes explicites historiques et les références de la forme
`galaris:Process_<code>` désignent une définition enregistrée et accessible.

Dans l’éditeur, un appel direct sélectionne une définition native typée par son titre.
Le sélecteur, la validation de l’appelant et l’admission de l’enfant vérifient
le nom, le type, la nullabilité et les contraintes de ressources des sorties sélectionnées.
À l’admission, seules les valeurs d’entrée dont le nom et la valeur sont acceptés
par le processus appelé sont transmises. Ses valeurs par défaut complètent les données.
Si des entrées requises manquent encore, l’activité attend une réponse du demandeur
authentifié via le canal habituel des questions de processus. Une réponse valide
reprend la même tentative et le moteur revérifie la révision courante avant l’admission.
Sans demandeur authentifié, une entrée requise manquante met l’activité en erreur.
Les sorties supplémentaires restent dans le run enfant. Les appels à plusieurs débuts
manuels ou avec des ensembles d’E/S alternatifs utilisent les réglages BPMN explicites.
Le mode direct transmet uniquement les variables sélectionnées.
La validation signale les sorties attendues dont certaines fins atteignables omettent
la déclaration. Les branches parallèles certaines peuvent fournir leurs sorties ensemble.
L’API de l’éditeur demande confirmation avant d’enregistrer une rupture de contrat ou
d’archiver une cible utilisée. Le détail 409 liste les appels directs affectés des
définitions actives et lisibles. La révision attendue reste requise à l’enregistrement.

L’`ioSpecification` d’une activité d’appel déclare des ports nommés. Le
moteur vérifie les noms, les types et les ensembles avant de démarrer le
processus appelé. Une `dataInputAssociation` directe copie la valeur d’un
port du processus appelant ou d’une `Property` vers le port d’entrée de
l’appel. Une `dataOutputAssociation` copie la valeur retournée vers le port
ou la propriété de destination. Le nom de cette donnée peut différer du nom
du port. L’appel attend ses sources et une sortie requise absente met
l’activité en erreur avant l’intégration du résultat. L’éditeur conserve les
associations dans le XML et utilise les entrées du processus pour le lancement.

Une association d’entrée ou de sortie peut calculer sa destination avec une
`transformation` XPath 1.0. Elle peut déclarer plusieurs sources, y compris
des ports dont les types diffèrent de celui de la destination. Les
`assignment` s’appliquent dans leur ordre XML, après la transformation si
elle est présente. Chacune peut écrire la destination ou un de ses éléments
existants. Un échec empêche la publication des sorties de l’appel. Les valeurs
du processus appelant utilisées pour préparer l’appel sont conservées pour
évaluer les associations de sortie après une reprise.

Les `InputSet` sont examinés dans leur ordre XML. L’appel utilise le premier
ensemble dont les entrées requises sont disponibles. Si aucun n’est prêt,
l’activité attend. Un port facultatif est transmis quand sa valeur est
disponible. Le moteur vérifie la correspondance des ensembles, des types et
des règles de liaison avec le processus appelé avant le lancement, puis conserve
le choix avec l’exécution. Les `OutputSet` et leurs liaisons avec les ensembles
d’entrée déterminent quels résultats le processus peut retourner. Seules les
associations dont les ports de sortie ont produit une valeur sont appliquées.

Les ports évalués pendant l’exécution et la sélection d’un ensemble d’entrée
lors d’un démarrage par événement ou par collecte conversationnelle restent à
qualifier. Il reste aussi les affectations au-delà de la destination déclarée,
et les transformations des associations de collection externes.
[BPMN 2.0.2, § 10.3.6 et § 10.4](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

### Travaux globales BPMN

Une activité d’appel peut référencer un `globalScriptWork`, un
`globalUserWork`, un `globalBusinessRuleWork`, un `globalManualWork` ou un
`globalWork` du fichier courant ou des imports. Le moteur vérifie les ports
et ensembles de la définition référencée. Un travail
globale s’exécute dans l’occurrence de l’appel, dans l’exécution courante.
Les travaux manuelles et abstraites sont traversées comme éléments
non opérationnels.

Pour un script déclaré avec `scriptLanguage="text/x-python"` ou
`application/x-python-code`, le moteur utilise son exécuteur Python isolé.
Le script lit les valeurs typées par nom de port dans `input` et écrit les
sorties typées dans `output`. La révision admise conserve la définition
référencée et ses ports après modification ou redémarrage. Le résultat n’est
appliqué qu’après validation des sorties.

Un travail globale utilisateur attend la réponse de la personne désignée.
Le `humanPerformer` peut contenir une affectation XPath 1.0 qui sélectionne
un acteur humain déclaré dans le processus appelant. L’expression peut lire
les entrées préparées pour le travail. Le rôle sur l’activité d’appel prime
sur celui de la définition. Le moteur accepte également l’acteur configuré
sur l’appel. La demande présente les ports BPMN du travail demandé, et seuls
les résultats validés du répondant assigné alimentent les associations de
sortie. Une réponse identique peut être rejouée après reprise.

Une tâche globale de règles métier peut utiliser une opération de Service
déclarée avec `implementation="urn:galaris:workflow-tool:<opération>"`.
Les noms des ports d’entrée deviennent les arguments JSON de l’opération.
Les clés du résultat doivent correspondre aux ports de sortie. Le moteur
applique les droits de la connexion et les demandes d’approbation du Service.
Le résultat reçu est conservé avant son intégration et reste disponible après
redémarrage. Une implémentation indisponible interrompt l’appel avant
d’admettre une opération.

Les liaisons de règles métier par service Web BPMN, les autres formes
d’affectation et de rendu des travaux utilisateur et les autres langages de
script restent à qualifier.
[BPMN 2.0.2, § 10.3.7 et § 13.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

### Sous-processus incorporés

Un `subProcess` simple est une activité du processus parent. À l’entrée, le
moteur crée les occurrences du corps dans la même exécution et l’activité
reste en attente. Un corps peut comporter un événement de début sans type et
plusieurs événements de fin sans type. Un corps dépourvu de ces événements
démarre chaque chemin dépourvu de flux entrant. Les nœuds sans flux sortant
terminent leur chemin. Le moteur poursuit après la fin de tous les chemins,
y compris ceux des sous-processus imbriqués. Un corps vide se termine aussitôt.

L’import et l’export conservent les entrées et fins implicites du modèle. L’éditeur
représente le sous-processus replié et permet d’ouvrir son corps. Les activités
du corps utilisent le registre de variables du processus. Les associations de
données propres au sous-processus, les autres types de bordure et les autres
types d’événements de fin restent à traiter dans le profil BPMN.

### Événement de fin Error

Une **Fin par erreur** publie un code déclaré dans un `error` BPMN par
`errorEventDefinition`. Une bordure Error sur un sous-processus incorporé ou
sur un appel peut capturer ce code. Le moteur cherche de l’intérieur vers
l’extérieur. Dans une portée qui dispose d’une bordure compatible, le code
exact prime sur la bordure générique. Quand une bordure capture l’erreur, le
moteur arrête les descendants de l’activité avant d’activer la bordure. Le
flux normal de cette activité est fermé. Une erreur BPMN non capturée remonte
également par l’appel d’un autre processus. À la racine du run, elle termine
l’exécution en échec avec son code.

Le profil transporte le code de l’erreur. Les données d’erreur structurées
restent à traiter.

### Sous-processus événementiel Error

Un `subProcess triggeredByEvent="true"` peut avoir un seul début Error, avec
`isInterrupting="true"`. Son enveloppe ne reçoit aucun flux de séquence.
Il attend une erreur dans sa portée et la capture avant la bordure de
l’activité qui contient cette portée. Un code exact prime sur le début
générique. Après confirmation de l’arrêt des activités de la portée, le
moteur ouvre le corps du gestionnaire. Ce corps termine la portée dans le même
run et peut produire ses sorties, y compris à la racine. Une erreur levée
dans ce corps peut remonter à une portée extérieure.

### Sous-processus événementiel Timer

Le début Timer d’un sous-processus événementiel accepte une durée
`timeDuration`, une date ISO 8601 avec fuseau, une variable de date du
profil typé ou un cycle `timeCycle`. Une durée peut combiner des unités
calendaires et des unités fixes. Les années et mois entiers conservent le
jour de l’ancre quand le calendrier le permet.

Avec `isInterrupting="true"`, le gestionnaire attend l’arrêt des activités
de la portée avant d’ouvrir son corps. Avec `isInterrupting="false"`, son
corps s’exécute en parallèle du flux courant et participe à la fin de la
portée. Le contour du début Timer est alors en tirets.

Un cycle relatif tel que `R3/PT10S` déclenche jusqu’à trois traitements
à dix secondes d’intervalle. Un cycle peut aussi combiner une date de début
et une durée, une durée et une date de fin, ou deux dates. Les dates sont
assorties d’un fuseau. La portée ignore les échéances antérieures à son
ouverture. Après une reprise, les échéances déjà armées gardent leur date
prévue. Chaque déclenchement enregistre l’échéance suivante dans la même
transaction que l’admission du gestionnaire. Le mode interruptif consomme
au plus une échéance. Lorsque le flux principal se termine, la portée
attend les gestionnaires actifs et cesse d’en admettre.

Un événement Timer intermédiaire qui utilise un cycle consomme la première
échéance disponible pour son jeton. Les minuteurs littéraux fonctionnent
aussi à l’import d’un XML sans extension Galaris. Utilisez l’agenda de l’agent
pour programmer le lancement d’un processus.

### Minuteur de bordure BPMN

Un `boundaryEvent` Timer s’attache à une activité par `attachedToRef`. Le
diagramme affiche un double cercle sur la bordure et le XML conserve
`cancelActivity`. Une durée, une date ou un cycle ISO 8601 est armé au
démarrage de l’activité. En v2, une variable de date peut fournir l’échéance.

En mode interruptif, le moteur attend l’arrêt de l’activité et de ses
instances avant d’ouvrir la sortie du minuteur. En mode non interruptif,
chaque échéance admise ouvre sa propre branche et l’activité poursuit
son travail. Quand ce travail finit, le minuteur est désarmé. La sortie
normale attend les branches déjà admises jusqu’à leur fin ou leur arrivée
sur une partie commune du flux.

### Boucle standard BPMN

`standardLoopCharacteristics` s’applique aux travaux, aux appels de processus
et aux sous-processus incorporés pris en charge. `testBefore="true"` évalue
`loopCondition` avant le premier passage. Par défaut, l’activité effectue
un passage avant de tester la condition. `loopMaximum` borne le nombre de
passages et `0` rejoint directement la suite. Le compteur est persisté entre
deux passages. Le moteur attend la fin de toutes les branches d’un passage avant
le test suivant.

Ce profil exécutable demande une condition formelle XPath 1.0 qui renvoie un
booléen. Les variables du contexte sont accessibles par nom, par exemple
`$remaining > 0`. `$loopCounter` donne le nombre de passages terminés. Les
tableaux sont exposés comme des ensembles de nœuds XPath et les objets comme
des nœuds qui contiennent leurs champs, par exemple
`count($items[field[@name='status']='ready']) > 0`. Le document de contexte
expose aussi ces données sous `/data/variable[@name='items']`. Le profil
exécutable reste limité aux boucles dotées d’une condition formelle reconnue et
aux activités qui ne portent pas d’événement de bordure.

### Activités multi-instances

L’import et l’export utilisent `multiInstanceLoopCharacteristics` sur les travaux,
les appels de processus et les sous-processus incorporés pris en charge.
En XML, `isSequential="true"` sélectionne le mode
séquentiel et la valeur par défaut est le mode parallèle. Le profil exécutable
accepte une cardinalité entière littérale, une référence à une variable entière,
une expression XPath 1.0 qui calcule le nombre d’instances ou un objet de données
local de type collection. Pour un sous-processus,
`loopDataInputRef` référence directement la collection visible. Pour un travail
ou un appel, cette référence désigne son `dataInput` de type collection, lié à
l’objet de données par une `dataInputAssociation`.
Dans le profil typé, le nom de la collection et celui de `inputDataItem`
référencent deux variables distinctes du processus. Le tableau est figé au
premier passage et l’élément courant est en lecture seule dans le corps.
Une cardinalité nulle ou un tableau vide conduit directement à la suite.

Une activité d’appel multi-instance typée sépare les ports de collection des
ports de chaque invocation. Une association directe alimente
`loopDataInputRef` depuis une collection de l’appelant. Chaque
`inputDataItem` peut alimenter une entrée du processus appelé. Les ports
et ensembles de chaque invocation doivent correspondre à ceux du processus
appelé. Une valeur scalaire retournée peut alimenter `outputDataItem`.
Le moteur agrège les valeurs dans l’ordre des instances et publie le résultat
via `loopDataOutputRef` à la fin de l’activité. Les associations directes
utilisent des ports de processus, des propriétés ou des objets de données
de type collection visibles dans la portée.

`loopCardinality` accepte une référence XPath à une variable entière, comme
`$instance_count` ou `number($instance_count)`, et les calculs comme
`$instance_count + 1`. L’expression peut lire les propriétés déclarées du
processus et les ports d’entrée BPMN. Par exemple,
`count(bpmn:getDataInput('BatchPort')/item)` compte les éléments d’un port
collection. L’export BPMN conserve l’expression formelle, son identifiant
et ses espaces de noms. Le moteur fixe le nombre à l’entrée de l’activité et
le réutilise après une reprise, y compris entre lots parallèles. Une valeur
manquante ou un résultat qui n’est pas un entier compris entre 0 et
9 007 199 254 740 991 fait échouer l’activité avant de lancer une instance.

`completionCondition` accepte une expression XPath 1.0 qui retourne un
booléen. Le moteur l’évalue après chaque instance achevée. L’expression peut
lire les données du processus, le compteur de l’instance et les nombres
d’instances prévues, actives, achevées et terminées par interruption. Elle peut
aussi lire l’élément courant et, si une sortie est définie, les résultats déjà
collectés dans leur ordre d’admission. `getActivityInstanceAttribute` donne
accès aux compteurs par le nom ou l’identifiant de l’activité.

Si la condition devient vraie, le moteur arrête les instances restantes et
attend la confirmation de l’arrêt de leurs effets avant de poursuivre.
Les résultats intermédiaires de la collection restent locaux à la boucle.
Le seuil entier sur `$numberOfCompletedInstances` reste utilisable dans
l’éditeur.

En XML, `behavior="One"` avec `oneBehaviorEventRef` émet un Signal
à la première instance achevée. `behavior="None"` avec
`noneBehaviorEventRef` l’émet à chaque instance achevée. La référence
désigne une `signalEventDefinition` déclarée à la racine. Le Signal
transporte le compteur de l’instance et les nombres d’instances prévues,
actives, achevées et terminées. L’émission et l’achèvement sont enregistrés
ensemble. Une bordure Signal non interruptive lance son traitement
pendant que la boucle continue. Une bordure interruptive arrête les
instances restantes avant de poursuivre par la bordure.

Avec `behavior="Complex"`, chaque `complexBehaviorDefinition` peut
associer une condition XPath à un événement implicite qui émet un Signal
déclaré. La condition voit les compteurs et les données multi-instances.
Une association d’entrée peut calculer le contenu du Signal avec ce même
contexte. Toutes les règles vraies émettent, dans leur ordre XML, y compris
quand plusieurs ciblent le même Signal. Le moteur enregistre les émissions
distinctes avec l’achèvement. La boucle peut s’arrêter sur sa
`completionCondition` ou sur une bordure interruptive.

Le moteur enregistre la progression et reprend sans réadmettre une instance déjà
créée. En parallèle, chaque instance a une portée de convergence distincte et
elles peuvent se terminer dans n’importe quel ordre. Les écritures métier
explicites passent par l’intégration habituelle du processus et ses règles de
conflit.
Un travail multi-instance garde ses sélections d’entrées et de sorties. Chaque
instance a son propre reçu d’activité. L’inspection agrège l’état sur le travail et
donne accès aux occurrences d’exécution. Sur un travail ou un appel, le profil
typé prend aussi en charge `loopDataOutputRef` et `outputDataItem`. Le premier
référence un `dataOutput` de type collection lié au tableau de résultats par
`dataOutputAssociation`. Le second désigne une sortie scalaire sélectionnée sur
l’activité. Cette sortie est conservée avec l’occurrence. Le tableau est publié
dans la même transaction que l’activation du flux suivant. Il contient les
valeurs des instances terminées, dans l’ordre d’admission, et reste vide pour
zéro instance. Une sortie manquante ou une écriture concurrente incompatible
fait échouer l’activité.

Sur un sous-processus incorporé, `loopDataOutputRef` référence directement un
objet de données de type collection visible depuis le sous-processus.
`outputDataItem` désigne une variable scalaire que les activités du corps écrivent
et relisent dans la portée de chaque instance. Cette variable démarre sans valeur.
Les branches d’une même instance voient les écritures déjà intégrées et les
écritures concurrentes incompatibles provoquent une erreur. Dans un sous-processus
imbriqué, le même nom peut désigner une autre sortie scalaire locale. Le moteur
collecte la valeur lorsque toutes les branches de l’instance sont terminées. Il
publie ensuite les seules valeurs des instances terminées, dans l’ordre d’admission.

Le mode `One` signale le premier achèvement et le mode `None` chaque
achèvement. En l’absence de référence à un événement explicite, le signal
par défaut est destiné à la bordure Signal sans `signalRef` de l’occurrence
multi-instance. La bordure peut copier les compteurs dans une propriété BPMN
ou les lire dans une transformation XPath. L’édition du graphe conserve la
définition importée, qu’elle soit intégrée à la bordure ou référencée. Le
moteur reprend la livraison après un redémarrage et applique le caractère
interruptif de la bordure à toutes les instances restantes de l’activité.
[BPMN 2.0.2, § 10.3.8](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=222)

L’éditeur permet de choisir `All`, `One`, `None` ou `Complex`. Pour `One` et `None`,
il propose le signal par défaut et les signaux nommés compatibles. Une
nouvelle bordure Signal prend ce signal. Lorsqu’une bordure par défaut perd
son émetteur, l’éditeur signale l’erreur et conserve les liens de la bordure.
Le mode `Complex` dispose d’un éditeur de conditions XPath et de signaux nommés.
La modification d’une condition conserve ses espaces de noms et réutilise
les associations de données importées. Une liste de règles vide est valide
et n’émet aucun signal. [BPMN 2.0.2, tableau 10.29](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=222)

Une règle `Complex` peut également émettre un Message. Son événement implicite
est la source d’un flux de message vers un autre participant de la collaboration.
Une association d’entrée XPath peut construire le contenu à partir des compteurs
et des données de l’activité. Le moteur enregistre chaque livraison avec
l’achèvement qui l’a produite. Il réutilise la livraison des Messages et les clés
de corrélation de la collaboration. L’éditeur permet de modifier la condition
d’une règle Message importée et conserve son événement et ses associations.

Une règle `Complex` peut émettre une Erreur BPMN déclarée par son code. La
bordure compatible de l’activité multi-instance la reçoit en priorité. À défaut,
le moteur propage l’erreur vers le gestionnaire englobant. Il enregistre l’erreur
dans la transaction qui bloque les instances restantes, puis attend la
confirmation de leur arrêt avant d’ouvrir le chemin de traitement. L’éditeur
conserve la déclaration et permet de modifier la condition importée. Les données
d’erreur et l’arbitrage de plusieurs erreurs au même achèvement restent à qualifier.
[BPMN 2.0.2, § 13.3.7](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=463)

Les signaux et les expressions d’achèvement utilisent la même valeur de
`numberOfInstances`. Elle compte les instances déjà créées dans la portée
multi-instance, qu’elles soient actives, achevées ou terminées. En séquentiel,
elle augmente à chaque création. Le moteur conserve séparément la cardinalité
calculée au départ. [BPMN 2.0.2, tableau 10.30](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=223)

Les langages de cardinalité et d’achèvement autres que XPath, les autres
familles d’événements `Complex` et les autres combinaisons de bordures
multi-instances restent à couvrir. La correspondance `forEach` du § 14.2.2
couvre le comportement `All`. [BPMN 2.0.2, § 14.2.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=485)

### Événements d’escalade BPMN

Une fin ou un événement intermédiaire émet une escalade par son code BPMN.
Le moteur cherche un sous-processus événementiel compatible dans la portée
courante, puis une bordure compatible sur l’activité englobante. Il répète
cette recherche en remontant la hiérarchie des sous-processus incorporés.
Dans une même portée, le code exact prime sur un gestionnaire générique.
Une escalade sans gestionnaire laisse le processus suivre son cours.

L’admission du gestionnaire et l’émission sont enregistrées ensemble. Une
bordure ou un début interruptif attend l’arrêt des autres activités de la
portée avant de lancer le traitement. En mode non interruptif, une branche
est ouverte parallèlement au flux courant. L’éditeur crée les quatre formes
d’événement et conserve les déclarations XML intégrées ou référencées.

L’escalade peut déclarer un `ItemDefinition` via `structureRef`. Un port
et une association BPMN à une propriété de processus déterminent les données
émises ou reçues. Les identifiants des déclarations peuvent différer si leurs
types sont équivalents. L’association copie la valeur ou applique une
transformation XPath. L’admission du gestionnaire conserve la valeur
émise, que le gestionnaire peut transformer à son tour. Quand l’émission ne
fournit aucune donnée, la propriété du gestionnaire conserve sa valeur.
L’éditeur préserve les associations importées et affiche leurs variables.

Une escalade sans gestionnaire local remonte par les activités d’appel BPMN.
Chaque appelant examine d’abord sa bordure, puis ses portées englobantes.
L’émission reste en attente tant que la décision de l’appelant n’est pas
enregistrée. Un gestionnaire non interruptif et l’absence de gestionnaire
libèrent la suite de l’exécution appelée. Un gestionnaire interruptif attend
la confirmation de l’arrêt. Sur la bordure d’un appel multi-instance,
l’interruption arrête toutes les instances de cet appel. L’identité de
l’émission et le traitement de chaque appel sont conservés après reprise.
[BPMN 2.0.2, § 10.3.6](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=214)

Les règles d’achèvement multi-instances `Complex` peuvent émettre une
escalade. Une condition XPath s’évalue à chaque achèvement. Une association
peut calculer les données à transmettre à partir des variables et des
compteurs de cette instance. Le moteur enregistre chaque émission et résout
d’abord la bordure de l’activité multi-instance. Si plusieurs règles vraies
déclenchent une interruption au même achèvement, Galaris retient la première
dans l’ordre du document. Une escalade qui remonte par un appel attend la
décision de l’appelant avant d’admettre la suite de la boucle. L’éditeur crée
ces règles et préserve les associations de données importées.
[BPMN 2.0.2, § 13.3.7](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=463)

La création graphique des associations reste à couvrir.

### Compensation BPMN

Un événement intermédiaire ou de fin de type Compensation peut demander le
traitement d’une activité nommée par `activityRef`, ou des activités achevées
dans sa portée. Une bordure intercepte cette demande après l’achèvement de
l’activité. L’association BPMN relie la bordure au travail ou au sous-processus
marqué `isForCompensation`. L’activité associée reste hors du flux de séquence.
L’import et l’export conservent les définitions intégrées et les références
partagées du document, ainsi que les extrémités de l’association.

Le moteur persiste une admission par occurrence d’activité achevée et reprend
son exécution après redémarrage. Avec `waitForCompletion`, le jeton reste dans
l’événement émetteur jusqu’à la fin des gestionnaires. En mode asynchrone, le
flux normal peut continuer pendant le traitement. Le processus attend tous
ses jetons avant de terminer. Pour une association sur une activité
multi-instance, le gestionnaire reçoit une demande pour l’activité achevée.
Le moteur conserve les prédécesseurs de chaque jeton. Dans le profil typé,
il enregistre l’occurrence qui écrit la valeur d’une variable du processus
ou d’une propriété locale. Une entrée lue par une activité associe cet auteur
à l’occurrence qui consomme la valeur, y compris entre sous-processus. Une
demande générale compense dans l’ordre inverse des chemins parcourus et
des dépendances enregistrées. Les gestionnaires indépendants peuvent tourner
en parallèle. Quand une bordure non interruptive a ouvert un chemin, le
gestionnaire de ce chemin termine avant celui de l’activité qui porte la
bordure, même si cette activité finit plus tard. Une demande générale tient
compte des gestionnaires déjà lancés par une demande ciblée. Les exécutions
historiques dépourvues de ces informations et les portées non typées
qui utilisent des données suivent l’ordre inverse des achèvements.

Un sous-processus incorporé peut définir un gestionnaire événementiel sur
Compensation. Le moteur conserve un instantané de ses `Property` locales et
des données d’itération à chaque achèvement. Chaque gestionnaire restaure son
instantané dans une portée propre. Ses écritures locales restent dans cette
portée, tandis que les propriétés du processus parent gardent leur valeur
courante. Les instances séquentielles sont compensées dans l’ordre inverse de
leur achèvement. Les instances parallèles du même sous-processus peuvent être
compensées en parallèle. Un gestionnaire peut demander la compensation des
activités internes achevées de son instance d’origine.

Un processus appelé peut aussi déclarer un sous-processus événementiel de
compensation à la racine. Quand l’appelant compense une activité d’appel
sans gestionnaire de bordure, Galaris crée une exécution de compensation
liée à l’appelant, avec la révision figée du processus appelé et les données
à sa fin. Le gestionnaire peut compenser les étapes achevées de cette
exécution d’origine. Chaque instance d’un appel multiple conserve ses données
et suit l’ordre du mode séquentiel ou parallèle. La demande respecte
`waitForCompletion`, et une nouvelle demande réutilise l’admission existante.

L’import conserve les `Property` locales typées et leurs identifiants. Les
alias de variables doivent être distincts dans le document. Les activités
du modeleur proposent les variables visibles dans leur portée.

Lorsqu’une erreur BPMN remonte, le moteur arrête les activités en cours et
attend la confirmation de leur arrêt. Il compense ensuite les activités déjà
achevées dans les portées abandonnées. La bordure d’erreur ou l’état d’échec
n’intervient qu’après ces compensations. Les admissions sont persistées avec
l’erreur en attente, ce qui permet la reprise sans lancer deux fois le même
gestionnaire.

Un sous-processus événementiel qui intercepte le code d’erreur prend en
charge la compensation de sa propre portée. Les portées internes abandonnées
sont compensées avant son admission. Un événement Compensation placé dans
ce sous-processus peut viser une activité achevée dans la portée englobante.

Les lectures implicites des expressions et les dépendances via des données
externes restent à qualifier.
[BPMN 2.0.2, § 13.5.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=471)

### Transactions BPMN

Un sous-processus `transaction` utilise la méthode de compensation par défaut.
Une fin normale active sa continuation. Une fin Cancel doit appartenir
directement à la transaction. Elle interrompt les activités restantes, attend
leur arrêt et la compensation des activités achevées, puis active l’unique
événement Cancel interruptif attaché à la transaction. Une erreur qui remonte
hors de la transaction est traitée comme un incident. Elle suit la bordure
d’erreur applicable après l’arrêt des activités. Les compensations internes sont
écartées dans ce cas.

Les définitions Cancel intégrées ou référencées et la méthode de transaction
sont conservées dans le XML. Le moteur rejette une méthode externe avant le
début de l’exécution. Le raccordement aux coordinateurs externes, leurs messages
d’annulation restent ouverts.
[BPMN 2.0.2, § 10.2.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=208)

### Synchronisation dans l’éditeur

Un nouveau nœud **Synchronisation** possède au moins un antécédent et une sortie
inconditionnelle. Le mode `predecessors` utilise une passerelle complexe. Sa condition
d’activation regroupe les liens entrants par nœud source. Le seuil vaut un pour
**La première arrivée**, le nombre choisi pour **Au moins…** et le nombre d’antécédents
distincts si le seuil est omis. Les modes historiques `all`, `active` et `minimum`
conservent leur comptage par lien et leur représentation BPMN. Le BPMN exporté contient
la condition d’activation correspondante et réserve la sortie à l’activation.
Dans Galaris, le réarmement absorbe les arrivées de la même portée pendant
qu’un chemin encore actif peut alimenter une entrée restante. Il ne réémet
pas le lien de sortie. Les passages suivants utilisent un nouvel état d’attente.

### Passerelle complexe BPMN

L’éditeur et le XML conservent `complexGateway`, sa `activationCondition` XPath 1.0
et son flux par défaut. La condition est évaluée dès qu’un flux entrant a un
jeton. Une variable `$identifiant_du_flux` fournit le nombre de jetons en attente
sur ce flux. Une condition omise autorise l’activation à la première arrivée.

À l’activation, la passerelle consomme le jeton le plus ancien de chaque entrée
occupée et persiste la phase de réarmement dans la transaction qui crée les
sorties. Elle réévalue les chemins encore possibles dans la même portée, puis
consomme un jeton sur chaque entrée restante occupée. Les jetons excédentaires
restent en attente pour la prochaine activation. Les conditions de sortie voient
`$waitingForStart` à `true` pendant l’activation et à `false` pendant le
réarmement. Le flux par défaut s’applique dans les deux phases. Sans sortie
applicable ni défaut, l’activation échoue et le réarmement peut terminer sans
émettre de jeton.
[BPMN 2.0.2, sections 10.6.5 et 13.4.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

### Passerelle FOREACH

Le profil v2 propose **FOREACH** dans le menu **Boucles** des points de connexion.
Sa configuration nomme
`array_variable` (type `array`) et `item_variable` dans le registre du processus.
Ses deux liens inconditionnels portent `foreach_branch: each` ou `foreach_branch: done`.
L’export BPMN représente la passerelle avec les extensions Galaris
`activity_kind: foreach` et `galaris:foreachBranch`.
La branche `each` possède sa propre entrée, termine à ses feuilles et ne rejoint
pas `done`. Un événement Fin dans cette branche termine un passage sans déclarer
de sortie du processus.

Le moteur vérifie le type de chaque élément avant d’exécuter le traitement et conserve
un instantané du tableau. La valeur en lecture seule de `item_variable` est liée à
l’occurrence du traitement et accessible dans `data` suivant les sélections d’entrée
usuelles. Le lien `done` est pris après le dernier élément ou immédiatement si le
tableau est vide. Les définitions FOR historiques utilisent toujours leur sous-processus.
Voir la [décision 0322](../../../project/decisions/0322-process-foreach.md).

Utiliser `POST /api/processes/internal/runs/{run_id}/events` ou `process_run_signal`
avec `event_id` (UUID source), `name` et `correlation`. Il faut le droit de
contrôler le run désigné et une unique attente active correspondante. Un signal reçu avant
l’armement n’est pas mis en file. La réception et son reçu de déduplication sont persistés
ensemble sous le verrou du run. La pause laisse les attentes armées se résoudre mais
retient l’admission de leurs successeurs. L’annulation retire les attentes. Galaris
expose ce contrat pour les producteurs d’événements à configurer.

Une activité peut avoir un événement limite d’erreur, en plus de sa continuation normale.
La branche intercepte les erreurs qualifiées par le moteur natif, actuellement les HTTP
`4xx` hors `408`, `425` et `429`, et les échecs confirmés d’un calcul Monty.
`error_code` permet de filtrer le code. L’occurrence source garde l’erreur et
le journal conserve `node.error.caught`. Voir [0307](../../../project/decisions/0307-native-process-events.md).

Les IF configurés possèdent exactement deux sorties : `decision` pour True et une sortie
sans condition pour False. Le menu propose IF Python (`config.mode: code`), IF LLM décisionnel
(`mode: ai`, `ai_mode: llm`) et IF Humain (`mode: human`, avec un acteur humain).
Les tentatives durables exigent un booléen `decision`, sans l'intégrer aux variables du run.
Pour un IF humain, `prompt` fixe la question ou `human_prompt_variable` désigne une entrée
sélectionnée de type `string`. Une activité précédente peut construire cette entrée. Le texte
est figé avant l'envoi des boutons Oui/Non dans Messenger. Les IF agentiques historiques et
les IF historiques sans mode restent exécutables avec leur comportement d'origine.

Pour un IF `mode: ai`, `config.ai_mode` vaut `work` (défaut historique) ou `llm`.
Le sous-mode `llm` utilise `config.llm_profile` avec `model_field: decision_llm_id`.
`profile_id` et `fallback_profile_id` omis ou nuls héritent du profil courant et du profil de
secours par défaut. Le secours utilise sa propre colonne Décision après un échec récupérable.
Les anciens `llm_id` restent exécutables avec leur sélection directe. L'identité de l'inférence
reste liée à l'occurrence et un reçu acquis est réutilisé après reprise. L'annulation attend
l'arrêt de l'inférence. Les appels restent corrélés au run et à la tentative pour les coûts.
Voir [0231](../../../project/decisions/0231-native-if-ai-execution-modes.md).

Les travaux typées proposent quatre traitements : `work` agentique (défaut), `work` avec
`ai_mode: llm`, `code` et `human_work`. Les travaux LLM sélectionnent dans `llm_profile`
un niveau de texte parmi ultra low, low, standard et high, partagé par les deux profils.
Chaque profil fournit le modèle et l'effort de raisonnement de ce niveau. L'inférence durable
applique le secours de profil sur les échecs fournisseur éligibles et conserve un budget
d'une requête logique, sans réessai de sortie. Leur contrat
structuré est `{"output": {...}}` en valeurs JSON ordinaires ; Process le convertit selon
les seules sorties sélectionnées puis applique son intégration atomique habituelle.
Elles exigent un modèle texte et ne créent aucune Work. Code, travaux LLM et IF LLM/code
peuvent référencer tout acteur ou aucun. Les travaux agentiques et humaines conservent
leurs restrictions d'acteur ; déplacer un nœud ne change jamais son type.
Voir [0272](../../../project/decisions/0272-explicit-process-activity-types.md).

Les phases `preprocess`, `code` et `postprocess` utilisent `IsolatedCodeRunner`. L'adapter
Monty démarre un worker neuf par invocation : sous-ensemble Python sans montage, réseau,
fonction externe ni objet hôte. Limites : 32 Mo par VM, une seconde d'exécution, trois secondes
par requête et deux workers simultanés. Le worker est fermé avant l'utilisation du résultat.
Les intentions et reçus sont persistés ; seule une computation pure peut être recalculée
après perte de son résultat. L'intégration Process reste idempotente. Une phase absente conserve
son comportement par défaut ; une phase enregistrée vide prépare ou intègre des valeurs vides.

Avec `dataset_code: true`, le travail reçoit un snapshot JSON détaché des données du run. Les clés
utilisables comme identifiants Python deviennent des paramètres locaux ; toutes les clés restent
accessibles par `dataset["nom"]`. Un IF peut utiliser `return variable_2 != "pas mon projet"` ;
un travail retourne un dictionnaire de sorties ordinaires, converties et validées avant intégration.
Les données passent par le snapshot JSON. Le calcul Monty utilise uniquement ses entrées locales.

<a id="python-capabilities"></a>

### Python isolé et capacités de Services

Le type `python` utilise CPython via un superviseur sur hôte dédié.
Le programme suit la même convention de retour et de variables que `code`. Le mode créé
par l'éditeur fournit aussi `input_files`, la liste des références des pièces jointes.
Le programme peut affecter ou compléter `output_files` avec des objets `{"uri": "..."}`
et continuer à renvoyer ses variables par `return`. Process vérifie les nouvelles URI
avec les droits de l'agent exécutant avant d'ajouter les références au manifeste.
Les variables métier portant un nom réservé (`input_files`, `output_files` ou `call_service`)
restent accessibles par `dataset["nom"]`. Les octets passent par les capacités déclarées
comme `file_read` et `file_create`.

L'éditeur signale
une configuration de runner manquante ou invalide. L'exécution échoue si le runner d'origine est indisponible
au-delà de sa fenêtre de réconciliation. Les phases de préparation et d'intégration utilisent Monty.

Le nœud peut déclarer jusqu'à seize capacités sous `config.capabilities`.

```json
{
  "lookup": {"kind": "mcp", "operation": "file_read"},
  "items": {"kind": "rest", "operation": "synthetic_inventory"}
}
```

`call_service("lookup", {"uri": "galaris://processes/synthetic"})` rend la sortie MCP.
`call_service("items", {"method": "GET", "path": "items"})` rend le statut HTTP,
les en-têtes filtrés et le corps REST. Galaris vérifie les droits de l'agent exécutant
et les autorisations MCP en vigueur. Chaque appel possède une intention et un reçu liés
à l'exécution. Le broker refuse une nouvelle admission à partir de quinze minutes.
Il renvoie le reçu courant à l'identique pour une redélivrance du même appel. Il refuse
la réutilisation d'un identifiant remplacé ou accompagné de paramètres modifiés.
Si un effet externe a été admis et que son reçu manque, l'arrêt du runner conserve le
diagnostic `effect_outcome_unknown` et bloque la reprise en attendant une réconciliation.
Pour une création locale `file://` approuvée, Services peut confirmer la création dans
son journal. Le moteur utilise cette preuve liée à l'appel original pour terminer l'arrêt
et clôturer la Work de contexte sans recréer le fichier. Un appel sans preuve reste en attente.
La réponse MCP est persistée avant la clôture de sa Work de contexte. En cas d'interruption
à cette frontière, le worker poursuit la clôture à partir du reçu.

#### Réconciliation d'une insertion n8n

Pour une capacité REST de Python, réglez `rest_config.effect_receipt` sur `n8n_data_table_insert`
dans le Service, avec une URL de base se terminant par `/api/v1` et l'authentification
par en-tête `X-N8N-API-KEY`. La clé reste dans la Connexion active de l'agent exécutant et
autorise l'insertion et la lecture des lignes. Créez une colonne texte `operation_reference`
dans la Data Table. Le script appelle `POST data-tables/<id>/rows` avec une seule ligne
de valeurs scalaires dans `json_body.data`, sans ajouter cette colonne, d'en-tête ou de
paramètre de requête. Le broker ajoute une référence générée côté serveur et l'enregistre
avant l'envoi avec une empreinte de la requête et de la connexion effective.

Pendant l'arrêt, le worker cherche la référence par `GET` avec la connexion d'origine.
Une seule ligne portant la référence et les valeurs de la requête confirme l'insertion.
Une réponse absente ou contradictoire, ou un changement de clé ou de destination, laisse
le diagnostic actif. Le reçu confirmé clôt l'incertitude après l'arrêt de la sandbox.
Les autres opérations REST conservent le comportement générique. `make qualify-process-n8n`
exerce ce parcours avec une instance jetable de l'[API n8n Data Tables](https://github.com/n8n-io/n8n-docs/blob/main/docs/build/work-with-data/data-tables.md).

#### Déployer le superviseur

Utiliser une VM Linux dédiée avec Docker et le runtime `runsc`. Autoriser seulement
l'accès entrant TCP 8443 depuis le backend. Garder la VM hors des réseaux de l'API
et de PostgreSQL. Le superviseur utilise le socket Docker local pour créer et
supprimer les sandboxes. Chaque sandbox démarre avec un système de fichiers racine
en lecture seule, un répertoire temporaire borné et une seule interface loopback.
[Configuration gVisor pour Docker](https://gvisor.dev/docs/user_guide/quick_start/docker/) ·
[Réseau Docker none](https://docs.docker.com/engine/network/drivers/none/)

Construire les cibles `sandbox` et `supervisor`, puis publier et provisionner leurs
images par digest sur la VM.

```bash
docker build --target sandbox -t "$SANDBOX_TAG" process-runner
docker build --target supervisor -t "$SUPERVISOR_TAG" process-runner
```

Préparer un répertoire privé contenant `tls.crt`, `tls.key` et `token`. Le backend
doit faire confiance au certificat pour le nom DNS du runner. Utiliser un jeton
dédié aléatoire d'au moins 32 caractères ASCII. Utiliser un superviseur par daemon
Docker et conserver le volume nommé pour préserver les reçus après redémarrage.

```bash
docker run --name process-python-runner --restart unless-stopped \
  --publish "$RUNNER_BIND_IP:8443:8443" \
  --mount type=bind,src=/var/run/docker.sock,dst=/var/run/docker.sock \
  --mount "type=bind,src=$RUNNER_TLS_DIRECTORY,dst=/run/runner,readonly" \
  --mount type=volume,src=process-python-state,dst=/var/lib/process-runner \
  --env "PROCESS_PYTHON_IMAGE=$SANDBOX_IMAGE" "$SUPERVISOR_IMAGE"
```

Configurer `PROCESS_PYTHON_RUNNER_URL=https://<runner>:8443` et
`PROCESS_PYTHON_RUNNER_TOKEN` dans le backend. Les limites initiales sont quatre
sandboxes simultanées, 128 Mio de mémoire, un demi-cœur, 8 Mio de stockage temporaire,
quinze minutes et seize appels de capacité par exécution. Linux borne le groupe Docker
à 128 travaux, y compris les threads de gVisor et des hooks OCI. Dans la sandbox, Python
et ses descendants partagent une limite stricte de seize processus et threads.
Si le daemon Docker devient indisponible, le superviseur garde la place de la sandbox
occupée et réessaie le nettoyage avec un intervalle progressif plafonné à 30 secondes.
Le reçu d'arrêt est enregistré après confirmation de la suppression ou de l'absence
du conteneur. Rétablir l'accès au daemon permet au même superviseur de finir le nettoyage.
Qualifier l'ensemble sur la VM avec des processus synthétiques avant de l'activer
pour les utilisateurs.

Exporter les deux paramètres du runner de test dans l'environnement de qualification,
puis lancer `make qualify-process-python`. La commande utilise une base PostgreSQL
éphémère et exerce le transport TLS réel, un aller-retour de fichier avec le broker,
la perte d'un accusé de réception à deux frontières, l'arrêt d'une exécution distincte
des autres et le refus d'un dix-septième processus ou thread dans le script. Les scénarios
du broker vérifient la connexion REST de l'agent affecté, les révocations REST et MCP,
la perte d'une réponse REST après l'effet externe, ainsi que les refus d'expiration
et de rejeu. Le test d'expiration avance l'horloge du broker au seuil de quinze minutes.
L'essai d'endurance soumet 112 petits calculs synthétiques, à quatre en parallèle.
Chaque calcul vérifie son résultat et attend le reçu d'arrêt. La campagne dispose de
dix minutes, puis de soixante secondes pour confirmer l'arrêt des appels restants en cas
d'échec. Elle conserve le débit et les latences médiane et p95, mesurées de la soumission
au reçu d'arrêt, dans `artifacts/process-python-qualification/endurance-*.json`.

#### Worker Process

L'API supervise un processus de travail distinct dans l'image backend. Le worker possède
la progression périodique, l'admission, les effets de services et la réconciliation.
Les slots des appels longs sont indépendants. L'API applique les droits des destinataires
aux événements reçus par un canal Unix privé. La consultation HTTP et MCP lit les données
persistées. Les commandes explicites de contrôle conservent leur autorisation habituelle.

## Profil historique v1

`app.process.bpmn` compile le XML BPMN MODEL, extensions Galaris et placement BPMN DI,
vers le schéma `galaris.bpmn/v1`. Ce profil est un sous-ensemble exécutable explicite
de BPMN : les autres éléments sont refusés. Un graphe contient `nodes`, `flows` et
ses acteurs ; ses identifiants sont uniques, même dans
les corps imbriqués. Il a un début, au moins une fin, aucun nœud inaccessible ni cycle
brut. Les cycles métier utilisent FOR/WHILE structurés.

| Nœud | Configuration |
|---|---|
| `work` / `human_work` | `prompt`, acteur facultatif pour l'agent ; accès automatique au pool du run. |
| `if` | Conditions sur les flows, exactement une sortie par défaut sans condition. |
| `parallel` | Passerelle parallèle BPMN. Elle attend un jeton de chaque flux entrant et émet un jeton sur chaque sortie. |
| `for` | Expression de tableau `items`, `body` séquentiel. |
| `while` | `condition` testée avant chaque passage du `body`. |
| `call` | `process_code` ; données et fichiers actuels copiés vers le run enfant, dernière sauvegarde à l'admission. |
| `tool_call` | Opération MCP déclarée `tool`, arguments `input`, gouvernance commune. |
| `program` | `program_uri` et exécuteur qualifié enregistré par son module propriétaire. |
| `end` | Termine le flux ; sortie égale au JSON courant du run. |

Les arguments des outils peuvent utiliser `{"$expr": "data.amount"}`. Le contexte contient
`input`, `data`, `results`, `files`, puis selon l'activité `output`, `error`, `item`,
`index`. Arithmétique simple, booléens, comparaisons et accès JSON sont autorisés ;
appels, attributs privés, comprehensions et exponentiation sont refusés. Un champ absent
est nul ; même les branches court-circuitées sont validées. `data` est relu dans le
run avant chaque activité et condition. Les anciens schémas, affectations et
formats de résultat sont retirés à la lecture d'une définition, sans effet caché.

Chaque run possède son JSON métier dans `process_runs.data` et ses liens de fichiers dans
`process_run_files`, sans Dataset ni Document. Les données et pièces jointes héritent des
droits du processus. Les travaux v1 peuvent écrire `galaris://processes/runs/<uuid>/data` avec
`expected_revision` et utiliser `galaris://processes/runs/<uuid>/attachments/` pour les fichiers.
Dans un travail, `file_create` sur cette collection accepte le grant sourcé du run exact,
sans exiger que l'utilisateur nomme à l'avance l'URI de sa sous-collection. Les droits
Process restent vérifiés et un run terminé ne reçoit plus de fichiers. Pour les runs
typés v2, les activités rendent leurs `output_files` au moteur au lieu de publier directement.
Le moteur ne réécrit pas les modifications v1. États et reçus restent séparés des variables.
Les URI canoniques ne contiennent jamais de token ou d'URL de transport.
La première erreur d'exécution non interceptée interdit toute nouvelle admission et demande l'arrêt
des travaux et Runs enfants actifs. Une fois les arrêts confirmés, le run termine en
`error`. `error_code` est renvoyé dans l'inspection et affiché dans le suivi ; un code
fourni par un moteur enfant est conservé, sinon l'échec d'activité est `node_failed`.
Les anciens `catch`, `retry` et `error_handler` sont ignorés ; les branches réservées
à leurs traitements de secours sont retirées à la lecture des anciennes définitions.
Un effet Service ambigu n'est pas rejoué. Une écriture sur une révision dépassée échoue ;
le travail relit puis réapplique sa modification en préservant les autres données.
Un effet ambigu arrête aussi les nouvelles admissions et demande l'arrêt du run,
avec le code `effect_outcome_unknown`. Le debugger refuse reprise/pas avant réconciliation ; l'arrêt
reste incertaine tant que l'arrêt externe n'est pas confirmé.
Les activités Service ont un travail de contexte non agentique, sous lease et soumise à la
capacité du harnais. Une demande d'autorisation suspend ce travail ; sa décision reprend
la même tentative, tandis qu'un refus connu ferme proprement travail et tentative.

Les routes `/api/processes/internal` exposent définitions, validation, histoire,
restauration, partage, lancement, runs, occurrences, enfants, métriques et debugger.
PROCESS_READ/EDIT/LAUNCH/ADMIN se combinent avec les ACL. Les MCP personnels `galaris`
exposent les commandes et outils spécialisés. `file_read` fournit le BPMN et son graphe.
Les commandes de debugger acceptent `command_key` (UUID) et `expected_revision`.
La projection `operational` de l'inspection est partagée avec `file_read` sur l’URI de l’exécution : phases,
compteurs d'occurrences, attentes documentées, dernière activité et actions disponibles.
La lecture n'avance pas le moteur et ne déduit aucun blocage d'un simple délai.
Les droits de lecture et d'écriture du processus s'appliquent à ses runs, données et
pièces jointes. Partage et révocation sont immédiats, y compris pour les runs existants.
Aucun nouveau privilège ni grant de run n'est créé. La connexion dédiée `process`
conserve son rôle d'administration. Les filtres précèdent comptage/pagination, enfants
et métriques inclusives. Les snapshots de participants décrivent les affectations sans
constituer une ACL distincte. Voir la [décision 0198](../../../project/decisions/0198-process-run-data-and-files.md).
Leur reçu est enregistré avec la modification ; retransmettre la même commande après
une réponse perdue rend ce reçu sans effectuer un second pas. L'interface conserve
la clé tant que la réponse est incertaine et détecte les commandes concurrentes.

Les métriques distinguent coût facturé et valeur d'inférence, notamment pour les
abonnements. Elles exposent les totaux directs/inclusifs, par travail et par occurrence
exacte (boucles et retries compris), la devise USD et la date du calcul. Les descendants
non autorisés sont exclus et le total visible est marqué partiel. Le temps écoulé du
run part de l'admission ; les durées cumulées d'appels LLM restent une mesure séparée,
sans prétendre mesurer les traitements distants non corrélés.

L'initialisation des données du run est idempotente. En v1, les fichiers entrants sont
matérialisés via File Sharing puis publiés dans `core.storage` et liés par
`process_run_files.file_id`. Liens et reçus de copie sont atomiques ; une reprise
réutilise les reçus. Les URI exposées sont `galaris://processes/runs/<uuid>/attachments/<file-uuid>`.
Les références conservent URI d'origine, MIME et SHA-256. En v2, les références externes
conservent leur provider sans copie. Une révocation ou annulation pendant la préparation
n'admet aucune travail.
Les métadonnées moteur sont réservées au serveur. Les leases et quanta courts ne sont
pas des budgets métier ; il n'y a pas de plafond Process de coût, tokens, durée,
itérations ou profondeur. Les programmes documentaires restent conditionnels à leur
exécuteur. Les runs natifs/enfants sont exclus de la purge automatique externe.

Les reçus d'intégration et de préparation des fichiers sont
propres au run : aucun état d'exécution n'est écrit dans le contenu ou les métadonnées
des variables métier. Les processus internes n'ont jamais été déployés : aucune migration
de reçus ni table de transition n'est conservée.
Voir la [décision 0196](../../../project/decisions/0196-process-run-execution-state.md).

Voir la [décision 0197 sur le stockage BPMN](../../../project/decisions/0197-process-owned-bpmn-storage.md)
et la [décision 0174 sur le socle d'exécution](../../../project/decisions/0174-native-document-backed-business-processes.md)
et le [parcours utilisateur](../user/internal-processes.md).

## Acteurs et activités humaines

`execution_agent_id` est facultatif et nul par défaut. Les travaux utilisent l'agent du
lancement, sauf agent imposé par ce champ ou affectation explicite sur leur acteur (prioritaire).
Les corps de boucle héritent de ce défaut ; chaque processus appelé applique sa propre
définition. Le XML et le snapshot du run conservent ce champ. L'agent lance le processus
depuis le Chat ; les pages Process ne proposent pas de lancement manuel.

`actors` déclare au niveau du processus les rôles partagés avec ses corps intégrés. Chaque rôle
a un `id`, un `name`, un `kind` agent ou human, une couleur Solaire facultative et,
lorsque le titulaire est prédéfini, un `agent_id` ou un `user_id`. Le nœud référence
le rôle par `config.actor`. Les références réservées `_launching_agent` et `_agent_manager`
sont résolues côté serveur et figées dans le run.
Le rôle `_conversation_participant` provient de l’expéditeur humain identifié dans
le tour de conversation qui lance ou prépare le processus. Dans un objectif, il
désigne le responsable humain identifié, y compris lorsque l’agent lance le processus
pendant un cycle de l’objectif. Cette affectation n’accorde aucun droit de gestion sur l’agent.

Les rôles agent à déterminer prennent par défaut l’agent lanceur. Les rôles humains
à déterminer prennent l’interlocuteur identifié lorsqu’il existe. Les outils de lancement
acceptent `actor_assignments` pour préciser une autre affectation ou fournir un titulaire
humain lorsque le contexte n’en fournit pas. La lecture de la définition expose
`roles_to_assign` et les contacts humains éligibles. L’admission vérifie le périmètre
de gestion et l’activité des utilisateurs avant de conserver les affectations dans le run.
Les appels API et MCP, le code et les décisions en mode code sont automatiques.
Le BPMN produit par l’éditeur représente les acteurs dans les extensions Galaris. Les
couloirs d’acteurs historiques ne sont plus générés.

Une tentative humaine persiste `human_waiting`, ses instructions, entrées et son utilisateur
affecté avant toute réponse. L'outbox Process appelle un port de messagerie enregistré au
bootstrap. Conversation utilise les interactions canoniques Messenger : conversation de
lancement si son auteur est l'affecté, sinon contact joignable, puis Chat privé comme repli.
L'affectation reste un utilisateur Galaris actif ; une identité externe doit être reliée à
ce compte. Les routes `/human-work` et son formulaire sont retirés.

La demande `process_human_activity` exige une interprétation : le matcher déterministe ne
consomme jamais le prochain message arbitrairement. Le contexte conversationnel expose les
attentes de la portée exacte agent/connexion/Service/room/auteur. `process_pending`
fournit les contrats complets et la pagination ; `process_respond` reçoit la
référence choisie et les sorties typées. Les pièces jointes seules restent dans l'historique
avec leur URI source ; les valeurs `File` sont vérifiées par File Sharing, sans téléchargement
ni copie persistante. Une réponse incomplète ou ambiguë appelle une clarification.

L'enregistrement verrouille l'interaction, le Run puis la tentative ; sorties, utilisateur
actif et annulation sont revérifiés. Le résultat et le reçu Messenger sont commités ensemble.
Le même résultat est idempotent ; un résultat différent crée un conflit. Les erreurs de
livraison sont reprises sans abandonner l'attente. Les demandes devenues caduques sont retirées.
