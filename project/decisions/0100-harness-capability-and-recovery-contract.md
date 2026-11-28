# 0100 — Contrat commun des capacités et de la reprise des harnais

Statut : accepté — 14 septembre 2026.

## Problème

L’orchestration interprétait les checkpoints du harnais interne et des configurations
Hermès. Plusieurs vocabulaires de capacités divergeaient ; le harnais interne ne
possédait pas les mêmes réglages que les runtimes externes. Les tests avec factories
permissives pouvaient laisser passer une incompatibilité du véritable SDK.

## Décision

`app.agent` possède le contrat commun, l’admission et l’acceptation du résultat. Chaque
driver possède sa projection de cible et son interprétation de checkpoint. Le payload
reste opaque hors de ce driver. Une reprise est classée `safe`, `reconcile` ou `unsafe` ;
l’absence de contrat, une identité différente ou une enveloppe corrompue interdit le
redémarrage automatique. Un amendement conserve les preuves d’effets ; le driver peut
refuser le rebasage d’un historique distant.

La [décision 0214](0214-explicit-task-retry-fresh-inference.md) remplace, pour les réessais
manuels des harnais réseau gérés, la conservation obligatoire de l'identité décrite ci-dessous.
La récupération automatique conserve ce contrat.

Précision du 12 octobre 2026 : la préparation d'un réessai explicite appartient aussi
au driver, via le contrat facultatif `DriverCheckpointRetryPolicy`. Sans ce contrat,
le checkpoint reste inchangé. La façade interdit de changer son driver ou son identité
runtime. L'interne conserve sa préparation historique (`interrupted`, résultat de
tentative effacé, journal d'effets et historique conservés) ; les drivers distants
gardent leurs états, résultats et reçus pour observer la même exécution. Les anciennes
enveloppes réseau marquées `interrupted` sont réconciliées par observation, jamais par
une nouvelle soumission. L'autorité d'exécution reste nécessaire : absente, révoquée ou
expirée, elle interdit la reprise et n'est pas recréée par le réessai.

Précision du 19 septembre 2026 : l'amendabilité exposée et l'admission sous verrou
interrogent le même contrat de rebasage avant toute annulation ou modification d'objectif.
La vérification ne modifie pas le checkpoint. Une exécution possédée par un lease, ou
déjà admise, sans checkpoint vérifiable reste non amendable jusqu'à un point de reprise sûr.
Un checkpoint incompatible ou corrompu entraîne un conflit qui préserve le travail initial.
Cette vérification est déterministe et n'appelle aucun LLM. La conversation choisit toujours
le rattachement métier : deux résultats indépendants restent deux Tasks, même dans un
document commun. Le refus d'amendement n'autorise ni remplacement ni duplication implicite.

Le descripteur `galaris.harness-capabilities/v1` distingue les fonctions implémentées,
configurées, vérifiées pour la sélection et effectives. L’ensemble effectif est leur
intersection. `stream` reste accepté à la lecture des anciens enregistrements et est
normalisé en `streaming`. Une configuration ne crée jamais une capacité.

`app.harnesses` conserve les politiques par code de provider, y compris le harnais
interne. Elles ont une révision et une mise à jour optimiste protégée par verrou SQL.
Les droits PARAMS_EDIT et la gestion globale sont requis pour une écriture. Le même
formulaire configure tous les providers. Les limites d’exécution, d’inactivité, de
fermeture et de volume sont communes ; les plafonds propres au runtime restent
prioritaires. Les garanties de protocole et les fonctions natives non gouvernables
par Galaris sont descriptives, pas des interrupteurs fictifs.

Les restrictions des outils Galaris sont revérifiées à chaque appel, y compris après
création du catalogue MCP. Les actions de supervision sont également revérifiées lors
de leur exécution différée. Le défaut conversationnel reste indépendant du harnais
sélectionné pour les Tasks.

Une requête est copiée à la frontière : les mappings et modèles mutables ne sont pas
partagés avec le driver. Les callbacks de progression et de checkpoint sont bornés et
validés. La façade garde la publication des événements terminaux. Les chemins `run`
et `stream` passent par la même validation.

Précision du 16 septembre 2026 : `max_stream_bytes` cumule uniquement les événements
émis par le flux (`message` et `result`). Les sauvegardes de progression et checkpoints
remplacent un état durable et restent chacune bornées par `max_result_bytes`, sans
consommer ce cumul. Recompter leur historique complet à chaque sauvegarde interrompait
les Tasks longues malgré des événements et des états individuellement petits.
Les refus de volume indiquent la surface concernée, la taille et le plafond en octets.

L’annulation produit un reçu `requested`, `confirmed` ou `unknown`, avec portée locale
ou distante. Une requête acceptée n’est pas une preuve d’arrêt. Les appels concurrents
sont mutualisés, l’instance active est réutilisée et le délai est borné. Ce registre
est local au processus ; les leases Task et checkpoints restent l’autorité durable.
Chat Completions ne déclare ni annulation distante, ni reprise inexistante.

Les erreurs distinguent configuration, indisponibilité, protocole, quota, délai,
annulation, effet incertain et runtime. Un retry `never` reste interdit ; un retry
`reconcile` exige un checkpoint reprenable, même sans appel d’outil visible.
Une identité de run admis sans checkpoint bloque également la récupération automatique
après crash ou expiration de lease : l’absence de réponse ne prouve pas l’absence d’effet.

Précision du 26 novembre 2026. Les deux drivers embarqués d’une Task écrivent un
checkpoint sous le bail avant la première requête. Ils conservent leur résultat
final réussi avant de le rendre au scheduler. Après la perte d’un worker, la nouvelle
tentative applique ce résultat au même run sans autre appel fournisseur. Elle doit
présenter le checkpoint du driver et du run admis. Le harnais Pydantic ferme aussi
ses itérateurs dans le contexte asyncio qui les a ouverts, jusque dans le flux SDK.
Un arrêt entre deux fragments ferme le transport et libère l’appel avant la reprise.

Après une création durable de document, les deux drivers vérifient le droit courant
sur `file_create` et l’accès au document avant de réutiliser son reçu. Le résultat de
la Task contient le reçu même si le worker initial s’est arrêté avant de publier le
détail de l’outil. Une nouvelle tentative applique le plafond d’outils de l’admission,
en comptant les effets enregistrés et l’opération suspendue pour accord une seule fois.

Le serveur MCP agrégé des tâches Pydantic AI et Claude écrit un accusé durable pour
les opérations non idempotentes. La clé inclut l’agent, la tâche, le nom de l’outil
et l’identifiant de l’opération inscrit avant l’appel par le harnais. L’accusé rejoint
la transaction native lorsque le serveur la contrôle. Pour un serveur externe, il
est écrit à la réception d’une réponse MCP sans erreur avant sa transmission au
harnais. Cette trace contient uniquement les identifiants techniques. À la reprise,
le harnais vérifie la tentative active et réutilise l’accusé sans répéter l’appel.
L’état de la ressource peut être vérifié via une lecture sous les droits courants.
Un résultat sans accusé exige une preuve métier pour réconcilier une opération non
idempotente. Une lecture ou une opération déclarée idempotente peut être rejouée.

Les connecteurs peuvent enregistrer un vérificateur en lecture pour leurs outils.
Les deux harnais l’appellent seulement si l’accusé MCP manque à la reprise. Une preuve
positive autorise un reçu technique sans exposer de données du fournisseur au modèle.
Mail enregistre la liaison exacte dans l’écriture existante du journal d’envoi. Il
réutilise son état `sent` ou interroge le dossier Envoyés du compte d’origine par
Message-ID. La lecture IMAP se fait hors transaction SQL. Sans preuve, l’envoi reste incertain.

Pour les outils qui passent par l’autorisation MCP commune, le harnais associe
l’intention à sa tentative avant l’envoi. Le serveur valide le bail et inscrit la
prise en charge de l’opération dans la transaction qui autorise l’envoi. Un accord
humain passe à `executing` dans cette même transaction. Une seule prise en charge
est possible par opération. Après remplacement de la tentative, le harnais reprend
l’appel suivi dont l’envoi n’a pas été admis avant toute nouvelle requête au modèle.
Il conserve les arguments, l’identité et la réservation de l’appel. L’autorisation
courante est vérifiée et la même demande d’accord est retrouvée par l’identité de
l’opération, même si le checkpoint précédent a été interrompu avant de l’enregistrer.
Un appel pris en charge sans accusé reste incertain. L’absence de prise en
charge est une preuve uniquement pour les checkpoints qui déclarent ce suivi. Les
outils dont l’autorisation se prépare dans leur domaine suivent leur reprise métier.

Pour `file_create` à la racine `document://` ou `data://`, la ressource porte une clé
de création unique liée à l’agent, à la tâche et à l’opération MCP. Pydantic AI et Claude
peuvent retrouver le reçu de la révision initiale après une interruption entre le commit documentaire et
la sauvegarde du résultat dans le journal du harnais. La reprise vérifie la fonction et
l’accès au document avant toute inférence. Une clé absente ou inaccessible laisse l’effet
incertain. Le rapprochement ne s’appuie pas sur le nom ou l’existence d’un fichier.
Si le modèle repropose cette création à la reprise, les deux harnais comparent les
arguments applicables et leurs valeurs par défaut. Un changement effectif peut lancer
une nouvelle opération sous les droits courants.
Si l’appel retourne une erreur après la création, le serveur MCP recherche ce même
reçu sous les droits courants. Un reçu vérifié permet de poursuivre, et le rattachement
à la tâche est retenté dans une transaction séparée. Si le reçu reste introuvable ou
inaccessible, le journal conserve l’effet incertain et empêche sa répétition.
La Task possède la demande durable de rattachement, écrite dans la transaction
qui crée la ressource native. Le scheduler la traite indépendamment de la phase
de la Task. La réparation vérifie le reçu sous les droits courants puis applique
le rattachement sous le même verrou que les écritures ordinaires du jeu de ressources.

Quand la Console signale une issue inconnue, le checkpoint inscrit `waiting_for_console_receipt`
pour la tentative courante. Le harnais interne termine sa boucle. Pour Claude, la passerelle
vérifie ce checkpoint avant de réserver un appel physique et le flux du SDK se termine. Une
nouvelle tentative ne reprend la boucle qu’après avoir rapproché le reçu exact et les droits
courants. Un reçu `running` confirme uniquement le lancement d’un `console_start`.

Les appels Pydantic de l’exécuteur transportent la tentative figée à l’admission. Après
l’attente pour un créneau fournisseur, Galaris vérifie le run, le harnais et la possession
du bail. Pour les deux SDK, l’insertion de l’appel est sérialisée avec une éventuelle
reprise de la tâche, puis les verrous sont libérés avant la requête fournisseur. Une
réponse tardive termine la ligne qui avait été admise avec l’ancienne identité.

## Qualification

- `make tests-harness-contracts` : façade, harnais scriptable, checkpoints, configuration
  SQL, outils, adaptateurs, scheduler et frontière AST interdisant les branches par nom.
- `make tests-mutations` : les régressions injectées sur le terminal, l’isolation et les
  capacités doivent être détectées, dans des copies jetables.
- `make tests-harness-runtimes` : construit les quatre images, puis exécute leurs vrais
  SDK/binaires contre un modèle local déterministe. Réseau externe désactivé, données
  temporaires, aucun secret de production. Les digests et hashes de source sont conservés
  dans `artifacts/harness-runtimes/summary.txt`.
- `make validate` inclut obligatoirement les contrats et les images réelles.

Codex et Claude Agent sont épinglés à des versions explicites ; Hermès à un digest
amont ; DeepSeek à un commit et une version Pydantic explicites. Une mise à jour de SDK
nécessite de repasser ces gates. Le test réel a détecté puis permis de corriger les
options supprimées de DeepSeek et la projection MCP silencieusement ignorée par son
nouveau format de patchs.

## Limites explicites

### Continuation DeepSeek après erreur fournisseur — 12 octobre 2026

Le SDK peut rendre un `RunResult` avec du texte partiel et une fin de tour `error`.
L'adaptateur ne doit pas publier ce texte comme un succès. Pour une erreur HTTP temporaire,
il conserve l'instance SDK et la session puis soumet une consigne de continuation, avec les
limites réseau communes figées au lancement. L'historique natif reste autoritaire pour les
résultats déjà obtenus ; l'objectif initial et les outils ne sont pas rejoués par l'adaptateur.
Les appels sans résultat, autorisations ou reçus en attente et annulations bloquent la
continuation. Un acteur déjà arrêté avec un statut actif reste une issue incertaine : ce
correctif prévient la fermeture sur erreur temporaire, sans inventer une reprise après crash.
La qualification du vrai SDK provoque un HTTP 502 après une écriture autorisée et vérifie
la conservation du résultat d'outil dans la continuation et l'unique reçu d'écriture.

Aucun test ne prouve une fiabilité absolue d’un runtime tiers, d’un réseau ou d’un modèle.
L’interruption asyncio suppose un driver coopératif ; un arrêt matériel forcé exige
l’isolation dans un processus. Les tests d’images prouvent la compatibilité locale avec
le protocole simulé, sans qualifier les abonnements ni le comportement des vrais LLM.
Les harnais externes restent plafonnés à une Task simultanée ; augmenter ce plafond
exigerait un protocole distant d’identité, de contrôle et de réconciliation plus riche.
