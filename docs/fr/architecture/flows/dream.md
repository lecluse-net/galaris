<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/flows/dream.md">English</a></p>

# Flux Dream

`app.dream` exécute les travaux qui peuvent attendre une période d'inactivité. Il ne crée
pas de travail agentique et ne passe jamais par un driver.

## Signaux locaux

Chaque module déclare ses signaux dans le code avec des constantes de la forme
`module.nom_du_type`. Il choisit les données transmises et les traitements compatibles.
Après validation d’une définition, Process émet `process.definition_changed`.
Dream peut alors se réveiller localement quand les notifications interprocessus
ne sont pas actives. Son ordonnanceur conserve la responsabilité des travaux.

Les abonnés présents lors de l’émission reçoivent le contexte immédiatement.
Au redémarrage, le code réinstalle les abonnements. Les signaux passés ne sont
jamais rejoués. Toute configuration durable relève du module concerné.
L’ancien registre de règles et ses livraisons ne sont plus exécutés.

## Exécution autonome

```text
runtime supervisor
       │
       ▼
app.dream scheduler ──► garde Voice + activité travail
       │                         │ activité
       │                         └──────────► attente / préemption
       ▼
mécanismes ordonnés, un par un
       │
       ├─► classement Topic des messages, tours Voice, travaux et sessions Voice
       ├─► extraction Memory des travaux, rounds textuels et tours Voice
       ├─► apprentissage fondé sur les résultats observables des travaux
       ├─► projection déterministe des Process
       ├─► préparation des miniatures persistantes des fichiers
       ├─► détection et maintenance déterministes pilotées par Memory
       ├─► déclenchement de la réconciliation des liens Memory
       └─► aucun oubli destructif fondé sur l'inactivité
```

## Cycle

`resource.index_current_content` extrait et indexe les contenus courants détectés par
le catalogue, les Documents, le stockage natif et les travaux métier terminées.
Les e-mails admis utilisent le même mécanisme à partir des URI privées du compte.
Les analyses compatibles sont réutilisées avant toute lecture de contenu ou appel
d'embedding supplémentaire. La recherche par mots est disponible dès publication.
Une étape Dream distincte calcule ou renouvelle les vecteurs à partir des passages
déjà extraits. Le reçu contient l'identité et l'empreinte de la source. Une source
courante restaurée peut être réindexée en rejouant le reçu.

`memory.file_thumbnails` prépare les aperçus des fichiers du catalogue identifiés par
SHA-256 et des pièces jointes documentaires actives : images, vidéos, PDF, Office,
HTML, textes et modèles 3D autonomes (GLB, glTF, OBJ, STL, PLY). Aucun LLM n'est appelé.
Les rendus sont bornés et enregistrés atomiquement dans le stockage des miniatures.
Le reçu couvre une version de source ; les échecs suivent les leases et reprises Dream.
Le graphe et les documents relisent le même dérivé après vérification de la source.
Les formats sans rendu disponible conservent leur téléchargement et leur icône.

Un réveil appelle les mécanismes dans l'ordre de leur enregistrement. Chacun réclame au maximum un
sujet. Un mécanisme sans sujet ne produit aucun appel LLM. Une nouvelle activité prioritaire arrête
la séquence. Le début d'une conversation Voice annule en plus la travail délégué courante.

Dream ne déduit pas l'inactivité d'un délai approximatif : il lit la présence d'appels actifs dans
`app.voice` et l'existence de travail agentique runnable ou leased par la surface publique
`app.work`. Le worker est non critique pour la readiness.

## Témoin et reprise

`dream_receipts` est la source durable de couverture. L'identité d'un reçu est
`(mechanism_key, subject_kind, subject_id)` :

- aucune ligne : sujet jamais examiné par ce mécanisme ;
- `running` : lease en cours, récupérable après expiration ;
- `retry` : nouvelle tentative différée ;
- `success`, `result_count=0` : sujet examiné sans résultat ;
- `success`, `result_count>0` : effets appliqués ;
- `error` : budget de tentatives épuisé.

Les identifiants de mécanisme sont stables et ne comportent aucune version. Une évolution du code
ne rescane pas implicitement les sujets déjà traités. Lorsqu'un retraitement est nécessaire, il
doit être déclenché par une nouvelle identité de sujet ou une opération métier explicite.

La sortie préparée est conservée en JSON avant son application. Les effets utilisent des clés
d'idempotence dérivées du reçu et de leur position. Une interruption entre deux écritures ne
redemande donc pas une nouvelle décision au modèle.

## Classement et extraction

Les mécanismes `topic.classify_message`, `topic.classify_work` et
`topic.classify_voice_session` affectent les activités à un dossier thématique global. Les
messages couvrent les conversations textuelles comme vocales. Leur
politique de création est checkpointée avant application et respecte le mode
`DREAM_TOPIC_CREATION_MODE`.

`topic.classify_document` et `topic.classify_dataset` classent également les documents
Texte et Données sans sujet. `app.document` conserve leur FK nullable `topic_id` commune ;
les façades Texte et Données fournissent les sources de chaque type. Le reçu identifie la version de la ressource ; une
édition, une suppression ou une association intervenue pendant l'inférence empêche
l'application de la décision tardive. Le contenu et ses révisions ne sont pas modifiés.
Ces ressources réutilisent les sujets existants ; une création n'est appliquée qu'en mode
`auto`, car elles n'ont pas de conversation permettant de demander une approbation en mode
`propose`. Un reçu sans association n'est pas rescanné tant que la ressource ne change pas.
La fiche d'un sujet présente les documents et datasets lisibles par le compte courant,
sans étendre leurs droits. La fusion transfère les associations ; la suppression les détache.

Les mécanismes `memory.extract_work` et `memory.extract_conversation_round` attendent un Topic et,
pour les sources conversationnelles textuelles comme vocales, le contact
exact. Ils utilisent une unique décision structurée `CREATE`, `LINK` ou `IGNORE`, sans outil ni
MCP. Chaque acquisition conserve le reçu et la clé stable du mécanisme.
Le round réutilise aussi les transcriptions persistées et les analyses documentaires réussies
de ses travaux directement liées, pour l'agent et l'URI exacte d'une pièce jointe. Il ne lance
aucune acquisition supplémentaire. Écrit, transcription, extraction et interprétation restent
distincts, avec couverture, localisateur et version attestée ou inconnue. Un apport tardif
ouvre un nouveau reçu idempotent. L'application revalide le checkpoint ; lecture et rappel
écartent les nouveaux dérivés dont aucune preuve n'est encore disponible. Voir [0169](../../../../_bmad-output/decisions/0169-conversation-memory-acquired-evidence.md).

L’apprentissage procédural relève de l’[objectif d’auto-apprentissage](../../../../_bmad-output/decisions/0302-weekly-agent-retrospective.md).
Les anciens reçus Dream d'apprentissage restent disponibles dans l'historique.

## Effets déterministes

`memory.project_process` projette les définitions et résultats Process admissibles. Après chaque opération Dream réussie, le
scheduler inscrit dans `app.memory.automation` une réconciliation ciblée pour chaque nœud Memory
touché. La maintenance de `topic_contains`, `contact_contains`, `cycle_of`, `result_of` et des
suggestions thématiques n'est donc plus un mécanisme Dream : elle n'a ni reçu, ni jauge Dream, ni
appel de modèle. `MEMORY_LINK_RECONCILIATION_TRIGGER_MODE` permet de conserver ou désactiver ce
hook ciblé. Un sweep global peut aussi être inscrit selon l'intervalle
`MEMORY_LINK_RECONCILIATION_INTERVAL_HOURS`; il attend toujours que travaux et Voice soient inactifs.
La page des préférences Dream affiche la prochaine échéance et permet un lancement manuel
immédiat, exécuté dans la requête HTTP sans attendre l'inactivité.

Les politiques de doublon, contradiction et vieillissement appartiennent à `app.memory`.
Le mécanisme Dream `memory.maintain_findings` les exécute séquentiellement pendant l'inactivité :
Memory pilote, Dream exécute. Il ne fait aucun appel de LLM génératif et lit seulement les
embeddings déjà calculés lorsqu'une comparaison sémantique est nécessaire. Ses reçus assurent la
reprise et empêchent le retraitement d'une même révision avec une même politique ; ce travail
mécanique à haut volume est volontairement exclu des jauges Dream. Le vieillissement marque un
souvenir comme ancien sans le supprimer du RAG.

## Suivi opérationnel

Avec une connexion Samba ou Nextcloud en mode récursif, une demande explicite
d’indexation crée un parcours `queued` ou renvoie celui qui est déjà actif pour
la même racine et la même liaison. Le compteur de découverte tient compte de
`DREAM_FILE_RESCAN_SCHEDULE`. L’exécuteur Rust traite les parcours enregistrés
sans créer de balayage automatique des racines.

Lorsqu’il est disponible, Dream réserve une page de `memory.file_catalogue`
avec un reçu `file_directory`. La première réservation validée émet
`file.index.started`. File Share lit le dossier à distance hors transaction.
Chaque page applique au plus 500 entrées. Le curseur contient une empreinte de la
liste et la position suivante. Un changement de liste invalide cette position.
Le parcours conserve au plus 4 096 dossiers en attente, curseur courant compris.

Avant d’appliquer la réponse, le serveur vérifie la réservation, le parcours et
la liaison. Catalogue, liens Mémoire, progression et reçu sont validés
ensemble. Seul un parcours intégral émet `file.index.completed`. Une limite
d’entrées, de profondeur ou de dossiers en attente donne un résultat partiel.
L’épuisement des tentatives émet `file.index.failed`. Une annulation confirmée
émet `file.index.cancelled` une seule fois. Une réponse devenue obsolète après
annulation ou changement de connexion ne modifie pas le catalogue. L’absence
d’un enfant dans une liste ne suffit jamais à établir sa suppression.

Les sujets `file_fingerprint` lisent les octets complets de chaque fichier rencontré et
calculent SHA-256 sans LLM, y compris en mode URI connues et pour les pièces jointes Messenger.
La limite de 32 Mio de l'analyse ne s'applique pas au hachage : la matérialisation temporaire
utilise la taille annoncée, ou 64 Gio si elle est inconnue, avec le délai de transfert de
120 secondes. Une erreur utilise les tentatives Dream habituelles et ne publie aucune identité.
Les métadonnées de version sont vérifiées avant et après la lecture et avant l'application.
L'unicité SQL `(owner_agent_id, file_sha256)` et un verrou transactionnel par empreinte
sérialisent le rattachement des emplacements à une fiche commune. Notes et relations sont
préservées ; les anciennes fiches et révisions restent retenues pour l'historique.
Le résumé est acquis par agent et empreinte, puis partagé par ses copies courantes. Une
modification source détache seulement son emplacement ; une révocation invalide l'application.

Les routes en lecture seule `/api/dream/overview` et `/api/dream/receipts` exposent l'état du
scheduler, la couverture et l'historique paginé des reçus. Le contrat HTTP, les filtres et la page
Dream n'exposent aucune version de mécanisme. Le détail d'un reçu montre sa sortie préparée, son
coût, ses tentatives et sa dernière erreur. Ces routes exigent `DREAM_ACCESS` et la gestion
globale des agents. Les réglages Dream utilisent séparément `DREAM_CONFIG_ACCESS` ou
`DREAM_EDIT` ; l'indexation des fichiers utilise `FILE_INDEX_ACCESS` ou `FILE_INDEX_RUN`.

La page charge ces projections lorsqu'elle est ouverte, puis écoute les événements `dream.update`
du websocket authentifié. Les transitions du runtime et les changements terminaux des reçus
déclenchent une actualisation regroupée. Une reconnexion resynchronise la projection complète.
Cette lecture n'ajoute aucun worker et ne réveille jamais un mécanisme Dream.

## Extension

Un futur mécanisme implémente `DreamMechanism`, fournit une clé stable, s'enregistre dans le
registre ordonné et utilise le même reçu générique. Les sujets peuvent être des souvenirs, des
groupes de souvenirs, des agents ou d'autres objets durables. Aucun nouveau worker racine ne doit
être ajouté.
