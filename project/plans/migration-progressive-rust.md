# Migration progressive du backend vers Rust

- Statut `in-progress`.
- La cible est un backend Rust qui reprend les modules existants. La migration commence
  par l’exécution agentique, le streaming et les appels LLM.
- Le workspace Cargo est à la racine de `back/`. Il compile les sources Rust des
  modules `llm`, `agent`, `harness`, `task`, `conversation`, `services`, `plugin`, `core/dbadmin`,
  `core/authorize` et `core/user` depuis leurs répertoires existants. Les images
  du backend embarquent l’exécutable `galaris-runtime`. Le pilote Rust est
  sélectionnable hors développement à partir du protocole 86.
  [Décision d’architecture 0332](../decisions/0332-modular-rust-backend.md)

## Point de reprise — 3 décembre 2026

- Le gel `95034a9b` partage la projection `AIMessage`/`AIResult` et la
  clôture transactionnelle de l'inférence entre les passerelles Responses,
  Anthropic Messages et Chat signé. Trente-cinq tests sans SDK passent sur
  PostgreSQL isolé, y compris les déconnexions, le périmètre du lecteur et
  les fonctions clientes. Après redémarrage, la même inférence est lue
  par les lecteurs Rust et historique sans rappel fournisseur. Le témoin
  renforcé sur le même binaire avec une surcouche limitée au test voit
  exactement un événement terminal, en dernière position du journal.
- Le parcours navigateur bootstrap standard, capacités d'origine actives,
  renvoie encore 501 au premier message sur `ccad4ff4`. L'inscription et le
  salon fonctionnent, aucun appel n'est soumis. La première condition de
  refus observée est la capture mémoire Dream active. Le catalogue complet
  des outils autorisés reste une autre condition de bascule.
- Le gel `ccad4ff4` branche le résultat terminal commun Rust d'`app.agent`
  sur Chat texte (avec ou sans outils) et Voice, sans changer l'enveloppe
  persistée, les routes ni le pilote par défaut. Onze scénarios Chat passent
  sur PostgreSQL isolé sans Pydantic AI. Ils couvrent l'appel unique, les
  reçus d'outils après redémarrage, la révocation, l'annuaire et le rappel
  privé. La voix WebRTC sur l'image native sans Python passe le scénario
  Chromium avec secours après HTTP 503 puis raccrochage, sans publication
  du flux interrompu. Il reste à faire converger la requête, le routage et
  le flux des trois modes derrière la façade.
- Le protocole 86 ouvre la sélection explicite du pilote Rust hors développement
  avec le binaire empaqueté correspondant. Le pilote garde le code
  `rust_task_pilot` et les exécutions déjà admises gardent leur identité. La
  décomposition, le curseur et la synthèse de `PLAN` empruntent la voie Rust.
  Une réelle tâche forcée a franchi ces étapes et exécuté deux feuilles sous
  des baux distincts sans réappliquer les enfants, en développement et hors
  développement, sur PostgreSQL isolé et sans Pydantic AI. Le fournisseur
  OpenAI Responses synthétique a reçu exactement quatre appels. La
  matérialisation et l'orchestration Task restent dans l'hôte Python.
  Après interruption entre le résultat durable et sa consommation, une
  nouvelle tentative relit la décomposition ou la synthèse exacte sans
  doubler l'appel ou son coût. Une autre demande, un autre modèle ou un plan
  rejeté par les règles métier peuvent toujours demander un nouveau calcul.
  SQLx enregistre aussi le plan initial, son contrat et son coût sous le
  bail exact. La perte d'accusé après commit ne duplique ni la facturation
  ni les enfants. Un bail expiré ou une tâche en pause ne peut rien écrire.
  Le protocole 90 matérialise aussi toutes les feuilles ordinaires manquantes
  du groupe courant sous le bail exact de son ancêtre. Elles restent en pause,
  sans héritage du bail. La reprise conserve les identifiants, même si le second
  insert échoue ou si l'accusé de réception du lot se perd.
  Le protocole 92 enregistre aussi l'inventaire canonique vérifié, les étapes de
  la première vague de collection et son curseur dans une même transaction.
  La perte d'accusé restitue ce reçu sans relire le Dataset. Le protocole 93 couvre
  les vagues suivantes des groupes directs `data://` encore alimentés par cet
  inventaire figé. Les groupes plus profonds et la promotion des anciens alias
  gardent leur voie actuelle. Le protocole 95 clôt les plans racine simples
  à partir de la synthèse durable. Le protocole 98 avance aussi leur curseur,
  met la racine en attente et libère la feuille suivante dans la même transaction.
  Les deux opérations reprennent un commit dont l'accusé s'est perdu sans refaire
  les effets et sans lever une attente d'approbation.
- Sur v207, le relais autonome de la première vague de collection accepte
  le JSON `null` des anciens messages uniquement sur les deux nœuds de relais
  attendus. Vingt tests exacts et sans SDK passent sur PostgreSQL isolé. Après
  un arrêt entre le reçu et la confirmation locale, les deux premiers items
  s'exécutent avec un seul appel chacun, et aucune troisième feuille n'est
  créée. Quatre refus couvrent le Working Set absent, la révision différente,
  l'accès révoqué et le relais désactivé. La découverte préalable reste hybride.
  Ce scénario ne porte ni la deuxième vague ni la synthèse autonome de collection.
- Sur v215, 24 tests exacts et sans SDK qualifient deux vagues sous la même
  activation. Un redémarrage après le reçu physique de la troisième feuille
  la termine avec le même appel et la quatrième appelle le fournisseur une
  seule fois. La deuxième vague n'est pas créée si le Working Set disparaît,
  si la révision change ou si la propriété est révoquée. La découverte et la
  synthèse finale de collection ne sont pas encore autonomes.
- Sur v225, 25 tests exacts et sans SDK couvrent en plus la synthèse du
  groupe et la synthèse finale de la racine. Après un arrêt suivant le
  reçu physique de la racine, le même appel est repris et le GET renvoie
  `SUCCESS`. Le groupe ne se rouvre pas et une autre attente utilisateur
  reste inchangée. Un contrat d'artefact encore non porté est refusé
  avant la synthèse. La découverte de l'inventaire reste hybride.
- Sur v214, 13 tests sans SDK qualifient le parcours de relance native après
  l'échec local de lecture de la clé avant tout envoi au modèle. La tentative
  initiale et son reçu sont conservés. Deux clics concurrents n'ouvrent qu'un
  nouveau bail et un seul appel. Une tentative déjà soumise, le défaut de
  preuve et un bail actif sont refusés sans mutation. Ce port ne relance
  ni un PLAN, ni une tâche en coexistence avec un ordonnanceur Python actif.
- Les tâches directes et les feuilles à périmètre explicite peuvent monter
  des outils natifs de lecture auparavant omis. Les mutations gardent leurs
  descripteurs de preuve et leurs contrôles de bail. Le premier replay d'un
  checkpoint plus ancien ne peut pas élargir le catalogue admis. Le protocole
  86 a également qualifié la lecture et la reprise de tâches DeepSeek avec
  le rôle système, le champ de réflexion et le codec de flux du profil Rust.
- Pour la capacité fournisseur, SQLx écoute PostgreSQL et notifie les
  attentes Python en cours. Les publications restent liées au commit et
  une reconnexion réveille les attentes pour relire l'état durable. Le test
  sur PostgreSQL isolé couvre le rollback, le fan-out, la reconnexion forcée
  et la libération de la session lorsque le dernier abonné se retire.
- La voix a rejoué le parcours transcription, boucle Rust, synthèse puis
  persistance canonique sans Pydantic AI. Une autorisation différée reprise
  par le scheduler conserve le pilote et ne rejoue ni le modèle ni l'effet.
  Un nouveau tour vocal d'un agent configuré `internal` peut aussi utiliser Rust
  si les profils fournisseur principal et de secours sont compatibles. Le catalogue
  Conversation doit être local, ou ne contenir que des lectures externes qualifiées
  en Streamable HTTP. Les écritures et les catalogues non vérifiables restent en
  compatibilité. Le pilote de l'agent et le moteur des tours déjà admis ne changent pas.
  Les lectures d'un catalogue Voice SSE historique vérifié peuvent également utiliser
  Rust et le même reçu. Un catalogue mixte lecture/écriture reste sur son chemin initial.
  Les lectures MCP stdio déjà activées sont qualifiées sur le même parcours vocal.
  Un changement d'autorisation bloque la restitution sous le nouveau bail.
  Les lectures stdio à confirmer et les écritures distantes restent historiques.
  Chat utilise également Rust pour les lectures MCP distantes avec session
  Streamable HTTP historique, en production sur le protocole 86. Deep
  conserve aussi la session SSE historique pour une lecture autorisée,
  sans changement de client après soumission. Les écritures distantes
  et les autres transports ne sont pas toutes portées.
- Un tour Chat texte ordinaire peut livrer des pièces jointes au fournisseur
  via des références canoniques, sans SDK. Le worker revérifie le bail, les
  droits actuels et la révision du contenu avant envoi. Un document historique
  reste dans son message d'origine. Le journal et le checkpoint ne portent
  pas ses octets, et une reprise terminée ne relit pas le fichier.
  « Répondre maintenant » reprend aussi le même tour sous un nouveau
  bail après l'arrêt du brouillon, sans rejouer ses outils. Chat qualifie aussi la
  capture d'écran avec consentement de l'onglet d'origine. Le reçu canonique ne
  déclenche pas une seconde capture à la reprise et la suppression du fichier
  interrompt sa restitution. L'éditeur Document qualifie la lecture suivie
  d'une édition ou d'un renommage, la reprise des reçus et le refus après
  révocation. L'éditeur Process conserve son chemin historique.
  Les profils directs Groq, NVIDIA NIM, Hugging Face et Mammouth prennent
  ce chemin pour le texte ordinaire. Les essais sans SDK couvrent une réponse
  simple et une reprise après lecture gouvernée, sans nouvelle soumission
  de la première génération.
- Le lecteur Rust des checkpoints internes v1 à v5 répare les rejets
  prouvés et restitue un résultat terminal de la même tentative sans SDK
  ni appel fournisseur. Les scénarios PostgreSQL couvrent les identifiants
  réutilisés et le refus lorsque l'effet de la mutation reste incertain.
  Un checkpoint interne non terminal n'acquiert pas de droit de reprise
  par un autre pilote.
- Sur v223, un checkpoint v5 Chat Completions peut aussi restituer la
  lecture `task_get` et la réponse qui ont déjà un reçu. Le même run est
  repris sous le nouveau bail, sans relire la Task ni rappeler le modèle.
  Les 63 cas de reprise, dont 15 nouveaux cas Chat, et les 356 cas de
  sélection du binaire passent sans SDK ni surcouche. Le paquet de
  transition utilise `runtime-v120`, et l'ancien `runtime-v119` garde
  son périmètre Responses sans annoncer cette capacité Chat.
- Le lot R11 comprend la consultation SQLx des privilèges du rôle actif,
  le filtrage des paramètres, les transactions de session navigateur et
  deux reconcilers Storage. Ils ont des qualifications isolées distinctes.
  Les routes historiques de rotation et de déconnexion conservent leurs
  cookies, leurs contrôles d'origine et l'émission JWT de l'hôte. Le
  nouveau binaire possède les mutations SQLx. Le bootstrap clé de signature
  et identité Web Push et des actions historiques Goal et Memory ont aussi
  été exercés sur PostgreSQL isolé. Ce n'est pas encore la convergence
  complète sans Python. Le lot R11 bis valide les fiches de Service, la
  publication et le précontrôle WASM des archives signées en Rust.
  L'image Rust sert aussi les catalogues local et HTTPS signés. Elle garde
  l'état de révocation accepté lors d'une indisponibilité du catalogue et
  revérifie l'archive avant remise. Les trois actions Chat de DbAdmin sont
  compilées, avec compatibilité pour les anciens binaires à catalogue partiel.
- Le worker Process délègue à Rust le choix des arrivées prises par une
  convergence parallèle, inclusive ou implicite, et les blocages pertinents
  de la réinitialisation complexe. Process garde son verrou, la fusion des
  données et le commit du successeur. La recette couvre les cas Link/Timer
  après interruption sans créer un second successeur.
- L'image de qualification `native-http-stage` a démarré sans Python contre
  PostgreSQL isolé. Le même serveur est redevenu prêt après rétablissement
  de la base sans interrompre sa vivacité et a restitué l'état d'inscription.
  La sonde Compose utilise désormais le binaire Rust. Cette image ne sert
  pas l'ensemble des routes ni des workers et ne prouve pas R12. Le pilote
  Rust n'est pas encore le choix par défaut tant que les capacités manquantes
  imposent une compatibilité pour certains agents.
  Le protocole 94 admet les nouvelles tâches humaines textuelles `EXEC` sans outils ni
  pièces jointes sur une route Responses qualifiée sans repli. La configuration `internal`
  de l'agent reste inchangée. SQLx protège la provenance de l'exécution sous le bail Task,
  qui récupère un reçu fournisseur déjà enregistré sans rappeler le modèle ni élargir
  les droits du catalogue initial.
  Le protocole 96 étend ce passage aux outils de lecture strictement locaux
  dont le descripteur est figé sous le bail. Une autorisation devenue restrictive
  ou un résultat ancien absent empêche la reprise sans renvoyer de requête.
  Des recettes distinctes ont exercé les routes protégées des paramètres et
  des privilèges avec de vrais jetons du parcours existant. L'option native
  Socket.IO vérifie l'authentification, la montée polling/WebSocket et la
  diffusion d'une invalidation d'avatar après commit.
  La commande `dbadmin-initialize-schema` installe désormais la cible
  canonique sur une base vide avec l'Atlas de cette image. Elle tient le
  verrou DbAdmin commun. Un second démarrage ne réapplique rien, et un
  schéma existant divergent reste intact. Le reçu décrit le schéma
  seulement, pas les datasets, les contributions historiques ni un
  verdict complet de convergence. Le démarrage de production n'est
  pas basculé sur cette étape.
  Le candidat explicite `serve-native-http --bootstrap-compiled` exécute
  aussi les contributions de données compilées, dans l'ordre de leurs
  dépendances et sous le même verrou que le schéma. L'écoute HTTP ne
  démarre qu'après cette préparation. Le reçu distingue le schéma des
  contributions exécutées. Cette commande ne met pas à niveau un ancien
  schéma et ne remplace ni les actions historiques ni les contributions
  encore en Python.
  Sur une base vide, elle qualifie aussi l'exécution des actions initiales avant
  d'ouvrir l'écoute HTTP. Le reçu durable d'installation permet de reprendre après
  une erreur Atlas ou de données. Le démarrage suivant conserve les civilités
  modifiées par l'administrateur et ne rejoue pas les actions terminées.

- L'image autonome v131c démarre sans CPython sur PostgreSQL 17 vierge. Elle publie
  l'index livré de 552 pages et 4 697 passages en français et en anglais. Le
  rafraîchissement ne réécrit pas les passages inchangés et refuse une autre
  révision sans altérer l'index. Le parcours empaqueté inscrit un compte, crée
  une Task via HTTP et l'exécute avec `task-execute-native --task UUID`. Le
  fournisseur OpenAI Responses synthétique reçoit un seul appel. La relance ne
  modifie ni le résultat ni le registre. Sur PostgreSQL isolé, 33 tests sans SDK
  couvrent aussi la concurrence, la révocation, la perte de l'accusé après commit
  et l'issue incertaine sans double appel. Ce worker est une commande explicite
  pour les tâches texte admissibles, sans catalogue actif, Skill ni ressource
  jointe. Il ne remplace ni le scheduler général, ni le Dispatcher, ni le
  pilote par défaut. L'inventaire DbAdmin de cette image n'est pas entièrement
  compilé, donc ce démarrage ne qualifie pas la montée de version.
- Le replay natif Telegram a passé 43 tests sans SDK sur le même gel. La
  provenance, les droits et le rollback d'un échec tardif sont conservés. Une
  identité Galaris prouvée peut fusionner la projection avec Mail, mais
  l'inventaire ne déclare pas le reconciler Messenger entièrement compilé.
- V132 qualifie l'archivage HTTP des sous-arbres Task terminaux d'un même
  agent, avec conservation du registre LLM et notification Socket.IO après
  commit, enfants avant parent. Les 72 tests sans SDK couvrent droits,
  concurrence et rollback. Un sous-arbre actif, loué ou retenu est refusé
  sans effet dans le serveur autonome. Le retour historique `404` d'une
  restauration sur une tâche archivée n'a pas été modifié.
- Sur v132, la qualification TLS d'une activité BPMN Python déjà enregistrée
  exerce le vrai gestionnaire et le vrai bootstrap invité sans Python dans
  le serveur Rust. Les trois tests utilisent une fixture corrigée et
  substituent la frontière Docker/runsc. Le bail courant, le rejeu sans
  double lancement et l'arrêt sont vérifiés. L'admission BPMN, le broker et
  l'application du résultat au plan ne sont pas inclus dans le port.
- Le protocole 128 qualifie les feuilles d'un PLAN avec Skill Galaris et un
  catalogue complet réduit à `task_get`. La synthèse termine après reprise
  sans rappeler le premier modèle ni relire la Task. Le droit de lire le même
  objet et la disponibilité du Service sont vérifiés sans restituer un reçu
  devenu interdit. Les 13 tests ciblés passent sur v133 sans SDK. Aucun
  catalogue non qualifié n'est amputé pour ouvrir ce chemin.
- Sur v134, `serve-native-http --task-scheduler` ordonnance sans hôte Python
  le même périmètre que la commande `task-execute-native`. L'option ne change
  pas le scheduler hybride. Le parcours traverse les pages de tâches
  inéligibles et les lignes verrouillées. `SIGTERM` laisse finir l'appel en
  cours sans prendre le suivant. Les 37 tests PostgreSQL sans SDK couvrent
  aussi la reprise après interruption, avec et sans reçu fournisseur durable.
  L'image v134 sans CPython a aussi créé une tâche via HTTP, exécuté un seul
  appel au fournisseur témoin sans commande manuelle, puis redémarré sans
  nouveau traitement et sans modifier la tâche terminée.
- V134 qualifie l'admission de la récupération manuelle sur la route Task
  existante. Les 18 tests sans SDK vérifient le reçu après commit, les
  doublons, la révocation sous verrou et l'usage par le worker Rust déjà
  capable d'interruption. Le nouveau worker autonome ne déclare pas encore
  cette capacité. Le serveur autonome expose aussi une première exécution
  REST sur l'endpoint MCP standard. Les quatre tests confirment l'identité
  du compte pour un `GET` sans corps sur une copie de fiche signée, y compris
  après retrait du plugin. Les mutations et le mode sur demande restent
  hors de ce périmètre.
- Sur l'image v136c sans CPython, le worker autonome exécute aussi la
  commande de récupération d'appel émise via HTTP. La demande contient
  un reçu public inchangé et une preuve privée du compte, du rôle et de
  la session ou du jeton d'origine. Le worker revérifie cette autorité et
  le bail avant de fermer son transport. Une recette réelle ferme la
  connexion TCP du fournisseur témoin, conserve le reçu accepté et
  l'enregistrement physique annulé, puis redémarre sans renvoyer l'appel.
  Les 33 tests isolés sans SDK couvrent en plus la révocation entre la
  demande et l'exécution, la coupure avant en-têtes ou pendant le flux, et
  la perte de l'accusé après commit. Ce contrat ne prétend pas confirmer
  l'arrêt du calcul à distance.
- V136c qualifie aussi l'archivage d'un sous-arbre actif lorsque le bail
  natif n'a pas encore ouvert d'appel fournisseur. L'arrêt, la clôture du
  cycle Goal applicable, la coordination et les événements post-commit
  sont vérifiés par 74 tests sans SDK. Un appel fournisseur déjà en cours
  reste hors de ce périmètre d'archivage tant que son arrêt n'est pas
  confirmé. La notification Task native de démarrage et de résultat
  relit l'objet et les droits en vigueur avant diffusion.
- Sur v138, le worker autonome peut aussi confirmer l'arrêt local d'un
  appel ouvert par le même bail avant que le DELETE renvoie `204`. Le reçu
  durable partage l'identité de la demande d'archivage et de la tentative.
  Les 32 tests sans SDK couvrent révocation, conflit avec une récupération
  manuelle et reprise de la même demande après indisponibilité du worker.
  La recette dans le paquet sans CPython ferme effectivement la connexion
  du fournisseur, libère la capacité réservée et redémarre sans nouvel
  appel. Un transport historique non attesté n'est pas traité comme arrêté.
- Sur v137, les huit tests ciblés de pause et de reprise vérifient les
  sous-arbres sans bail à interrompre, les notifications liées au commit
  et un seul départ du scheduler natif après la reprise. La pause qui
  demanderait d'interrompre un bail actif est encore refusée sans le retirer.
- Sur v142, le worker autonome peut mettre en pause son propre appel
  actif. Le bail est conservé jusqu'à la confirmation de la fermeture
  locale ou à la lecture d'un reçu déjà durable. Une reprise avant cette
  confirmation ne rend pas le slot disponible une deuxième fois. Les 22
  tests sans SDK couvrent notamment le nouveau bail, le reçu terminal
  conservé et la perte du worker. Dans l'image sans CPython, le parcours
  pause puis reprise ne soumet pas de nouveau le slot consommé et une
  autre tâche DeepSeek utilise son coût de cache vérifié dans le même
  serveur. Les baux historiques sans preuve d'arrêt ne sont pas inclus.
- Le transfert des anciennes définitions Process accepte des boucles
  `FOR` et `WHILE` imbriquées et des branchements `IF` déterministes en
  conservant le XML, les droits et les exécutions. Les 31 tests de v136c
  couvrent Atlas, la collision sur une définition tardive et la reprise
  sans nouvelle expansion. Le transfert complet conserve une voie de
  compatibilité pour les formes historiques restantes.
- Sur v140, 56 tests qualifient aussi des boucles BPMN à condition standard
  bornée et des multi-instances à cardinalité littérale. Les tests Atlas
  vérifient la reprise et le rollback après collision ou source invalide.
  Les expressions XPath générales et les collections restent historiques.
- Sur v145, 67 tests sur PostgreSQL et Atlas étendent le transfert aux boucles
  version 2 avec déclarations typées et à la cardinalité multi-instance
  issue d'une variable entière déclarée. Le XML source, les droits et
  l'historique restent inchangés. Un échec tardif annule tout le lot, puis
  la reprise n'applique pas une seconde expansion. Les collections,
  expressions XPath calculées et références à des ressources restent hors
  du périmètre de ce gel.
- Sur v151, la migration préserve aussi les collections multi-instances
  avec leurs associations typées d'entrée et de sortie. Les 75 tests sur
  PostgreSQL et Atlas incluent l'exécution d'un Process migré après rollback
  et reprise. La dernière instance termine en premier, mais le résultat
  reste dans l'ordre des instances après recréation du moteur. Cela ne porte
  pas encore le moteur d'exécution BPMN hors de Python.
- Sur v141, le scheduler autonome accepte `deepseek-v4-pro` via Chat
  Completions quand le profil désactive explicitement le raisonnement. Les
  34 tests ciblés vérifient le coût et les jetons de cache, la coupure du
  flux ou sa fermeture locale, et la reprise sans second envoi. Un profil
  non qualifié ne soumet pas d'appel sur ce chemin.
- Sur v146, le scheduler autonome couvre aussi un effort de raisonnement
  explicite pour `gpt-5.4` via Responses et `deepseek-v4-pro` via Chat. Il
  refuse un profil ou un effort changé depuis la prise en charge. La trace
  conserve l'usage, pas les fragments privés. Les 44 tests passent sans
  Pydantic AI sur PostgreSQL isolé avec des fournisseurs synthétiques, sans
  changement du défaut ni nouvel envoi après une coupure locale.
- Sur v161, une Task texte directe sans outil peut aussi utiliser Anthropic
  Messages avec un profil Agent explicite `claude-sonnet-4-6`, effort `none`.
  Les 52 tests sans SDK sur PostgreSQL isolé couvrent huit cas Anthropic et
  les 44 régressions directes. Les compteurs de cache du fournisseur
  restent distincts. Un flux incomplet et une coupure ne soumettent pas un
  nouvel appel. Aucun fournisseur réel ni changement de défaut dans cet essai.
- Sur v172, le worker autonome exécute aussi une Task texte directe avec
  le profil Agent explicite `gemini-3.5-flash-lite` et l'effort `low`. Les
  63 tests sans SDK incluent 11 cas Gemini, dont les deux formes de relevé
  d'usage, la fermeture TCP et l'arrêt du worker en plein envoi. La reprise
  conserve le même appel et la même tentative, ne renvoie pas la requête
  et ne retient pas de permis. Le test utilise un fournisseur HTTP local,
  ne contacte pas Google et ne modifie aucun modèle configuré.
- Le paquet v146 sans Python a démarré sur PostgreSQL vierge et servi les
  lectures authentifiées Objectifs et Équipes. Sur un Goal injecté sans
  sa projection mémoire, le premier redémarrage a créé exactement la
  projection attendue. Le second a conservé son identifiant et la réponse
  API, et le même jeton a reçu `403` après révocation. Les quatre lectures
  Équipes sont également conformes à l'oracle Python en test différentiel.
  Sur v151, les 12 tests ciblés valident aussi le masquage des entrées dans
  les erreurs Goal, ainsi que l'agrégation et la visibilité sur les Agents
  référents. Les deux tests de rétrospective sur le même binaire utilisent
  la configuration de test adaptée à l'entrée DbAdmin actuelle.
- Sur v159, les écritures Équipes couvrent la création, la modification,
  le gestionnaire et les adhésions. La projection des accès Document fait
  partie de la transaction. La notification après commit ne transporte
  pas d'identifiant ni l'identité des membres. Les deux parcours lecture
  et écriture passent sans SDK sur le même binaire avec une ancienne
  assertion de lecture adaptée à l'autorisation de la nouvelle route.
  Sur v168, quatre tests exacts et sans SDK ajoutent le déplacement et
  la suppression logique, avec l'ordre et l'audit historiques. Les
  adhésions sources et les droits indépendants sont conservés. Une panne
  de projection annule la suppression, puis deux demandes mises en
  concurrence rendent `204` et `404` avec une seule paire d'événements
  anonymes aux rôles autorisés. L'accès exige `TEAM_ACCESS` et `TEAM_EDIT`,
  avec ou sans session web selon les identifiants déjà acceptés.
- Sur v160, les 111 tests ciblés sans SDK incluent les lectures HTTP du
  Chat interne, de ses salons et de ses messages. La visibilité est
  recalculée après changement de rôle ou de participation, et l'aperçu
  ne publie pas une sortie de Conversation non validée. La lecture
  d'activité attendue par le frontend est ensuite qualifiée sur v163.
  Cinq tests sur PostgreSQL isolé couvrent la pagination, la perte
  d'accès et les liens vers les seuls messages visibles du bon salon.
  L'envoi ordinaire, les salons externes et le flux live ne sont pas
  couverts par ces lectures. Sur v163, Chromium ouvre la liste Chat avec
  les réponses natives, mais un compte pouvant écrire et appeler perd son
  salon après les `404` des commandes et de l'état des appels. La preuve
  API n'est donc pas une preuve d'ouverture complète dans l'interface.
  Un compte lecteur sans ces droits rencontre encore un `404` du marqueur
  de lecture sur v163. Le même scénario Chromium passe avec le paquet
  v175 sans Python. La connexion, la liste, le message et l'activité
  persistée sont visibles, le marqueur renvoie `200` et le rechargement
  retrouve le salon dans la même session. Le panneau détaillé et l'envoi
  ne font pas partie de cette preuve.
  Les trois tests PostgreSQL du même binaire avec une fixture corrigée
  vérifient le curseur exact, les requêtes concurrentes et la révocation
  pendant un verrou, sans modifier la projection de l'Agent. Un salon
  externe est refusé avant mutation ou appel au bridge.
  La dictée du brouillon Chat passe sur v164
  pour un profil OpenAI direct. Le vrai POST multipart respecte le modèle
  et le quota, ne crée ni message ni fichier et cesse de renvoyer le texte
  si l'accès est retiré pendant l'appel. La suite élargie passe 46 cas sur
  47, puis le cas Anthropic intermittent et la dictée passent à la relance
  sur le même binaire.
- Sur v177, huit tests sans SDK qualifient la lecture à voix haute de
  l'éditeur avec un modèle OpenAI direct et la voix personnelle `alloy`.
  Les fragments et offsets Unicode sont comparés à FastAPI. Le quota
  existant est vérifié sans ajouter de facturation, l'annulation ferme
  la connexion et une révocation pendant l'appel bloque la livraison.
- Sur v185, six tests Rust et une sonde PostgreSQL qualifient le
  superviseur d'appels et l'admission du propriétaire. La réservation
  dure jusqu'à la fermeture confirmée du pair et l'ancien identifiant
  ICE ne peut pas ressusciter une session. Un banc séparé a échangé de
  vrais paquets Opus avec Chromium via un relais coturn UDP ; le banc
  vérifie la fermeture mais ne monte aucune route Voix dans l'image.
  Le wrapper asynchrone essayé ne prend pas en charge un relais TCP/TLS
  côté pair Rust. Une seconde recette sans fork utilise les ports Sans-I/O
  de la même bibliothèque. Sept scénarios passent avec coturn et Chromium,
  dont TCP et TLS côté serveur, les mauvaises CA et identité TLS, et les
  non-régressions UDP. Le raccord du moteur vocal reste à porter.
  Le crate Voice intègre désormais ce pair avec le verrou Cargo du workspace.
  Huit tests Rust et neuf scénarios Chromium/coturn vérifient l'Opus
  bidirectionnel sur UDP, TCP et TLS, ainsi que la libération du socket lors
  de la révocation, de la disparition du consommateur ou de l'arrêt du relais.
  Ces essais n'ouvrent pas la route Voix et ne couvrent pas encore le moteur PCM.
  Un banc suivant avec le vrai codec, Chromium, coturn TCP et PostgreSQL
  raccorde transcription, round et synthèse. La seconde prise de parole
  interrompt la première réponse. Une révocation pendant l'appel suivant
  laisse un reçu annulé, n'envoie pas de troisième synthèse et libère le
  socket. La détection de parole est injectée dans cette fixture. Le
  port Silero et le montage de la route publique restent à qualifier.
  Le détecteur Silero Rust avec les poids d'origine a ensuite concordé
  avec Python sur les 1 124 trames de la recette comparative. Un banc
  connecté sans détecteur injecté confirme que le silence n'ouvre aucun
  tour, que la seconde prise de parole plus faible interrompt le premier
  audio et qu'une révocation ferme le socket. Le montage HTTP et Socket.IO
  public reste une qualification distincte.
- Sur v168, quatre tests sans SDK qualifient les lectures associées et
  le contrôle explicite « Répondre maintenant ». Sous saturation seule
  la tentative déjà admise attend un permis, sans soumettre d'appel.
  Au retour du fournisseur, le reçu durable précède la publication
  de la réponse. Une perte d'accusé sur une tentative préparée par le chemin
  historique ne déclenche pas de second appel. Le binaire est exact, la
  seule surcouche corrige l'argument d'une fixture paramétrée. Le POST
  d'envoi ordinaire n'est pas activé dans cette composition.
- Sur v179, une composition de qualification ouvre l'envoi texte du
  compositeur pour un salon interne à Topic épinglé, sans outil actif ni
  politique non prise en charge. La preuve du modèle et du catalogue
  précède le commit du message et du round avec le brouillon. Une entrée
  refusée ou un échec SQL conserve le brouillon. Six tests HTTP sur
  PostgreSQL sans SDK vérifient une réponse visible après un seul appel
  Responses, sans « Répondre maintenant », avec la seule fixture de reprise
  historique corrigée. Les 17 tests de catalogue passent sans surcouche.
  L'écoute sur le réseau du conteneur exige un argument explicite. Deux tests
  vérifient la sonde de santé et le maintien de la garde de boucle locale
  pour une adresse fournie sans cet argument. Le montage par défaut ne change pas.
  Sur le paquet v179 sans Python, Chromium effectue une connexion réelle,
  envoie le brouillon par le compositeur, observe le round actif puis la
  réponse sans recharger. Le même identifiant reste visible après
  rechargement. Le processus modèle synthétique reçoit un seul appel.
  Ce trajet ne couvre ni les outils, ni les pièces jointes, ni la sélection
  explicite d'un autre Topic, ni les notifications Socket.
- Sur v196, sept tests exacts et sans SDK qualifient les notifications
  Socket du Chat texte interne. Un commit refusé ne diffuse rien. La
  réponse n'est annoncée qu'après le reçu fournisseur et sa publication
  dans le journal. Le rôle courant est relu à la diffusion, et l'événement
  personnel et le flux d'activité respectent leurs audiences distinctes.
  Le badge complet, le push et la voix ne sont pas inclus.
- Sur le même gel, quatre tests PostgreSQL valident le changement de
  rôle web avec la même famille de session et sans écriture de cookie
  par la route. Chromium réalise le vrai clic dans le menu, conserve le
  rôle au rechargement puis revient à l'affectation initiale. La lecture
  audio du message utilise la voix de son auteur, pas celle du lecteur
  ou de l'Agent impersonné. Six tests sans SDK couvrent la lecture,
  l'annulation, la révocation en cours d'appel et l'éditeur existant.
- Sur v201, huit tests HTTP sans SDK qualifient l'envoi d'un PNG joint à
  un Document. La référence canonique est liée au brouillon et au tour.
  Les octets sont vérifiés et envoyés une seule fois au modèle, jamais
  enregistrés dans le journal durable. Les tests couvrent les deux
  révocations et la perte d'accusé. La sélection des agents passe huit
  tests, la lecture des rounds quatre et le navigateur Document deux
  tests de droits et de publication. Son test adjacent de fournisseur
  externe signé n'a pas été exécuté dans cette image de test.
- Sur le paquet v205 sans Python, Chromium charge un PNG dans un Document,
  le choisit depuis le compositeur, l'envoie et ouvre l'aperçu. Le PNG et la
  réponse sont visibles après rechargement. Le fournisseur reçoit exactement
  un appel, avec un seul `input_image` dont l'empreinte est celle de l'original.
  Sur le même code Rust, un test HTTP couvre les refus d'aperçu et le retrait
  des droits du lecteur ou de l'Agent. Seule sa fixture SQL a été corrigée
  après le gel. Ce profil accepte un seul URI PNG distinct dans le transcript.
  Le remplacement d'une pièce jointe historique révoquée par un marqueur
  d'indisponibilité reste à porter.
- Sur v218, trois tests exacts et sans SDK qualifient les métadonnées de
  réouverture d'un Document, de son dossier et de ses pièces jointes.
  Les droits sont recalculés au clic. Une pièce retenue reste accessible
  par son URI exacte sans réapparaître dans la liste active. Le contenu
  est vérifié via le propriétaire Document. Le flux générique de contenu
  utilisé par `/files` n'est pas encore raccordé pour ces URI.
- Sur v231, quatre tests exacts et sans SDK qualifient ce flux pour la
  feuille HTML et la pièce jointe retenue. Ils vérifient les octets, le
  nom UTF-8, les plages HTTP, le cache privé et le retrait des droits. Le
  même descripteur est contrôlé et relu, et un fichier altéré de même taille
  est refusé. Chromium vérifie sur le paquet sans Python le véritable
  téléchargement HTML et l'aperçu du PNG retenu après rechargement. La
  pièce retenue reste absente de la liste active.
- Sur v212, quatre tests sur PostgreSQL isolé valident la boîte Chat par
  rôle et appartenance actifs. Les ponts activés contribuent aux questions.
  Les réponses non publiées ne sont pas comptées avant d'être visibles.
  Une correction des attentes de la seule fixture a été appliquée après
  le gel. Sur v213, 67 tests passent sans surcouche pour les emojis, leur
  classement individuel et ses parcours Chat voisins.
- Sur v213, neuf tests sans SDK ni surcouche exercent la dictée de l'éditeur
  via le vrai serveur HTTP. Le profil d'instance utilise Whisper sur OpenRouter,
  le choix personnel peut utiliser OpenAI direct. Le reçu conserve la
  transcription et l'usage, pas l'audio. Le quota, la taille et la révocation
  sont exercés avec des fournisseurs synthétiques, ainsi que l'arrêt et le
  maintien de la dictée Chat et de la lecture dans l'éditeur.
  Chromium confirme sur le paquet v213 sans Python deux captures WebM
  réellement croissantes du micro synthétique et un suffixe inséré une seule
  fois dans le brouillon de Goal. L'annulation ne crée aucun Goal et les
  fichiers gérés restent identiques. Une autre recette sur le même paquet
  sélectionne un emoji et le retrouve dans les fréquents après rechargement,
  sans nouveau message ni round.
- Sur v163, le serveur autonome accepte et exécute sur PostgreSQL un BPMN
  déterministe avec un départ, une décision exclusive et deux fins. Les
  deux résultats sont typés. Trois tests sans Pydantic AI vérifient les
  droits, le refus avant création pour un graphe hors profil et la reprise
  après un arrêt brutal au passage de la décision. Le même run reprend
  après expiration du bail et n'écrit chaque reçu de nœud qu'une fois.
  Le paquet v163 sans Python démarre aussi sur PostgreSQL vierge en mode
  production. Une requête authentifiée exécute chaque branche et obtient
  sa valeur typée. Le redémarrage conserve le même identifiant et les six
  reçus, et un deuxième compte ne peut ni lancer ni lire le run.
  Cette qualification ne couvre pas l'activité Python ni les appels BPMN.
- Sur v176, trois tests sans SDK qualifient le lancement d'une activité
  Python à entrées et sorties typées depuis le serveur autonome. Le même
  identifiant est repris après perte de la réponse du runner et arrêt du
  serveur. L'annulation reste en cours jusqu'au reçu d'arrêt. Le test
  exerce HTTPS, le superviseur et le bootstrap invité réels, mais
  remplace la frontière Docker/runsc. Le broker de Services n'est pas
  couvert. Sur le même gel, 39 autres tests qualifient la migration des
  paquets BPMN dont les appels restent dans leur document, y compris le
  rollback Atlas, le XML intact et les révisions d'enfant r2 puis r3.
  L'exécution du scénario de migration utilise encore le moteur historique.
- Sur v186, 32 tests sans SDK sur PostgreSQL et Atlas étendent le transfert
  aux `globalTask` et `globalManualTask` locales sans effet externe. Un
  conflit tardif annule la copie. Le rejeu conserve le XML, les droits et
  l'historique, puis le moteur historique franchit l'étape sans créer de
  Process enfant ni de Task. Les tâches globales opérationnelles et les
  imports sans source archivée restent hors de ce périmètre.
- Sur v189, quatre tests exacts et sans SDK qualifient un ScriptTask qui
  appelle un Service REST autorisé en `GET` via le runner HTTPS. Le reçu
  peut être renvoyé au runner sans rejouer le `GET`. Une perte de preuve
  après envoi entraîne un arrêt confirmé au statut `effect_outcome_unknown`.
  Un retrait de droit ou de connexion empêche la restitution. Un test
  supplémentaire sur le même binaire avec une fixture enrichie mesure la
  fermeture à 2,00 s avec le délai Service de deux secondes.
  Le runner, son superviseur et le bootstrap invité sont réels dans ces
  essais, la frontière Docker/runsc reste substituée.
- Sur v206, cinq tests exacts et sans SDK qualifient en plus une lecture
  MCP Streamable HTTP depuis un ScriptTask via le broker HTTPS. Le Service,
  le compte et l'activation sont vérifiés après la découverte. Le serveur
  MCP synthétique reçoit un seul `tools/call` malgré la perte du reçu côté
  runner. Une écriture déclarée, un outil non activé et une révocation
  sont refusés. Un arrêt gracieux ferme la session distante avant sortie
  en 2,00 s. Un arrêt brutal ne promet pas sa fermeture et la reprise
  n'envoie aucun deuxième appel. Cette recette ne remplace pas l'essai sur
  une VM Docker/runsc dédiée. `make qualify-process-python` s'arrête faute
  d'URL et de jeton du runner de test dans cet environnement.
- Sur v197, quatorze tests cumulatifs sans SDK et sans surcouche passent
  ensemble sur PostgreSQL isolé. Ils réunissent les parcours du runner
  HTTPS avec le broker REST, le transfert des tâches BPMN globales locales,
  les notifications Chat, le changement de rôle et la lecture des rounds.
  Le serveur de qualification n'est pas le paquet de production.
- Sur v208, 19 tests sans SDK passent sur un même binaire stock, sans
  surcouche ni saut. Ils réunissent les brokers REST et MCP, le runner HTTPS,
  le moteur BPMN déterministe, le transfert des tâches globales et son rollback
  Atlas, Chat, les rôles, les rounds et la troncature OpenAI. La frontière
  Docker/runsc du runner reste substituée.
  Le paquet HTTP sans Python reprend le binaire du builder à l'identique.
  Sur une base PostgreSQL 17 vierge, le PID 1 Rust démarre comme UID 1000 avec
  `--bootstrap-compiled` en mode production. La recette HTTP exécute les deux
  branches déterministes, refuse un compte hors périmètre et retrouve après
  redémarrage les mêmes identifiants et les six reçus sans les dupliquer.
  Cette preuve couvre l'installation fraîche, sans couvrir la mise à niveau.
- Sur v219, 28 tests sans SDK passent sur le même binaire stock et sans
  surcouche. Le cumul assemble le runner HTTPS et le broker MCP avec le
  Chat, l'envoi et l'aperçu du PNG, la boîte de réception, les emojis, la
  dictée, la sortie LLM sérielle et le changement de rôle. Les verrous de
  la pièce jointe passent par les propriétaires Document et Storage.
  L'arrêt gracieux du broker ferme la session MCP par `DELETE` en 1,99 s.
  Le paquet HTTP emporte ce binaire sans CPython. L'essai de la frontière
  réelle Docker/runsc reste séparé.
  Sur ce même paquet, Chromium vérifie le PNG après rechargement, la
  dictée et l'annulation du brouillon de Goal et les emojis fréquents.
  Le paquet démarre sur une base PostgreSQL vierge. Un redémarrage ne
  duplique ni les runs BPMN déterministes ni leurs six reçus.
- Le gel combiné v187 passe 28 tests sans SDK sur le même binaire avec
  PostgreSQL isolé et sans surcouche. Il réunit le compositeur texte, la
  synthèse d'éditeur, le PLAN initial, Gemini, les autorisations et les
  lectures de traces, ainsi que l'exécution BPMN v176. La construction
  de son paquet sans Python passe. Chromium vérifie la lecture et l'envoi
  depuis le vrai compositeur sur ce même paquet. Après rechargement la
  réponse et son identifiant sont conservés sans nouvel appel au modèle.
  Les tests de migration et de retour arrière sur tout le périmètre
  restent nécessaires.
- Sur v191, 18 tests exacts et sans SDK qualifient le trajet OpenAI API
  pour une sortie structurée avec `parallel_tool_calls=false`. La boucle
  Rust conserve validation, correction et décompte d'usage. La couche
  HTTP de transition ferme le flux déjà ouvert lors d'un arrêt avant la
  première lecture ou après réception d'un fragment. La reprise ne
  soumet rien automatiquement ; le rejeu explicite a un autre identifiant.
- Sur v204, les 21 tests exacts et sans SDK du même trajet passent ensemble.
  Trois cas vérifient la transmission de la troncature `auto` ou `disabled`
  et son admission, la correction avec un seul outil, ainsi que l'arrêt
  du flux sans nouvelle soumission et le coût enregistré.
- Sur v210, 27 cas exacts et sans SDK couvrent en plus la correction
  séquentielle GPT-5.4 avec effort `low` ou `medium`. L'item de raisonnement
  chiffré est conservé sans rejouer une référence serveur seule. L'arrêt
  ferme le flux et aucun nouvel appel n'est envoyé sans rejeu explicite.
  Les profils non couverts ne sont pas promus par ce lot.
- Sur v222, trois tests exacts et sans SDK qualifient le serveur Rust sur
  `/api/llm/openai/responses` pour le texte SSE direct OpenAI sans outils
  ni historique. Les deux identifiants sont rendus au client. La lecture
  du reçu est limitée à son propriétaire et l'usage n'est compté qu'une
  fois. Deux coupures TCP ferment le flux fournisseur sans relance, avant
  les en-têtes ou après le premier fragment. Le paquet HTTP sans Python
  a été assemblé avec le même binaire. Les routes Profile et Codex et les
  outils ne sont pas qualifiés par cette tranche.
- Sur v241, six tests exacts et sans SDK couvrent en plus une fonction
  déclarée exécutée uniquement par le client. Le retour est lié au reçu
  précédent et au même jeton. L'historique envoyé au fournisseur reste
  stateless. Les identifiants divergents, les doublons et les autres jetons
  sont refusés avant tout appel supplémentaire. Une coupure annule le flux
  sans rejouer le reçu. Les profils attachés et les appels parallèles ne
  font pas partie de cette preuve.
- Sur v163, huit scénarios qualifient le téléchargement des modèles Data
  d'un bundle signé composé uniquement de modèles, y compris une version
  activée par FastAPI. Les octets de la version active sont conservés.
  Droits révoqués, nouvelle version inactive, retrait et archive modifiée
  ne permettent pas de télécharger une autre génération. Les essais
  utilisent le binaire inchangé, une fixture d'assertion SQL corrigée et la
  métadonnée de version de test. Ce gel ne couvre pas les bundles mixtes.
- Sur v170, neuf tests sans SDK qualifient une génération signée contenant
  un aperçu WASM et un modèle Data. L'exécution du convertisseur et le
  téléchargement du JSON sont autorisés et retirés ensemble. Un guest de
  remplacement invalide laisse les deux anciennes contributions actives.
  Un hôte qui n'accorde pas la confiance d'exécution n'expose aucune des
  deux contributions. Les autres familles mixtes ne sont pas admises.
- Sur v234, neuf tests sans SDK qualifient aussi un bundle signé réunissant
  une fiche MCP déclarative, un aperçu WASM et un modèle Data. L'activation
  est commune, et deux remplacements invalides laissent l'ancienne génération
  active. La révocation retire la fiche du catalogue sans effacer la copie
  explicitement enregistrée. Seule la métadonnée de version de test 0.4.0 est
  montée, sans surcouche de code. Une recette indépendante sur le paquet
  sans Python installe le vrai ZIP signé, active ses trois contributions,
  vérifie l'aperçu WASM, le digest du modèle Data et la provenance de la fiche,
  puis retire le bundle sans modifier les octets de la pièce jointe d'origine.
- Sur v164, les onze tests des catégories Goal passent sans Pydantic AI.
  La suppression détache les Goals actifs et archivés sans modifier leurs
  documents. Le rollback ne laisse ni changement, ni travail Memory, ni
  événement. Deux suppressions concurrentes aboutissent à `204` et `404`,
  avec une seule projection Memory et un événement sans catégorie privée.
- Sur v168, onze tests sans SDK font exécuter au PLAN autonome plusieurs
  feuilles directes, sans outils. La limite configurée est figée sous le
  bail du planner. Après perte d'accusé sur la deuxième feuille, une baisse
  de la limite ne change ni les feuilles restantes ni le reçu utilisé.
  Une issue incertaine préserve la première réussite et clôt les étapes
  restantes sans nouvel appel. Les groupes et collections ne sont pas
  couverts par cette vérification.
- Sur v180, quinze tests ajoutent le groupe initial de feuilles texte et
  sa synthèse. Après perte d'accusé sur une feuille ou sur la synthèse, le
  worker relit le reçu exact. Si l'issue de la feuille reste ambiguë,
  la réussite précédente est conservée et les étapes non réservées sont
  sautées. Les causes directes d'échec et le coût restent attribués à chaque
  niveau sans double compte. Les groupes plus profonds et les collections
  restent hors de ce périmètre.
- Sur v169, le protocole 133 restitue un ancien checkpoint `internal` v5
  de lecture `task_get` quand la version du reçu, ses identifiants et les
  deux échanges d'origine sont vérifiables. Les 48 tests sans SDK ni
  surcouche contrôlent la reprise et la redélivrance sous les droits
  courants, sans rappeler le fournisseur, relire la Task ni fabriquer
  d'accusé. Une trace terminale tronquée, un bail expiré ou un reçu
  contradictoire empêche la restitution. Le défaut ne change pas.
  Sur v182, 401 tests sans SDK incluent les 48 reprises historiques et
  les 353 tests du sélecteur. Le binaire empaqueté v119 annonce le
  protocole 133 et la résolution garde les chemins v116 à v118 sans
  leur attribuer une capacité plus récente.
- Sur v148, 25 tests sans SDK qualifient l'annulation révisionnée d'une
  Task dans le serveur autonome, y compris un appel actif, le refus d'un
  signal périmé et la préservation d'un succès fournisseur déjà reçu.
  L'annulation vise la seule Task, sans toucher ses enfants. La commande
  de terminaison forcée utilisée par l'interface reste distincte. Sur v164,
  39 tests passent sans surcouche et sans SDK. Elle révoque le bail courant,
  même si la révision affichée est périmée. Elle ne modifie ni les enfants,
  ni un reçu fournisseur déjà durable, ni le bail suivant. Elle conserve
  le suivi distinct du Goal et les changements de révision historiques.
  L'arrêt physique n'est pas confirmé pour un worker Python historique.
- Sur v139, l'ordonnanceur autonome reçoit le réveil PostgreSQL de
  pause/reprise et se réabonne après une coupure d'écoute. Le scan durable
  reste actif si une notification manque. Une copie de fiche MCP signée
  peut exécuter une lecture Streamable HTTP dans la même session amont, de
  la découverte à l'appel. Les 39 tests vérifient droits, délai et
  absence de renvoi après soumission. Le mode sur demande n'est pas ouvert
  par ce port.
- Sur v143, la même route agentique utilise aussi le transport SSE historique
  d'une copie de fiche signée. La découverte paginée et l'appel partagent le
  flux ouvert. Le serveur ne suit pas une URL d'une autre origine et ne
  relaie ni un identifiant incohérent ni une continuation. Les 40 scénarios
  passent sans Pydantic AI sur PostgreSQL isolé, sans surcouche de code et
  avec la seule métadonnée de version de test `0.4.0`.
- Sur la capture intégrée `d9d84dea…`, la recette DbAdmin sans CPython
  passe sur PostgreSQL et Atlas avec les actions éditoriales Agent,
  Memory et Task, le transfert d'analyses Process et la reprise de
  contraction. Le registre de cette capture ne déclare aucun dataset ni
  aucune dépendance non résolus. Il garde trois obligations historiques
  explicites avant de pouvoir remplacer l'opérateur Python sur une montée
  de version complète. Ce sont le stockage des définitions Process, les
  archives Skill et le reconciler de contacts Messenger.
- Sur le même gel, le protocole 129 valide en Rust la copie des archives
  Skill sans renommage dont le format est qualifié. Les 30 tests
  vérifient notamment l'annulation après un conflit et la conservation des
  octets et inodes à la reprise. Les renommages et types YAML encore
  incompatibles gardent leur validation historique. Le protocole 130
  qualifie six canaux Messenger avec 52 tests. Un périmètre Nextcloud ou
  OneBot à plusieurs Services garde le chemin historique sans écriture
  native préalable en l'absence de provenance suffisante.
- Sur v144, le protocole 131 admet les périmètres Nextcloud et OneBot à
  plusieurs Services quand le journal et la mémoire attestent la même
  identité qualifiée. Une contradiction démontrée est refusée avant
  écriture et ne peut pas basculer au mode historique. Les 56 tests passent
  sans SDK sur le binaire gelé, après correction du seul témoin de test
  pour le libellé du refus. La réconciliation complète reste une obligation
  du registre DbAdmin.
- Sur v151, 63 tests sans SDK qualifient aussi un rejeu réunissant un
  contact Mail Unicode et deux Services OneBot dans la même transaction.
  Une panne tardive annule les écritures. Au rejeu, la fiche Mail privée
  porte l'adresse canonique et le journal brut est conservé. Un nouveau
  rejeu ne change ni les identifiants ni la provenance. Les alias de comptes
  Mail et les témoins historiques manquants ne sont pas déclarés équivalents
  au comportement Python hors des cas exercés.
- Sur v159, 72 tests sans SDK qualifient aussi la première création de
  fiches privées distinctes lorsque deux Services Nextcloud ou OneBot
  possèdent des origines attestées dans le journal historique.
  Une panne à la seconde insertion ou à l'écriture finale de la Task
  annule toutes les créations et leurs liens avant un rejeu stable.
  Aucun changement de registre ni fallback levant une ambiguïté prouvée.
- Sur v211, 82 tests exacts et sans SDK couvrent aussi deux Services
  Nextcloud ou OneBot qui présentent le même identifiant brut et prouvent
  le même compte. Une seule fiche privée porte la source et les liens
  historiques survivent au changement de connexion gagnante. Un échec
  tardif ne persiste ni fiche, ni alias, ni pointeur. Le rapprochement
  reste hybride pour les autres formes d'historique.
- Sur v224, 87 tests exacts et sans SDK couvrent en plus deux alias bruts
  distincts qui prouvent le même compte, et une ligne historique sans FK
  de contact qui pointe déjà sur la bonne fiche. Le rejeu conserve cette
  ligne sans la réécrire. Un pointeur opposé ou l'absence de lien antérieur
  ne permettent pas de la rattacher. La preuve porte sur ces témoins, pas
  sur le rapprochement des fiches éditées ou d'autres canaux. Le registre
  natif exclusif n'est pas activé.
- Sur v228, 90 tests exacts et sans SDK ajoutent deux fiches éditées
  autoritatives, dont une à provenance Mail avec des routes actives OneBot.
  Les deux alias explicitement rattachés, leur compte et la provenance ne
  sont pas réécrits. Un nouvel échec de Task annule les liens émis pendant
  la réconciliation. Aucun alias retiré n'est recréé. Ce lot ne porte pas
  les jeux de journaux actifs mixtes Mail/OneBot et ne change pas le registre.
- Le registre Rust possède maintenant l'action historique
  `app.skill.personal_learning`. Il vérifie d'abord tout le lot, lit les
  sources par identifiant et conserve la provenance, la suspension et les
  preuves. Le test sans interpréteur sur PostgreSQL et Atlas a exercé 513
  archives, un dernier YAML invalide et un échec SQL après publication.
  La reprise a réutilisé le fichier d'un ensemble YAML permuté et les cas
  intégrés ont passé la contraction réelle. Deux contre-exemples sur v143
  empêchent néanmoins de qualifier ce port pour la montée de version. Un
  UUID de preuve déjà rattaché à un autre Skill laisse une ligne et un
  fichier alors que la contraction est refusée. Une note ajoutée dans un
  ensemble YAML est acceptée à tort comme permutation. L'audit du paquet
  ne signale aucun dataset ni
  dépendance en suspens. Deux contributions n'ont pas encore un
  propriétaire compilé sur tout leur périmètre, le transfert des
  définitions BPMN Process et le rapprochement des contacts Messenger.
- Sur v147, les deux contre-exemples Skill sont corrigés. Un UUID de preuve
  contradictoire empêche la publication de tout le lot, et une incohérence
  entre l'écriture et sa preuve annule les écritures SQL. Une permutation
  authentique réutilise le fichier d'origine et une archive annotée n'est
  pas assimilée à une permutation. Les 35 tests sur PostgreSQL et Atlas
  passent sans Pydantic AI. La parité de toutes les formes YAML historiques
  n'est pas encore établie.
- Le paquet v151 conserve les ressources système Skill sans Python. Le
  vrai catalogue et l'aperçu renvoient le fichier `SKILL.md` livré octet
  pour octet. La révocation du rôle coupe les six lectures sous le même
  jeton. Sept tests isolés comparent les lectures génériques avec FastAPI.
  Cinq autres tests sur v164 qualifient le catalogue, les preuves et les
  aperçus des Skills personnelles, avec un verrou PostgreSQL réel, une
  révocation pendant l'attente et le masquage des entrées en erreur 422.
  Le téléchargement et les écritures ne sont pas couverts par ces essais.
- Sur v151, le protocole 132 étend les feuilles PLAN directes du harnais
  hybride au catalogue complet des dix lectures locales qualifiées. Le
  fournisseur voit ce catalogue sans filtrage. Le scénario de bout en bout
  exécute deux lectures, retrouve leurs reçus sous un nouveau bail et ne
  répète ni lecture ni appel de la feuille reprise. La révocation du Service
  bloque la reprise. Les huit autres lectures sont vérifiées séparément avec
  leurs propriétaires et droits réels. Les 20 tests sans SDK réutilisent le
  binaire v151 avec une seule correction du test révoqué. Ce résultat ne
  prouve pas l'exécution autonome du PLAN ni un changement du défaut.
- Sur v153, le serveur empaqueté sans Python exécute aussi un PLAN texte
  explicitement demandé à la création d'une Task, pour un agent `internal`
  sans outils ni Skill active dans le profil qualifié. La planification,
  les deux feuilles et la synthèse ont ouvert exactement quatre appels
  au fournisseur synthétique. Le paquet refuse la lecture hors propriétaire
  et ne rappelle pas le fournisseur après redémarrage. Cinq scénarios
  ciblés passent sur le même binaire avec une correction de fixture seule.
  Ils couvrent la perte d'accusé après le plan et après la synthèse, la
  soumission ambiguë qui n'est pas rejouée et le refus d'un objectif demandant
  un artefact. Les 44 régressions du chemin direct passent sans surcouche.
  L'admission automatique des autres formes de PLAN n'est pas qualifiée.
- Sur v159, les six scénarios PLAN passent sur PostgreSQL isolé sans SDK
  ni surcouche. Un reçu manquant après la soumission rend l'étape terminale
  avec une erreur, sans nouvel appel. Le refus de l'artefact s'applique
  aussi lorsque le texte pertinent est réparti entre balises HTML.
- Le transfert BPMN reconnaît maintenant les dictionnaires, tuples et
  accès imbriqués du langage d'expression historique. Les sept tests de
  compilation différentielle et de reprise passent. Les expressions avec
  échappements et les profils exécutables encore non couverts restent
  affectés au chemin historique.
- Le rejeu Rust des contacts Mail comprend le nom affiché, les formes
  Unicode et IDNA ASCII et le repli de casse du registre historique. Le
  corpus synthétique de 33 434 adresses reproduit le résultat du
  validateur historique. Cette comparaison ne contacte aucun serveur
  DNS. Le rapprochement compare également les alias des comptes
  configurés et conserve les coordonnées saisies dans Memory. Les cinq
  tests intégrés et le scénario sans interpréteur passent sur PostgreSQL
  et Atlas. Ce dernier annule une écriture tardive du journal, reprend en
  conservant l'identité privée et ses coordonnées, et rejoue sans nouvelle
  écriture. Le registre n'a pas encore basculé le reconciler Messenger.
- Le rejeu des noms de contact historiques au format JSON passe en Rust.
  La comparaison de 129 775 valeurs synthétiques a isolé les arrondis
  décimaux à mi-distance, puis confirmé la parité après correction.
  Pour conserver les autres champs historiques, la publication fusionne
  dans PostgreSQL les seules métadonnées dont la projection est propriétaire.
  Le scénario sans interpréteur échouait au premier rejeu après création
  parce que le nom de fichier calculé réécrivait la provenance. Après
  correction, il confirme deux rejeux sans écriture, autour d'une reprise
  après échec SQL, et la conservation d'un entier exact dans la fiche,
  sa révision et sa provenance.
- Sur PostgreSQL et Atlas jetables, le rejeu sans Python actualise une
  fiche sans corps qui porte encore un identifiant de stockage historique.
  Avant ce correctif, elle faisait refuser tout le lot natif. L'adresse
  de stockage et les anciennes révisions restent intactes. Le même
  scénario retrouve le successeur de 66 fiches gérées manuellement sans
  modifier ces fiches et ne réécrit rien au rejeu. Une fiche qui contient
  de vrais octets non natifs reste exclue de ce chemin sans écriture.
- Pour un même identifiant brut sur plusieurs Services locaux, le
  reconciler Rust exige désormais un compte Galaris actif commun et des
  journaux exacts pour chaque Service concerné. Le message le plus récent
  garde la priorité historique. Les preuves incomplètes et les
  contradictions ne font pas naître de nouvelle association dans le
  chemin Rust. Le scénario PostgreSQL et Atlas sans Python confirme
  aussi la reprise après un échec SQL, le changement de connexion la
  plus récente et le rejeu sans écriture. La comparaison intégrée et
  le registre complet restent à qualifier.
- Pour des adresses distinctes, la première projection Rust accepte aussi
  les comptes Galaris actifs qui ont chacun une identité attestée et
  aucune autre adresse observée dans le journal de l'agent. Le prédicat
  SQL a été rejoué sur PostgreSQL isolé pour un compte distinct, un alias,
  un compte inactif et une adresse sans compte lié. PostgreSQL et Atlas
  sans Python confirment deux projections privées distinctes, leur
  rejeu sans écriture et le refus sans effet d'un alias ambigu.
  Deux adresses OneBot ou Nextcloud Talk peuvent aussi partager un seul
  contact privé quand le journal désigne le même compte actif sans
  association contradictoire. Les tests de parité confirment l'identité
  partagée et l'absence d'accès pour un autre compte. Le scénario Atlas
  sans Python annule tout le lot si le deuxième alias échoue et vérifie
  qu'une reprise réussie ne crée aucun doublon. Le rejeu ne réécrit pas
  les lignes. Un historique lacunaire ne devient admissible que si ses
  pointeurs sont déjà reliés au contact privé et corroborés par des
  observations complètes. Le probe Atlas confirme aussi qu'un alias Mail
  canonique et un alias OneBot attesté peuvent partager ce contact, même
  avec un deuxième Service OneBot, sans réécriture au rejeu. Les alias
  sans preuve suffisante conservent leur chemin historique.
- Deux journaux OneBot ou Nextcloud Talk anciens peuvent désigner deux
  contacts privés distincts sans clé de l'expéditeur et même lorsque le
  Service n'était pas encore enregistré dans le message. Rust déduit le
  Service de la connexion. Il exige l'absence de compte Galaris lié, de
  conflit de pointeur et de la même adresse sur un autre Service. La
  comparaison avec le rapprochement historique conserve les identités,
  les métadonnées et le refus d'accès hors propriétaire. L'essai avec
  PostgreSQL et Atlas sans Python reprend après un échec SQL, rejoue sans
  écriture et refuse de joindre un journal de l'autre instance. Si un
  agent possède plusieurs connexions au même Service, le rapprochement
  conserve le choix historique de la connexion du message le plus
  récent, y compris si elle est désactivée. Le journal de l'ancienne
  connexion n'est pas réécrit.
- Quand plusieurs canaux déjà pris en charge partagent un alias Galaris,
  Memory publie son dernier nom retenu une fois, à la fin de la transaction
  de rejeu. Auparavant le même nom final masquait des réécritures SQL.
  Les requêtes Rust vérifiées sur PostgreSQL isolé conservent le nom et
  la version de ligne au rejeu. Un nom proposé par un autre contact ou
  dans un point de sauvegarde annulé ne remplace pas le nom retenu.
  Le parcours confirmé avec Atlas sans Python injecte également un
  refus au moment de publier le nom. Le rejeu annule alors les créations
  et les associations du lot, puis reprend sans doublon ni réécriture.
- Pour la reprise BPMN, le format à couvrir en priorité est celui de
  l'écrivain Document antérieur à la bascule Process (`ec4f3594`).
  Il sérialise `g:config` sans `g:variables` et encode les acteurs avec
  des couloirs BPMN. Le transfert doit conserver ces octets, les
  anciennes révisions et les droits. Les autres activités historiques,
  les variantes d'import et la reprise par le registre complet restent
  à qualifier.
- L'écrivain Document de ce même commit produit aussi des graphes v2
  avec des déclarations `inputs` et `outputs` au niveau du processus et
  des activités. Un scénario synthétique crée et relit ces ports avec
  l'écrivain et le compilateur de ce commit. Le compilateur actuel refuse
  auparavant les deux déclarations du processus avant le transfert.
  Rust et le lecteur Process adaptent désormais en mémoire les
  déclarations concordantes des processus autonomes. Les tests isolés
  confirment les types, les sélections et le refus explicite d'un
  conflit. Les graphes imbriqués et ceux dont les déclarations locales
  divergent restent à porter. Le transfert PostgreSQL et Atlas sans
  Python conserve le XML original, sa révision précédente et ses droits
  en lecture. Une relance ne réécrit aucune de ces lignes.
- Le transfert Rust reconnaît les conditions standard XPath qui comparent
  une expression arithmétique sur `$loopCounter` et des entiers. Il admet
  les additions, les soustractions et les produits parenthésés sans
  réécrire l'expression ni modifier son évaluation par le moteur BPMN.
  Les variables libres, les autres opérateurs et les expressions mal
  formées restent hors de ce profil natif.
- PostgreSQL et Atlas jetables ont confirmé le transfert sans Python
  d'une définition de ce format avec acteur humain. Le transfert conserve
  les octets stockés dans les fichiers, la révision, le propriétaire et
  les droits directs. Le même test refuse sans écriture un appel de
  service avec deux identifiants historiques contradictoires, puis
  reprend après correction du document et rejoue sans nouvelle écriture.
- Quand plusieurs Documents réutilisent une référence de stockage, le
  transfert ne peut retenir des octets divergents dans un même niveau de
  lecture que s'ils correspondent à l'empreinte du propriétaire verrouillé.
  Sans correspondance, il ne transfère rien. Le test PostgreSQL et Atlas
  sans Python a confirmé que le Document privé de l'autre propriétaire
  et ses droits restent intacts. Pour les fichiers gérés, la clé
  étrangère portée par le Document ou la révision permet maintenant de
  choisir le bon fichier, avec vérification de sa taille et de ses
  empreintes. Le scénario Atlas confirme le refus d'un fichier corrompu,
  puis le transfert du fichier attendu en préservant les octets et les
  droits de l'autre propriétaire.
- Les minuteries intermédiaires relatives et les marqueurs intermédiaires
  sans action passent dans le compilateur de transfert Rust. Une suite de
  20 tests a comparé les intervalles (secondes, fractions, calendrier et
  répétitions) au compilateur historique et vérifié le refus des intervalles
  invalides. Les échéances absolues, les cycles ancrés et les échéances
  issues d'une variable datetime explicitement sélectionnée sont aussi
  pris en charge dans ce profil. Les dates utilisent des règles distinctes
  pour l'échéance, l'ancre et la valeur Data. La comparaison de 19 659
  admissions de dates à CPython et Pydantic n'a relevé aucun écart après
  correction. PostgreSQL et Atlas sans Python confirment le transfert
  d'un cycle ancré dans un brouillon avec historique et droits, puis un
  rejeu sans écriture sur ces données. Les 80 tests ciblés sur un
  instantané contrôlé valident aussi les ports omis, la reprise des
  définitions, Services et le rapprochement Messenger. Le chemin Python
  ne compte plus comme raccordé un tour sans contact à copier. Les
  expressions XPath et les autres événements ne passent pas encore par
  ce profil.
- Les embranchements directs sans gateway explicite sont désormais
  admis pour le départ, les activités ordinaires et les jonctions vers
  une fin. La comparaison sur l'image de référence confirme que les
  deux modes de jetons historiques lisaient déjà ce graphe. Le premier
  Rust le refusait. La vérification ciblée de la topologie Rust accepte
  le même graphe après correction et refuse encore les cycles, doublons
  et conditions d'activité non portées. Le transfert Atlas sans Python
  confirme que le graphe à branches directes et ses révisions restent
  intacts.
- La grammaire des expressions déterministes est désormais vérifiée avec
  le parseur Rust de Ruff. Aucune expression n'est exécutée pendant le
  transfert. Une comparaison de 16 358 expressions synthétiques a isolé
  les écarts de l'analyseur sur l'indentation finale et les délimiteurs,
  puis n'a détecté aucun écart après application des limites historiques.
- Le profil de transfert accepte aussi un Process standard autonome
  sans extension Galaris. La migration conserve les annotations XML,
  les liens du diagramme et le marqueur d'exécution dans les octets
  d'origine, y compris si le Process est un brouillon. Les imports
  externes et les autres variantes encore hors profil restent à qualifier.
- La voix peut utiliser OpenAI Responses après une indisponibilité locale
  de Fireworks détectée avant la première soumission. L'admission et la
  reprise conservent le budget et le reçu du fournisseur choisi. Une
  réponse HTTP, une perte de confirmation après soumission ou un accord
  déjà consommé ne déclenchent pas de bascule. Les 72 tests sans SDK sur
  v134 réutilisent le même binaire avec les sources hôtes du port.

### Lots précédents, jusqu'au protocole 85

- Le protocole 85 relit les transcriptions d’inférence historiques en JSON depuis
  l’exacte tentative, sans reconstruire les objets Pydantic AI ni appeler le
  fournisseur. Les anciens exécutables conservent une lecture Python sans SDK.
  Les checkpoints Chat et la qualification des historiques Task v5 conservent
  les références de médias, les parties opaques et les identifiants réutilisés.
  Lire un historique ne donne aucun droit de reprise. Le même protocole rend
  aussi les guides de compétences du harnais Rust sans modifier les reçus. Le
  diagnostic Streamable HTTP délégué, sans OAuth ni client à hooks, utilise
  l’adresse épinglée pour le précontrôle et la découverte Rust. Il conserve
  l’autorité HTTP et TLS d’origine. Les autres diagnostics gardent leur client
  de compatibilité et le transport des appels d’outil historiques est inchangé.
- Le contrôleur Chat ne charge plus les hooks SDK avant de choisir un parcours
  Rust. Le proxy MCP monté applique toujours la résolution courante des droits
  et des connexions, sans charger l’ancien toolset. L’adaptateur SDK reste
  disponible pour les tours qui utilisent encore le harnais interne. Deep Claude
  utilise le transport natif en développement quand il est disponible, en
  gardant les permissions et reçus du serveur MCP.
- Le harnais Rust admet l'exécution directe des tâches à effort élevé en
  développement. Il utilise le modèle haut du profil ou son modèle standard si
  le niveau haut n'est pas configuré. Le flux et la reprise conservent cette
  admission sans réexécuter un appel journalisé. La route `PLAN` n'est pas encore
  activée pour ce harnais. Les tests de découverte,
  de révocation et de rotation OAuth du MCP externe exercent maintenant le
  proxy monté réel sans l'ancien adaptateur de diagnostic Pydantic AI.
- Sur les routes Task natives Chat et Responses en développement, les pièces
  jointes passent au worker LLM par un manifeste durable de références. Le
  worker vérifie le bail avant et après la préparation et réévalue les droits
  de lecture. Le corps physique contenant les médias reste séparé des
  requêtes journalisées et n'est pas reconstruit lors du rejeu d'un appel
  terminé. Les formats non admis ou les accès retirés donnent une notice
  sans transmettre le contenu. La recette synthétique OpenAI Responses
  vérifie la livraison de texte et de PNG, leur absence des requêtes et
  traces, la reprise et la révocation sans Pydantic AI.
- Ce lot ne clôt ni R10 ni R12. Le driver `internal`, les tours vocaux avec
  transcription et synthèse, les reprises nécessitant une réparation de
  l’historique SDK et les variantes de fournisseur non qualifiées restent en
  compatibilité. Le serveur HTTP, plusieurs workers et des contributions
  DbAdmin sont encore en Python. Ne pas supprimer le paquet ni l’interpréteur
  tant que les recettes de sortie ne passent pas.
  `make qualify-backend MODE=pytest ARGS='--without-pydantic-ai tests/test_sdk_free_server.py'`
  vérifie l’absence du SDK, le démarrage jusqu’à la readiness HTTP et l’arrêt
  du serveur hybride dans un environnement jetable. Ajouter les tests ciblés
  d’un parcours pour le qualifier sans SDK. Cela ne qualifie pas les parcours
  de compatibilité.

- Les tests de connexion MCP, le catalogue de conversation et l’inventaire
  externe ne chargent plus Pydantic AI. L’inventaire utilise Rust pour les
  endpoints Streamable HTTP déjà qualifiés en développement. Les diagnostics
  et le catalogue conversationnel gardent l’épinglage réseau, la pagination
  bornée et les hooks de l’appelant sans rouvrir ni fermer son client.
  La passerelle Anthropic traduit les erreurs du fournisseur avec le contrat
  Galaris. La préparation des médias Claude partage des parts neutres, puis
  seule la voie interne les convertit dans le format du SDK.
- Le protocole 84 porte les réglages natifs d’Anthropic, Gemini, Groq, xAI,
  Cerebras et Cohere et le rendu Responses de Groq, xAI et Fireworks.
  NVIDIA, Hugging Face, Mammouth et Perplexity utilisent le profil neutre
  sans type SDK. Aucun pont fournisseur ne dépend plus de Pydantic AI au
  chargement. Les sérialiseurs hérités et les anciens exécutables accèdent
  aux profils SDK par un adaptateur central, hors du contrat des ponts.
- Le protocole 83 porte les capacités de rendu DeepSeek et OpenRouter. Le
  premier distingue V4, Reasoner et R1, y compris les règles de forçage des
  outils et le champ de raisonnement en Chat. OpenRouter garde ses règles de
  passerelle et les restrictions de chaque famille amont après normalisation
  de ses alias et suffixes. Les ponts n’importent plus Pydantic AI. Le SDK
  reste utilisé par ses propres sérialiseurs et sur les anciens binaires.
- La façade d’inférence structurée, le texte natif et la boucle des outils
  d’enregistrement se chargent sans Pydantic AI. Ils partagent leurs types de
  résultat dans les contrats LLM. L’adaptateur chargé à la demande garde
  l’exécution SDK, l’ancien protocole Dispatcher/Planner qui échange des
  messages SDK et la relecture des historiques existants. La suppression du
  paquet attend le port des parcours et des catalogues qui y font encore appel.
- Pour les tâches Claude Agent, Rust démarre le CLI officiel et pilote son flux
  bidirectionnel, les callbacks corrélés et l'interruption. Les permissions, la session MCP
  et le journal d'effets restent côté hôte. Le parcours `@deep` conserve le client de
  tour du SDK Python. Avant de retirer le SDK du serveur, porter les callbacks MCP
  restants et reproduire l'annulation, l'accord différé et la reprise sans doublon
  avec `EMBEDDED_HARNESS_MODE=task`.
- Le catalogue SQL embarqué dans DbAdmin Rust remplace les métadonnées SQLAlchemy
  comme source du schéma `public`. Rust relève et compare les deux catalogues,
  matérialise les cibles Atlas et initialise le journal à partir de la même source.
  Rust vérifie et convertit également les ENUM dans sa propre transaction SQLx.
  Rust possède aussi le verrou consultatif global, avec la même clé que les anciennes
  images. Une perte de session ou du pilote interrompt la phase active. L’automate Rust
  décide de l’ordre des étapes, de la contraction et du verdict. Le pilote appelle directement
  SQLx et Atlas pour la convergence du schéma. Les contributions de données et le point
  d’entrée restent à porter avant de retirer Python du chemin.
- Le protocole 82 fournit le catalogue OpenAI de capacités utiles au rendu
  Rust et aux paramètres des requêtes. API et ChatGPT partagent les mêmes
  familles, avec les restrictions Codex et la normalisation `:fast`. Le
  contrat distingue les valeurs par défaut, l’effort désactivable, les
  modes, le contexte et l’état chiffré. Le pont OpenAI n’importe plus Pydantic
  AI. Les anciens binaires et les adaptateurs SDK gardent leur compatibilité.
  Les profils des autres fournisseurs restent à porter.
- Le protocole 81 ajoute OpenAI API par clé aux transports natifs de Chat
  texte, Task et Deep en développement. Rust construit l’enveloppe Responses
  sans stockage distant, préserve les schémas MCP non stricts et rejoue l’état
  chiffré avec les appels et reçus correspondants. Il exclut les références à
  l’état non stocké et ne transfère aucun raisonnement opaque au secours.
  Les réponses sans outils et la lecture autorisée d’une Task suivent cette
  même route. Cette étape ne remplace ni le transport ChatGPT par abonnement
  ni le catalogue de capacités OpenAI encore dérivé du SDK.
- Le protocole 80 porte aussi le profil de secours de la réponse forcée de
  Chat texte. Le registre de routes partagé lie un seul tour sans outils à
  un ou deux appels fournisseur selon le budget. La reprise relit le flux
  terminé, ou démarre le secours enregistré mais non soumis sous un nouveau
  bail. La classification des échecs fournisseur et le contexte de route
  n’importent plus Pydantic AI. Seules les erreurs propres au SDK passent
  encore par son adaptateur de compatibilité.
- Le protocole 79 confie à Rust le basculement du profil dans la boucle d’outils
  de Chat texte. Un refus éligible avant l’ouverture du flux peut consommer
  un appel de secours dans le même budget et le même format de dialogue. Le
  checkpoint lie le modèle secondaire, distingue les deux appels physiques
  et fige le choix sur les tours suivants. L’historique garde les reçus sans
  exposer le raisonnement privé au fournisseur de secours. Les profils non
  compatibles gardent le parcours SDK.
- Le protocole 78 ouvre le harnais Rust de Chat au catalogue contenant
  `process_start_conversation`. Le client MCP du tour n’instancie plus de
  toolset Pydantic AI sur le parcours Rust. Seuls les reçus de lancement
  acceptés pendant le tour, y compris les reçus rejoués, alimentent la preuve
  jointe à la requête fournisseur. Process garde l’admission métier et son
  effet. Un ancien binaire ne reprend pas un checkpoint qui exige cette preuve.
- Le protocole 77 confie à Rust les boucles d’outils simulés du Lab, en Chat
  Completions et Responses. Rust contrôle les budgets de requêtes et d’outils,
  valide le lot avant toute exécution, demande les corrections et associe chaque
  reçu à son appel. L’hôte valide les arguments typés et fournit les réponses
  simulées, sans effet réel. Les mesures de latence suivent les événements déjà
  journalisés. Les images antérieures au protocole 77 gardent le repli Pydantic AI.
- Le protocole 76 étend la boucle Rust aux sorties sans contrat durable et aux
  validations qui dépendent du contexte local de l’appelant. Chaque échange
  fournisseur conserve sa propre admission et son journal, sans sérialiser
  le validateur ni valider la transaction de l’appelant. Rust gère aussi les
  tableaux et autres valeurs JSON non objets, avec une enveloppe lorsque le
  protocole impose un objet pour les arguments d’outil. Le diagnostic direct
  du Lab utilise cette façade sans instancier son propre agent SDK.
- Le protocole 75 généralise la boucle Rust aux sorties enregistrées en mode
  outil, JSON dans le texte et texte typé. Rust rend les requêtes Chat et
  Responses, rejoue l’historique des corrections et borne les tentatives.
  Les fragments d’arguments Chat sont journalisés avant la fin du flux. Une
  validation métier refusée fournit une correction, sans exécuter un outil
  inattendu. L’hôte conserve les validateurs métier, les droits et la
  facturation. Les contrats non enregistrés et les anciens binaires utilisent
  encore l’adaptateur Pydantic AI.
- Le protocole 74 construit et décode en Rust les requêtes texte sans outils,
  en Chat Completions et Responses, en appel direct comme en exécution durable.
  Les balises de raisonnement Chat fractionnées entre événements restent
  distinctes du texte de la réponse.
  La passerelle garde les budgets, la facturation, le journal et les contrôles
  d’accès. Le secours de profil et le repli de protocole conservent leurs appels
  distincts. Les profils de compatibilité, les anciens binaires et les paramètres
  SDK non encore portés continuent de dépendre de Pydantic AI.
- Le protocole 73 retire la relecture Pydantic AI de la passerelle d’inférence
  durable. Rust projette Chat Completions et Responses, en JSON et en flux,
  depuis les octets déjà journalisés. Aucun appel fournisseur supplémentaire
  ni réencodage de la réponse publique n’est introduit. Un décodeur isolé
  maintient le hot reload sur les anciennes images de développement.
- Le protocole 72 confie à Services en Rust la prise et l’acquittement des
  notifications d’accord et des réveils. SQLx ignore les lignes verrouillées
  et ne clôt une livraison que sous son bail courant. Un worker en retard
  ne peut ni effacer un réveil repris, ni invalider un accord en attente, ni
  rattacher un prompt à la place du nouveau worker. L’hôte prépare les
  questions, les envoie par Messenger et appelle les domaines à réveiller.
- Le protocole 71 vérifie la fraîcheur des paramètres et de la configuration
  avant la prise d’un effet différé. Un témoin PostgreSQL commun encadre la
  projection hôte, puis SQLx le relit sous les verrous de l’autorisation. Un
  témoin périmé déclenche une nouvelle projection bornée sans lancer l’effet
  ni invalider l’accord. Le contenu signé reste décisif après cette relecture,
  de sorte qu’un simple changement de libellé conserve l’accord.
- Le protocole 70 porte la prise du droit d’exécuter un effet différé dans
  Services. Sous verrou, Rust revalide le responsable, le permis, l’agent,
  le Service, la connexion et la règle effective. Tâches relit l’objectif,
  l’effort, l’annulation et la pause utilisateur au moment de la prise.
  Une continuation observe une exécution déjà prise sans rouvrir le droit
  de la lancer. Les registres de capacités et l’empreinte de configuration
  restent fournis par l’hôte.
- Le protocole 69 confie à Services en Rust la clôture des accords avec
  chiffrement Fernet, la réservation d’un dispatch différé et sa libération
  sans effet. SQLx expire les demandes, classe les anciens dispatchs sans
  résultat en issue inconnue et purge les éléments privés des dossiers clos.
  Les lots ignorent les lignes verrouillées. Une preuve tardive peut
  résoudre une issue inconnue sans réécrire un résultat définitif.
  L’émission des accords, le contrôle d’autorité avant dispatch et les réveils
  restent chez les façades métier Python.
- Le protocole 68 déplace dans Connexion la lecture de la règle de fonction
  appliquée aux reçus Mail déjà autorisés. Rust lie l’agent, la connexion
  active et le Service, puis arbitre la règle locale, globale et logicielle
  dans un même snapshot SQLx. Le reçu n’accepte plus de verdict de blocage
  transmis par l’hôte. Une règle modifiée dans la transaction courante
  reste lue dans cette transaction jusqu’à son commit. L’empreinte de configuration et l’octroi initial
  restent chez les façades Python.
- Le protocole 67 porte en SQLx l’enregistrement idempotent des reçus Mail,
  la validation du compte et de la référence INBOX ainsi que l’acquittement
  fondé sur la Task du journal Messenger. Rust compare la génération et
  l’empreinte persistées à la politique effective avant réutilisation d’un
  accord. L’hôte conserve la résolution de cette politique, le consentement
  initial, la relecture IMAP après changement et la comparaison des adresses
  SMTPUTF8. Le contrôle des messages Mail reste dans le bridge propriétaire.
- Le protocole 66 relit les paramètres globaux d’identité dans Services et
  résout le compte effectif dans Connexion. Rust respecte la déclaration,
  le chiffrement, la valeur locale et l’imposition globale. Il refuse
  d’attribuer une identité d’agent lorsque plusieurs agents correspondent.
  Chat utilise cette résolution au claim et avant le permis fournisseur,
  sans transmettre de valeur globale à Python. Les reçus spécifiques des
  bridges et les déclarations dépendantes d’un registre hôte gardent
  leur port de compatibilité.
- Le protocole 65 introduit la politique de contact native de Messenger.
  Chat la consulte pour réclamer un tour soumis à accord et pour
  l’admission physique du fournisseur. Rust relit le salon, la
  connexion, les messages liés, l’identité et les droits courants.
  Il vérifie le manager du consentement, les équipes, la délégation
  globale et la portée locale entre agents. Le contrôle final est
  répété après verrouillage du tour. Les reçus spécifiques des bridges
  et les identités héritant de paramètres globaux gardent un port hôte.
- Le protocole 64 authentifie et évalue les checkpoints Chat et Deep dans
  la transaction Rust qui tient le verrou du scheduler. Chat accepte une
  réconciliation automatique seulement pour une attente d’accord et
  exige un checkpoint sûr pour « Répondre maintenant ». Deep lie le
  journal Rust à la session et à la soumission et applique aussi la
  politique du harnais Claude embarqué. Aucun de ces parcours ne demande
  de verdict Python au scheduler. Les contrôles de contact, les
  notifications et les politiques de drivers tiers restent chez l’hôte.
- Le protocole 63 confie la file de Conversation et Deep à SQLx. Le bail
  et la tentative Chat partagent le même commit. Le heartbeat vérifie
  l’échéance après la prise du verrou et ne ressuscite pas un bail expiré.
  Le worker Deep reçoit le salon et le bail exacts dans l’acquittement.
  Un worker lancé en retard ne peut pas adopter le bail du successeur.
  La reprise rattache un reçu Messenger existant et ne renvoie pas la
  réponse. Elle conserve les entrées, les contrôles humains et les
  checkpoints ou empêche le rejeu lorsqu’un effet reste incertain.
  L’hôte fournit encore les verdicts de checkpoint et de contact et
  diffuse les notifications après commit.
- Le protocole 62 porte dans SQLx l’admission du modèle et la réservation
  d’outils des tours Conversation et des soumissions Deep. Rust vérifie le
  bail sous verrou avant d’écrire, fige le modèle de la tentative et
  conserve les budgets et débits déjà acquis après une reprise. Un quota
  épuisé ou un ancien bail ne peut pas produire de nouveau débit. Pour
  Deep, les façades métier Python vérifient encore les accès au salon, au
  runtime et au checkout avant le commit natif.
- Le protocole 61 porte le filtre de réponse conversationnelle dans Rust.
  Chat, Deep et les réponses après lectures de Task publient des fragments
  nettoyés en natif. Le journal de transport garde le texte brut. La boucle
  déduit elle-même si un faux tour interdit les outils et ne réinjecte pas
  son texte dans le prochain appel, pour Chat Completions comme Responses.
- Le protocole 60 réutilise le moteur d’effets Rust pour Chat et Deep. Les
  accords sont lus avec SQLx dans le contexte exact du tour ou de la
  soumission. Une écriture conversationnelle dont le reçu a été perdu
  ne repart pas. La boucle refuse les appels d’un tour inventé et acquitte
  elle-même la suspension, y compris dans Chat sans lecture externe.
- Le protocole 59 confie à la boucle Rust la décision de reprise des outils
  montés d’une Task. Le reader SQLx de Services distingue une opération
  jamais réclamée, réclamée, acquittée ou liée à une autre identité. Un
  dispatch réclamé passe par la réconciliation, même si un ancien accord
  est disponible. L’adaptateur applique le verdict avec les façades métier
  et ne remplace ni la vérification des droits ni le claim atomique.
- Le protocole 58 confie au writer SQLx le scellement du journal privé de Task.
  Rust vérifie le bail et le rattachement au run avant d’écrire le même
  checkpoint chiffré dans la projection et l’archive. La reprise authentifie
  et valide le journal Rust avant de le remettre à l’adaptateur d’effets.
  Les formats Task v2, v3 et v4 restent lisibles. L’hôte prépare encore la
  projection des reçus et revalide les autorisations courantes.
- Le protocole 57 confie à la boucle Rust le curseur de rejeu des outils pour
  Task, Chat et Deep. Rust vérifie le lot complet avant le premier dispatch,
  refuse un reçu absent ou modifié, et n’accepte des appels supplémentaires
  que dans le dernier tour enregistré. Il calcule lui-même si une inférence
  non soumise peut être rattachée au nouveau bail. SQLx lit l’état enregistré
  localement sans charger le corps de l’inférence. Les domaines hôtes
  conservent la persistance des reçus et les contrôles d’accès à chaque effet.
- Le protocole 56 authentifie dans Rust les checkpoints scellés du harnais Rust
  et valide aussi les anciens journaux Task non chiffrés. Le scheduler rattache
  le journal au run et à la Task sous verrou. Pour Deep, le lecteur renvoie le
  verdict lié à la session et à la soumission sans renvoyer le journal déchiffré.
  La reprise conserve les identités d’opération. Le harnais hôte matérialise
  encore les reçus lors du rejeu et revalide les droits d’exécution.
- Le protocole 55 évalue les checkpoints du harnais interne, de Claude
  embarqué, de Hermes et du runtime géré dans Rust. La clôture d’une
  tentative ne lit le checkpoint que si la reprise en dépend. La relance
  manuelle réinitialise ou archive le checkpoint selon le driver sans
  réécrire les preuves d’effets. Les journaux du harnais Rust dont la
  lecture reste chez l’hôte et les drivers tiers gardent leur port
  d’évaluation transitoire.
- Le protocole 54 porte la relance manuelle Task dans SQLx, depuis l’API et
  Chat. Rust vérifie le périmètre, la révision et l’absence de bail, puis
  réouvre les branches inachevées sans modifier les réussites ordinaires.
  La reprise de livraison engage le parent et son enfant dans le même
  commit, en conservant le reçu. L’hôte transmet seulement le verdict et
  les éventuels changements de checkpoint des drivers encore en Python.
- Le protocole 53 porte la pause et la reprise de l’arbre Task et
  l’interruption des exécutions concurrentes avant un lancement manuel.
  Rust contrôle l’affectation de la racine sous verrou, préserve les causes
  d’attente indépendantes et applique l’arbre dans un commit SQLx. Le worker
  reçoit un arrêt lié à son bail, après commit.
- Le protocole 52 porte l’admission interactive dans SQLx. Le contexte
  d’outil d’un Process passe à `EXEC` avec son bail et sa tentative dans le
  même commit. Un arrêt avant dispatch libère le contexte sans appeler le
  Service. Rust suspend ou clôt la Task avec sa tentative et préserve les
  pauses utilisateur lors d’une suspension. Process conserve son propre
  reçu et revérifie son bail avant tout effet.
- Le protocole 51 porte la clôture des tentatives, les délais de relance et
  la récupération des baux expirés dans SQLx. Le bail est libéré avec
  l’historique de tentative dans le même commit. Un résultat déjà réussi
  reste acquis. La file attend que la récupération libère le bail expiré.
  Une exécution interactive expirée ou un effet non réconciliable n’est pas
  rejoué. L’hôte atteste la reprise des checkpoints de driver et
  notifie les dépendances après commit.
- Le protocole 50 porte dans SQLx la file normale, le chemin prioritaire
  et le renouvellement des baux de Task. Rust applique les priorités,
  les verrous partagés par agent et compte, ainsi que les budgets de
  lignée et de Goal. La réservation et la création de la tentative
  partagent le commit. L’hôte résout encore les limites du harnais et
  la politique d’inférence automatique.
- Le protocole 49 assemble en Rust les instantanés d’activité de Task. Les
  fragments en mémoire ne déclenchent pas chacun une écriture. Rust borne
  les traces, masque les secrets des aperçus et reprend à partir du dernier
  instantané committé. Les séquences, le bail et le marqueur terminal
  empêchent une écriture tardive d’écraser la projection. L’hôte conserve
  l’autorisation des abonnements et la diffusion WebSocket.
- Le protocole 48 porte l’admission du run, les événements sémantiques
  et l’activité de Task dans Rust. L’identité de la Task et celle de sa
  tentative partagent la transaction. L’admission fusionne les éditions
  de contexte avec la version courante et refuse un objectif modifié.
  Les événements sont bornés et le journal ne reçoit plus d’écritures
  d’un ancien run. Les appels déjà engagés dans une transaction qui écrit
  conservent le chemin contextuel de l’hôte.
- Le protocole 47 porte dans SQLx le journal d’exécution de Task. Rust vérifie
  l’objectif, le bail et l’identité connue du run. Le checkpoint courant, sa
  copie complète dans la tentative et la révision partagent le commit. Les
  résultats intermédiaires et les reçus de livraison utilisent la même
  transaction. La reprise conserve les effets journalisés et refuse une
  deuxième réservation du même envoi. L’hôte transmet les instantanés du
  driver et diffuse les changements committés.
- Le protocole 46 porte l’écriture des checkpoints de Chat, des tours Voix sous bail et de Deep
  dans Rust avec SQLx. Le bail est revérifié sous verrou et l’outil reçoit
  l’acquittement après commit. Rust chiffre et rattache un delta uniquement
  à son parent exact. Il écrit un instantané complet en cas de concurrence.
  Le redémarrage explicite chiffre aussi le checkpoint dans Rust et garde
  la création du successeur dans la transaction existante. L’hôte projette
  et indexe encore le contenu du checkpoint et résout la clé configurée.
- Le protocole 45 authentifie en Rust les checkpoints Conversation au format
  Fernet existant. L’admission native décide de l’attente d’autorisation ou
  du refus sur le checkpoint relu sous verrou, sans le transmettre au rappel
  d’accès. Rust reconstitue aussi les chaînes de checkpoints pour la reprise.
  La résolution de la clé configurée et l’écriture restent dans l’hôte.
- Le protocole 44 porte dans SQLx la réservation physique du Chat, des tours
  vocaux et de Deep. Après les contrôles d’accès des domaines, Rust relit sous
  verrou la tentative et son checkpoint, refuse une preuve obsolète, applique
  le quota et écrit la réservation. Les contrôles de contact, d’appartenance,
  d’espace de travail et le décodage du checkpoint passent encore par l’hôte.
- Le protocole 43 compose le contrôle de tentative du module Task avec
  l’admission SQLx de LLM. Le bail, le modèle admis, les attentes du checkpoint,
  le quota de requêtes embarquées et la réservation partagent la transaction.
  La décision d’abonnement personnel y lit aussi la confirmation du fournisseur
  et les provenances du demandeur, y compris les ancêtres Mail archivés.
  Le précontrôle de routage et les autorisations embarquées du Chat et de Deep
  restent dans l’hôte.
- Le protocole 42 porte l’admission physique standard dans SQLx. Sous le même
  verrou fournisseur, Rust contrôle la capacité, vérifie le bail, attribue la
  dépense, applique le budget et écrit l’appel, sa réservation et sa première
  entrée de journal. L’ordonnancement local, les autorisations embarquées et
  la politique des abonnements personnels restent dans l’hôte à ce stade.
- Le protocole 41 porte la persistance des incidents isolés et la clôture
  en échec des appels physiques dans Rust. La clôture, la libération de la
  place et l’incident masqué partagent la transaction SQLx. Le point de
  sauvegarde isole une erreur du journal sans masquer son diagnostic.
  La classification et le masquage restent dans l’adaptateur Incident.
- Le protocole 40 porte le reçu fournisseur, la progression et la clôture
  ordinaire des appels physiques à SQLx. La trace terminale, les coûts admis et
  la libération de la réservation sont atomiques. L’hôte normalise encore les
  données fournisseur et conserve la transaction qui capture un incident.
- Le protocole 39 transfère l’enregistrement de la requête figée, la lecture
  cohérente des inférences et la projection de la file à SQLx. Rust renouvelle
  les réservations des appels possédés et retire les réservations expirées
  des appels terminaux. L’arbitrage local et la transaction d’admission
  physique, qui partage les verrous d’autorisation, de budget et de trace,
  restent dans l’hôte.
- Le protocole 38 porte la prise et le renouvellement des baux, les commandes
  autonomes, la clôture et la récupération après expiration dans le cycle de
  vie SQLx. Le résultat, les reçus de commande et le curseur terminal sont
  committés ensemble. L’admission initiale, la politique de capacité fournisseur
  et l’arrêt autorisé à partir d’un appel physique restent dans leurs
  transactions Python.
- Le protocole 37 porte les lectures par curseur des tentatives vers SQLx.
  Les flux de messages, les flux bruts Chat/Responses et leur relecture
  utilisent le même lecteur Rust. Un instantané PostgreSQL fixe la tentative,
  l'état et la page. Les lecteurs libèrent leur connexion avant d'attendre un
  nouveau signal. Les transitions du cycle de vie restent en Python.
- Le protocole 36 transfère les écritures du journal des appels physiques
  dans les tentatives autonomes à Rust et SQLx. La même transaction vérifie
  le bail, avance les deux compteurs et reporte les coûts dans le résultat physique.
  Les lecteurs reçoivent leur signal après l’acquittement du commit. Les
  lectures par curseur, les transitions et la facturation de l’appel restent
  dans leurs transactions existantes.
- Le protocole 35 porte en Rust la lecture des index et fiches du catalogue
  de Services et les règles qui réservent les secrets aux Connexions.
  La vérification des plugins réutilise le lecteur pour contrôler et marquer
  la provenance des fiches signées. Rust valide aussi les modèles JSON.
  Le schéma métier `ServiceCreate` reste appliqué sur les fiches décodées.
- Le protocole 34 porte en Rust la préparation d’un catalogue signé. Le
  moteur vérifie la provenance et les versions reportées, conserve les
  révocations et publie le nouveau répertoire sans écraser une destination.
  La commande Python transmet encore les fiches et les modèles aux validateurs
  de leurs domaines.
- Le protocole 33 retire le chargement de code Python livré dans un plugin.
  Le registre Rust refuse l’installation et l’activation de ces archives. À
  la reprise, il désélectionne les anciennes versions Python et journalise la
  désactivation avec le même verrou. Les archives, l’historique, les sources
  documentaires et les configurations existantes sont conservés.
- Le protocole 32 utilise le même manifeste Rust pour vérifier un ZIP, un
  index du catalogue et un index préparé pour publication. Le moteur valide
  les métadonnées, les versions compatibles, les contrats de contribution
  et les fichiers attendus. La récupération et l’acceptation d’un index
  distant se font dans un seul appel Rust.
- Le protocole 31 porte le catalogue distant des plugins dans `app/plugin`.
  Rust télécharge et vérifie l’index signé et les archives, puis conserve le
  dernier index accepté sous verrou dans le volume du catalogue. La séquence
  et les révocations cumulatives restent opposables hors ligne. L’hôte valide
  le manifeste métier avant l’acceptation.
- Le protocole 30 exécute les codecs documentaires WASM tiers. Le ZIP signe
  le codec, la source initiale et l’éditeur navigateur. Le bac à sable Rust
  valide et extrait le texte indexé en respectant les limites du manifeste.
- Le protocole 29 porte dans `app/document` la création du canevas initial,
  la validation PNG et la comparaison de pixels de Dessin. Le Sample de
  développement et le ZIP signé utilisent le même codec Rust.
- Le protocole 28 valide et exécute les catalogues HTTP de fichiers des
  plugins signés au manifeste 3. Rust résout les chemins du catalogue,
  récupère les métadonnées et streame les téléchargements bornés depuis
  la racine et la Connexion sélectionnées par `app.file_share`.
- Le protocole 27 valide les profils fournisseurs LLM du manifeste 3 en
  Rust. Le catalogue configure la connexion et la clé. La passerelle utilise
  le transport HTTP Rust pour Chat Completions et décode les flux Chat bruts
  avec le codec Rust, y compris hors développement.
- Le protocole 26 accepte le manifeste de plugin 3 et le premier contrat
  exécutable Rust, la conversion d’aperçu en texte UTF-8. Le module compilé en
  WebAssembly est signé avec le bundle. L’activation vérifie les exports et
  l’absence d’imports de capacités. L’exécution borne la mémoire, les entrées,
  les sorties et le calcul.
- Le protocole 25 porte les lectures du registre Plugins dans SQLx.
  Inventaire, historique, fiches actives et archives sont lus sous les mêmes
  règles de sélection. Le worker reçoit les versions et l’état des Samples
  depuis Rust sous le verrou du registre. Le téléchargement d’un modèle
  recontrôle que sa version est encore active au moment de lire l’archive.
- Le protocole 24 porte le registre transactionnel des plugins dans `app/plugin`.
  SQLx applique l’installation, la sélection, la désactivation, le retrait et
  la révocation avec leurs événements. Le verrou PostgreSQL couvre aussi les
  Samples et la reprise des workers. L’hôte prépare les contributions et les
  publie à réception de la confirmation du commit.
- Le protocole 23 porte la vérification des archives de plugins et de l’index
  signé du catalogue dans `app/plugin`. Rust borne le ZIP, contrôle les
  entrées et leurs empreintes et vérifie les signatures Ed25519. Les
  validateurs métier des Services et l’activation consomment les octets vérifiés.
- Le protocole 22 porte `tools/call` pour les lectures autorisées sur les
  serveurs MCP Streamable HTTP modernes. Rust envoie la requête, relaie la
  progression et corrèle le résultat. Le recours au SDK est décidé avant
  l’envoi de l’appel.
- Le protocole 21 porte la découverte des catalogues MCP Streamable HTTP
  dans `app/services`. Rust négocie la version, lit les pages de `tools/list`
  et ferme les sessions historiques. Le framing SSE est partagé avec le
  client LLM. Le montage et les contrôles d’accès restent dans Services.
- Le protocole 20 porte l’exécution des commandes Atlas dans DbAdmin Rust.
  Rust récupère les deux flux et le code de sortie, borne l’attente et
  termine Atlas si l’appel expire ou est annulé. L’orchestrateur valide
  toujours le plan avant de demander son application.
- Le protocole 18 porte la préparation du schéma de comparaison Atlas dans
  DbAdmin. Rust crée et remplit ce schéma dans une transaction SQLx. En cas
  d’échec, PostgreSQL annule la préparation et DbAdmin bloque l’appel à Atlas.
- Le protocole 17 porte les requêtes HTTP et les flux de réponse des lectures
  MCP externes déjà autorisées dans le transport Rust du noyau. Le SDK MCP
  garde les sessions, JSON-RPC et la politique de redirection. L’adaptation
  conserve le transport précédent pour OAuth et les environnements réseau
  personnalisés.
- Le protocole 16 porte le nettoyage des sessions navigateur dans la
  bibliothèque User. Rust ouvre et valide sa propre transaction PostgreSQL
  pour décompter ou supprimer par lot les sessions expirées depuis plus de
  sept jours. La tâche périodique Python appelle cette commande. Le mode
  aperçu conserve les lignes et les deux modes ignorent les lignes verrouillées.
- Le protocole 15 porte la boucle des lectures MCP externes HTTP et SSE du
  Chat, de Deep et des Tasks textuelles standard. La connexion et le schéma
  sont liés à chaque exécution. Le proxy Services transmet l’appel après
  vérification du bail et des droits. Les lectures rejouées sont vérifiées
  sous les droits courants et la même configuration.
- Le protocole 14 porte en Rust l’écriture des bilans de synchronisation DbAdmin
  et la lecture du dernier bilan. Le bilan et ses diagnostics bornés partagent
  une transaction. La commande de statut reste compatible avec les entrées
  historiques.
- Le protocole 13 porte les skills immédiats et différés dans le Chat, Deep
  et les Tasks textuelles. Rust assemble les instructions et les schémas
  visibles pour chaque appel LLM. Les checkpoints protègent l’identité des
  packages autorisés, les chargements et les lectures. La reprise refuse
  de réintroduire un contenu modifié ou devenu inaccessible.
- Le protocole 12 porte la vérification TOTP et le hachage et la comparaison
  des codes de secours. User consomme sous verrou le compteur ou le code
  accepté. Authorize prépare les affectations initiales et la sélection de
  l’affectation par défaut en Rust, puis applique la décision dans la transaction
  qui contrôle les rôles et le compte.
- Le protocole 11 porte la rotation des sessions navigateur, la dérivation
  compatible du jeton et le traitement des relectures hors grâce. La transaction
  existante fournit les observations sous verrou et applique la décision Rust
  après la terminaison du sous-processus. DbAdmin interroge aussi en Rust le
  catalogue PostgreSQL avant et après le DDL pour refuser les objets publics
  que la cible déclarative ne sait pas représenter.
- Le protocole 10 porte le Deep textuel avec outils MCP natifs sur le moteur Rust.
  Le même run reprend après accord et après perte du worker lorsque ses effets
  sont confirmés. Il conserve la file, l'historique du salon et le lien durable
  vers le message de réponse. Dans les boucles Chat, Deep et Tasks, Rust décide
  si une inférence enregistrée doit être relue ou si le dernier emplacement
  encore jamais soumis peut démarrer sous le nouveau bail.
- Le protocole 9 porte le calcul du delta de schéma DbAdmin, la décision de
  préservation du dernier administrateur et le calcul du verrouillage progressif
  à la connexion. Les points d’entrée actuels appellent ces règles depuis les
  images reconstruites. SQLAlchemy fournit la cible et l’état relevé. L’hôte
  conserve les transactions et les verrous PostgreSQL. Le portage du cycle
  DbAdmin, des lectures et écritures RBAC et de l’authentification reste suivi en R11.
- Le protocole 8 porte les Tasks textuelles standard avec des écritures MCP.
  Les Tasks directes avec un périmètre et les étapes à outils désignés peuvent
  enchaîner des lectures et des mutations dans le même moteur Rust. Le moteur
  suspend le tour sur l'identifiant d'appel qui attend l'accord humain. Il
  reprend avec les mêmes arguments, les flux LLM journalisés et les reçus
  déjà confirmés. Une création de Document ou de Dataset est réconciliable
  par l'identité durable de l'opération. Une écriture dont l'issue reste
  inconnue bloque toute répétition. La persistance et les droits utilisent
  les services Task et MCP existants.
- Le protocole 7 porte le Chat textuel ordinaire avec catalogue MCP entièrement
  natif sur la boucle Rust OpenRouter ou DeepSeek. Le moteur diffuse les
  événements, vérifie les lots d’appels et transmet leurs reçus. Le service MCP
  applique les droits et les accords. Une reprise conserve les identifiants
  exacts des inférences et des appels, vérifie les lectures et réutilise les
  reçus d’écriture confirmés. Les parcours avec MCP externe, skills, multimodal,
  bureau, éditeur, lancement de processus ou modèle de secours gardent le SDK.
- Le protocole 6 étend les boucles de lecture des Tasks et les consultations
  et comparaisons de Tasks dans le Chat à DeepSeek Chat Completions. Rust
  assemble le flux, vérifie les appels et réinjecte les reçus avec leurs
  identifiants. Le Harnais Rust traite aussi « Répondre maintenant » pour
  les profils compatibles sans modèle de secours configuré. Ce tour diffuse le
  raisonnement et le texte, s’interrompt à l’arrivée d’un nouveau message et
  peut relire l’inférence terminée après un changement de worker.
- Le protocole 5 porte l’échange fournisseur du Dispatcher et du Planner pour
  les profils OpenRouter et DeepSeek compatibles. Rust construit la requête
  initiale, assemble les résultats Responses ou Chat Completions et transmet
  les corrections avec les identifiants d’appel d’origine, y compris vers un
  modèle de secours qui utilise l’autre protocole. Les quatre parcours sont le
  choix de route, la génération du plan, la reprise après blocage et la synthèse.
  Python conserve la validation des contrats enregistrés, l’admission et la
  comptabilité. Le choix du protocole Rust est enregistré lors de l’admission.
- Le protocole 4 de `galaris-runtime` porte la production des événements du
  journal d’inférence pour les appels Responses des parcours déjà en Rust.
  `app.llm` partage le décodeur SSE entre le transport et la reprise.
  Rust complète les arguments d’outil uniquement à partir d’une fin cohérente
  avec le préfixe reçu, émet les messages de texte, de raisonnement et d’outils,
  puis vérifie la fin du flux. Les routes concernées appellent le fournisseur
  via la passerelle sans passer par Pydantic AI. La passerelle Python continue
  de gérer la comptabilité, l’admission et la persistance du journal.
- Le protocole 3 de `galaris-runtime` ouvre la boucle de lecture d’une Task sous
  Harnais Rust avec OpenRouter Responses. Rust enchaîne les appels du modèle et
  les lectures MCP autorisées, assemble les arguments SSE, rejette les cibles
  étrangères et attend la réponse textuelle terminale. Le checkpoint conserve
  les identifiants des inférences et les reçus de lecture. Après une coupure, la
  boucle reconstruit l’historique à partir des flux exacts et revalide l’accès
  courant avant chaque réutilisation de résultat.
- Le protocole 2 de `galaris-runtime` porte la génération du plan, la décision
  après blocage et la synthèse. Le Dispatcher et le Planner partagent la
  boucle Rust d'extraction des réponses et de correction bornée. Le journal
  lie les appels physiques à une seule inférence admise par opération. Les
  adaptateurs Python construisent encore les requêtes des fournisseurs et
  valident les types historiques. Rust contrôle les limites de l'arbre et la
  forme des unités de travail. À la progression d'un plan, Rust choisit
  l'action d'après le curseur et l'état du sous-task. Le service Tâches
  applique l'action avec les baux et reçus existants.
- La cible agentique couvre la boucle d’outils et d’approbations, les appels LLM
  et leurs flux, le Dispatcher, le Planner, l’exécution et la reprise des
  Tasks et des objectifs, ainsi que les parcours Chat, Deep et voix. La
  bascule d’un parcours se vérifie dans l’application avec ses garanties
  d’accès, de budget, d’annulation, de reprise et de livraison. La validation
  couvre le transport et la boucle agentique de chaque parcours.
- La version v11 déplace en Rust la boucle de sortie structurée du Dispatcher
  texte pour les Tasks et les tours de Chat qui nécessitent une inférence.
  Le journal fige ce choix à l’admission pour les modèles OpenRouter et
  DeepSeek compatibles. Rust assemble la décision, vérifie les valeurs
  autorisées par le schéma et pilote le budget de correction. Les adaptateurs
  du fournisseur gardent le streaming, le repli de profil et l’historique.
  Le Dispatcher applique les règles du harnais et les choix forcés au résultat.
- La version v10 étend la création de Task dans le Chat à la préparation de son
  objectif. Si le modèle d’exécution du profil utilise OpenRouter Responses,
  Rust envoie les requêtes, assemble les arguments structurés et pilote
  jusqu’à deux corrections. Il vérifie les URI de l’objectif et les preuves de
  chaque cible d’écriture à partir des références projetées par le domaine.
  La normalisation éditoriale HTML reste dans le profil partagé Python.
  Le service Conversation conserve la demande d’origine dans l’objectif
  enregistré et le journal attribue les coûts des tentatives à la préparation.
- La version v9 traite « Crée une tâche : … » dans le Chat interne en
  développement avec OpenRouter Responses. Rust assemble et valide l’unique
  appel `task_run` avec l’objectif et le libellé de la demande. Le service
  Tâches applique la politique d’autorisation de la connexion. Quand un accord
  est requis, le tour attend la décision humaine et reprend avec les arguments
  et l’identifiant d’appel enregistrés. La reprise relit le lien durable entre
  le tour et la Task pour confirmer une création déjà committée. Le Chat affiche
  l’accusé de réception localisé à partir de cette preuve.
- La version v8 étend le Chat interne à la comparaison de deux tâches. Le message
  contient deux URI canoniques distinctes, éventuellement précédées de
  « Compare l’avancement de ces deux tâches ». Rust valide la liste complète
  des appels du modèle avant de demander les lectures à Galaris. Chaque reçu
  est sauvegardé avant le suivant. Après une coupure, les reçus sauvegardés
  sont réutilisés sous réserve des droits courants et la prochaine lecture
  reprend avec son identifiant d’appel d’origine. Une tâche non visible
  reçoit un refus générique. Ce parcours est disponible en développement pour
  les agents configurés avec le harnais Rust et un modèle OpenRouter Responses.
- La version v7 orchestre une lecture `task_get` dans le Chat interne en
  développement. Il s’active pour un agent configuré avec le harnais Rust, un
  modèle OpenRouter Responses et un message composé uniquement d’une URI de
  tâche canonique. Rust assemble les arguments SSE, compare la cible à l’URI,
  puis rattache le reçu au même identifiant d’appel pour la réponse finale.
  Le service Tâches garde les décisions d’accès et le scheduler garde la livraison.
- Le checkpoint chiffré permet de reprendre après le reçu, avant l’admission
  de la réponse, en vérifiant les droits, la cible et le fournisseur. Il permet
  aussi de restituer un résultat sauvegardé sans nouvel appel au modèle. Si le
  fournisseur a terminé avant la coupure du worker, Rust peut relire le flux
  journalisé de l’inférence exacte avant de livrer la réponse. Cette reprise
  utilise la fenêtre de rétention des événements existante. Une inférence
  partielle ou un flux purgé ne déclenche aucun nouvel appel. Un nouveau message
  interrompt le flux et empêche la livraison d’une réponse devenue obsolète.
- Le harnais Rust sélectionnable par agent couvre les tâches textuelles d’effort standard
  avec DeepSeek ou OpenRouter. Il peut lire la tâche courante via `task_get` si
  l’objectif le demande et que l’accès est actif. Le runner des activités BPMN
  Python conserve CPython.
- En développement, le Chat d’un agent configuré avec le harnais Rust peut utiliser
  le transport v6 pour les appels de réponse textuelle DeepSeek et OpenRouter.
  L’admission durable enregistre le choix du transport avec la requête.
  Rust effectue l’appel HTTP et recompose les événements SSE Responses et Chat
  Completions, y compris les fragments d’arguments d’outils. Pydantic AI construit
  l’historique et les requêtes, assure la boucle d’outils et consomme les événements
  renvoyés par le journal. Galaris conserve les politiques de fournisseur, la
  comptabilité et le contrôle du tour. Les tours avec des pièces jointes,
  la voix et les sessions Deep utilisent leur parcours actuel.
- Le test Chat v6 passe par la messagerie interne, le scheduler, PostgreSQL et
  un serveur HTTP local simulant OpenRouter Responses. Il vérifie la publication
  progressive, l’historique au tour suivant, la comptabilité et l’arrêt de la
  connexion quand un nouveau message interrompt le tour. Le Chat v6 reste à
  qualifier sur les comptes fournisseurs réels.
- En développement, le Dispatcher et le Planner utilisent aussi le transport
  v6 pour leurs requêtes structurées compatibles DeepSeek et OpenRouter,
  indépendamment du harnais d’exécution de la Task. L’inférence durable du
  Dispatcher fige ce choix pour chaque modèle admis, y compris un modèle
  secondaire éligible. Le Planner le fige pour chaque appel de décomposition,
  de reprise et de synthèse. Le SDK conserve la validation des décisions
  et plans, les retries et le retour des erreurs au modèle. La passerelle
  conserve la lignée Task ou conversation et la comptabilité des appels.
  Les scénarios avec un serveur Responses simulé exercent les deux modes du
  Dispatcher, la correction d’un plan invalide et l’annulation du flux d’une
  décision. La qualification de ces parcours sur des comptes réels reste ouverte.
- Après expiration du bail, le scheduler attribue une nouvelle tentative. Le harnais
  réutilise la lecture confirmée et vérifie le modèle et les droits courants. Il
  envoie l’appel final si celui-ci n’a jamais été admis, restitue le résultat si le
  journal est complet et passe en erreur si l’appel a été admis sans résultat durable
  ou si l’accès a été retiré. Cette reprise exige le checkpoint de lecture enrichi
  introduit dans cette version.
- Le binaire v5 décode le SSE du fournisseur en Rust, y compris pour la réponse
  qui suit `task_get`. Il contrôle le choix texte, accepte la trame comptable
  finale et exige `stop` suivi de `[DONE]`. Il transmet des événements JSON par
  ligne à la passerelle, qui journalise le texte avant de le publier. Les trames
  invalides ou tardives déclenchent un échec avec le texte reçu. Les chemins v4
  et v5 restent disponibles pour les tâches pendant la mise à jour des images
  de développement.
  La première inférence reste en JSON quand elle peut demander un outil. Le
  résultat de la lecture est publié après son inscription au checkpoint.
  [Protocole DeepSeek](https://api-docs.deepseek.com/api/create-chat-completion/)
  · [Protocole OpenRouter](https://learn.openrouter.ai/courses/first-request/stream-it)
- La reprise accepte le résultat final journalisé des appels SSE et des anciens
  appels JSON. Elle vérifie que le texte durable correspond à la réponse enregistrée
  et que la requête finale utilise le reçu de lecture attendu.
- À partir du binaire v4, la façade peut demander l’arrêt du run. Le harnais confirme
  l’arrêt local après fermeture du transport et du processus qui pilote le tour.
  Les fragments et le reçu déjà enregistrés restent disponibles. La perte du
  processus HTTP pendant la réponse finale produit un échec avec le texte reçu.
- Si le processus qui pilote le tour s’arrête pendant une inférence, son transport
  HTTP se ferme localement sans attendre la réponse du fournisseur. Le journal
  conserve le code de sortie et les fragments reçus. La perte du processus a été
  exercée avant la lecture et pendant la réponse finale, sur fournisseurs simulés.
- Avec OpenRouter réel, la dernière trame SSE de comptabilité a répété `stop` et
  le rôle assistant avec un contenu vide. Le validateur natif accepte cette trame,
  collecte l’usage et attend toujours `[DONE]`. Les tests synthétiques vérifient
  aussi le rejet de texte tardif et d’un motif de fin contradictoire.
- L’essai réel a utilisé le binaire v4, PostgreSQL éphémère et le modèle
  `deepseek/deepseek-v4-flash-0731`, avec 256 jetons de sortie au maximum par appel.
  La tâche texte a utilisé un appel SSE. Le parcours avec lecture a utilisé un
  appel JSON, un reçu `task_get` confirmé et un appel SSE. Chaque tâche a rendu
  un seul résultat terminal. La relecture des deux checkpoints n’a généré aucun
  appel supplémentaire. Les trois appels réussis ont enregistré 7 398 jetons
  d’entrée, 79 de sortie et un coût total de $0.000860384.
  [Fiche du modèle OpenRouter](https://openrouter.ai/deepseek/deepseek-v4-flash-0731)
- Le même modèle a exercé le parcours avec `task_get` sur v5, avec le parseur
  Python v4 et le repli Pydantic AI désactivés dans l’essai. Les deux appels
  ont produit un reçu confirmé, un résultat terminal et des compteurs d’usage
  journalisés. La relecture du checkpoint n’a généré aucun appel supplémentaire.
- La qualification de l’API DeepSeek directe reste ouverte. La connexion
  était absente de l’environnement utilisé pour l’essai.
- **Étendre la boucle aux lectures multiples et porter le traitement des
  résultats structurés.** Galaris assure en Python la résolution des modèles,
  les validations métier, l’autorisation des appels, les transactions, la
  comptabilité et la projection durable des événements. L’API Decisions,
  le scheduler, les autres parcours et les autres fournisseurs restent
  à porter.

Le travail est dans le checkout courant, avec des modifications non commitées.
Pour relancer les derniers contrôles ciblés, utiliser cette commande.

```sh
make tests ARGS='tests/test_dispatcher_inference.py tests/test_structured_inference.py app/agent/tests/test_planner_service.py app/conversation/tests/test_service.py app/harness/tests/test_rust_driver.py -q --tb=short'
```

## Cible de la migration

Porter les responsabilités et leurs consommateurs par tranches vérifiables. Chaque
tranche reprend les contrats de son module et qualifie les parcours qui la consomment.
La coexistence de Python et de Rust permet cette progression et le repli d'un parcours
pendant sa qualification. Au terme du portage, l’image du serveur Galaris fonctionne
sans interpréteur Python.

Une seule façade d'exécution dans `app.agent` prend la requête commune et le mode
simple, agentique ou harnais. Les trois modes exposent `AIMessage` et un
`AIResult` terminal, avec ou sans lecture en direct. Les scénarios communs de
coupure, de reprise et de non-rejeu sont vérifiés à cette frontière. Les ports
Task, Conversation et outils restent propriétaires de leurs effets durables.
[Décision 0333](../decisions/0333-unified-ai-execution.md)

Le serveur, DbAdmin et le système de plugins ciblent Rust. La migration retire
SQLAlchemy et Pydantic AI du backend et les remplace par des composants Rust.
Le format et le contrat d’exécution des plugins sont réécrits. La compatibilité avec
les anciens plugins n’est pas exigée. Les données persistées sont conservées et
les archives incompatibles sont signalées.
Le moteur Process natif étant encore expérimental, ses définitions et son état
d'exécution peuvent évoluer de façon incompatible si le portage le justifie. Déclarer
ces ruptures avant la bascule et vérifier les intégrations déjà utilisées séparément.

Le code Python des activités BPMN appartient aux définitions de processus. Le runner
isolé `process-runner` continue de l'exécuter en Python. Le serveur Rust prépare les entrées,
contrôle les capacités et les droits, suit et arrête l'exécution, réconcilie les effets et
intègre les sorties.
[Contrat des activités Python](../../docs/fr/dev/native-processes.md#python-capabilities)

Le retrait de Pydantic AI intervient après qualification de ses remplacements dans les
parcours concernés. Le choix des bibliothèques Rust reste ouvert pour les capacités à
porter. L'étude Rig et les comparaisons plus bas documentent les essais de qualification.

## Sources et contraintes établies

Consulter à nouveau ces sources au démarrage de chaque lot : le checkout évolue.

- [Modules activés](../../back/modules.py), [cartographie générée](../../docs/fr/architecture/generated/project-map.md)
  et [invariants](../../docs/fr/architecture/invariants.md) : les couches sont `core/app/bridge` ;
  les cycles existants interdisent de supposer un ordre topologique module par module.
- [Contrats agentiques](../../back/app/agent/contracts.py) et
  [driver interne](../../back/app/harness/driver.py) : une frontière de driver existe déjà,
  indépendante du runtime concret ; son implémentation actuelle est Python.
- [Flux agentique](../../docs/fr/architecture/flows/agent-execution.md) et
  [machines d'état](../../docs/fr/architecture/state-machines.md) : les leases, commandes,
  checkpoints et journaux PostgreSQL portent la reprise, pas la mémoire du processus.
- [Runtime du harnais](../../back/app/harness/runtime.py),
  [checkpoints](../../back/app/harness/checkpoint.py),
  [inférence structurée](../../back/app/llm/structured_service.py) et
  [façade providers](../../back/app/llm/provider_facade.py) : Pydantic AI est utilisé au-delà
  de `app.harness`. `ModelProfile` apparaît même dans une interface publique de providers.
- [ADR 0095](../decisions/0095-pydantic-ai-request-ownership.md) : la construction des requêtes
  et la lecture des réponses ont été confiées au SDK pour éviter de maintenir localement
  les particularités des modèles. Les contrats actuels et le verrou de dépendances font foi.
- [Catalogue des tests](../../docs/fr/dev/functional-tests.md),
  [tests du driver](../../back/app/agent/tests/test_driver_testkit.py),
  [tests de checkpoints](../../back/app/harness/tests/test_checkpoint.py) et
  [tests d'annulation](../../back/app/harness/tests/test_runtime_cancellation.py) : réutiliser
  les garanties existantes avant d'ajouter de la couverture.
- Le [Dockerfile](../../back/Dockerfile) construit le
  [workspace Rust](../../back/Cargo.toml) avec un compilateur épinglé, ainsi que
  le backend Python 3.14.

La lecture de ces fichiers ne constitue pas une validation de leur comportement actuel.
Les changements locaux d'autres travaux doivent être conservés ; figer une référence
isolée avant toute comparaison ou expérience.

## Architecture de transition

Le workspace à la racine de `back/` reprend les couches `core/app/bridge` et les
propriétaires métier. Les fichiers Rust côtoient les fichiers Python de leur module.
`back/main.rs` assemble les bibliothèques et expose les commandes de
`galaris-runtime`. Les domaines déjà portés s'appellent via leurs interfaces Rust.
`core` reste indépendant des domaines, et `back/modules.py` pilote l'activation
applicative pendant la coexistence.
[Modules Rust du backend](../../docs/fr/architecture/flows/agent-execution.md#modules-rust-du-backend)

Le processus Rust communique avec Python via des trames bornées. Les adaptateurs
Python valident l'origine et passent par les façades publiques pour l'inférence et
les outils. Les services propriétaires gèrent les transactions, les baux, les droits et
le journal d'effets jusqu'au portage de ces responsabilités. Une tranche opérationnelle
conserve la filiation de ses résultats, son annulation et sa capacité de reprise.

## Ordre des lots et points de décision

```text
R00 référence -> R01 inventaire Pydantic AI
R02 outillage -> R03 première règle -> R04 dépendances pures -> R05 état métier
R06 frontière async -> R07 premier worker -> R08 harnais Rust
R09 extension des domaines
R10 remplacement de Pydantic AI -> R11 persistance et socle HTTP
R11 bis réécriture du système de plugins
R12 retrait final de Python du serveur Galaris
```

R01 identifie les contrats de Pydantic AI à reprendre. R08 porte les premiers parcours
agentiques derrière les façades existantes. R09 étend la migration aux consommateurs
par parcours qualifiable. Chaque lot peut être subdivisé en livraisons.

### R00 — Figer les contrats, consommateurs et mesures de départ

Le [plan de persistance agentique asynchrone native](persistance-agentique-async-native.md)
prépare une référence ciblée sur PostgreSQL et un corpus de conformité réutilisable par
les lots R05, R07 et R11.

1. Établir un inventaire à partir de `back/modules.py` et des imports réels : module,
   interface publique, dépendances, consommateurs, tables, jobs, HTTP/MCP et tests.
2. Classer chaque responsabilité : règle pure, état en mémoire, I/O, persistance,
   orchestration ou dépendance Python. Repérer les cycles et les ensembles transactionnels.
3. Pour chaque candidat, écrire la garantie observable et les comportements à conserver :
   droits, données existantes, erreurs, annulation, reprise, événements et terminalité.
4. Mesurer sur infrastructure Docker isolée : CPU, RSS, allocations si pertinentes,
   débit, latences p50/p95/p99, retard de boucle async, requêtes SQL et coût des conversions.
5. Inclure repos, charge représentative, saturation et récupération ; figer corpus,
   version, matériel, concurrence, budgets CPU/RAM, caches et bibliothèques natives.

**Sortie :** registre de couverture pour tous les modules, graphe et référence reproductible.
Les mesures brutes restent sous `artifacts/` ; les conclusions versionnées sont agrégées.
**Arrêt :** aucun premier lot de performance choisi sur une intuition seule.

### R01 — Qualifier tôt la dépendance à Pydantic AI

La priorité du chantier Rust est de prouver la parité de l'inférence LLM et de la
reprise agentique. Commencer R00 par la référence Python de ces parcours. Les
preuves R01-a à R01-d conditionnent le passage au portage à grande échelle du backend.

1. Inventorier les imports et usages directs, différés, réexportés et persistés dans tout
   le backend : `app.harness`, `app.llm`, Lab, Services, voix et bridges providers notamment.
2. Compléter la matrice ci-dessous avec les symboles, consommateurs, versions verrouillées,
   tests disponibles et trous de couverture. Distinguer Pydantic validation, Pydantic AI,
   les SDK fournisseurs et Monty ; ce sont des remplacements différents.
3. Relever le format et les versions acceptées des historiques/checkpoints, y compris
   les éléments opaques propres aux fournisseurs et les appels différés en attente.
4. Décrire deux contrats candidats : appel d'un run Pydantic AI complet depuis Rust ;
   appel élémentaire de modèle depuis une boucle Rust. Le premier prouve l'interopérabilité,
   il ne prouve pas le remplacement de la boucle agentique.
5. Préparer la recette minimale R08 : texte, appel d'un outil de lecture, résultat final,
   annulation et reprise. Identifier ce qui restera réellement Python dans chaque variante.
6. Appliquer l'[étude comparative et ses expériences discriminantes](#alternative-à-pydantic-ai--étude-du-27-octobre-2026).
   La recherche et les sondes isolées ci-dessous amorcent R01 ; inventaire exhaustif,
   prototype intégré et qualification restent à réaliser. Un exemple upstream n'est pas
   une preuve Galaris.

**Sortie :** étude de faisabilité, contraintes et coût de maintenance, avant une extension
du runtime Rust. Choisir le premier périmètre hybride à qualifier et relever les écarts
à résoudre pour retirer le SDK du serveur.

### R02 — Construire le backend Rust de façon reproductible

Le workspace Cargo verrouille les dépendances. Une étape Docker commune compile
`galaris-runtime` pour les images de développement et de production. `make tests-rust`
exerce les modules avec le compilateur de l’image. Une modification Rust nécessite de
reconstruire l’image de développement. Le hot reload Python accepte les anciens
exécutables présents tant que le parcours demandé est compatible.

Les gels locaux qui embarquent le stage de cache peuvent utiliser
`make qualify-backend CARGO_CACHE=1`. Les manifestes, le lock, l'architecture et
la version de `rustc` bornent la clé. Un cache absent reconstruit les
dépendances et la compilation reste `--locked --offline`. Une qualification
à chaud a reconstruit le workspace sans reconstruire de dépendance du registre.
Le build stock reste la valeur par défaut et la livraison ne dépend pas du cache.

### R03 — Porter une première règle déterministe d'incidents

1. Examiner `app.incident.sanitizer.fingerprint_failure` et ses consommateurs. Extraire
   précisément le traitement déterministe, en conservant la conversion des objets Python
   côté adaptateur. La catégorisation et la suppression de secrets restent hors du premier lot.
2. Écrire un corpus entièrement synthétique : Unicode, nombres, UUID, références d'erreur,
   espaces, valeurs absentes et limites de taille. Relever les empreintes Python de référence.
3. Implémenter les mêmes règles en Rust et vérifier normalisation, expressions régulières,
   sérialisation canonique et empreintes octet pour octet. Une différence peut changer les
   regroupements d'incidents existants : aucun changement implicite d'algorithme/version.
4. Conserver l'interface Python et remplacer son implémentation par l'adaptateur. Réutiliser
   les scénarios de persistance/groupement ; tester la vraie extension, pas un faux module.
5. Mesurer appel isolé, lot d'incidents et workflow complet, conversions incluses.

**Sortie :** parité des empreintes et regroupements, échec explicite sur entrée invalide,
coût d'intégration connu. Ce lot peut servir à éprouver l'outillage sans gain de vitesse.
**Retour :** restauration de l'implémentation Python ; empreintes persistées compatibles.

### R04 — Remonter les dépendances pures sélectionnées

1. Classer les candidats après R03 par coût mesuré, couplage et risque. Examiner les règles
   d'incidents restantes, codecs de valeurs et traitements de texte ; confirmer les propriétaires.
2. Pour chaque candidat, inventorier tous les consommateurs avant extraction ; établir
   formats, erreurs, limites, ordre, Unicode, nombres, dates et stabilité des identifiants.
3. Porter une opération complète à la fois avec son corpus de parité. Pour les structures
   aux entrées variées, évaluer les tests de propriétés et lire le skill correspondant.
4. Vérifier les données déjà persistées. Une nouvelle normalisation HTML, empreinte,
   interprétation d'URI ou de valeur JSON exige une décision explicite de compatibilité.
5. Retirer le doublon Python après qualification et période de retour définie pour le lot.

**Sortie par extraction :** consommateurs recensés, corpus compatible, coût total mesuré,
implémentation de référence et échéance de retrait identifiées.
**Limites :** le chiffrement, le hachage standard et une partie du traitement média/HTML
utilisent déjà des bibliothèques natives ; leur réécriture n'est pas un gain présumé.

### R05 — Porter l'état et les règles métier sans déplacer les effets

1. Choisir une machine d'état bornée après inventaire, par exemple une règle de transition
   ou de reprise ; utiliser les constantes et tests réels, pas uniquement la documentation.
2. Définir des valeurs natives : état lu, commande, révision, autorité et décision produite.
   Garder les appels réseau et les écritures PostgreSQL dans leur propriétaire actuel.
3. Porter les règles ; vérifier transition interdite, terminalité et données historiques.
4. Persister la décision seulement après une revalidation atomique dans la transaction.
   Le compilateur Rust ne garantit ni fraîcheur du lease ni absence d'écrivain concurrent.
5. Comparer les décisions Python/Rust sur des snapshots synthétiques sans appliquer deux
   fois les effets. Couvrir concurrence réelle par des transactions DB indépendantes.

**Sortie :** décisions équivalentes, écriture périmée refusée, aucun second propriétaire du
workflow. **Retour :** décision Python sur le même état durable, sans modification du schéma.

### R06 — Qualifier le pont async et le multithread avant tout worker

1. Comparer l'exécution CPU déportée depuis Python et un pont asyncio/Tokio maintenu.
   Choisir sur un prototype isolé ; ne pas imposer Tokio aux règles synchrones.
2. Définir propriétaire et durée de vie des runtimes, threads, tâches, buffers et clients.
   Borner concurrence, files et volume d'octets, avec ralentissement des producteurs.
3. Définir la propagation explicite des identités et échéances ; vérifier `ContextVar`,
   boucle d'origine et absence de session SQLAlchemy dans une branche native concurrente.
4. Exercer annulation avant départ, pendant calcul, I/O et callback Python, puis shutdown
   et réouverture. Un thread de calcul n'est pas arrêté de force par l'annulation de son attente.
5. Injecter erreur Python, erreur Rust, panic contrôlable et arrêt brutal dans un processus
   de test isolé. Conserver la cause initiale si le nettoyage échoue aussi ; aucun cleanup
   en mémoire ne constitue une preuve de reprise après crash.

**Sortie :** heartbeat Python réactif sous charge, ressources libérées après drainage,
arrêt borné et absence de croissance non bornée sur endurance. Mesurer threads et RSS.
**Arrêt :** aucune extraction de worker si annulation, autorité ou cycle de vie sont ambigus.

### R07 — Migrer un premier worker durable borné

1. Auditer comme candidat le suivi des générations de `app.multimedia` : admission,
   autorisation différée, polling fournisseur, checkpoint et livraison sont liés. Confirmer
   la frontière avant choix ; une petite taille de fichier ne prouve pas l'isolement.
2. Séparer décision native et effets hôtes via un protocole typé de commandes/résultats.
   Les fonctions Python propriétaires des permissions, fichiers et appels LLM restent utilisées.
3. Désigner un seul exécuteur actif pour chaque opération et un seul propriétaire des
   transactions. Ne pas traiter un appel PyO3 et deux connexions DB comme une transaction unique.
4. Tester doublon, deux workers, réponse inversée/tardive, lease expiré, arrêt après effet
   avant reçu, callback répété, révocation et reprise. Une issue inconnue non idempotente
   reste bloquée jusqu'à réconciliation ; aucune promesse d'effet exactement une fois.
5. Basculer un groupe défini d'opérations en développement. Le choix d'implémentation est
   figé pour leur durée ; le retour ne lance pas un second worker sur un run actif.

**Sortie :** parcours complet avec résultats et reçus durables, pannes injectées et mesure
comparative. **Retour :** drainer ou réconcilier les runs selon leur version, puis nouvelles
admissions Python. Conserver les formats et lecteurs nécessaires aux opérations en cours.

### R08 — Porter le harnais derrière la passerelle Galaris

**Harnais Rust** expose un premier parcours de Task texte dans le sélecteur de
développement. Pour DeepSeek et OpenRouter, `galaris-runtime` réalise le
POST Chat Completions et lit la réponse HTTP. La passerelle conserve les paramètres
fournisseur, l'autorisation de la tentative, la comptabilité et le journal. La boucle Rust
admet un seul `task_get` sur la tâche courante si l’objectif nomme la fonction, puis
demande la réponse finale. Galaris applique les droits de la fonction et le contrôle
du bail à la frontière MCP, et enregistre l'admission, l'accusé et le résultat borné.
Deux inférences au maximum sont autorisées dans ce parcours. Une tâche sans outil utilise
une seule inférence. Après une lecture, le second appel préserve le message original du
fournisseur et le reçu, avec une sélection d’outil désactivée. Le transport transmet les
fragments de la réponse finale à la passerelle, qui les journalise avant de les publier
avec un identifiant de message stable. Avec v5, le processus Rust décide si le flux
fournisseur forme un résultat complet et remet les événements validés à la passerelle.
Une coupure ou une réponse tronquée conserve le
texte reçu et produit un résultat terminal en erreur. Le résultat indique le transport
dans `inference_backend`. Les autres fournisseurs utilisent Pydantic AI.
La fermeture du processus qui pilote le tour interrompt le processus HTTP actif.
La passerelle enregistre une erreur avec le code de sortie du processus perdu,
en conservant les fragments déjà journalisés.
Après une interruption, le harnais repart du checkpoint de lecture confirmé et du journal
LLM. Il vérifie le nouveau bail, le modèle et le droit de lecture courant. Le processus
Rust reçoit les mêmes réponses enregistrées et reconstruit le tour. Seul un appel final
encore jamais admis peut être lancé. Si la réponse finale et son journal sont déjà
complets, la reprise rend ce résultat. Un appel final déjà admis dont le résultat durable
manque, une lecture incomplète ou un droit révoqué bloquent la reprise. Le changement de
harnais attend la fin des tâches ouvertes.

1. Utiliser le contrat `AgentDriver` existant pour un candidat distinct, expérimental et
   explicitement sélectionné. Garder l'identité et les checkpoints du driver interne actuel.
2. Brancher une boucle Rust sur les inférences élémentaires via un adaptateur Python
   qui conserve au départ Pydantic AI pour les messages, profils et protocoles. Désigner
   une seule boucle propriétaire des appels d'outils et des retries.
3. Vérifier les événements, l'annulation et la perte du processus Rust. Un aller-retour
   vers un run Pydantic AI complet peut servir au diagnostic du transport.
4. Exécuter texte -> outil de lecture -> suite -> résultat unique, puis erreur d'outil,
   JSON invalide, réponse incomplète, interruption, reprise et autorisation différée.
5. Conserver les façades `app.agent`, `app.llm`, `app.services` et le journal des effets.
   Chaque appel physique reste comptabilisé ; aucune route fournisseur directe de contournement.
6. Réutiliser le testkit de driver. Qualifier d'abord la compatibilité déterministe puis
   un parcours assemblé avec de vrais services et, dans une campagne distincte, fournisseurs.

Commencer la bascule par les Tasks d'un agent pilote, avec Python par défaut. Sur la
même installation, admettre une Task sous Python, sélectionner Rust et admettre une
deuxième Task, puis revenir à Python pendant que celle-ci attend une approbation.
Vérifier que la troisième Task utilise Python et que la deuxième peut reprendre sous
Rust après redémarrage, avec le même checkpoint et sans effet en double. Tester aussi
l'indisponibilité de Rust avant l'admission. Conserver le processus Rust disponible
pour la reprise tant que des runs lui sont attachés. Qualifier le Chat séparément,
car le [routage conversationnel actuel](../../back/app/agent/facade.py) sélectionne
le harnais Python interne.

**Sortie :** faisabilité mesurée de B et liste précise de ce qui reste fourni par Python.
Une expérience texte simple ne qualifie ni les médias, ni la voix, ni les anciens checkpoints.
**Retour :** nouvelles opérations sur le driver Python ; opérations existantes attachées à
leur moteur, version et autorité, sans conversion implicite d'un checkpoint actif.

### R09 — Étendre par groupes de consommateurs

Le registre R00 fixe l'ordre réel après chaque extraction. Ce tableau est une proposition
de vagues, y compris les modules encore en Python pendant la transition.

| Vague candidate | Surfaces à inventorier et traiter séparément |
|---|---|
| Infrastructure autonome | Utilitaires purs de `core`, budgets, erreurs et contrats ; adaptateurs Python conservés. |
| Ressources et référentiels | `incident`, `share`, `document`, `dataset`, `memory`, `contact`, `topic`, `storage`, `file_share` ; droits et formats de chaque propriétaire. |
| Outils et intégrations techniques | `tools`, `connection`, `mcp`, `console`, `code`, `browser`, `skill`, `documentation`, `bridge.samba`, `bridge.code_server`, `bridge.harness` ; exécution et autorisations restent dans leurs domaines. |
| Médias et fournisseurs | `multimedia`, `image`, `audio`, `llm` et toutes les entrées de `LLM_PROVIDER_MODULES`, avec profil, auth, transport et comptabilité qualifiés par capacité. |
| Agent et tâches | `agent`, `task`, `goal`, `harness`, `harnesses`, `dream`, `process`, puis les bridges de harnais Hermes/Claude/Codex/DeepSeek et `bridge.n8n`. |
| Conversations et bridges | `messenger`, `conversation`, `chat`, `voice`, Mail/Calendar, Matrix/OneBot/Nextcloud/Telegram/WhatsApp ; journal canonique, médias et curseurs conservés. |
| Composition et administration | `user`, `team`, `authorize`, `params`, `dbadmin`, API/websocket/runtime, `dashboard`, `lab`, `onboarding`, `main.py`, déclarations et surfaces historiques comme `webhook`. |

Pour chaque module : sélectionner une responsabilité, recenser entrants/sortants,
relever la transaction, reprendre les contrats/tests, migrer ses dépendances admissibles,
exercer un parcours complet, mesurer puis retirer l'adaptateur devenu inutile. Un module
peut traverser plusieurs vagues. Les cycles se résolvent par ports ou extraction d'un
ensemble cohérent ; ne pas augmenter les baselines pour forcer la progression.

**Sortie par module :** état `Python`, `mixte`, `Rust avec adaptateur` ou `Rust autonome`,
preuves et dépendances restantes. Aucun pourcentage fondé seulement sur les lignes portées.

### R10 — Porter les capacités restantes de Pydantic AI

Ce lot est prioritaire avant les nouveaux portages d’infrastructure. Après
le décodeur de la passerelle, les dépendances restantes comprennent la
construction de requêtes et profils fournisseurs, la boucle du harnais,
les historiques et capacités, ainsi que les consommateurs directs et le
verrou des dépendances. L’installation sans le paquet reste le critère de sortie.

Un nouveau lancement `internal` avec une seule pièce jointe Document PNG
immuable peut utiliser le manifeste natif sur le trajet Responses qualifié.
La requête durable conserve la référence, pas les octets. La révocation entre
la préparation et l'envoi bloque l'appel. La suite ciblée a passé 45 tests
sur PostgreSQL isolé sans Pydantic AI. Le Dispatcher Gemini utilise également
la boucle structurée Rust pour le premier essai différé compatible d'une
ancienne ronde. Un appel déjà soumis n'est pas renvoyé. Les 19 tests ciblés
ont réutilisé le même binaire avec une sélection indépendante des fichiers hôtes.

Pour un plan racine simple, une décision de récupération après `BLOCKED:`
enregistre en une transaction le coût, le curseur et le déplacement des feuilles.
Après perte de l'accusé puis reprise sous un nouveau bail, le modèle n'est pas
rappelé et les attentes d'approbation restent en place. Les 503 tests ciblés
passent sur l'image commune v102. Le Chat de l'éditeur Process enregistré et
les inférences structurées Anthropic Chat qui utilisent `stop_sequences`
ont respectivement passé 20 et 25 tests sur la même base v101 avec les fichiers
hôtes correspondants, sans reconstruire Rust ni installer Pydantic AI.

Un ancien appel Responses déjà terminé pour un seul PNG de Document peut
également se terminer après interruption. La reprise compare l'empreinte
et l'identité au registre du dépôt d'origine, revérifie les droits au
nouveau bail et ne rappelle ni la source ni le modèle. Cette reprise, ses
refus et la livraison fraîche ont passé 22 tests sur PostgreSQL isolé.
Les lectures MCP stdio activées passent en Chat et les lectures vocales
avec accord ponctuel utilisent un accord consommé une seule fois.
Les parcours ciblés ont passé 64 et 124 tests sans Pydantic AI.
Une première demande Chat texte `internal` portant sur une Task canonique
peut utiliser le lecteur Rust hors développement. La reprise utilise le reçu
déjà durable, sans rappeler la lecture, et vérifie que l'accès est encore
autorisé. La recette lecteur, « Répondre maintenant » et éditeur Process
a passé 76 tests sur l'image v104 réutilisée sans SDK.
Le contrôle « Répondre maintenant » dans le Chat interne hors développement
passe aussi sur les profils directs Chat Completions de Mistral Small,
Claude Sonnet 4.6, Gemini 2.5 Flash et DeepSeek V4 Pro, en plus du profil
OpenAI Responses déjà porté. La reprise restitue un reçu
terminé sans rappeler le fournisseur, un reçu absent ne déclenche aucun appel
et un flux tronqué ne produit pas de message sortant. Le gel `9c269822` a
passé 96 tests Chat, Task et PLAN sans Pydantic AI et sans surcouche sur
PostgreSQL isolé. Ce lot clôt aussi les racines PLAN natives restées ouvertes
après l'échec d'un groupe de collection si le reçu `BLOCKED` et le graphe
sont intacts, sans rappeler le modèle ni exécuter un autre élément.
Sur le même gel, 99 tests de checkpoint passent, dont la reprise Mistral
avec un échange texte antérieur enregistré dans la Task. L'historique,
l'ordre du corps fournisseur et le résultat durable doivent concorder.
Le Chat Rust autonome accepte aussi Claude Sonnet 4.6 sans outil, pièce
jointe ni secours. Les tests Chat concernés passent et Chromium confirme
le parcours d'approbation dans l'image sans Python. En Voix hébergée, un
tour de conversation qualifié passe par Rust même si les Tasks de l'agent
sont affectées à Claude, Codex ou DeepSeek Harness. Les gardes du profil,
du secours et du catalogue Voice restent en place. La suite ciblée a passé
37 tests sans Pydantic AI sur le même binaire avec le raccord hôte du port.
Le secours direct de même protocole est désormais couvert pour le texte
seul. La recette vérifie Mistral vers Claude en Chat Completions et deux
modèles OpenAI en Responses. Une erreur HTTP 503 avant ouverture du flux
peut utiliser le secours dans le budget admis. Une erreur 400, un flux
partiel ou un budget épuisé n'ouvrent aucun appel secondaire. La reprise
relit le reçu physique secondaire sans nouvel envoi ou soumet uniquement
le secours jamais envoyé. Modifier le profil entre les deux baux bloque
la reprise. Les 44 scénarios passent sans SDK sur le binaire `7a2b1329`
réutilisé avec les fichiers hôtes du port.
Le même contrôle remplace sans SDK un brouillon natif du Chat `internal`
avec des PNG Document immuables. La reprise du brouillon ne relance aucun
outil. Le nouveau tour vérifie les droits avant l'envoi et omet le fichier
révoqué. La livraison d'un reçu déjà complet ne relit pas le fichier. Les
54 scénarios Chat ciblés passent sur `7a2b1329`, dont les cas sans secours
et les autorisations de pièces jointes conservées ou révoquées.
Le secours « Répondre maintenant » change aussi de protocole sans SDK,
pour du texte sans outil ni pièce jointe. Les deux sens sont qualifiés avec
Mistral Chat Completions vers OpenAI Responses, puis OpenAI Responses vers
Claude Chat Completions.
Il reste dans le même budget et n'est ouvert que sur un refus HTTP explicite
admissible, jamais sur une connexion perdue avant les en-têtes ou sur un
flux partiel. Après interruption, la reprise réutilise le reçu secondaire
ou ne soumet que la route secondaire que le journal confirme comme jamais
soumise. L'ordre des messages internes repose sur l'horodatage
précis et la position durable du journal, même dans la même seconde.
Le gel `97ff3ea2` passe 459 scénarios Chat, Messenger, pièces jointes et
compatibilité runtime sur PostgreSQL isolé, sans Pydantic AI ni surcouche.
Le Chat interne autonome `20e4c5b3` traite les tours texte ordinaires
DeepSeek V4 Pro explicitement non pensants, sans outil, pièce jointe ni
secours. Il compte le cache au tarif configuré et récupère un reçu complet
après redémarrage sans nouvel appel. Il refuse un profil changé, un modèle
de réponse différent, un flux tronqué et toute sortie d'outil ou de pensée.
Une modification concurrente du secours ne bloque pas la requête et
n'enregistre aucun message. Les 13 scénarios Chat passent sans SDK ni
surcouche sur PostgreSQL isolé, y compris les routes Anthropic et OpenAI voisines.
Hors développement, le Chat hébergé peut aussi enchaîner des lectures
locales avec Mistral Small et Claude Sonnet 4.6. Il réutilise le reçu de
la première lecture et le revérifie avant d'ouvrir la suivante. Une
autorisation retirée arrête le tour avant un nouvel appel fournisseur.
Les 17 scénarios du catalogue passent sans SDK sur le même binaire avec
les fichiers hôtes du port.
Le rejeu combiné sur `9faec1c8` avec les derniers fichiers hôtes passe
92 scénarios Chat et Messenger. Il vérifie notamment que le journal local
horodate les nouvelles réponses avec l'horloge PostgreSQL, sans modifier
leur première date à la rediffusion. Une réponse ne précède plus son
message d'entrée à cause de l'horodatage à la seconde de l'adaptateur.
Le PLAN autonome peut demander un replan après un résultat `BLOCKED` pour
un plan plat sans outil ni droit supplémentaire, sous garde de qualification.
Une alternative unique et distincte est placée avant le suffixe intact.
Après perte d'accusé, le reçu `agent.planning_recovery` est réutilisé sans
nouvel appel. Une répétition d'objectif arrête le plan. Les 16 scénarios
du gel `dd51e240`, puis les cinq scénarios ciblés du gel final `9faec1c8`,
passent sur PostgreSQL sans le SDK. Le pilote de production n'est pas basculé.
Le PLAN plat qualifié peut aussi reprendre après le blocage de la dernière
feuille, y compris si elle est seule. L'alternative ne recrée pas les
résultats du préfixe et ne s'ouvre que si le budget figé laisse une place.
Une décision durable reste rejouable sans nouvel appel. Le gel `97ff3ea2`
passe 71 tests sur PostgreSQL sans Pydantic AI ni surcouche, y compris les
parcours agent et de compatibilité IPC. Le gel `dca8e3af` retire ensuite la
garde d'environnement du replan pour le seul contrat plat déjà qualifié.
Une ancienne tentative sans preuve figée n'acquiert pas de droit. Un reçu
déjà durable reste consommable après redémarrage sans cette variable.
Les parcours agent, groupes, collection et récupération passent 89 tests
sur PostgreSQL sans SDK ni surcouche. La garde distincte de collection reste.
Sur `20e4c5b3`, la continuation d'une collection déjà munie d'un
inventaire publié et vérifié ne dépend plus de sa garde d'environnement.
Rust revérifie le propriétaire, le Working Set et la révision, puis reprend
les vagues sur les reçus durables, sans redemander l'inventaire au modèle.
La découverte d'un nouvel inventaire, la création du Data et l'admission
d'un accord neuf restent sous garde. Les 40 scénarios collection, groupe
et récupération passent sans SDK ni surcouche sur PostgreSQL isolé.
Le lecteur de checkpoints réussit aussi à terminer une Task interne v5
Mistral Small 2503 qui a déjà exécuté un `task_get`. Les deux appels
fournisseur doivent être terminés et correspondre à leurs reçus. La reprise
ne rejoue ni la lecture ni le modèle et refuse une preuve divergente ou
un droit révoqué. Les 112 scénarios passent sans SDK sur `dd51e240`.
Un ancien `file_read` Mistral reprend aussi après lecture d'un Document
HTML entier ou paginé. Le lecteur compare les octets, les blocs et le
curseur avec la révision archivée et revérifie les droits actuels, sans
rappeler le modèle ni l'outil. Les 130 scénarios passent sur `97ff3ea2`
sans SDK ni surcouche.
Le rejeu historique couvre également DeepSeek V4 Pro après un `task_get`
déjà exécuté. Il compare le reçu et l'usage des deux échanges avant de
livrer le texte final, sans relancer le fournisseur ou l'outil. Les traces
privées restent dans leur journal d'origine et ne sont pas publiées avec
le résultat. Les 140 scénarios passent sans SDK ni surcouche sur `dca8e3af`.
Le rejeu Mistral Small 2503 traite aussi deux `task_get` en parallèle dans
la même réponse. Il vérifie l'ordre des identifiants, les deux reçus et les
deux autorisations avant toute restitution. Après la perte de l'accusé,
il ne rejoue ni les lectures ni les appels fournisseur. Le gel `20e4c5b3`
passe 150 tests de reprise sans SDK ni surcouche sur PostgreSQL isolé.
Le Dispatcher OpenRouter reprend aussi les décisions structurées historiques
si la première tentative n'a envoyé aucun appel. La requête reste inchangée
et le transport Responses n'utilise ni stockage distant ni identifiants de
raisonnement. Un flux interrompu après envoi ne déclenche pas de second
appel. La recette OpenRouter et Gemini a passé 32 tests sans SDK sur le
binaire v107 avec les seuls fichiers hôtes de ce port.
Le Chat MCP stdio peut demander un accord ponctuel pour une lecture. Il ne
réexécute pas la lecture après réception de son résultat et ne livre rien
après révocation. Un outil sans qualification de lecture n'entre pas dans
ce parcours. Les 58 tests Chat, Services et Voix ont passé sur le binaire
v109 avec les fichiers hôtes de ce port, y compris le secours vocal.
Le Chat hébergé Sonnet 4.6 ouvre aussi une lecture MCP SSE sur accord
ponctuel lié au transport. Le rejeu réutilise le reçu enregistré. Une
révocation, un changement de transport pour la même connexion ou la perte
du proxy natif ne déclenchent pas de nouvel appel et ne reprennent pas la
voie SDK. Le binaire `97ff3ea2` et les trois fichiers hôtes du port passent
16 scénarios sans SDK sur PostgreSQL isolé. Le gel exact `dca8e3af` passe
ensuite 63 scénarios, dont les transports voisins du Chat autonome. Les
écritures ne sont pas ouvertes par ce lot.
Le même Chat hébergé Sonnet passe également par le proxy Rust pour une
lecture MCP stdio d'un Service local déjà configuré. Le reçu n'est restitué
qu'avec le même transport, la même commande et le même droit. Un retrait,
un passage tardif à Enabled ou un remplacement par Streamable HTTP ne
rejouent pas la lecture. Les 30 scénarios passent sans SDK sur le binaire
`dca8e3af` avec les deux fichiers hôtes du port. Les écritures et les
presets de plugins stdio restent hors périmètre.
Le protocole 116 accepte un secours vocal OpenAI Responses après un profil
DeepSeek Chat inactif, avant toute soumission. Une erreur HTTP, un flux
partiel ou un accord déjà consommé ne basculent pas vers un autre fournisseur.
Les 37 tests Voix et Task passent sur v109 sans SDK avec la correction
hôte qui conserve le format des checkpoints Task et Chat historiques.
En Voix hébergée, Hugging Face Responses conserve l'historique et le coût
des tours qualifiés de la transcription à la synthèse. La reprise ne rejoue
ni l'appel fournisseur ni un effet déjà enregistré. Les 41 scénarios Voix
passent sans SDK avec les fichiers hôtes du port sur le binaire `97ff3ea2`.
Le serveur vocal autonome et le fournisseur réel ne sont pas couverts par
cette recette.
Le serveur vocal autonome prend aussi en charge le profil Hugging Face
`openai/gpt-oss-120b` explicitement choisi et sans secours distinct. Sur
le paquet sans Python `95b57867`, Chromium entend deux réponses et SQL
retrouve les deux appels et leurs coûts. Un administrateur qui modifie
le secours pendant le tour ne bloque pas la Voix. Le tour concurrent se
termine avant le commit de l'administrateur, sans appel au modèle ni synthèse.
Un flux sans terminal et un reçu désignant un autre modèle sont aussi
refusés, sans livrer de texte ni relancer l'appel. Le journal et Socket.IO
en informent seulement le titulaire, et les ressources TURN sont libérées.
Le fournisseur et les services audio sont synthétiques, et le périmètre
des outils ne change pas. L'arrêt SIGTERM n'est pas exercé dans ce lot.
Le protocole 117 reprend d'anciens échanges Responses terminés pour deux à
quatre PNG Document. L'ordre, les empreintes et les droits des pièces sont
vérifiés ensemble. Un refus ne relit pas les fichiers et ne renvoie pas
l'appel. Les 34 tests ciblés passent sur v109 sans SDK, y compris les reçus
historiques à une image.
Le protocole 119 reprend également des échanges historiques contenant
de deux à quatre PNG et JPEG mélangés. Le reçu reste sans octets et les
droits de chaque original sont vérifiés de nouveau après perte d'accusé.
Les 41 tests ciblés passent sur v114 sans SDK, avec les anciens reçus PNG.
Le protocole 118 admet aussi les feuilles ordinaires, directes et sans
outils d'un PLAN nouvellement installé par Rust pour un agent `internal`.
Un reçu privé lie la feuille, sa position et le plan initial. Le passage
en exécution revérifie ce reçu sous bail. Après perte de l'accusé
d'activation, le même plan termine ses deux feuilles et sa synthèse avec
quatre appels en tout. Les 57 tests PLAN et tâches directes passent sur
v114 sans SDK avec les seuls fichiers hôtes corrigés. Les plans plus
anciens, les sous-groupes et les surfaces non qualifiées restent inchangés.
Le test de reprise v117 perd la réponse après son commit, obtient un
nouveau bail pour la même feuille et termine sans nouvelle requête.
Le protocole 121 admet aussi les tâches ordinaires choisies par le
Dispatcher, sans route ni effort forcés. La décision et son coût sont
persistés avant le changement de phase. Un reçu privé de la tentative
CREATE lie l'agent, le demandeur, l'objectif et la décision. Les deux tests
v119 réussissent avec exactement un appel de dispatch et un d'exécution,
même après perte de l'accusé fournisseur. Le même test sur v118 atteint
encore l'import du SDK durant l'exécution.
Le protocole 123 admet aussi le paquet Galaris différé livré pour une Task
directe Responses dont le catalogue ne contient ni outil ni autre Skill.
Le chargeur strict annonce le lecteur historique après son reçu et une
seconde tentative d'activation n'exécute rien. Après perte de l'accusé, la
reprise n'ajoute aucun des quatre appels fournisseur ni aucun des trois
traitements de Skill. La révocation entre les deux baux bloque la réponse.
Les deux parcours passent hors développement et sans SDK sur le binaire
v122 avec les deux fichiers hôtes correctifs. Les 23 régressions Skill de
référence passent séparément avec leur SDK de test.
Le protocole 124 admet le même paquet différé sur une feuille directe
munie du reçu privé de son PLAN natif. Aucun outil local, secours ou
fichier joint n'est ajouté à ce profil. Une interruption après reçu reprend
la feuille puis la synthèse avec les six seuls appels d'origine. Une
révocation après reçu bloque la feuille avant la synthèse, à quatre appels.
Les sept tests sur v124 passent hors développement, sans SDK ni overlay.
Les deux nouveaux cas atteignent encore le SDK sur v123.
Le protocole 126 combine le même Skill différé et le catalogue complet de
lectures locales qualifiées sur une Task directe choisie par le Dispatcher.
La reprise ne refait ni l'appel fournisseur ni l'opération durable. Elle
refuse de livrer après révocation du Service ou du Skill. Les quatre
scénarios ciblés passent sur v126 hors développement et sans SDK avec la
seule fixture de coût corrigée. Les trames du profil Skill seul sont
identiques avec les binaires 123, 124 et 126 sur un journal synthétique.
Ce contrôle ne remplace pas une reprise inter-images sur le même PostgreSQL.
Le PLAN avec catalogue non vide conserve son parcours historique.
Un nouveau tour de Chat texte `internal` hors développement peut aussi
utiliser le catalogue complet de ses Services strictement locaux et le
Skill différé livré. L'admission n'écarte aucun outil du catalogue évalué.
Le lancement Process conserve son propre accord. Après coupure, le tour
reprend le reçu sans créer un autre Process ni redémarrer d'ancienne Task.
Les 77 tests passent sans SDK sur le binaire v123 avec les seuls fichiers
hôtes du port. Les catalogues externes, profils de repli, médias et
checkpoints non qualifiés restent sur leur moteur d'origine.
Le même chemin Chat accepte aussi des PNG immuables de pièces jointes
Document à des positions fraîches ou historiques. Il n'enregistre pas
leurs octets dans le journal. Le rejeu d'un résultat confirmé ne relit pas
le fichier et ne rappelle pas le fournisseur. Les 66 tests passent sur
v125 sans SDK avec les seuls fichiers hôtes du port. Une source modifiable
ou un format non qualifié conserve son chemin d'origine.
La restauration d'une version BPMN dans l'éditeur Process du Chat passe
aussi par Rust avec l'accord et les reçus habituels. Les 30 tests ciblés
passent sur v118 avec la sélection hôte du port. Le même tour peut ensuite
modifier puis restaurer avec deux accords distincts. La reprise vérifie la
chaîne des révisions historiques, leur empreinte et le verrou courant sans
réexécuter les écritures. La révocation, la disparition d'une révision
intermédiaire et une modification concurrente bloquent la reprise. Les 37
tests ciblés passent sur v121, avec les fichiers hôtes du port et sans SDK.
Sur v118, 44 tests ont qualifié la voix directe sur une passerelle
OpenAI-compatible privée, sans secours, et 38 tests les sorties
structurées séquentielles de Groq Responses. Les nouvelles routes ne
répètent pas un appel ou un effet après une réponse déjà enregistrée.
Le modèle de secours Groq Responses séquentiel est figé à l'admission,
avec son effort et sa lignée. Un refus HTTP explicite ouvre le secours
sans débiter le premier essai. Après ouverture d'un flux, même sans
fragment, aucune coupure ne soumet un autre appel. Les 38 tests sur v121
passent sans SDK avec les seuls fichiers hôtes du port. Le témoin SDK
exerce le même enchaînement HTTP, les mêmes coûts et la même sortie.
V121 qualifie la voix sur cette passerelle avec un secours DeepSeek natif
de même protocole. Seule l'indisponibilité locale constatée avant la
première soumission autorise le secours. Les erreurs HTTP, flux partiels
et accords déjà consommés n'ouvrent pas un nouveau slot. Après perte de
l'accusé du résultat, la reprise sous un nouveau bail ne rappelle ni le
fournisseur ni l'action mémoire. Les 59 tests ciblés passent sans SDK,
avec les seuls fichiers hôtes du port.
Fireworks Responses sans secours passe aussi sur ce trajet vocal. Sur
v125, les 59 tests sans SDK vérifient la transcription, la synthèse, la
demande d'accord et la reprise. Un flux interrompu avant confirmation ne
propose pas l'accord et n'exécute aucun outil. La qualification a rejoué le
binaire commun avec les seuls fichiers hôtes du port.
Le texte autonome OpenAI Responses conserve aussi `openai_truncation`,
le réglage de raisonnement et le coût sans SDK. Un flux interrompu après
envoi ne rouvre pas de tentative. Les 26 tests ciblés passent sur v109
avec les fichiers hôtes du port. Huit comparaisons propres au SDK en sont
exclues. Les 11 parcours Lab vérifiés sur ce même binaire sont déjà natifs
pour l'inférence exercée.

Le gel `62d94601` qualifie de nouveaux parcours sur PostgreSQL
sans Pydantic AI. « Répondre maintenant » passe avec Claude Sonnet 4.6 et
DeepSeek V4 Pro explicitement non-thinking. Le tour scelle son profil et
le rôle réellement utilisé. Il réutilise le reçu confirmé après coupure,
ne livre plus après révocation ou changement de profil et n'ouvre pas un
nouvel appel lorsque le premier est ambigu (18 tests Chat). Le Chat normal
Sonnet peut également effectuer une lecture MCP SSE déjà autorisée, avec
deux appels fournisseur distincts. La reprise ne rejoue pas la lecture et
une lecture non confirmée reste incertaine (29 tests MCP). Les écritures et
les accords MCP Sonnet ne sont pas couverts par ce parcours.

Le même gel accepte un PLAN forcé avec une liste ordonnée explicite et un
Service File Share en mode Ask, sans flag d'expérimentation. La découverte
doit reproduire la liste entière dans le même ordre. Aucun Data n'est créé
avant l'accord et le reçu permet une reprise sans deuxième création. Le
mode automatique Enabled garde son ancienne garde (42 tests PLAN).
Le cas historique Mistral Small 2503 à deux lectures `task_get` séquentielles
réconcilie trois échanges historiques, sans appel ni outil supplémentaire,
après revalidation des deux lectures (160 tests de reprise).

Sur `dce85217`, un verrou temporaire du profil ne fait plus perdre un reçu
Chat déjà confirmé. Les modes normal et « Répondre maintenant » récupèrent
le reçu après libération du verrou sans nouvel appel. En cas de révocation
pendant l'attente, la réponse n'est pas livrée. Les 21 tests Chat ciblés
passent sur le binaire exact sans SDK.

Sur `b704753e`, le PLAN plat accepte DeepSeek V4 Pro explicitement
non-thinking, de la planification à la synthèse. Le modèle et l'effort
restent gelés. Les reçus des trois phases survivent à la perte d'accusé
sans nouvel appel, et une soumission ambiguë n'est pas rejouée. Ce
parcours ne qualifie ni les groupes, ni Collection, ni la replanification
DeepSeek. La suite directe compte 26 tests réussis sans SDK, dont onze
cas PLAN DeepSeek. Les 42 tests voisins des inventaires, groupes et
reprises passent également sur le même gel sans SDK. Le paquet démarre
sans Python pour une recette
Chromium/Voix DeepSeek avec TURN et PostgreSQL. Un flux tronqué après
deux réponses audibles n'ouvre ni synthèse supplémentaire ni secours.

Le gel `bb138982` ajoute Gemini 3.5 Flash-Lite en effort `low` aux échanges
texte directs, y compris « Répondre maintenant ». Une reprise relit le
reçu sans rappeler le modèle et une révocation bloque la livraison. Le
coût distingue le cache et le raisonnement sans exposer ce dernier dans
le journal. Les 41 tests Chat et Task voisins passent sans SDK. Le même
paquet sans Python passe la recette vocale Gemini avec interruption et
sans nouvel appel de secours.

Sur ce gel, DeepSeek peut aussi replanifier un PLAN plat bloqué. La
reprise conserve le travail du préfixe et les tâches suivantes, refuse de
répéter un effet incertain et garde le budget d'origine. Les plans déjà
gelés sans permission de replanifier ne sont pas élargis. Les 44 tests
PLAN, récupération et exécution DeepSeek passent sans SDK. Collection
et Deep gardent leur admission distincte.

Sur `04c0fe12`, le Chat Sonnet reprend également une lecture MCP
Streamable HTTP déjà autorisée. Un reçu confirmé est réutilisé sans
répétition. Révocation, passage en Ask ou changement de transport
bloquent le tour restant. Les 36 tests MCP passent sans SDK, dont sept
nouveaux avec Sonnet HTTP et les scénarios SSE et OpenAI conservés.

Sur `72b81eb4`, le Chat normal avec DeepSeek V4 Pro explicitement
non-thinking choisit également le secours OpenAI Responses configuré si
le fournisseur primaire est déjà inactif avant la soumission. Le bail
lie la tentative, les profils et le modèle facturé. Ni une erreur HTTP
ni un effet inconnu ne déclenchent un autre envoi. Les 37 tests Chat,
dont sept cas de secours, et les 36 tests MCP passent sur PostgreSQL
sans SDK ni surcouche. Ce lot ne change pas la politique de secours de
la voix ni de « Répondre maintenant ».
Sur le même gel, trois échanges OpenAI Responses historiques et deux
lectures `task_get` successives sont réconciliés sans rejouer d'effet.
Le lecteur Rust vérifie les échanges, puis l'hôte vérifie les deux droits
de lecture avant livraison. Les 49 tests de reprise passent sans SDK ni
surcouche. Le raccord de compatibilité utilise encore l'hôte Python.
Le texte durable Hugging Face Responses conserve aussi `openai_truncation`
en `auto` ou `disabled` et omet `store`, même pour un ancien premier
essai sans marqueur et sans appel enregistré. Un flux interrompu ne
devient pas un succès. Les 56 tests texte, structuré et compatibilité
passent sans SDK ni surcouche sur le gel `49cabf65`.
Le Chat Mistral historique reprend aussi une lecture `task_get` déjà
confirmée sans nouvel effet. Son journal Chat Completions ne contient
pas d'identifiants d'items Responses. Le lecteur valide les arguments,
le résultat et les deux terminaux, puis réévalue les droits à la
livraison. Les 60 tests de reprise passent sans SDK ni surcouche sur
`49cabf65`, avec le codec Rust inchangé.
Le PLAN DeepSeek V4 Pro explicitement non-thinking peut aussi ouvrir
un inventaire littéral ordonné avec File Share en mode Ask. Le modèle
reste fixé jusqu'à la clôture. L'accord reste obligatoire et un accusé
perdu ne crée pas un deuxième Data. Les 37 tests inventaire, Collection
et groupe voisin passent sans SDK ni surcouche sur `49cabf65`. Les
collections DeepSeek sans cette preuve et le mode Enabled restent exclus.
Le petit modèle Mistral de Chat Completions garde également les séquences
d'arrêt sur chaque appel structuré, y compris après correction de sortie.
Un ancien premier essai sans appel peut être admis sans changer les
paramètres enregistrés. Un flux interrompu ne débouche pas sur une
nouvelle soumission. Les 65 tests Mistral, Anthropic, OpenAI et
compatibilité passent sans SDK ni surcouche sur `fa8f0e0f`. Le contrat
HTTP de qualification reste celui de l'hôte hybride.
Le paquet sans Python `fa8f0e0f` répond aussi par WebRTC avec le profil
Perplexity Agent API direct testé, sans outil ni secours. Les trois
recettes Chromium, TURN et PostgreSQL exercent la réponse et le coût,
puis le refus d'un reçu d'outil inattendu, d'un flux tronqué et d'un secours
devenu actif. Le fournisseur synthétique impose les instructions séparées
et les messages explicitement typés. Aucun fournisseur réel ni preset
Perplexity n'est qualifié par cette recette.
Sur `b4553269`, le Chat normal avec le modèle OpenRouter installé conserve
le protocole Responses, l'effort `low`, les coûts fournisseur et l'historique
public. La capacité `chat` est reconnue même si le modèle privilégie le
champ `vision`. Le reçu permet de reprendre après redémarrage sans
nouvel envoi, et une erreur ou un effet incertain ne lance pas un autre
appel. Les 43 tests Chat et secours passent sans SDK ni surcouche. Le
témoin historique avec le SDK est exécuté séparément. Ce parcours n'active
ni média, ni outil, ni décideur, ni secours OpenRouter.
Sur le même gel, une ancienne Task directe `internal` v4 reprend deux
échanges OpenAI Responses GPT‑4.1 terminés autour d'un seul `task_get`.
Les deux appels historiques sans demandeur physique sont rattachés par
leur tentative d'origine. Le lecteur valide les reçus et les droits en
vigueur sans rejouer la lecture ni le modèle. Les 170 tests PostgreSQL
passent sans SDK ni surcouche, dont dix cas v4. Ce lot passe encore par
le raccord hôte pour la livraison.
Sur `2c70f616`, le scheduler traite aussi une Task texte standard avec
le modèle OpenRouter installé, dans un profil explicite sans secours
actif. Il garde le reçu et le coût si l'accusé disparaît, et ne rappelle
pas le fournisseur si l'effet reste incertain. Les 33 tests directs
et voisins passent sans SDK ni surcouche. Le même gel qualifie le PLAN
qui lit le titre et le statut d'une seule Task du même demandeur et
Agent. Les 28 tests PLAN passent sans SDK. Le défaut d'autorisation
ou un changement de portée bloque la lecture ou la synthèse, sans
outil fournisseur ni relecture après coupure.
Sur `2c70f616`, le Chat Sonnet peut comparer deux éléments avec le même
outil MCP Streamable HTTP déjà autorisé. Les deux reçus ordonnés et les
trois emplacements fournisseur sont distincts. Un arrêt après dispatch
sans reçu ne déclenche pas de rejeu. Les 43 tests PostgreSQL passent
sans SDK ni surcouche, y compris un ancien tour avec un seul reçu.

1. Refaire l'inventaire R01 sur l'ensemble des consommateurs. Identifier les composants
   à réutiliser ou à implémenter en Rust selon leurs contrats et leur coût de maintenance.
2. Définir la matrice des capacités réellement prises en charge. Un retrait de capacité
   ou de provider est une évolution produit explicite, jamais une réussite de migration.
3. Remplacer un élément à la fois : représentation portable et historique, validation
   structurée, outils/différés, boucle d'agent, puis adaptation des protocoles/providers.
   Conserver le SDK en Python pour les éléments non encore qualifiés ; ajuster cet ordre
   aux dépendances démontrées, sans double boucle ni doubles retries.
4. Exécuter la matrice de conformité ci-dessous sur chaque capacité, puis sur les parcours
   Task, Goal, texte, voix par tours, Process et Lab qui la consomment.
5. Qualifier l'ancien historique et les checkpoints dans les deux sens si un retour est
   annoncé possible. Garder les versions opaques et leurs lecteurs ; bloquer explicitement
   une reprise incompatible. Ne pas réinterpréter un checkpoint comme une nouvelle mission.
6. Comparer qualité, effets réels, coûts/appels, latences et stabilité. Les essais simulés
   couvrent les branches ; les essais réels qualifient les providers et la qualité sémantique.
7. Retirer `pydantic-ai` du manifest/verrou uniquement après disparition des imports,
   réexports, callbacks et formats encore dépendants, avec recette de l'image finale.

**Sortie :** les parcours de la matrice qualifiés utilisent le remplacement Rust.
Le serveur, ses scripts et tests de qualification peuvent être construits et exécutés
sans Pydantic AI. Une ADR acceptée précède le changement structurel.

### R11 — Porter la persistance et le socle applicatif restant

Ce chantier avance pendant la qualification des parcours agentiques de R08–R10.
La cible est une infrastructure SQL en Rust, y compris pour les domaines encore
implémentés en Python. Le retrait de SQLAlchemy et de greenlet intervient après transfert
de leurs usages côté serveur, dans les scripts et dans les tests.

1. Choisir une stratégie DB qualifiée : accès natifs par domaines, transactions, niveaux
   d'isolation, contraintes, JSONB, vecteurs, notifications, pools et annulation des requêtes.
2. Porter DbAdmin en Rust avec une source déclarative unique pour le schéma public.
   Garder Atlas comme moteur DDL au premier portage. Préserver le verrou global,
   l'ordre expansion puis contraction, les clés et checksums du journal, la reprise des
   actions inachevées, les verdicts et les diagnostics d'exploitation.
3. Comparer Python et Rust sur des copies indépendantes du même état PostgreSQL.
   Qualifier base vide, montée de version, datasets, reconcilers, grants, historisation,
   reprise après interruption et échecs d'update/install. Un seul DbAdmin écrit sur une
   installation à la fois. Évaluer les améliorations après établissement de la parité.
4. Porter authentification/RBAC, paramètres, i18n, HTTP, Socket.IO/WebSocket et MCP en
   conservant leurs protocoles : un WebSocket générique ne remplace pas Socket.IO.
5. Rebrancher bootstrap, superviseur, readiness, arrêt et commandes d'exploitation.
   Vérifier les preuves locales d'échec, le rollback et les erreurs de diagnostic elles-mêmes.

Progression du socle

- Le serveur autonome `20e4c5b3` crée un Document Texte vierge par l'API.
  Le Document reste privé, sa première révision et la projection Mémoire
  sont enregistrées ensemble. Les tests comparent la réponse à FastAPI,
  vérifient la révocation en cours de requête et l'annulation après une
  panne SQL. Le Socket ne notifie que les destinataires autorisés,
  y compris lorsque le créateur attribue le Document à un autre compte.
  La création des autres formats, l'édition et la route source ne sont pas
  qualifiées par ce lot.
- Le même paquet sans Python sert les options de Service des Connexions.
  Chromium rejoue le parcours historique Agents et Connexions avec le vrai
  libellé et la modale en lecture seule. Le rôle de consultation n'obtient
  pas les paramètres globaux. Après retrait d'une équipe, la même session
  ne voit plus ni l'Agent ni sa Connexion, mais conserve les autres droits.
  PostgreSQL retrouve un seul retrait audité et aucune autre mutation.
  Le rejeu Chromium passe aussi sur `4b2b8d4d` après le raccord des dates UTC
  au format historique. Le différentiel FastAPI vérifie les 20 Services
  champ par champ et actualise les droits de la même session, sans livrer
  de secret ni de configuration privée.
- L'expansion de qualification reçoit la preuve du registre historique de la même
  version avant d'agir. L'exécutable Rust compare à nouveau les schémas sous
  verrou, journalise les actions historiques encore dues, et applique puis vérifie
  Atlas sans contraction. Une action préalable non portée ou incompatible bloque
  l'expansion. La préparation du registre historique reste dans l'image hybride,
  et ce chemin ne remplace pas encore le point d'entrée de mise à jour complet.
  Le passage peut maintenant enchaîner les actions compilées `after_expand`.
  Un reçu de phase borne la reprise à la préparation d'origine, au schéma
  réellement conservé après Atlas et aux actions journalisées avant l'expansion.
  La qualification des datasets utilise en plus le graphe effectif du registre de la
  même version. Rust refuse une contribution encore en Python avant toute écriture.
  Le reçu du graphe compilé distingue reprise des contributions et rejeu d'une phase
  achevée. Le passage `after_dataset` refuse toute action Python sélectionnée,
  scelle les clés avant Atlas et n'exécute que les obligations restées ouvertes
  après la preuve des données. Tant que le graphe réel comporte des prédécesseurs
  historiques, la recette du registre réel vérifie le refus. Ni la contraction
  ni le verdict de convergence ne sont délivrés par ce chemin.
  L'inventaire embarqué du registre distingue les propriétaires absents et les
  dépendances de données non portées. Un argument de préparation ne peut pas
  se substituer à cet inventaire avant une opération destructive.

- Le client PostgreSQL Rust commence par vérifier sur la base les colonnes qui contiennent
  encore des valeurs `NULL` avant la contraction. DbAdmin garde son verrou global pendant
  cette lecture et n'autorise la contraction qu'après une réponse complète.
- Rust crée les tables manquantes du journal DbAdmin et leurs index dans une transaction.
  Le DDL vient des modèles utilisés par Atlas. Une relance conserve le journal existant.
- SQLx enregistre ensemble le bilan du run et ses diagnostics. La lecture
  du statut conserve l’ordre par heure de début et le format du résumé opérateur.
- SQLx lit dans un même instantané les colonnes visibles, leurs types, leur nullabilité, leurs
  valeurs par défaut, les valeurs ordonnées des enums et les contraintes du schéma
  `public`. Le catalogue conserve l’ordre et les options des clés étrangères.
  Il relève aussi les index avec leurs expressions, leur tri et leurs options,
  en écartant les index déjà représentés par une contrainte.
  Une réponse incomplète bloque DbAdmin avant Atlas.
- Les conteneurs lancent le serveur via `galaris-runtime serve`. Rust exécute DbAdmin avant
  Uvicorn, conserve son code de sortie et transmet les signaux d'arrêt. Le superviseur
  interne Python renseigne la readiness sur ses workers.
- Le nettoyage des sessions navigateur ouvre sa transaction dans User avec SQLx.
  La création, la rotation et les révocations partagent encore les transactions
  Python qui verrouillent le compte.
- Le catalogue SQL est désormais embarqué dans le binaire Rust et alimente Atlas.
  Les métadonnées SQLAlchemy sont utilisées comme référence de parité dans les tests,
  pas par la convergence. Le précontrôle et la conversion atomique des ENUM
  utilisent SQLx, avec les mappings historiques embarqués dans le catalogue.
  Rust détient le verrou global sur une session SQLx et possède désormais le journal des
  actions, leur admission par phase et leurs prérequis publics. L’automate Rust choisit
  les étapes, contrôle la contraction et rend le verdict. L’attente PostgreSQL, le plan du
  schéma, les ENUM, l’amorçage du journal, les contrôles du catalogue et les passages Atlas
  ne demandent plus d’exécution SQL Python. La fusion des datasets statiques et la
  résolution du rôle et des droits administrateur utilisent SQLx. Les rubriques de privilèges
  et leur reçu d’initialisation sont également synchronisés dans une transaction Rust.
  Authorize ne dépend plus des imports Python pour son catalogue de droits. Le binaire
  embarque les codes et applique le merge SQLx, tandis qu’une commande de développement
  régénère les accès Python et TypeScript sans base.
  Rust calcule le graphe des datasets et reconcilers, y compris les dépendances entre
  les moteurs pendant la transition. Les datasets Authorize et la réconciliation des
  autorisations de service ouvertes utilisent le catalogue compilé et le même chemin
  d’exécution natif.
  Le Stockage utilise également ce catalogue pour l’identité du volume et la reprise
  des purges par pages, avec transmission des diagnostics sans callback Python.
  Les actions Agent de données
  relationnelles et les transferts Documents de format et de capacités utilisent le nouveau
  moteur transactionnel Rust, avec reçu atomique. Authorize utilise le même moteur pour
  les deux projections historiques de privilèges et conserve les droits révoqués.
  Leur catalogue compilé définit également
  les phases, les déclencheurs et les révisions compatibles que Rust utilise pour préparer
  et reprendre ces actions. Le coordinateur exécute maintenant directement les actions
  compilées dans le même processus et dans l’ordre des clés de chaque phase. Il délègue
  une action Python à la fois, sans déplacer ni ignorer les obligations historiques.
  Connection convertit les anciens réglages booléens et archive l’approbation Mail en
  SQLx, sous les identifiants historiques et sans écraser les choix effectués après un premier transfert.
  Mail restaure l’agent et l’autorisation des envois historiques en Rust, sans
  les renvoyer ni transmettre à Atlas la clé de déchiffrement.
  Le pilote Rust admet et exécute le graphe de données compilées sans sous-processus
  par contribution. Le pont appelle seulement les effets historiques et les
  notifications nécessaires aux caches Python après commit.
  Agenda initialise ses politiques de fonctions avec ce même catalogue, après
  le Service intégré et sans écraser les choix existants. La façade ORM de
  réécriture du rôle administrateur a été retirée. Les datasets compilés sont
  son seul chemin de convergence.
  Les descriptions des Services de bridge, dernier jeu de données permanent
  Python du registre courant, sont appliquées par Rust à partir du même
  catalogue que l’API. Les descriptions personnalisées restent intactes.
  Deux actions Rust transfèrent le registre historique des coûts LLM et
  attribuent les appels à partir de la projection SQL partagée avec leur
  admission. Une référence incohérente préserve la source et maintient
  l'attribution en attente jusqu'à la reprise.
  Les deux autres actions LLM sont compilées elles aussi. L’amorçage charge
  les propositions de modèles sans secret seulement à l’installation ou pour
  reprendre une obligation d’installation. L’ancienne colonne de code de
  profil est complétée sans réattribuer les sélecteurs existants.
  Deux actions Services sont compilées. Le retour à OAuth repose sur la présence
  d’une autorisation MCP et respecte les modes explicitement configurés, sans
  consulter les secrets. Le remplissage des capacités se reprend sans écraser
  les protocoles explicitement sélectionnés ni modifier leurs réglages.
  La migration Mail et Agenda utilise en Rust le catalogue de paramètres commun
  à l’API et conserve les anciennes connexions et leur historique.
  Le reconciler des paramètres Services est compilé. Il conserve les valeurs
  forcées et les références encore utilisées, reprend l’indexation historique
  et ne remplace pas une ligne modifiée pendant l’opération.
  Le transfert des droits des anciens outils Galaris et Conversation est
  transactionnel et compilé. Il conserve les refus et approbations requises, et
  préserve la décision des autorisations historiques.
  Rust retire Audio, Image et Recherche sans élargir les accès ni supprimer
  les données rattachées. La présence d'un lien non traité dans PostgreSQL
  maintient la fusion en attente. L’historique reconnu conserve ses reçus.
  La fusion Administration et Voix ainsi que le transfert des délégations
  vers Services sont compilés. Les fusions et renommages Services n’ont
  plus de prédécesseur historique Python dans leur graphe de démarrage Rust.
  La proposition de l’assistant Galaris est compilée après ces transferts.
  DbAdmin et l’inscription HTTP Rust partagent la transaction qui crée l’agent,
  ses connexions, ses compétences, le marqueur d’installation et les droits
  documentaires globaux. Le marqueur empêche une relance de recréer un
  assistant archivé ou de rétablir des droits révoqués.
  La réparation des titres de suivi d’objectif utilise aussi le graphe Rust.
  La rétention des projections mémoire n’a plus de prédécesseur Python et
  s’exécute après la réparation au démarrage autonome.
  La normalisation des instantanés de l’ancien type de mémoire est compilée
  avant la phase Atlas. Les valeurs JSON non modifiées restent opaques, ce qui
  préserve aussi leur précision numérique et les contenus rédigés.
  Les transitions de contraintes et d’index peuvent déclencher une action
  compilée. Mémoire répare les associations d’URL et archive les références
  de tâches orphelines avant Atlas, puis complète les attributs des fichiers
  après expansion sans écraser les valeurs existantes.
  Le transfert des contenus texte lit les fichiers natifs avec Rust, conserve
  les octets et leur empreinte dans une archive PostgreSQL, et se reprend sur
  le schéma déjà étendu sans supprimer les fichiers d’origine.
  L’archive historique de la séparation Mémoire/Documents est compilée
  avant Atlas. Elle préserve les anciens droits et pointeurs de fichiers.
  Le rejeu vérifie le manifeste et ne remplace jamais une archive perdue
  ou endommagée après son enregistrement.
  Le transfert Document est compilé après expansion. Il garde les identités
  des révisions et des URL, les résumés, les droits et les origines de
  révisions Dataset. Une reprise ne remet pas en vigueur un droit révoqué
  et ne remplace pas le document modifié après transfert.
  La promotion des anciens documents JSON en documents Data est également
  compilée. Elle conserve les identités, les octets, les pièces jointes,
  les autorisations applicatives et les compteurs d’écriture.
  Les deux parcours ont été rejoués avec Atlas sur PostgreSQL 17 éphémère,
  dans un conteneur dépourvu de Python. L’échec avant le reçu Document et
  le conflit de pièce jointe Data annulent les écritures du transfert.
  La reprise converge et le passage suivant ne réécrit pas les documents.
  Mémoire recalcule en Rust le texte de recherche et son empreinte sans
  réécrire les corps ni les révisions. Le nettoyage des anciens descripteurs
  des fiches conserve les notes, les URL et une révision source. Les deux
  contributions gardent leur ordre après les projections sources.
  Après contraction, le retrait des anciennes politiques et des copies
  historiques est compilé. Le reçu de transfert et la correspondance des
  travaux d’automatisation sont contrôlés avant la suppression des sources.
  Hermes transfère dans le journal d’actions Rust ses anciennes colonnes Agent
  avant la contraction, conserve les configurations plus récentes et chiffre
  les anciens réglages d’environnement dans un reconciler Rust distinct.
  La réconciliation des liaisons Hermes utilise en Rust les routes durables Task
  et Messenger. Elle conserve les routes ambiguës et les pointeurs canoniques.
  Documents exécute directement ses réconciliations de partage dans ce pilote et
  retire les traces du classement automatique sans modifier les affectations personnelles.
  Les deux préparations de l'indépendance Document vérifient maintenant l'archive
  avant de normaliser les clés étrangères. Sur PostgreSQL isolé et Atlas, un
  verrou DDL tardif a annulé l'archivage et la normalisation ensemble, et la
  reprise a conservé les identifiants, compteurs et empreintes de l'ancien chemin.
  File Share publie en Rust le titre et la révision des racines dont le catalogue
  est déjà cohérent. Si une racine a besoin d'être reconstruite, aucune
  publication native du lot n'est conservée et le reconciler historique reprend
  l'ensemble. Ce passage ne clôt pas la dépendance de mise à niveau autonome.
  Process y reconstitue les participants manquants à partir des instantanés figés.
  Le transfert natif des anciennes définitions lit aussi le stockage disque
  par UUID et vérifie l’empreinte de chaque révision avant de copier ou
  d’archiver. Le compilateur du transfert ne couvre pas encore toutes les
  formes BPMN historiques, donc son action n’est pas admise au catalogue autonome.
  Les deux réconciliations compilées retirent les anciens workflows d’avatar
  et de catalogue. Elles règlent les autorisations différées et préparent
  la reprise des tâches liées dans la transaction de suppression. Le
  scheduler retrouve les tâches prêtes à partir de leur état durable.
  La réconciliation des anciennes analyses documentaires est compilée avec
  les mêmes garanties de reprise des tâches. Le transfert garde les
  inférences facturées, leurs identifiants et leurs droits d’origine. Il
  choisit l’autorité du checkpoint lié au run, ou la première inférence
  persistée en l’absence de ce lien.
  Les deux actions éditoriales Agent et Task sont compilées avec leurs clés
  historiques. Les profils non convertibles bloquent la contraction, tandis
  que les objectifs valides avancent en gardant la source exacte et le reçu
  des objectifs refusés reste ouvert. Le moteur Rust reprend les tabulations
  historiques, le budget de remplissage par tableau et les liens à délimiteurs
  vides sans les rendre admissibles dans l’éditeur courant.
  Porter les autres actions et réconciliations encore en Python par domaine.
  `dbadmin-release-obligations` compare le catalogue du binaire à
  l'inventaire historique embarqué, sans ouvrir de connexion. Le même contrôle
  bloque `dbadmin-prepare-native-upgrade` avant tout accès à la base si un
  propriétaire ou une dépendance manque. La qualification de sortie doit
  prouver installation, reprise d’une ancienne base synthétique et rejeu idempotent sans
  interpréteur Python, avec les mêmes données et privilèges.
  La mise à niveau préparée dispose maintenant d’une contraction native.
  La préparation est scellée avant la première action. Les empreintes des
  actions préalables et des ENUM sont atomiques avec leurs effets.
  L’expansion utilise le plan structuré d’Atlas et enregistre son reçu dans
  la même transaction PostgreSQL que son DDL.
  `dbadmin-resume-native-upgrade` recharge la préparation scellée sous verrou.
  Le journal refuse de la remplacer par un plan recalculé après une interruption.
  `dbadmin-synchronize-native` choisit sous ce même verrou l’installation,
  la reprise du plan ouvert, la mise à niveau ou l’entretien d’un schéma
  inchangé. Sur ce dernier, les jeux de données permanents restent vérifiés,
  sans ouvrir une nouvelle migration. L’option `--environment` lit la même
  configuration PostgreSQL que le serveur Rust.
  `make sync-db` et le démarrage du conteneur utilisent désormais
  `dbadmin-synchronize`. L'opérateur exige le catalogue Rust complet avant
  d'accéder à PostgreSQL et ne lance pas le pilote historique. La qualification
  standard exige le même catalogue, puis l'installation et le rejeu par ces
  points d'entrée sans interpréteur.
  La conversion éditoriale de Memory utilise désormais son action compilée.
  Elle publie une nouvelle révision sans écraser la source ni changer les
  droits. Un Document lié conserve ses propres révisions, et une lecture
  contradictoire empêche la conversion.
  `make tests-dbadmin-native` a compilé le binaire et passé 31 tests unitaires
  ainsi que les deux parcours synthétiques avec Atlas et PostgreSQL 17, sans
  Python ni réseau externe pendant les tests. L’audit du binaire testé
  trouve toujours 5 actions et 8 réconciliations manquantes.
  La préparation de l’index sémantique de Memory est désormais compilée.
  Elle utilise la même identité de modèle et les mêmes clés de travaux sans
  charger de secret ni appeler le fournisseur. La qualification vérifie la
  reprise après l’échec du second lot, la conservation des travaux en cours
  et en erreur, et l’absence de réécriture au rejeu. L’audit du binaire qui
  inclut cette contribution réduit le reste à 5 actions et 7 réconciliations.
  La copie figée qui contient aussi la structure documentaire Memory recense
  5 actions et 6 réconciliations manquantes, aucun dataset manquant et aucune
  dépendance inconnue.
  L’intention Atlas et les actions finales sont liées au reçu d’expansion.
  Après une interruption post-contraction, le chemin vérifie le schéma
  avant de reprendre uniquement les actions ouvertes. Il ne valide pas
  le run si le plan Atlas final contient encore un changement.
  Le journal d'installation vierge permet à l'alias historique Document de
  reconnaître une source effectivement vide sans inventer de transfert.
  La qualification v103 a démarré le binaire et Atlas dans un conteneur
  sans Python sur PostgreSQL vierge. Le même binaire a refusé la même
  archive vide avec un reçu historique et sans admission d'installation.
  Le catalogue v103 recense 12 actions et 12 reconcilers non compilés,
  aucun dataset manquant et une dépendance de graphe non résolue vers
  `app.memory.source_projections`. Il ne permet pas encore une mise à niveau
  intégralement autonome.
  La qualification cumulative v104 confirme le démarrage sans Python et le
  redémarrage sans rejeu des actions, avec un cache de miniatures absent ou
  vide. Les migrations natives du contenu, des références et des attributs
  Memory ont été exercées séparément sur PostgreSQL et Atlas avec des états
  historiques synthétiques. Le contenu d'une archive reste vérifié après
  retrait de sa table source. L'inventaire v104 descend à 8 actions et
  conserve 12 reconcilers non compilés.
  Sur v105, le transfert de l'indépendance Document et le retrait des
  anciennes politiques passent les scénarios Atlas peuplés. La reprise
  préserve les droits révoqués et les documents apparus après l'archive.
  Le retrait exige un transfert vérifié, les liens SQL historiques retirés
  et l'absence de références vivantes vers les anciennes politiques.
  L'audit v105 compte 6 actions et 12 reconcilers restant à compiler.
  La cible Docker autonome a également démarré telle quelle sur PostgreSQL
  vierge, sous l'UID 1000, sans interpréteur ni montage d'un binaire.
  Le démarrage et le redémarrage de l'inscription ont produit un seul
  Goal hebdomadaire, un agenda et un suivi privé, sans lancer de tâche.
  La projection Agent de Memory utilise Rust sur v106. Ses octets, son
  texte de recherche et son expurgation ont été comparés à Python. Les Goals
  et cycles restent à porter avant de pouvoir remplacer le reconciler complet.
  Le transfert Process utilise le compilateur Rust pour le profil BPMN
  historique linéaire qualifié. Les configurations non couvertes restent
  sur le chemin historique pour le lot entier. L'archive Document conserve
  son historique et reprend les mêmes règles de verrouillage que Python.
  Le recalcul du texte indexable Memory a passé 11 tests sur v108 sans SDK.
  Il vérifie l'appartenance de la source même si les octets ont la bonne
  empreinte et annule le lot en cas de divergence. Sa dépendance historique
  aux projections sources bloque encore l'exécution autonome du graphe.
  L'audit du binaire v108 recense 5 actions et 11 reconcilers non compilés,
  aucun dataset manquant et la dépendance non résolue des projections sources.
  La projection privée des Goals et de leurs 100 derniers cycles ferme cette
  dépendance sur v111. Les 22 tests ciblés vérifient le rendu, l'appartenance
  du suivi, les droits et le rollback d'une écriture de cycle après qu'une
  première écriture est déjà visible dans la transaction. Sur v112, la
  réparation des titres refuse en plus un suivi d'un autre Goal, d'un autre
  propriétaire ou non protégé. Les cinq tests ciblés passent.
  L'audit du binaire v112 ne trouve plus de dépendance inconnue et recense
  5 actions et 9 reconcilers historiques encore non compilés. Cet inventaire
  ne dispense pas de qualifier chacun des propriétaires compilés.
  V120 sert aussi la liste des tâches récentes depuis Rust. Les 7 tests
  ciblés vérifient les filtres et compteurs, le tri et les tailles de page,
  les masquages et le rôle actif. Les droits d'un outil agent ne donnent pas
  accès à la liste HTTP. Les autres mutations Task ne sont pas couvertes.
  V122 ajoute le détail de Task et son instantané `/full`. Les 7 tests
  ciblés passent sans SDK face à la lecture FastAPI de référence, avec les
  pièces jointes historiques, les secrets masqués, les révisions et le
  retrait des droits. L'image de qualification sans Python a démarré sur
  PostgreSQL isolé et a servi les deux routes après inscription et login
  natifs. Le changement de propriétaire et la révocation prennent effet
  sur le même jeton, et les lectures ne modifient aucune Task persistée.
  V123 sert les sous-tâches résumées et complètes. La vue résumée n'envoie
  ni checkpoint ni résultat d'exécution, et parent et enfant font chacun
  l'objet d'un contrôle des droits. Les 4 tests PostgreSQL sans SDK
  comparent les deux vues au serveur historique. L'image sans Python
  vérifie aussi le filtrage d'un enfant supprimé et le retrait d'accès
  après le changement de propriétaire du parent.
  V125 sert le budget et les coûts de la Task sur les mêmes droits que sa
  fiche. Les 24 tests Budget couvrent baux courants et expirés, filiation
  et réservations sans modifier l'admission. Les 13 tests Coûts couvrent
  les anciens appels sans trace, les liens descendants en double ou en
  cycle, la preuve complétée après reprise et la distinction des dépenses
  facturées et sur abonnement. Ils passent sans SDK. Le test Coûts a été
  corrigé pour créer des tentatives et des rondes valides sur le gel exact.
  V126 sert aussi la collection Task et la liste `/active` du tableau de
  bord, triées par modification plutôt que création. L'image packagée
  sans Python exclut les tâches en attente de démarrage de la vue active,
  recontrôle le propriétaire courant et ne modifie aucune ligne Task.
  V127 crée aussi une Task via la vraie route `POST /api/tasks`. L'image
  packagée refuse un rôle révoqué et un client éditorial obsolète, puis
  enregistre une seule Task suspendue avec le demandeur authentifié. Les
  six tests HTTP et Socket sur PostgreSQL sans SDK vérifient les droits
  Agent, Goal et filiation ainsi que l'événement `task.create` après commit.
  Un rollback ne publie rien et une reconnexion ne rediffuse pas la
  création. L'exécution du worker Task n'est pas exercée par cette recette.
  V128 expose aussi l'activité par lot sur l'image sans Python. La réponse
  suit la première occurrence de chaque identifiant, omet les tâches
  archivées ou hors portée et recontrôle l'autorisation sur le même jeton.
  Les 46 tests sans SDK comparent les instantanés FastAPI et Rust, y compris
  les anciennes tentatives, les temps de reprise, les amendements et le
  masquage des secrets. Les lectures ne modifient aucune tâche.
  Les lots Matrix compatibles de la réconciliation des contacts utilisent
  aussi Rust sur v120. Les 35 tests confirment les compteurs, l'exclusion des
  comptes ambigus ou historisés et l'annulation d'un échec tardif. Mail et
  les formes Unicode non prises en charge restent sur le chemin historique
  avant toute écriture.
  Le protocole 125 ajoute les adresses Mail ASCII usuelles et les noms
  Unicode conformes au casefold Python. Les 40 tests exacts sur v126
  vérifient les fusions, la provenance, les droits et le rollback d'un échec
  tardif. Le traitement natif couvre maintenant les six canaux du journal,
  dont OneBot, WhatsApp et Nextcloud Talk. Pour Talk, il utilise le paramètre
  canonique `login` ou son alias configuré. Les formats Mail EAI, IDNA ou
  décorés et certaines formes historiques de Memory dépendent encore de
  la compatibilité Python. Le reconciler n'est pas encore déclaré autonome.
  V121 compile la reconstruction du graphe des documents Memory et les
  intentions d'indexation sémantique. Les 17 tests Structure vérifient les
  références historiques, les droits et le rollback d'un lot incomplet. Les
  3 tests sémantiques comparent les intentions au chemin historique et
  vérifient la reprise après une erreur sur la deuxième page, sans appel
  fournisseur. Ils passent sur PostgreSQL isolé sans Pydantic AI, avec
  seulement des fichiers de test actualisés après le gel du binaire. Les
  racines File Share gardent la réconciliation historique tant que leur
  reconstruction complète n'est pas portée. L'audit v121 recense toujours
  5 actions et désormais 6 reconcilers non compilés, aucun dataset manquant
  et aucune dépendance inconnue.
  L'image de qualification v124 démarre sans Python sur PostgreSQL vierge
  avec les propriétaires candidats pour les titres racine File Share et les
  résumés Document. Son inventaire de compilation descend à 4 reconcilers
  manquants et conserve les 5 actions. Il ne valide pas en lui-même la
  parité sur une ancienne base. La commande de mise à niveau refuse encore
  avant la connexion et ne produit aucun dossier de préparation.
  Les 18 tests Document, partage, Data et Dream sur v124 qualifient le
  recalcul natif du besoin de résumé sans lancer d'inférence. Ils exercent
  Text, Mindmap, les codecs WASM et PNG signés, la révocation et les anciennes
  versions de format. Une Mindmap invalide annule la transaction et Dream
  refuse un reçu tardif après édition manuelle. Seules deux fixtures de test
  ont été actualisées après le gel. L'image packagée utilise une version
  synthétique pour exercer la politique de signature et d'activation.
  V125 qualifie le propriétaire natif des titres racine File Share. Les
  24 tests PostgreSQL et Atlas passent sans SDK, avec la seule fixture ACL
  corrigée après le gel. Les titres manuels, notes, révisions et droits sont
  conservés. Une ancienne empreinte périmée détache la génération en
  conservant les autres emplacements, alors qu'une empreinte actuelle sur
  un URI de racine ou une liaison de propriétaire contradictoire bloque le
  lot sans écriture. Avec le binaire courant, un refus n'appelle pas Python.
  V128 qualifie le retrait compilé des anciens workflows Avatar. Le
  règlement de l'autorisation, le traitement des instructions en attente
  et la remise en file partagent une transaction. Une panne tardive
  n'écrit rien et ne réveille pas de tâche. Après reprise, le scheduler
  ne réclame la tâche qu'une fois. Les 62 tests ciblés passent sans SDK
  sur le binaire exact avec la seule fixture de registre corrigée. Les
  réconciliations Catalogue et Analyse Document restent sur leur propriétaire
  historique pour les cas où elles ne préservent pas encore ces effets.
  V122 reprend en Rust les archives Skill qui contiennent des alias YAML
  de collections, y compris les références cycliques. Il conserve les
  octets existants et l'identité des fichiers. Les 27 tests Skill et Atlas
  passent sans SDK. L'action `app.skill.personal_learning` reste mixte pour
  les autres formes historiques, dont les dates YAML.
  V124 ajoute les dates, les horodatages et les fusions YAML ordinaires
  avec leur identité d'alias et leur représentation d'origine. Les 27
  tests Skill/Atlas passent sans SDK. Les tags binaires et les ensembles
  restent sur le chemin historique. L'ordre des éléments d'un ensemble
  PyYAML dépend de son environnement de hachage et ne se déduit pas de
  la seule source YAML pour une archive déjà écrite.
  V125 transfère aussi les anciens BPMN avec embranchements et jonctions
  parallèles acycliques. Les 13 tests PostgreSQL et Atlas passent sans SDK.
  Après expansion, un conflit sur la deuxième définition annule tout le
  transfert. La relance préserve les XML, les droits, les archives et les
  exécutions déjà présentes. Les boucles et autres profils restent ouverts.
  Dataset recalcule en Rust le besoin de synthèse et répare les métadonnées
  des corps JSON, sans lancer le modèle ni créer de révision. Sur v113,
  les 19 tests Dataset et Dream sans SDK vérifient le verrou du propriétaire,
  l'édition concurrente, le rollback et les valeurs par défaut après un seuil
  historique invalide. La génération et les formats Document non-Data
  conservent leurs propriétaires existants.
  Face à une base synthétique peuplée par un témoin hybride, v112 refuse la
  mise à niveau avant connexion. Les schémas, rôles et données restent
  identiques et le témoin hybride redémarre avec le même compte et le même
  jeton. Les deux images utilisent le même DDL canonique. Ce test prouve
  un refus sans effet, pas une migration ni un rollback historique.
  Memory retire en Rust les anciens descripteurs de catalogue sans changer
  les octets édités, les droits ou la révision source. Une révision
  contradictoire empêche la publication. Les 20 tests v114 passent sur
  PostgreSQL et Atlas sans SDK. Sur v117, quatre réparations Memory
  rejoignent le démarrage autonome avec leurs dépendances inchangées.
  Une empreinte incorrecte sur un des volumes historiques empêche
  l'ouverture du port. Après correction, le démarrage reprend, et une
  nouvelle relance ne réécrit pas les projections. Les 17 tests ciblés
  passent avec le test Contacts raccordé au registre Rust.
  L’audit du binaire intégrant la reprise journalisée trouve un graphe fermé,
  aucun dataset manquant, 5 actions et 8 reconcilers à porter. La reprise
  synthétique sous Atlas et PostgreSQL 17, dans un conteneur sans Python,
  vérifie l’annulation du DDL partiellement exécuté, la conversion d’un ancien
  ENUM avec conservation de ses droits, le refus d’une préparation altérée
  et un rejeu final sans écriture sur les données et le reçu observés.
  Sur v109, le serveur HTTP autonome gère les jetons API personnels depuis
  une session Web. Il ne rend le secret complet qu'à l'émission et accepte
  les anciens jetons. Une session révoquée pendant l'attente de l'écriture
  ne peut plus en émettre. Les 37 tests ciblés passent sur PostgreSQL isolé.
  L'image `native-http-stage` v109 démarre sans Python. Après création
  d'un compte et d'un jeton, le remplacement du conteneur conserve la
  session, le jeton et le Goal de départ, sans créer de doublon ni rejouer
  les reçus d'installation. Ce scénario ne qualifie pas la mise à niveau
  d'une ancienne version.
  Task convertit en Rust les formes Markdown historiques dont le rendu
  et les liens sont équivalents, y compris les blocs de code de plus de
  16 Kio. Sur 252 cas comparés à Python, 195 sont identiques et 57 restent
  volontairement sur l'ancien chemin. Les 46 tests Task et 145 tests
  éditoriaux passent sur v110. L'action entière reste hybride.
  V117 couvre aussi les 27 cas auparavant valides mais délégués sur ce
  corpus. Les 74 tests Task et 145 tests rich-text passent, et l'hôte
  historique reste utilisé pour les sources non représentables.
  V118 convertit en Rust les anciens profils éditoriaux Agent sur les
  pages prises en charge. Les 15 tests ciblés sur Atlas et PostgreSQL
  confirment l'annulation après une erreur SQL et la reprise avant
  contraction. Une forme hors contrat rend la page entière au chemin
  historique avant toute écriture.
  V117 clôt les attentes Task d'anciens workflows avatar et catalogue
  et celles d'une analyse documentaire déjà facturée dans la transaction
  Rust. Le réveil suit le commit, sans annuler les autres pauses. Les 55
  tests Process passent, y compris le rollback et le repli atomique pour
  les amendements Agent et les preuves LLM contradictoires.
- Remplacer l'accès ORM derrière les façades des domaines par des opérations SQL nommées.
  Transférer ensemble les lectures, écritures et verrous qui partagent une transaction.
  Vérifier l'historisation, les filtres de suppression logique, les hooks de session,
  les notifications, JSONB et les vecteurs chez leurs consommateurs.
  Pour le journal d'inférence, reprendre les invariants de lot, de bail et de publication
  après commit du [plan de persistance agentique](persistance-agentique-async-native.md).

Le gel `62d94601` enregistre le contenu d'un Document Texte inline par le
PATCH normal. Le verrou et la révision optimistes conservent les conflits
existants. Un job PostgreSQL durable regroupe les sauvegardes dans une seule
révision après cinq minutes sans modification, même après redémarrage.
Le rejet d'une écriture après révocation et l'absence de notification après
rollback sont vérifiés. Les trois tests ciblés passent sans Pydantic AI.
Sur `dce85217`, le même PATCH enregistre titre, mots-clés et contenu HTML
dans une transaction. Une modification des seules métadonnées avance le
verrou sans créer de révision ni réarmer le job. Le délai de révision débute
après l'attente du verrou de partage. Les cinq tests ciblés couvrent la
parité du reçu FastAPI, les lectures et la normalisation Unicode des
contacts Mail sans fallback. Les médias et formats externes restent
hors de ce chemin.
Le même paquet passe la sauvegarde combinée depuis le véritable éditeur
Texte dans Chromium. Une seule requête PATCH couvre les trois champs.
Après réouverture dans une nouvelle session navigateur, le titre, les
mots-clés et le corps sont inchangés. Un autre compte reçoit un refus
avant et après l'écriture. La Bibliothèque, le partage et les suggestions
de mots-clés ne sont pas qualifiés par ce parcours.

Sur `bb138982`, le POST de recherche de la Bibliothèque fonctionne dans
Chromium mobile en français. Le titulaire retrouve un Document Texte
par titre ou par contenu. Le corps est chargé à l'ouverture, pas dans
la liste. Un autre compte n'obtient ni identifiant ni titre des documents
privés. Les tests PostgreSQL couvrent les filtres, les facettes, l'arbre,
la pagination et la révocation sans changer de session. Les Documents
sans principal autorisé ne sont comptés ni dans le total ni dans les
facettes. L'écriture du partage et les miniatures restent distinctes.

Sur `867e97ac`, le partage Document lit et enregistre la politique
individuelle ou publique via les routes du panneau. Les descendants
héritent de la nouvelle politique sans transformer une autorisation
héritée en grant propre. En cas d'échec sur un descendant, l'écriture
et les notifications sont toutes annulées. Après une révocation,
l'ancien lecteur reçoit une invalidation sans identifiant et ne peut
plus relire la ressource. Quatre tests HTTP, PostgreSQL et Socket
passent sans SDK. Les réglages de partage des dossiers et les
miniatures ne sont pas inclus dans ce lot.

Sur `72b81eb4`, le catalogue des dossiers est propre au compte actif,
même pour un administrateur global. Le déplacement sous un autre Document,
le placement par rapport à un frère et le retour à la racine conservent
le contenu et réconcilient transactionnellement les droits hérités. Un
ancien lecteur n'obtient qu'une invalidation anonyme après révocation.
Deux tests de catalogue/Bibliothèque passent sans surcouche. La recette
de déplacement passe sur le même binaire avec une correction du seul
appel de lecture du test. Chromium ouvre les vrais dossiers du compte et
dépose le Document à la racine par HTTP, sans route simulée et sans
Python dans le serveur. Le classement dans un dossier non racine et les
mutations du catalogue restent distincts.
Sur `49cabf65`, le classement dans un dossier personnel imbriqué place
le Document après les sous-dossiers et les autres Documents de ce
dossier. Un dossier étranger et une requête ambiguë ne modifient rien.
Le classement personnel d'un autre lecteur est conservé et les anciens
droits hérités cessent immédiatement. Trois tests HTTP, PostgreSQL et
Socket passent sans SDK ni surcouche, placement, parent/racine et partage.
La création passe aussi pour les dossiers personnels racine et imbriqués.
Les positions restent distinctes lors de deux créations concurrentes.
La notification privée et le travail de projection Memory sont liés au
commit, et aucune notification n'échappe à une panne injectée. La
recette passe sans SDK sur le même binaire avec une correction du seul
test. Le renommage passe aussi sur `fa8f0e0f` via le vrai PUT. Le nom
change sans toucher à l'identité, à l'icône, au classement ni aux droits.
Trois tests PostgreSQL et Socket passent sans SDK ni surcouche. L'ordre
modifiable des dossiers et l'exécution native du job Memory ne sont pas
qualifiés par ce lot.

Sur `62e4bcf9`, la création administrative par mot de passe enregistre
le compte, son rôle par défaut, ses équipes et ses préférences dans une
transaction. Le login réel confirme le rôle. Une erreur tardive ou un
droit révoqué sous verrou ne laisse aucun compte partiel. Les 12 tests
PostgreSQL d'administration passent sans SDK ni surcouche. Le parcours
d'invitation reste explicitement indisponible, sans création de compte.
Sur `fa8f0e0f`, l'écran Fournisseurs peut enregistrer la clé du fournisseur
intégré OpenRouter, la laisser inchangée ou l'effacer. L'URL et l'identité
du fournisseur sont conservées et aucun secret n'est renvoyé. Les quatre
tests PostgreSQL passent sans SDK, dont le catalogue et les fournisseurs
signés. L'exécution du premier Chat reste une recette séparée.
Sur `b4553269`, les API de configuration ouvrent le catalogue des outils
locaux et peuvent désactiver une fonction pour la seule connexion de
l'Agent. La règle globale et les Agents frères restent inchangés. Les 15
tests PostgreSQL passent sans SDK ni surcouche. Ce lot ne porte ni la
réactivation de cet outil ni le changement de règle globale.
La matrice des Skills et l'override par Agent conservent l'héritage et
la révocation du rôle. Quatre tests passent sans SDK sur le même binaire,
avec la seule fixture voisine mise à jour pour vérifier le vrai refus
403. Le paquet système et ses réglages globaux ne sont pas modifiés.

**Sortie :** installation et mise à jour réelles sur environnement isolé, mêmes données et
droits, transports compatibles avec le frontend existant. **Retour :** compatibilité de
schéma démontrée ; une ancienne image ne suffit pas à annuler des transformations de données.

### R11 bis — Réécrire le système de plugins

1. Inventorier les contributions actives de `app.plugin` et leurs consommateurs.
   Porter en Rust le manifeste, la vérification des signatures, le catalogue et
   le cycle d’installation, d’activation, de révocation et de retrait.
2. Définir un nouveau contrat versionné pour les contributions exécutables Rust
   et le brancher aux façades des modules propriétaires. Les Services, Documents
   et providers de fichiers gardent leurs permissions et leurs données.
3. Qualifier l’installation, l’activation, l’appel et le retrait sur le serveur Rust.
   Vérifier le refus explicite des archives incompatibles et la conservation des données
   existantes. Les anciens plugins peuvent être remplacés par des versions Rust.

Le lecteur Rust est utilisé par l’aperçu, l’installation, la restauration des
versions actives et les catalogues local et distant. SQLx possède les lectures,
les écritures et le verrou du registre. Le catalogue SQL de DbAdmin décrit son
schéma. Le manifeste 3 accepte le contrat 2 pour les
aperçus texte, les fournisseurs Chat Completions, les catalogues HTTP de
fichiers et les éditeurs signés qui sélectionnent le codec PNG ou embarquent
un codec documentaire WASM. Rust valide le manifeste signé, télécharge le
catalogue distant et conserve son index accepté avec les révocations. La
validation des fiches REST et leur enregistrement explicite passent en Rust sur
le serveur autonome. L'activation met la fiche au catalogue sans créer de Service
ni de connexion. Une copie autorisée conserve sa provenance après le retrait du
plugin. Les autres familles de fiches et l'exécution REST restent à qualifier. Rust
prépare et signe les publications. Les contributions exécutables utilisent les
contrats Rust du manifeste 3. Le registre conserve l’historique des anciennes
versions Python désactivées.

V125 admet aussi les fiches déclaratives MCP HTTP et SSE signées. L'activation
n'établit aucune connexion, ne contacte pas le fournisseur et ne crée aucun
Service. Un éditeur habilité peut sauvegarder explicitement une copie. La
révocation et le retrait cessent de proposer la fiche sans effacer la copie
ni sa provenance. Les 14 tests ciblés sans SDK passent sur PostgreSQL isolé,
avec la seule fixture de test corrigée après le gel. L'exécution du fournisseur
n'est pas exercée par cette recette.

Le navigateur File Share autonome utilise aussi les convertisseurs d'aperçu
WASM signés sur des fichiers déjà autorisés. Un remplacement invalide ne
désactive pas l'ancien convertisseur. Un retrait constaté en cours de
téléchargement bloque l'aperçu sans retirer l'accès à l'original. Les quatre
scénarios ciblés passent sur PostgreSQL isolé. Ce lot ne monte pas la route
autonome des pièces jointes de Documents.

La lecture et l'aperçu des pièces jointes de Documents sont également
montés sur le serveur autonome depuis v104. Les tests vérifient les droits
en vigueur, l'accès partiel par `Range`, l'original inchangé et l'aperçu
WASM révocable. La liste est également qualifiée. V117 ajoute le POST
multipart pour les Documents texte normaux, l'original sur le volume géré
et l'événement `document.update` après commit. Les 54 tests Socket.IO et
HTTP vérifient les destinataires autorisés, le rollback sans notification
et la reprise de l'écoute sans rediffusion d'une notification identifiée.
Les autres mutations et les alias Data/Process ne sont pas inclus.
L'image v117 empaquetée sans Python a aussi inscrit un compte, ajouté un
CSV à son suivi privé et relu le même original après remplacement du
conteneur. Le catalogue MIME correspond à celui de l'ancien serveur, le
fichier et sa référence restent uniques, et aucune action d'installation
n'est rejouée. Ce scénario ne change pas la cible de production.

Le scénario Chromium du plugin documentaire signé passe sur le paquet
`307719cb` sans Python ni route de test. L'interface installe, active,
retire puis réinstalle la version valide. Deux mises à jour invalides,
WASM et module navigateur, sont rejetées sans perdre la version active.
Le lecteur ne peut pas modifier le registre et PostgreSQL confirme les
reçus d'activation, sans forçage. Ce scénario ne qualifie pas l'écriture
d'un Document avec le codec. Il monte une version d'hôte synthétique
`0.4.0` en lecture seule dans la première preuve. Le bundle transmet
désormais la version numérique d'hôte et le hash Git séparément, y compris
avec un Compose archivé qui confondait les deux. L'image `a97d32e5` conserve
le même binaire avec `0.3.1` dans la couche d'image. Chromium passe sans
montage de version et PostgreSQL enregistre les mêmes opérations, sans
forçage. Ce scénario ne porte pas sur le bundle de production complet.
Sur le paquet `62e4bcf9`, le navigateur importe et active le véritable
plugin de test signé, sans montage de version. L'API canonique crée son
Document au format du codec et renvoie la première révision. La recette
s'arrête encore sur la lecture de la source de cette révision. Elle ne
prouve donc ni l'ouverture de l'éditeur ni une sauvegarde. Sur le même
gel, les 11 tests ciblés sans SDK vérifient notamment le fichier, son
empreinte, la révision, le partage et le rollback après erreur SQL ou
révocation. Deux tests conditionnels sont ignorés par cette suite. Le
cycle séparé d'administration Chromium passe sans montage de version.
Sur `b4553269`, la lecture de source brute renvoie aussi le contenu courant
et les révisions d'origine avec leur MIME. Elle réévalue l'autorisation
pour le compte ou l'Agent effectif et refuse un binaire altéré. Un ayant
droit peut toujours récupérer ses octets après retrait du plugin. Les deux
tests PostgreSQL passent sans SDK. Le PATCH de l'éditeur et les conversions
restent des preuves distinctes.
Avec `2c70f616`, Chromium ouvre le vrai éditeur du plugin signé,
sauvegarde et recharge la seconde révision sur le paquet sans Python.
Le retrait bloque un PATCH suivant mais préserve les deux sources et
leur historique. Les cinq tests PostgreSQL vérifient également concurrence,
révocation en cours d'écriture et rollback, sans SDK ni surcouche.

### R12 — Retirer Python du serveur Galaris

Le prévol v187 a été rejoué sur une base réellement installée et peuplée par
la version publiée 0.2.0. Atlas annonce 50 ajouts et 7 retraits de tables et
93 ajouts de colonnes. Deux révisions de résumé écrites par l'ancien service
existent dans une table proposée au retrait. Le retrait n'a pas été appliqué.
La restauration transactionnelle sur une deuxième base et un autre répertoire
conserve les révisions, la pièce jointe, les clés synthétiques et l'accès privé.
Le compte témoin possède le privilège général Documents mais n'obtient aucun
accès. Il reste à démontrer la préservation des données pendant la mise à niveau
native. Le prévol refuse encore l'application faute des contributions
`app.process.native_definition_storage` et `app.messenger.contact_memory`.

Le propriétaire Rust de l'action Process, testé séparément sur v220, refuse
une vraie source 0.2.0 avant son expansion requise sans changer les
définitions ni leurs droits. Sur une base déjà au schéma cible, le sous-profil
compilé conserve octets et révisions, annule un conflit tardif et reprend le
même reçu avec PostgreSQL et Atlas. Seul le fichier de test était superposé
pour cette seconde preuve, pas le produit Rust. Les profils BPMN composites
et les anciens ports typés doivent encore être qualifiés séparément avant
inscription de l'action au catalogue d'une mise à niveau complète.

Sur v237, les ports typés du XML original accepté par 0.2.0 retrouvent
la projection exacte du compilateur historique. Les tests PostgreSQL et
Atlas vérifient sans surcouche le conflit tardif, le rejeu, les octets, les
révisions et les droits. Le prévol authentique refuse toujours une action
lancée avant son expansion requise. Le composite non exécutable reste hors
du profil Rust actuel et le registre de mise à niveau n'a pas été modifié.

Une composition de qualification, distincte du catalogue livré, enregistre
les deux propriétaires Rust stricts. La commande empaquetée converge sans
Python sur une base vierge, y compris pour le reconciler Messenger.
Sur une base initialisée par 0.2.0, le premier essai refuse un reçu Process
ouvert avant toute expansion. La version d'origine possédait déjà
`bpmn_xml`, donc l'ajout de cette colonne ne peut pas prouver la reprise.
Le propriétaire Process autorise désormais l'admission du reçu compatible,
car la liaison, les révisions et le partage sources restent dans le
schéma cible. Il vérifie encore les prérequis et les données sous verrou
avant de valider le transfert.
L'essai suivant franchit cette admission et identifie un remplacement
d'index Calendar dans le plan Atlas d'expansion. Le plan conserve
maintenant l'index historique jusqu'à la contraction. Atlas réel vérifie
les deux étapes sans autoriser la suppression d'index pendant l'expansion.
Sur le témoin 0.2.0, un conflit injecté sur l'identifiant d'une révision
annule le transfert Process. Après retrait du conflit, le même reçu passe
d'échec à appliqué à la deuxième tentative. La suite met en évidence que
les réconciliations Services ont besoin de la nouvelle contrainte unique
de Connections pendant l'expansion. Seules les paires de remplacement
d'index ordinaires sont donc différées, pas les contraintes de table.
Avec cette distinction, la reprise 0.2.0 converge dans le paquet d'essai.
Elle conserve les deux révisions BPMN, le droit de lecture explicite,
les deux révisions de résumé archivées et le lien Messenger privé.
La comparaison après rejeu a d'abord isolé trois écritures inutiles.
Les affectations de skills existantes ne consomment plus d'identifiants.
La fiche de pièce jointe est créée avec sa version de projection HTML,
et le suivi d'objectif avec son intention de partage privée. Les
empreintes des dumps PostgreSQL complets sont maintenant identiques
avant et après le rejeu de cette mise à niveau interrompue.
La qualification ne couvre pas encore tous les profils Process et
Messenger pris en charge par le catalogue livré.
Le catalogue des actions du point d'entrée natif inclut le transfert Process.
Le catalogue de données y enregistre également `app.messenger.contact_memory`.
L'expansion hybride utilisée pour la comparaison garde ses anciens propriétaires.
Elle planifie ses propres contributions, mais le rapport du précontrôle affiche
l'inventaire du point d'entrée natif.
Sur une installation neuve, le rejeu par le paquet d'essai préserve aussi
l'empreinte complète PostgreSQL. Vérifier une action déjà satisfaite ne
crée plus un reçu si cette action n'a jamais été ouverte ou exécutée.

Le paquet HTTP v252, sans interpréteur Python, reprend ces deux
contributions dans le vrai point d'entrée de maintenance. Sur une base
créée par 0.2.0, l'injection d'un conflit de révision provoque le rollback
attendu. La deuxième tentative reprend le même reçu et converge. Les
révisions BPMN, le lecteur sans droit d'écriture, les résumés et l'identité
privée du contact sont conservés. Le rejeu suivant ne change ni les reçus
ni l'empreinte du dump PostgreSQL. Le même paquet installe une base vierge,
indexe les 4 705 passages du corpus FR/EN et refuse une révision divergente
sans modifier l'index. Le catalogue hybride n'exécute pas la nouvelle
contribution Messenger. Cette preuve ne qualifie ni tous les profils
historiques ni le basculement du serveur par défaut.

Le banc standard `make tests-upgrade` sait aussi vérifier le candidat HTTP
sans Python. Sur le gel `7a2b1329`, une base peuplée par l'image publiée 0.2.0
converge et le même binaire ne change plus le schéma au rejeu. Le client de
test est distinct du candidat. Les lectures authentifiées du document, de sa
pièce jointe, de son résumé et de sa révision, ainsi que du Dataset et de sa
révision, restituent les données au titulaire et sont toutes refusées à
l'autre compte. Le retour à l'ancienne image avec la base, les fichiers et
les clés collectés avant la migration passe aussi. Cette répétition porte
sur des données synthétiques et ne remplace ni la qualification complète
du bundle ni l'exercice des harnais externes.
Le même `make tests-upgrade` passe sur le paquet recompilé `6828308c`,
sans reconstruction pendant l'exercice ni reçu de promotion. Il vérifie
les six lectures du titulaire et les six refus pour l'autre compte, une
nouvelle convergence sans changement du schéma et la restauration dans
l'image 0.2.0 à partir de la base et des fichiers antérieurs.
Le contrôle d'intégrité du reçu de mise à niveau ne lance plus Python
dans le backend natif. L'image immuable de l'exécuteur SSH du bundle le
vérifie hors réseau, avec des preuves montées en lecture seule. La
qualification complète reste bloquée tant que le banc des harnais et
les fixtures navigateur héritées n'ont pas d'équivalent pour le serveur
Rust. Les contrôles ciblés ne produisent pas de reçu de qualification
complète et la cible de production reste inchangée.
Le scénario Chromium PWA à deux onglets réutilise désormais le même oracle
sur le paquet sans Python, sans routes de test dans le serveur. Il exerce
le redémarrage du worker, le retour réseau, le renouvellement de session et
la conservation de la réponse du Chat. Le registre PostgreSQL confirme un
seul round, une entrée, une réponse liée et un seul appel fournisseur.
Le rejeu sur le paquet `6828308c` démarre et passe aussi. Le binaire y a
la même empreinte que dans l'image de qualification `97ff3ea2`. Cette
preuve ciblée ne remplace pas la suite navigateur de publication.

Sur `62d94601`, le paquet HTTP sans Python et l'image des suites partagent
la même empreinte ELF. Le paquet passe les contrôles de démarrage et le
contrôle documentaire hors réseau. `make tests-upgrade` depuis l'image
0.2.0 confirme la convergence, les refus d'accès Document/Dataset, une
seconde convergence sans modification et le retour à l'ancien binaire à
partir de la sauvegarde. Dans Chromium, la reprojection du catalogue Texte
permet d'ouvrir l'éditeur réel. Une réponse de lecture tardive après le
passage aux Paramètres ne réactive pas l'abonnement Document et ne change
pas le journal des notifications globales. Ces preuves ne produisent pas
de reçu de promotion et n'activent pas la cible Rust en production.

Le banc des harnais distingue la consultation du statut géré depuis le
paquet sans Python, avec un manager synthétique externe, de l'exécution
complète d'un harnais. Sur `b704753e`, le PUT natif enregistre le choix
initial de Codex sans provisionner de conteneur. Il vérifie le rôle, l'Agent
et l'absence de Task racine active dans la même transaction, y compris face
à une réouverture concurrente. Trois tests passent sans Pydantic AI.
Cette préférence reste intermédiaire. Elle ne qualifie ni la séquence
complète depuis l'éditeur Agent, ni les actions de gestion du conteneur,
ni la disponibilité du driver.

Sur `bb138982`, les vrais PUT et DELETE ramènent à l'interne un choix
Codex créé en Rust qui n'a jamais été provisionné. Une Task ouverte,
un état prêt ou en provisionnement ainsi qu'une affectation historique
sans preuve native empêchent ce retrait. Les six tests PostgreSQL, sans
SDK, vérifient le rôle, la concurrence et le rejeu idempotent. Aucun
conteneur n'est créé ou retiré dans ce retour.

Sur `04c0fe12`, l'éditeur réel vérifie les Tasks bloquantes, enregistre
le profil puis le choix de harnais. Chromium couvre le passage à Codex
non provisionné et le retour à l'interne après réouverture, avec le nom
édité conservé et aucune affectation restante. Les huit tests HTTP
PostgreSQL passent sans SDK. Aucun manager ou conteneur d'Agent n'est
lancé par ce parcours. L'action de création et l'observation d'un
runtime Codex restent à porter.

Le manager externe annonce désormais `creation-receipt/v1`. Il publie
ensemble le dossier et le reçu d'une création froide. Le reçu est relu
uniquement pour l'UUID et l'empreinte exacts après authentification.
Un POST sur un dossier existant reste un conflit. Les 50 tests isolés
incluent la concurrence et les arrêts avant et après publication, ainsi
que l'exclusion du reçu des fichiers exportables. Le worker Rust doit
encore consommer cette preuve et vérifier l'aptitude de Codex avant de
publier `ready`.

Le gel `72b81eb4` compile le client natif de cette preuve. Sept tests Rust
confirment une seule soumission quand la capacité est annoncée, un GET
du seul reçu exact si l'accusé est perdu et aucun renvoi sur conflit.
Cinq tests HTTP voisins passent sans SDK sur le même gel. Le client
n'est encore appelé par aucune route ni aucun worker. Il ne prouve que
la création du dossier, pas l'aptitude de Codex.
Le port MCP interne de `49cabf65` reprend le verrou historique et
préserve le jeton système actif lorsqu'il est cohérent. Quatre appels
concurrents sur PostgreSQL obtiennent un seul identifiant. Le test
vérifie la lecture d'un jeton historique, le refus en cas de corruption
ou de doublon et l'annulation transactionnelle. Le lecteur historique
déchiffre aussi le nouveau jeton sur la base de test. Ce port ne monte
aucune route et ne confère pas d'autorité d'exécution à un run Codex.
Sur `62e4bcf9`, le worker testé isole la phase de création de dossier.
Il réclame l'état en PostgreSQL avant l'unique POST. La reprise relit le
reçu, sans renvoyer le POST. Une autorité révoquée ou une politique
modifiée pendant l'appel interdit l'adoption. Le banc utilise les
images natives exactes, PostgreSQL 17 et un manager synthétique. Le
worker n'est pas encore monté dans le superviseur, et il ne déclare ni
coordonnée de runtime ni état `ready`.
Sur `b4553269`, le serveur Rust démarre ce worker sous supervision. Un
POST de création dont l'accusé disparaît n'est pas rejoué après
redémarrage. Le worker relit le reçu exact et traite les pages suivantes
même si certaines entrées sont verrouillées, révoquées ou sans reçu.
Les six tests HTTP passent sans SDK. Un dossier créé reste en
`provisioning`, sans coordonnées ni démarrage du runtime.

La répétition de mise à niveau sur l'image native `867e97ac` passe
depuis l'image publiée 0.2.0. Elle exerce les lectures historiques
Document et Dataset, leurs refus d'accès, une seconde synchronisation
sans modification et la restauration dans l'ancien binaire. C'est une
preuve isolée sur le même exécutable que les tests, pas une
qualification du bundle de production.
La même répétition passe ensuite sur le paquet `72b81eb4`. Les contrôles
hors réseau vérifient son exécutable sans interpréteur Python, la lecture
de la documentation embarquée et l'identité de la source gelée. La
production continue à utiliser la cible hybride jusqu'à la recette de
promotion complète.
Le profil navigateur d'installation vérifie également `72b81eb4` sur
un volume PostgreSQL vierge pour Chromium, Firefox et WebKit. Le
premier compte obtient le rôle attendu
et crée puis retrouve son salon après rechargement. Le processus
serveur est Rust, sans Python, sans données préchargées et sans route
de test. Cette recette ciblée ne remplace pas le gate navigateur ni
la qualification du harnais nécessaires à la promotion.
Avec `b4553269`, Chromium va jusqu'au premier échange sur une base
neuve. L'administrateur crée et configure l'Agent, son profil, la clé,
le Skill et les restrictions d'outils par les routes publiques. Avant la
configuration, l'envoi est refusé sans appel physique. Après, un
rechargement pendant l'appel et une nouvelle lecture conservent le même
message et sa réponse, avec un seul reçu PostgreSQL. Seule l'URL de
banc OpenRouter est remplacée par celle du fournisseur synthétique.
Ce profil texte sans outil ne qualifie pas le gate complet de release.
Le profil navigateur d'installation `--with-standard-chat` conserve
désormais la configuration héritée d'origine. Sur `b4553269` et
`2c70f616`, l'Agent installé hérite du profil OpenRouter avec décideur,
de quatre Skills actives, de 17 connexions actives et des trois réglages
de capture/contexte. Le premier POST ordinaire renvoie 501 avant tout
message, round, appel ou reçu PostgreSQL. Il ne faut donc pas utiliser
le parcours texte configuré comme preuve du Chat standard. Cette recette
sera rejouée avec les mêmes préconditions après les ports partagés de
profil, décision, Skills, contexte et outils. Elle garde le test des
fonctions locales habilitées et de la reprise du reçu physique.

L'oracle d'offre legacy sur le bootstrap réel, sans exécuter d'outil ni
contacter de fournisseur, mesure 59 définitions sur chacun des deux tours :
57 fonctions MCP actives (26 déclarées en lecture, 31 non idempotentes)
et 2 fonctions Skills. La capture d'écran desktop est seule absente du
catalogue MCP statique dans ce salon. Une permission active ne désigne
pas nécessairement un nouveau port à écrire, mais chacun de ces contrats
doit être raccordé ou couvert avant de basculer le profil standard.

Le gel `5679cb5e` qualifie la sélection du profil texte hérité sans SDK sur
PostgreSQL isolé. Les 45 tests ciblés passent, avec un seul témoin de
comparaison SDK ignoré dans cet environnement. Changer le profil hérité après
un accusé perdu bloque la livraison de l'ancien reçu, même si les deux profils
désignent le même modèle. Le worker Task Rust qualifie également 47 scénarios
v4/v5 sans SDK. Pour le checkpoint v4 `task_get` complet, il publie le résultat
depuis les reçus du bail expiré, sans rejouer la lecture ni appeler le fournisseur.
Un auteur ou un accès au Service ou à la Task révoqué empêche la clôture.
Ces deux preuves n'activent pas le profil Chat standard ni le pilote par défaut.
Le paquet HTTP Rust du même gel (`bf52a04c`) qualifie le secours vocal
Mistral vers OpenAI dans Chromium avec TURN et PostgreSQL isolés. Un HTTP
503 primaire définitif autorise le secours, avec un reçu et une dépense
distincts pour chaque appel. Un flux ambigu ou un changement du secours
interdit le second appel, un primaire sain ne le déclenche pas et un
primaire désactivé ne crée pas de faux reçu. Les deux modes d'arrêt,
raccrochage et SIGTERM après un fragment du secours, libèrent TURN sans
resoumission.

Sur `2db11c32`, le même build Rust partagé vérifie neuf scénarios HTTP
sur PostgreSQL sans SDK ni surcouche. Le profil texte hérité avec Jev
rejoue les reçus de décision et de secours sans renvoi (4 cas). Un profil
fermé avec la lecture Documentation exécute la projection Rust du vrai
corpus, refuse un outil supplémentaire non porté et réutilise le résultat
exact après redémarrage (4 cas). Le reçu Contact est attribué au libellé
canonique et compatible avec la déduplication et la reprise historique
(1 cas). Ce dernier test utilise encore le consommateur Contact Python
pour traiter le reçu expiré. Aucun de ces profils ne qualifie la totalité
du bootstrap inchangé.
Le même gel vérifie cinq tests unitaires des quatre Skills système et un
test Memory natif sur un vrai PostgreSQL. Il distingue le premier Contact
visible d'un catalogue vide, vérifie la révocation et ne compte qu'un usage
de la carte à la reprise. Ces contrôles ne montent pas encore Skills et
Memory dans le worker Chat de bootstrap.
Le rejeu des suites voisines OpenRouter et MCP sur cette même image donne
53 tests réussis sans SDK, avec le seul témoin de comparaison SDK ignoré.

Le gel `99f87085` compose Jev et la lecture Documentation dans le même
tour. Le gel précédent refusait leur combinaison avant appel. Le nouveau
gel qualifie la réponse directe quand aucun outil n'est choisi, le refus
après révocation, et la reprise d'un résultat Documentation déjà reçu.
Le changement réel de l'index après interruption ne remplace pas le
résultat scellé et aucun appel Jev n'est répété. Le témoin de reprise a
resynchronisé le cache de profil du seul oracle Python, sans modifier
le binaire testé.

Le même gel fait produire au worker Rust une proposition Topic pour
une première entrée admissible et sans sujet existant. Les tests forcent
les deux ordres entre réponse et proposition, prouvent le reçu Dream et
l'appel physique, et rejouent la soumission sans créer un autre choix,
un Topic ou un document. Les tests du refus vérifient le double clic,
la reprise d'un ancien refus capturé et un nouvel envoi dans le même
salon. L'acceptation/réutilisation du Topic et le parcours intact du
bootstrap avec tous ses outils et la capture Memory restent à qualifier.
Les lecteurs d'annuaire Agent et la fenêtre canonique Messenger/Memory
passent leurs contrôles PostgreSQL dans leurs domaines, pas encore dans
la composition du Chat standard.

Le gel `34621f4f` monte les Skills système et la lecture Documentation
dans le même worker Rust. Trois cas HTTP passent sur PostgreSQL sans SDK.
Le catalogue initial ne révèle pas le lecteur Lab avant son chargement,
puis le modèle reçoit le texte de la vraie ressource. La reprise utilise
les deux effets sauvegardés (Skills et Documentation) et le reçu Jev,
malgré un changement de l'index. Une révocation avant projection empêche
le chargement. Le gel antérieur renvoyait 501 sur les trois mêmes POST.
La fixture de test a été ajoutée aux images intactes, pas au code runtime.
Ce profil fermé ne remplace pas le test des 59 fonctions, du rappel et
de la capture du Chat installé par défaut.

Le retrait du SDK avance aussi dans les chemins qui n'utilisent pas le
catalogue Chat. Sur le binaire `b4553269` conservé comme oracle, la
compatibilité Anthropic locale ne charge plus Pydantic AI. Les 25 cas
sans SDK incluent le transport, les sorties structurées et les alias,
et 15 cas de parité passent avec le SDK 2.61.0. Sur `34621f4f`, le Lab
et les outils d'enregistrement utilisent l'implémentation Rust avec
21 témoins sans SDK. Cette recette remplace les seules sources Python
concernées et les fixtures, pas le binaire Rust. Les autres fallbacks
du harnais ou des fournisseurs n'ont pas été retirés par ces deux lots.

La reprise du choix Topic a deux témoins supplémentaires sur `99f87085`.
Après arrêt forcé, un reçu fournisseur complet donne une seule proposition
au redémarrage, sans nouveau POST. Un fragment SSE sans fin valide est
résolu comme non utilisable, sans choix ni répétition. Le rappel Memory et
les lectures Task ont des preuves PostgreSQL dans leurs domaines, mais
leur raccord dans le même tour Chat doit encore être validé sur le gel
qui les active.

Le gel versionné `62e4bcf9` contient aussi la version hôte issue des tags,
0.3.1, séparée de son empreinte source. Il la transmet au paquet Rust
sans montage ou variable de substitution. Le contrôle de publication
hors réseau vérifie ces deux valeurs, le binaire et l'absence de Python.
Les vieux gels sans version embarquée gardent leur comportement. Le
test du contrôleur vérifie qu'un changement de version crée un nouveau
gel et ne modifie pas les images construites à partir d'un gel antérieur.
La répétition depuis l'image publiée 0.2.0 confirme sur ce même paquet
versionné la convergence, les droits Document et Dataset, puis le retour
à l'ancien binaire à partir des données et fichiers originaux de test.

1. Vérifier que le registre couvre tous les modules actifs, imports différés, scripts,
   outils CLI, contributions d'installation, skills et formats historiques maintenus.
   Qualifier le nouveau format de plugins et signaler les archives incompatibles.
2. Construire une image candidate du serveur Galaris sans Python. Exercer le démarrage,
   la mise à jour, l'index documentaire, l'administration et tous les groupes de
   consommateurs concernés, avec pannes et reprise.
3. Vérifier la compatibilité du serveur Rust avec le runner Python existant. Rejouer des
   activités BPMN Python avec entrées, sorties, appels de Services soumis aux droits,
   arrêt et reprise après interruption, en conservant les reçus d'effets. Réutiliser
   la qualification sur runner réel (`make qualify-process-python`). Inventorier aussi les
   intégrations à runtime propre, dont Hermes et n8n, séparément du backend.
4. Faire une qualification combinée des changements cumulés et une répétition du retour
   arrière sur données synthétiques. Les seuls tests ciblés de chaque lot ne suffisent pas.
5. Retirer adaptateurs, descriptions et dépendances Python devenus inutiles, puis actualiser
   ADR, documentation FR/EN, cartes, installation et exploitation.

**Sortie :** backend fonctionnel sans CPython, SQLAlchemy ni Pydantic AI. Les modules actifs
et le nouveau système de plugins sont qualifiés dans cette image. La preuve inclut
l’installation, la montée de version, la préservation des données et la reprise.
Si cette preuve manque, documenter les dépendances restantes et poursuivre la migration.

## Alternative à Pydantic AI : étude du 27 octobre 2026

### Conclusion et niveau de preuve

**Rig reste un candidat à expérimenter ; un remplacement direct de Pydantic AI ne conserve
pas les garanties actuelles.** Neuf sondes exécutables ont confirmé des écarts de validation,
de retry et de reprise décrits ci-dessous. Les fonctions classiques
existent : modèles multiples, outils, historique, streaming, sorties typées et hooks.
L'intérêt supplémentaire est une machine d'exécution sérialisable que l'hôte peut piloter
par étapes. Cela rend le remplacement envisageable sans réécrire tout un SDK.
Voir l'[architecture Rig](https://rig.rs/docs/architecture) et ses
[runs persistables](https://rig.rs/docs/concepts/runs).

La recommandation est de **conserver Pydantic AI comme référence et de ne qualifier Rig
qu'avec une exigence explicite de non-régression**. Sa sélection comme candidat à une
expérience est une appréciation d'adéquation architecturale parmi
les solutions examinées, pas un classement exhaustif des frameworks Rust. Une amélioration
de qualité des réponses, de coût, de vitesse ou de fiabilité doit encore être mesurée.
Le langage ne rend pas le modèle plus compétent : changer le contexte, les schémas ou les
retries peut même dégrader ses résultats avec le même modèle et le même prompt apparent.

Références de version : le checkout verrouille `pydantic-ai` et `pydantic-ai-slim` en
**2.61.0** dans [uv.lock](../../back/uv.lock). La page des
[publications Rig](https://github.com/0xPlaygrounds/rig/releases) présente **0.45.0** comme
dernière version publiée hors préversion, et **0.46.0-rc.1** comme préversion.
L'[API publiée](https://docs.rs/rig/latest/rig/) confirme la façade 0.45.0. Les sondes utilisent
les crates publiées `rig-agent` et `rig-core` **0.45.0**, compilées avec Rust **1.97.1** ;
les fichiers critiques examinés correspondent à la révision
[`98ed06d7f1c911e6e4c7fdb5d690093bc964c514`](https://github.com/0xPlaygrounds/rig/tree/98ed06d7f1c911e6e4c7fdb5d690093bc964c514).
Les guides web évoluent indépendamment
et contiennent encore des exemples 0.44.0 : relever les signatures, features, dépendances
et formats sur la version figée avant tout prototype, sans copier les exemples tels quels.

### Ce que Galaris devrait effectivement remplacer

La dépendance actuelle comprend plusieurs couches, avec des difficultés différentes.
Les surfaces ci-dessous sont constatées dans le code ; cet échantillonnage ne clôt pas
l'inventaire exhaustif de R01.

| Couche | Usage actuel et source | Travail de remplacement |
|---|---|---|
| Boucle d'agent | `PydanticAgent`, hooks, `ToolSearch`, `ProcessHistory`, token d'annulation dans [runtime.py](../../back/app/harness/runtime.py). | Piloter modèles/outils, conserver gardes, budgets, compaction, interruption et sortie unique. Difficulté élevée, mais frontière `AgentDriver` déjà présente. |
| Validation et inférence structurée | `PromptedOutput`, `ModelRetry`, validateurs et contexte durable dans [structured_service.py](../../back/app/llm/structured_service.py) et [output_registry.py](../../back/app/llm/output_registry.py). | Reproduire modes tool/prompted, validation métier et feedback borné. Désérialiser un JSON dans une struct ne suffit pas. |
| Protocoles et profils fournisseurs | Construction Chat/Responses, profils et paramètres dans [pydantic_ai_utils.py](../../back/app/llm/pydantic_ai_utils.py), [protocol_inference.py](../../back/app/llm/protocol_inference.py), [provider_facade.py](../../back/app/llm/provider_facade.py) et les bridges. | Qualifier les requêtes réellement envoyées, authentification, raisonnement, refus, sorties incomplètes, coûts et annulation, pour chaque capacité et route. Risque transversal très élevé. |
| Historique et reprise | Messages SDK, `DeferredToolResults`, identités et versions 1 à 5 dans [checkpoint.py](../../back/app/harness/checkpoint.py). | Conserver l'existant, les parties opaques et les arguments approuvés ; rattacher les reçus au bon tour. Conversion à perte interdite. |
| Compétences et découverte | Capabilities chargées à la demande ou eager dans [skills.py](../../back/app/harness/skills.py), outils MCP filtrés dans le runtime. | Préserver instructions, catalogue autorisé, chargement et révocation. Une liste dynamique d'outils ne démontre pas cette sémantique. |

En revanche, Galaris possède déjà les contrats de driver, les droits, les tâches, les leases,
les décisions de routage et les journaux durables. Ces responsabilités restent dans leurs
domaines ; les fonctionnalités « multi-agent », « mémoire » ou « workflows » d'un framework
ne justifient pas de remplacer `app.task`, `app.memory` ou `app.process`.

Deux dépendances restent séparées : Pydantic validation des API/modèles n'est pas Pydantic AI ;
Monty n'est pas la boucle d'agent. Le [projet Monty](https://github.com/pydantic/monty) est
déjà écrit en Rust et sa [documentation Rust](https://pydantic.dev/docs/monty/quickstart/rust/)
décrit interpréteur et pool de workers. Le checkout l'utilise notamment pour
les computations Process. Étudier la conservation de ce moteur et le remplacement de son
binding hôte avant d'envisager un autre sandbox ; son intégration et ses limites doivent
être qualifiées séparément. Ne pas assimiler exécution de code Python dans ce sandbox et
dépendance du backend à CPython.

### Fournisseurs : partage réel entre Galaris et le SDK

La compatibilité fournisseur n'appartient pas entièrement à Pydantic AI. Le trajet actuel
compose construction SDK et adaptations Galaris :

```text
Agent / appel structuré
  -> modèle Pydantic AI : historique, schéma, construction et décodage
  -> transport interne Galaris
  -> gateway : droits, capacité, politique de paramètres, admission et comptabilité
  -> transport du bridge : authentification et protocole de l'endpoint
  -> fournisseur
```

| Responsabilité constatée | Propriétaire actuel | Conséquence pour Rust |
|---|---|---|
| Choix des paramètres, alias des plafonds, effort et protections des champs fonctionnels | [request_parameters.py](../../back/app/llm/request_parameters.py), appliqué par [proxy_service.py](../../back/app/llm/proxy_service.py). | Réutiliser ces règles et leur corpus ; ne pas les remplacer par les réglages par défaut de Rig. |
| Capacités sur lesquelles ces politiques sont fondées | Bridges, par exemple [OpenAI](../../back/bridge/openai/parameters.py) et [DeepSeek](../../back/bridge/deepseek/parameters.py), qui interrogent les profils Pydantic AI. | Le code d'adaptation est Galaris, mais sa source de capacités reste partiellement SDK. Ne pas supprimer ces imports sans une source qualifiée équivalente. |
| Négociation après rejet explicite d'un paramètre facultatif | `_send_best_effort` dans le proxy ; conservation des budgets/outils/schémas, retrait borné, aucun retry sur flux partiellement reçu. | Conserver la négociation existante ; ne pas ajouter une autre couche de retry payant. |
| Authentification, renouvellement et adaptation d'endpoint | Contrats de `provider_facade.py`, bridges et [transport Codex](../../back/bridge/openai/codex.py). | Garder leur propriétaire, avec le même endpoint et les mêmes droits pendant la comparaison. |
| Complétion des arguments fragmentés Responses | [responses_stream.py](../../back/app/llm/responses_stream.py), appelé par le proxy avant lecture SDK. | Réutiliser cette garantie ; un candidat doit refuser un suffixe terminal contradictoire avant effet. |
| Mappage des messages, schémas, parties natives et lecture des réponses | Modèles Pydantic AI reliés par [pydantic_ai_utils.py](../../back/app/llm/pydantic_ai_utils.py) et `protocol_inference.py`. | C'est cette couche SDK qu'un remplacement doit reproduire, même si le gateway reste inchangé. |

L'ADR 0095 ne transfère donc pas toute la compatibilité au SDK. Elle retire la copie locale
du constructeur/décodeur, tout en conservant le gateway et les bridges. Le test actuel
`test_sdk_inference_composes_with_provider_contract` vérifie justement cette composition.
Un essai Rig doit l'emprunter : remplacer uniquement le client et comparer son comportement
après les mêmes adaptations Galaris, avant d'élargir la migration.

### Options réellement différentes

| Option | Ce qu'elle apporte | Coût ou limite pour Galaris | Position proposée |
|---|---|---|---|
| Rust + Pydantic AI conservé | Migration des règles/runtime sans abandonner les adaptateurs et formats SDK actuels. | Deux runtimes et leur pont ; Python reste nécessaire. | Référence de comparaison pendant la transition. |
| Rig + adaptateur Galaris | SDK fournisseurs et composants agentiques réutilisables, avec possibilité de piloter l'état par étapes. | Adaptation des contrats durables, profils et historique ; suivi des évolutions de dépendance. | Premier candidat sondé ; à comparer aux autres frameworks ci-dessous. |
| `rust-genai` + boucle Galaris | Client Rust multi-fournisseur, protocoles natifs, outils et streaming. | La bibliothèque se présente comme client ; la boucle, la reprise, les approbations et leurs politiques resteraient à posséder. | Candidat de comparaison si la couche fournisseurs de Rig échoue sur une route importante. |
| Distri | Framework Rust avec agents, skills, outils MCP et orchestration. | Recouvrement plus large avec Galaris ; extraire une simple couche SDK demande une étude spécifique. | Veille, sans l'adopter comme nouveau socle d'orchestration. |
| SDK propres à chaque fournisseur ou HTTP direct | Maîtrise du protocole et des fonctionnalités spécifiques. | Maintenir encodeurs, streaming, profils et compatibilités par fournisseur recrée le coût que l'ADR 0095 cherchait à retirer. | Adaptateur ciblé si nécessaire ; pas de SDK multi-fournisseur maison par défaut. |

Sources primaires pour les deux autres bibliothèques examinées :
[rust-genai](https://github.com/jeremychone/rust-genai) documente son rôle de client et
les réglages d'endpoint/authentification ; [Distri](https://github.com/distrihub/distri)
décrit sa propre orchestration et distingue les licences des composants communs et serveur.
Cette comparaison porte sur l'intégration au dépôt, pas sur leur valeur pour une application neuve.

### Autres frameworks Rust : élargissement de la sélection

La première étude était trop centrée sur Rig. Il existe d'autres frameworks agentiques
Rust, distincts des simples clients de modèles. La revue documentaire du 27 octobre élargit
la sélection ; seuls les neuf comportements Rig décrits plus bas ont été testés localement.
Les fonctionnalités des autres projets sont ici déclarées par leurs sources primaires,
sans preuve d'équivalence, de meilleure qualité ou de maturité suffisante pour Galaris.

| Framework | Périmètre documenté | Intérêt et vérification prioritaire pour Galaris |
|---|---|---|
| [ADK-Rust](https://github.com/zavora-ai/adk-rust/blob/v2.3.0/README.md) | Agents, outils, modèles multiples, sessions, callbacks, graphes avec checkpoints/approbations et voix temps réel. | Candidat à examiner pour la couverture des contrats et la reprise. Vérifier les capacités de la version publiée, l'exécution des validateurs et le feedback des erreurs, sans remplacer les domaines Task/Process de Galaris. |
| [AutoAgents](https://github.com/liquidos-ai/AutoAgents) | Exécuteurs Basic/ReAct, outils et sorties structurées, streaming, mémoire, hooks, orchestration par acteurs et outils WASM ; bindings Python. | Candidat pour une boucle agentique native et une transition Python/Rust. Vérifier validation locale, correction après erreur, états durables, annulation et coût ; les capacités diffèrent selon le fournisseur. |
| [Swiftide](https://github.com/bosun-ai/swiftide/blob/master/README.md) | Harnais agentique, historique, hooks, MCP, approbation humaine, suspension/reprise, graphes typés et pipelines RAG. | Candidat pour des composants adaptables à un hôte Galaris. Vérifier le contrat exact de validation/reprise et la frontière du contexte/exécuteur d'outils. Le projet annonce explicitement des API encore pré-1.0. |
| [Distri](https://github.com/distrihub/distri) | Framework agents/skills/outils/MCP avec son serveur et son orchestration. | Garder dans l'inventaire ; examiner l'extraction des composants sans créer un second propriétaire des tâches, des droits ou des sessions. |
| [LangChain Rust](https://github.com/Abraxas-365/langchain-rust) | Implémentation Rust de l'approche LangChain. | Alternative existante, sans priorité proposée compte tenu du retour utilisateur sur la migration passée. Ce retour Python ne démontre pas à lui seul la qualité de cette implémentation Rust. |

Les API publiées consultées affichent [ADK-Rust 2.3.0](https://docs.rs/adk-rust/2.3.0/adk_rust/),
[AutoAgents 0.4.0](https://docs.rs/autoagents/0.4.0/autoagents/) et
[Swiftide 0.33.0](https://docs.rs/swiftide/0.33.0/swiftide/). Le dépôt courant d'ADK-Rust
annonce déjà une 3.0 candidate non publiée : ne pas attribuer ses nouvelles garanties à la
2.3.0 sans vérification. Un numéro majeur, un nombre de téléchargements ou l'appellation
« production-ready » ne suffit pas à classer la maturité ou la qualité.

[Kalosm](https://github.com/floneum/kalosm) reste une piste distincte pour les modèles locaux,
les médias et la génération contrainte ; son périmètre documenté ne constitue pas une
preuve de remplacement de l'orchestration actuelle. `rust-genai` reste un client à combiner
avec une boucle possédée par Galaris, et non un framework agentique équivalent.

**Sélection proposée, sans vainqueur : Rig, ADK-Rust, AutoAgents et Swiftide.** Examiner
d'abord ADK-Rust sur la validation, le feedback d'erreur et la reprise, puis les contrats
d'AutoAgents et Swiftide, chaque fois sur une version publiée figée. Cette priorité est
un ordre d'investigation, pas un classement de maturité ou de qualité. Ensuite,
adapter les mêmes sondes de validation, feedback, effets et reprise. Comparer l'effort
d'intégration avant de retenir les candidats d'une campagne LLM réelle. Ne pas intégrer
quatre moteurs au produit et ne pas déduire qu'un framework plus large produit de meilleures
réponses. La référence reste Pydantic AI ; l'exigence de non-régression s'applique à tous.

### Rig face aux garanties utiles de Pydantic AI

« Documenté » signifie que l'amorce existe chez Rig, **aucune ligne n'est encore qualifiée
dans Galaris**. L'absence de preuve n'affirme pas qu'une fonctionnalité est impossible.

| Garantie | Point d'appui Rig documenté | Écart ou preuve Galaris nécessaire |
|---|---|---|
| Appel multi-fournisseur | Clients, modèles et transports remplaçables. | Même route, modèle/effort et restrictions ; pas seulement une réponse texte. Ne pas supposer que tous les endpoints compatibles OpenAI ont le même profil. |
| Résultat structuré | `Extractor` et `prompt_typed`, schémas et désérialisation. | Règles Pydantic et validateurs métier, différence absent/null, unions, champs supplémentaires, formats et modes sans outils. |
| Streaming | Événements texte, raisonnement, arguments, résultats d'outils et appels de modèle. | Projection `AgentEvent`, clôture normale, erreur après fragments, contenu provisoire rejeté et absence d'effet sur arguments partiels. |
| Outils et approbation | Hooks avant dispatch ; `AgentRun` peut conserver les appels en attente. | Autorisation durable Galaris, revalidation après accord, arguments inchangés et révocation. L'exemple d'accord en mémoire n'est pas suffisant. |
| Reprise | État sérialisable pilotable par étapes. | Journal avant effet et reçu après effet, leases, crash aux frontières et issue inconnue. Un snapshot ne prouve pas la non-répétition d'un effet. |
| Retry et erreurs | Hooks de retour au modèle, erreurs typées, retries d'extraction. | Budgets séparés outils/sortie, restitution des erreurs et attribution de tous les appels. Le guide des hooks demande un compteur propre pour les retries de réponse. |
| Compétences et grand catalogue | Outils dynamiques et modification de requête par hooks ; intégration MCP. | Reproduire chargement différé/eager et recherche autorisée, sans injecter tous les schémas à chaque tour. Pas d'équivalence établie avec les capabilities actuelles. |
| Historique et médias | Messages, historique et capacités média selon les fournisseurs. | Signatures de raisonnement, blocs opaques, compaction native, pièces jointes seules, références URI et voix interrompue. TTS/STT n'est pas une preuve de parité de la voix temps réel. |
| Tests et supervision | Modèles scriptés, erreurs/fragments simulés, inspection des requêtes ; spans via `tracing`. | Réemployer corpus synthétiques et garanties existantes, corrélation entre runtimes et comptabilité persistée. Une trace ne remplace pas `LLMCall`. |

Sources des capacités : [clients](https://rig.rs/docs/concepts/provider_clients),
[sorties structurées](https://rig.rs/docs/concepts/extractors),
[streaming](https://rig.rs/docs/concepts/streaming), [hooks](https://rig.rs/docs/concepts/hooks),
[MCP](https://rig.rs/docs/integrations/model_context_protocol),
[tests](https://rig.rs/docs/concepts/testing), [médias](https://rig.rs/docs/concepts/media_generation)
et [télémétrie](https://rig.rs/docs/concepts/observability).
Pour la référence Python, voir les [validateurs de sortie](https://github.com/pydantic/pydantic-ai/blob/main/docs/output.md)
et les [budgets de retry](https://github.com/pydantic/pydantic-ai/blob/main/docs/retries.md) ;
les comportements du checkout et de sa version verrouillée restent à relever par les tests.

### Maturité de Rig : constats sur le code et neuf sondes exécutées

La maturité ne se déduit ni du nombre de fournisseurs ni du langage. Le retour utilisateur
sur de meilleurs résultats après LangChain → Pydantic AI fixe une exigence de conservation
de la réussite métier ; il ne constitue pas une mesure comparative avec Rig.

**Indices positifs :** les sources de la révision examinée contiennent des tests de
streaming, de protocoles fournisseurs enregistrés, d'annulation, d'identifiants réutilisés
et de reprise. Les checks GitHub de cette révision indiquent notamment des succès pour les
tests, doctests, conformance et dépendances minimales ; cela atteste ces exécutions upstream,
pas leur adéquation à Galaris. Voir la [CI de la révision](https://github.com/0xPlaygrounds/rig/actions?query=98ed06d)
et sa [définition](https://github.com/0xPlaygrounds/rig/blob/98ed06d/.github/workflows/ci.yaml).

**Stabilité à qualifier :** le [changelog figé](https://github.com/0xPlaygrounds/rig/blob/98ed06d/CHANGELOG.md)
décrit des changements incompatibles des messages, hooks et reprises en 0.43, 0.44 et 0.45,
ainsi qu'une correction de la reprise des étapes en vol dans la dernière version. C'est
une activité de maintenance réelle, avec un coût d'adaptation encore élevé. Un correctif
récent n'est pas une preuve de défaut toujours présent. Le guide web de reprise annonce
encore `RUN_FORMAT=2`, alors que le code testé lit/écrit **5** : la source figée est impérative.

Neuf sondes entièrement synthétiques ont été exécutées contre les crates publiées, sans
réseau à l'exécution finale, sans clés et sans modèle réel. **9/9 réussissent leurs assertions ;
plusieurs assertions démontrent un écart, ce résultat n'est pas un certificat de conformité.**
Le code, le verrou et le résultat local sont conservés sous
`artifacts/rust-migration/2026-10-27/`, hors fichiers versionnés.

| Sonde | Résultat observé | Interprétation pour Galaris |
|---|---|---|
| Schéma avec `minLength=3`, outil `submit` renvoyant `"x"` | L'Extractor accepte `"x"` avec le type `String`, bien que le schéma expose la contrainte. | Schéma annoncé et désérialisation ne valent pas validation locale complète. Une désérialisation personnalisée peut refuser la valeur, mais doit être implémentée et qualifiée. |
| Réponse de mauvais type, puis réponse valide | Le retry typé renvoie le même historique, sans feedback de validation ajouté. | Écart avec la correction guidée actuelle ; la réussite avec réponse scriptée valide ne prouve aucune capacité de réparation du modèle. |
| Outil compteur, réponse finale invalide, retry puis réponse valide | Le compteur passe à **2** : le run recommence et exécute l'outil deux fois. Les messages et `completion_calls` retournés décrivent seulement la tentative acceptée ; le code conserve toutefois l'usage agrégé des tentatives. | Ne pas employer ces retries tels quels avec des effets ; garder aussi les appels et traces des tentatives rejetées dans le journal Galaris. |
| Appel modèle en attente sauvegardé puis restauré | `CallModel` est réémis avec le même numéro de tour. | L'hôte doit rattacher l'inférence durable et contrôler les réponses tardives, le budget et les coûts. |
| Snapshot outil avant effet, crash après effet sans acquittement | Le même appel est réémis ; un hôte naïf fait passer le compteur d'effets à **2**. | La sûreté dépend du journal externe et de la réconciliation. Ce n'est pas un bug propre à Rig : un snapshot seul ne résout pas cette fenêtre. |
| Appel acquitté, puis sauvegarde et restauration | Le run demande le modèle suivant, sans réémettre cet outil. | Protection utile après acquittement sauvegardé ; ne couvre pas le crash précédent. |
| Réponse d'un ancien tour avec identifiant fournisseur réutilisé | Réponse ancienne refusée ; réponse du tour courant acceptée. | Protection présente contre ce mélange de tours, à préserver dans l'adaptateur. |
| Réponse provenant d'un autre run avec mêmes tour, position et identifiant fournisseur | Acceptée si l'hôte la donne au mauvais run. | La corrélation Rig est locale au run ; l'hôte doit imposer identité d'opération, autorité et isolation des files. Ce n'est pas une frontière d'autorisation. |
| Chargement du format précédent | Refus explicite. | Bonne détection ; drainage, lecteur ancien ou migration nécessaires lors d'un changement de format. |

Sources vérifiées : [sorties typées](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-agent/src/agent/typed.rs),
[Extractor](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-agent/src/extractor.rs),
[contrôle partiel du schéma](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-core/src/structured_output.rs),
[état et réémission](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-agent/src/run/mod.rs)
et [tests de reprise upstream](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-agent/src/run/tests.rs).
Ces différences sont des politiques et responsabilités d'intégration ; elles ne permettent
pas de déclarer Rig inutilisable. Elles interdisent de le présenter comme un remplacement
équivalent sans travail supplémentaire. Aucun résultat comparatif de qualité LLM n'est acquis.

### Architecture candidate : réutiliser Rig et garder les effets dans leurs domaines

```text
app.agent : contrat AgentDriver et sélection d'un seul moteur
    |
adaptateur du harnais Rust : événements, contexte, arrêt et checkpoint versionné
    |
état agentique Rig piloté par un hôte Galaris
    |-- demande de modèle -> app.llm -> adaptateur fournisseur -> transport autorisé
    |-- demande d'outil  -> app.services -> droits, autorisation, effet et reçu
    `-- état à sauver   -> propriétaire durable actuel -> PostgreSQL
```

Ce dessin est une proposition, pas un nouveau contrat public accepté. Les flèches traversent
PyO3 pour les domaines encore Python ; elles deviennent natives au fil de leur migration.
Le même principe peut être éprouvé dans un worker isolé si la durée de vie du pont devient
le problème dominant, mais cela ajoute protocole et déploiement : aucune nouvelle séparation
en service n'est requise à ce stade.

1. **Une seule boucle.** Choisir soit `AgentRunner` de Rig entouré de hooks, soit l'état
   `AgentRun` piloté par l'hôte. Pour Galaris, étudier d'abord le pilotage par étapes qui
   expose les points de persistance. Ne pas faire tourner simultanément cette boucle et
   celle de Pydantic AI ; R08 peut utiliser le SDK Python pour une inférence élémentaire.
2. **Un seul chemin d'inférence.** Le candidat passe par `app.llm`, avec autorité, échéance,
   admission, corrélation et coût par appel physique. Étudier le transport injectable Rig
   dans cette frontière. Appeler aujourd'hui une route Galaris qui utilise encore
   `protocol_inference.py` démontre l'intégration, pas la suppression de Pydantic AI.
   Un client Rig qui appelle directement Internet contournerait ces garanties.
3. **Des outils soumis au domaine.** Les appels natifs et MCP restent filtrés et exécutés
   par leurs façades ; l'intégration MCP de Rig est un moyen de transport éventuel.
   Elle ne doit pas devenir un deuxième catalogue de droits ni réexécuter les appels
   persistés automatiquement. Les lectures sûres peuvent être concurrentes ; les mutations
   exclusives conservent leur barrière. L'hôte contrôle la planification du lot.
4. **Un contexte explicite.** Autorité de run, agent, demandeur, échéance et jeton d'arrêt
   traversent la frontière comme données typées. Conserver l'injection de dépendances
   nécessaires sans envoyer de session SQLAlchemy ou de secret dans l'état sérialisé.
5. **Des données portables sans perdre le contenu natif.** Définir une enveloppe versionnée
   pour ordre des messages, appels/résultats, références média et blocs fournisseur opaques.
   Ne pas imposer le plus petit format commun texte/rôle. Les lecteurs historiques restent
   disponibles tant qu'un run ou une conversation en dépend.

Rig ne doit pas forcer le stockage Galaris à épouser ses structs internes. Son guide de reprise
demande de reprendre un état avec la même version Rig ; prévoir version de moteur et lecteur
compatibles, drainage ou migration explicitement qualifiée. Une mise à jour Cargo peut donc
avoir un coût opérationnel même si le code appelant compile.

Le [guide d'erreurs Rig](https://rig.rs/docs/concepts/error_handling) distingue les retries
de requête et les corrections de contenu ; il précise qu'un retry du prompt complet
redémarre le run, y compris ses outils. Cet exemple générique ne convient pas aux effets
durables Galaris. Réessayer seulement l'étape admissible sous l'autorité de son propriétaire,
avec les reçus acquis conservés et chaque appel physique compté. Désactiver ou intégrer
les retries implicites de chaque couche pour éviter multiplication des appels et des coûts.

### Les trois difficultés à résoudre avant de parler d'équivalence

**Validation :** `serde` lit/écrit des valeurs ; `schemars` décrit un schéma. Cela ne remplace
pas automatiquement les coercitions, contraintes, validateurs avec contexte et règles métier
Python. Les schémas d'outils MCP sont aussi dynamiques, ils ne deviennent pas tous des structs
compilées. Évaluer un validateur tel que [jsonschema](https://docs.rs/jsonschema/latest/jsonschema/)
pour ces schémas, avec draft, formats, nombres et résolution de références explicités ;
conserver des validateurs métier séparés et un feedback au modèle sous budget. La crate
documente des différences de conformité selon les drafts et des formats à activer :
l'étiquette « JSON Schema » ne garantit pas la parité avec le contrat courant.

**Providers :** conserver le partage de responsabilités décrit plus haut ; ne pas transformer
tous les appels en Chat compatible OpenAI pour faciliter
la migration. Raisonner par route et capacité : Chat, Responses, routage, authentification
avec renouvellement, raisonnement opaque, outils, cache, comptage et refus/incomplet.
L'ADR 0095 confie construction et décodage au SDK, en complément des adaptations Galaris.
Si Rig impose de recopier des
tables locales par famille/version de modèle pour retrouver les garanties, le coût évité
revient dans Galaris : contribuer upstream ou conserver Python est préférable à une parité
apparente. Les capacités officiellement documentées ne qualifient pas nos bridges spécifiques.

**Reprise :** conserver un checkpoint n'est pas savoir si un effet a eu lieu. Pour une écriture,
le moteur sauvegarde l'intention avant départ, puis le reçu après effet. Un crash entre les
deux exige la réconciliation du domaine, pas un nouvel appel aveugle. La clé d'appel tient
compte du tour et de la réponse : les fournisseurs peuvent réutiliser un identifiant d'outil.
Les tests actuels couvrent déjà ces cas, les résultats parallèles, les erreurs acquittées
et les arguments différés ; ils constituent les premiers scénarios à adapter.

### Reprise : protocole d'hôte à qualifier, au-delà de la sérialisation

Le code Rig précise qu'un appel modèle réémis porte le même tour, que ses réémissions
ne consomment pas de tour supplémentaire et qu'une réponse tardive de l'appel précédent
n'est pas distinguable par cet état seul. Les appels n'ayant pas atteint l'enregistrement
du résultat peuvent aussi manquer à l'usage Rig. `max_turns` ne remplace donc ni le budget
d'inférence ni la corrélation de Galaris.

| Point d'interruption | Reprise exigée du candidat Galaris |
|---|---|
| Modèle demandé, inférence déjà admise ou en vol | Rattacher l'identité durable existante et relire son journal ; ne pas créer une seconde inférence parce que Rig réémet `CallModel`. Toute nouvelle tentative suit le contrat LLM existant et conserve son coût. |
| Approbation en attente | Garder outil, arguments exacts et identité d'autorisation ; aucun effet avant décision durable. Au départ, revalider droits, portée et lease courants. |
| Intention d'outil sauvegardée, effet non commencé | Vérifier que le journal autorise encore le départ avant exécution ; le simple état `Execute` de Rig n'est pas une autorisation. |
| Effet possible, reçu absent | Réconcilier dans le domaine propriétaire. Réexécution limitée aux garanties de lecture/idempotence déjà déclarées ; sinon issue inconnue bloquante. |
| Reçu présent, réponse outil absente de l'état Rig | Réinjecter le résultat acquis sans réexécuter l'effet, puis sauvegarder l'avancement. |
| Ancienne autorité ou réponse tardive | Refuser son application au run courant ; conserver une preuve tardive via la réconciliation propriétaire sans réautoriser l'ancien worker. |
| Résultat terminal acquis, fermeture du stream retardée | Respecter la validation commune du driver et la fermeture bornée ; aucun deuxième succès ni événement post-terminal. |

Enveloppe d'hôte à concevoir : identité du run et de l'inférence/effet durable, génération
d'autorité, moteur/version, tour, position, identifiant fournisseur, empreinte des arguments
et révision du checkpoint. Les identités de tour de Rig complètent cette enveloppe sans
la remplacer. Les écritures qui appartiennent à une même transaction restent atomiques ;
un effet distant et son reçu ne sont pas rendus atomiques par PyO3 ou une struct Rust.

Les sondes sur le crash avant acquittement et sur les deux runs démontrent pourquoi ces
gardes sont nécessaires. Le protocole n'a pas été implémenté ni éprouvé sur deux workers,
sur des leases PostgreSQL ou sous arrêt brutal du backend Rust. Ces preuves restent des
conditions bloquantes de R08/R10.

### Non-régression : comportement, réussite métier et décision de bascule

La demande est **aucune régression**. Le plan n'autorise ni baisse de qualité compensée par
un gain de mémoire, ni retrait discret d'une fonctionnalité. Un écart volontaire devient
une décision produit séparée. Une campagne finie ne démontre pas l'absence de tout défaut ;
un résultat inconclusif ne permet pas la bascule.

1. **Référence actuelle vérifiée.** Les suites existantes de paramètres fournisseurs,
   d'inférence structurée, de checkpoints et d'annulation ont été exécutées : **1 032 tests
   réussis**, avec huit avertissements de dépréciation. Elles vérifient le backend actuel,
   pas Rig. Le scénario structuré `count=0 → 2 → 3` conserve le feedback métier, les trois
   appels et leur coût ; ce comportement devient une exigence du candidat.
2. **Conformité déterministe avant qualité.** Fournir les mêmes réponses externes scriptées
   aux deux moteurs, avec vrais validateurs, journaux et droits. Comparer acceptation et
   rejet, coercitions utiles, valeurs absentes/nulles, aliases, unions, nombres, contexte
   métier, arguments d'outils et erreurs. Une validation plus stricte qui rejette un ancien
   cas accepté peut aussi être une régression. Aucune sortie structurée invalide ni effet
   non autorisé, doublé ou attribué à un autre run n'est admissible.
3. **Réparation guidée à restaurer.** Une erreur doit revenir au modèle avec son contexte
   et son budget, sans redémarrer les effets acquis. Les hooks de Rig offrent des points
   d'extension ; l'équivalence de ces politiques n'est pas implémentée. Ne pas confondre
   `TypedRun.retries(n)` et ce contrat de correction.
4. **Campagne de qualité appariée.** Réutiliser le Lab et les cas synthétiques conversation,
   Dispatcher/Planner, Goal, outils, recherche, documents, médias et refus. Figer modèle,
   endpoint, effort, paramètres, capacités, données et budgets, puis alterner l'ordre des
   essais et répéter. Garder une réserve de cas indépendante pour éviter de qualifier les
   seuls exemples ayant servi à adapter le candidat.
5. **Résultats à examiner par famille.** Vérifier les effets et le livrable réel, les faux
   succès, omissions, capacité à corriger un outil, appels inutiles et coût par réussite.
   Conserver les paires où Pydantic AI réussit et Rig échoue ; une moyenne globale ou un
   juge LLM unique ne peut pas masquer ces pertes. Relecture à l'aveugle des sorties et
   désaccords, en séparant variation du candidat et variation du juge.
6. **Décision explicite sur les preuves.** Figer avant campagne un effectif et une analyse
   appariée adaptés aux écarts à détecter ; documenter l'incertitude et les cas discordants.
   Aucune marge de baisse de qualité n'est accordée par ce plan. Zéro nouvelle régression
   connue dans le corpus et absence de dégradation étayée sont nécessaires ; une absence de
   différence statistiquement détectée n'est pas une preuve d'équivalence. Tant que les
   conditions ne sont pas remplies, conserver Pydantic AI.

Les comparaisons réelles et les parcours assemblés du candidat restent à réaliser. Les
sondes hors réseau ne mesurent ni l'intelligence des agents ni la fidélité d'un fournisseur
réel. Le [plan Lab](lab-evaluation-mecanismes-ia.md) conserve les limites de comparabilité
et de jugement ; aucun benchmark upstream ne remplace cette qualification Galaris.

### Expériences R01 à plus forte valeur de décision

Ces expériences restent à réaliser dans un environnement Docker isolé après qualification
de l'outillage R02/R06 nécessaire ; on peut préparer leur corpus dès R01. Elles n'autorisent
ni bascule du harnais actuel ni campagne fournisseur payante.

| Étape | Expérience bornée | Preuve et conséquence attendues |
|---|---|---|
| R01-a — requêtes et validation | Figer Pydantic AI 2.61.0 et une version Rig ; utiliser vrais encodeurs/décodeurs avec transport externe simulé. Comparer Chat et Responses, noms de modèle opaques, effort retiré, outil, sortie structurée, 429, refus et flux tronqué. | Produire les différences sémantiques de requêtes/résultats et le nombre d'appels ; une bibliothèque qui répond « bonjour » ne passe pas cette porte. Conserver la route Python si un profil critique manque. |
| R01-b — effet et accord | Même scénario synthétique : lecture, écriture soumise à accord, refus/révocation, redémarrage après effet avant reçu, identifiants réutilisés. Vrais journaux et transactions Galaris, seule frontière externe remplacée. | Zéro écriture non autorisée ou doublée ; arguments exacts à la reprise, issue incertaine bloquée. Choisir pilotage par étapes ou runner sur cette preuve. |
| R01-c — contexte historique | Corpus de checkpoints versions 1 à 5, raisonnement signé synthétique, média seul, compaction et compétence eager/différée. Réouvrir conversation et run avec contexte/droits modifiés. | Chaque élément est conservé, transformé sans perte démontrée ou explicitement non reprenable ; aucun effacement silencieux. Mesurer la nécessité de conserver les lecteurs Python. |
| R01-d — parcours et coût total | Relier le candidat au testkit de driver, puis Task, texte et consommateurs structurés ; étendre ensuite à Goal, Process, Lab et voix. Comparaison scriptée puis campagne réelle distincte. | Vérifier succès métier et droits avant CPU/RSS, p95 et coût par réussite. Publier la couverture restante et l'effort d'adaptation. Déterminer quels parcours peuvent passer au pilote hybride. |

Le premier essai R01-a reprend deux cas de la [matrice fournisseurs](../../back/tests/test_provider_parameters.py).
Sur DeepSeek V4, vérifier que le raisonnement reste actif et que la requête respecte
les restrictions de choix d'outil. Sur Codex Responses, vérifier la requête réellement
envoyée et la lecture du flux SSE. Dans les deux cas, soumettre la même sortie
structurée invalide puis corrigée et comparer le résultat, le nombre d'appels et les
écarts de requête avec la référence Python. Le serveur fournisseur simulé et les
réponses sont partagés entre les deux implémentations.

`make qualify-rust-providers` produit quatre échanges synthétiques par route avec
Pydantic AI et les rejoue avec Rig 0.45.0 dans un conteneur sans réseau. Les cas couvrent
une sortie corrigée après validation, un HTTP 429 avec `Retry-After` et `X-Request-Id`,
une fin signalée `content_filter` et une coupure du flux après réception des arguments
complets de l'outil mais avant sa terminaison. Le rapport JSON expose les requêtes, les
champs qui diffèrent, la comparaison des résultats ou erreurs et le nombre d'appels.
La commande établit le rapport même lorsque les encodages divergent. Elle échoue si
un résultat, une erreur attendue ou le nombre d'appels diffère.
Un résultat identique sur des réponses rejouées couvre le décodage et le retry de ce cas.
Le comportement du fournisseur face aux écarts d'encodage reste à qualifier.

Le premier replay obtient le même résultat en deux appels sur chaque route. Le candidat
déclare l'outil de sortie et rattache le retour de validation à l'identifiant d'appel
d'origine. DeepSeek reçoit `thinking=enabled`, `reasoning_effort=high` et `tool_choice=auto`.
Codex conserve `stream=true`, `store=false` et le choix d'outil obligatoire, mais Rig
ajoute une instruction système par défaut et omet `reasoning.context` et
`reasoning.summary`. Les schémas et les messages de correction diffèrent aussi sur les
deux routes. Ces écarts restent à qualifier avant d'utiliser les appels natifs Rust
dans un run Galaris.

Sur les deux routes simulées, chaque erreur interrompt l'inférence au premier appel.
Rust conserve le statut 429, le délai de 17 secondes et l'identifiant de requête.
La terminaison `content_filter` est signalée comme un refus et le flux privé de son
événement terminal est signalé comme tronqué. Un appel d'outil complet reçu dans ce
flux tronqué ne produit aucun résultat structuré.

Le premier passage R01-b/R01-c part d'un checkpoint produit par Python. Il vérifie
la reprise d'une approbation, le refus si les droits ont changé et la réutilisation
d'un reçu déjà enregistré sans répéter l'effet. Conserver les identifiants d'appel
et de réponse ainsi que le raisonnement opaque dans l'historique repris.

`make qualify-rust-checkpoints` exerce le lecteur [`galaris-checkpoint`](../../back/app/harness/checkpoint/src/lib.rs).
Le harnais Python écrit le checkpoint courant de la Task et son archive de tentative dans
PostgreSQL par la façade normale. Rust lit le format interne v5, conserve l'historique et
relie chaque reçu à sa réponse d'origine, y compris quand deux tours réutilisent le même
identifiant d'appel. Pour une opération en attente, il rend l'identifiant d'autorisation
et les arguments exacts à revalider. Le serveur Galaris conserve le contrôle du bail et
des droits. Le lecteur couvre les écritures acquittées et les attentes d'autorisation de
ce format. Les versions précédentes et la réconciliation des autres états demandent
leurs propres preuves.

Réutiliser notamment `test_checkpoint.py` (effets, identités et concurrence),
`test_runtime_cancellation.py` (reprise d'accord et interruption),
`test_structured_service.py` (modes et coût) et `test_driver_testkit.py` (contrat de stream).
Les suites checkpoint/annulation et l'intégration structurée ont été exécutées sur le
backend actuel ; le testkit de driver reste ici un point d'appui inspecté. Aucun de ces
résultats ne qualifie un driver Rig intégré.
À chaque nouvelle capacité, compléter la matrice ci-dessous et le registre des consommateurs.

### Peut-on faire aussi bien, voire mieux ?

| Axe | Conclusion raisonnable aujourd'hui | Condition pour revendiquer un progrès |
|---|---|---|
| Capacités d'un agent classique | Rig couvre les briques usuelles ; alternative crédible. | Qualification des capacités Galaris réellement utilisées, sans perte masquée. |
| Qualité des réponses et réussite | Aucun avantage du langage établi ; contexte et protocole peuvent changer le résultat. | Campagne appariée, même modèle, paramètres, budgets et cas, avec effets vérifiés. |
| Concurrence et ressources | Possibilité de mieux contrôler état, propriété des données et allocations côté Rust. | Mesures bout en bout, pont compris, saturation et endurance ; les races DB restent à traiter. |
| Reprise et contrôle | Machine par étapes intéressante pour exposer les décisions et points de sauvegarde. | Pannes injectées avec journal d'effets et autorité réels ; davantage qu'un état sérialisable. |
| Déploiement | Un backend sans CPython devient envisageable à C. | Toutes les dépendances et données qualifiées ; A/B gardent le coût du double runtime. |
| Maintenance | Réutiliser Rig évite de posséder tout un SDK ; coût d'adaptation encore inconnu. | Suivre au moins une mise à jour upstream, son diff de protocole et la reprise des états sauvegardés. |

La valeur la plus plausible est donc **un meilleur contrôle du runtime et des ressources**,
à confirmer. Accélérer le code local ne réduit pas le temps de génération chez le fournisseur ;
mesurer séparément attente réseau/modèle, outils, DB et orchestration avant de choisir les lots.
L’étude initiale recommandait un noyau hybride si le gain ou la parité restaient
incertains. Pour la cible agentique fixée en décembre, Pydantic AI sert de
référence de comparaison et de parcours de compatibilité pendant la migration.

## Pydantic AI : matrice de remplacement à compléter dès R01

Les liens ci-dessous pointent vers des couvertures existantes à examiner et paramétrer ;
ils ne signifient pas que ces tests sont suffisants ni qu'ils ont été exécutés ici.

| Capacité et risque | Preuve requise avant remplacement | Points d'appui existants |
|---|---|---|
| Construction Chat/Responses et profils | Même sémantique de messages/outils/effort, paramètres retirés ou envoyés, erreurs HTTP, limites et auth ; requêtes réelles des bibliothèques candidates. | `back/app/llm/tests/test_pydantic_ai_utils.py`, `back/tests/test_provider_parameters.py`, bridges providers. |
| Historique et compaction | Rôles, ordre, instructions, fragments, résultats d'outils, références médias, contenu natif et signatures opaques conservés ; aller-retour de l'existant. | `test_agent_history_compaction.py`, `test_local_executor_history.py`, `test_checkpoint.py` dans `app/harness/tests`. |
| Sorties structurées | Schémas et validation métier équivalents : absents/null, unions, nombres, champs supplémentaires, refus/incomplet et retry borné ; aucune sortie invalide acceptée. | `back/app/llm/tests/test_structured_service.py`, `structured_service.py`, `decision_service.py`. |
| Streaming et terminalité | Fragments corrélés, un seul terminal et rien après, absence de faux succès à la fermeture, sortie partielle conservée. | `back/app/agent/tests/test_driver_testkit.py`, `test_executor_streaming.py`, `test_runtime_guards.py`. |
| Outils natifs et MCP | Noms/arguments/résultats/erreurs, contexte et droits réévalués ; découverte filtrée ; identités réutilisées entre tours sans mélange. | `test_tool_discovery.py`, `test_checkpoint.py`, suites `app/services/tests`. |
| Autorisations différées et compétences | Suspendre avant effet, conserver les arguments exacts, reprendre l'appel approuvé après revalidation ; découverte à la demande et politique eager conservées. | `test_runtime_cancellation.py`, `test_skills.py`, `checkpoint.py`, `skills.py`. |
| Concurrence des outils | Lectures sûres concurrentes, mutations exclusives comme barrière, ordre/résultats stables, aucune session DB partagée. | `test_checkpoint.py` : concurrence sûre, appels en attente et snapshots immuables. |
| Effets, checkpoints et reprise | Journal avant effet, reçu après effet, aucun rejeu aveugle, issue inconnue bloquante, vieux formats traités explicitement. | `test_checkpoint.py`, `test_ssh_checkpoint_recovery.py`, `test_execution_evidence.py`. |
| Annulation et récupération d'appel | Demande distincte de l'arrêt confirmé, transport fermé, effets engagés drainés, budget original conservé et checkpoint durable. | `test_runtime_cancellation.py`, `test_call_recovery.py`, `test_run_control.py`. |
| Budgets, gardes et coûts | Compter tous les appels physiques et retries, plafonds/échéances conservés, détection des boucles, cache et consommation renseignés sans double compte. | `test_runtime_budget_wrapup.py`, `test_runtime_guards.py`, suites usage/inférence de `app.llm`. |
| Multimodal et voix | Pièce jointe seule, historique avec média, octets temporaires bornés, URI canonique, interruption/reprise par tour et priorité voix. | `test_native_media.py`, `test_media_resource_policy.py`, suites `app/voice/tests`. |
| Consommateurs hors harnais | Décisions Dispatcher/Planner, Lab, Services, providers et façades publiques continuent de fonctionner sans types SDK qui s'échappent. | Imports réels de `app/llm`, `app/lab`, `app/services`, `bridge/*` et tests de leurs consommateurs. |

La compatibilité du harnais ne suffit pas à retirer Pydantic validation des contrats/API.
Monty et les moteurs externes sont aussi inventoriés séparément ; les remplacer n'est pas
un prérequis implicite de R03–R09.

## Recette minimale de conformité du harnais

Construire cette recette en réutilisant les suites existantes, avec état synthétique et
vérification des effets persistés. Les doubles remplacent les fournisseurs/serveurs externes,
pas le journal, le moteur ou les transactions que l'expérience prétend qualifier.

1. Texte sans outil ; outil de lecture ; deux outils sûrs ; mutation entre deux lectures.
2. Argument invalide puis correction bornée ; erreur d'outil rendue au modèle ; réponse
   fournisseur malformée, tronquée ou interrompue sans succès fictif.
3. Approbation et refus ; révocation avant exécution ; reprise avec les mêmes arguments.
4. Coupure avant effet, après effet avant reçu, après reçu avant événement, puis redémarrage.
5. Annulation pendant inférence, outil, persistance et nettoyage ; réponse tardive d'un
   ancien run ; reprise avec checkpoint historique et version inconnue.
6. Tours réutilisant le même identifiant d'appel ; raisonnement opaque et média conservés ;
   découverte de compétence et d'outil sous droits différents.
7. Conversation simultanée avec Task/Goal/Process ; tour vocal interrompu ; changement
   de contexte ou de droits ; saturation puis récupération des ressources.

Comparer d'abord des réponses externes scriptées identiques pour isoler l'orchestration.
Ensuite apparier et répéter les parcours avec fournisseurs réels, paramètres et budgets
figés. Mesurer réussite métier, effets, coûts et incertitude ; une prose identique ou un
juge LLM seul ne prouve pas la compatibilité. Ne jamais jouer deux fois une mutation réelle
pour comparer les moteurs : clones isolés, réponses enregistrées synthétiques ou simulation
sans effet pour le candidat. Les campagnes réelles sont à planifier séparément.

## Réception, retour arrière et suivi par tranche

Chaque fiche de lot devra contenir : propriétaire métier, hypothèse, interfaces et
consommateurs, dépendances entrantes/sortantes, données et transactions, critères chiffrés
choisis avant mesure, vérification directe, implémentation de retour et formats supportés.

Conditions communes :

- Zéro régression connue sur droits, perte de données, doublon d'effet ou terminalité.
  Toute divergence critique suspend la bascule et exige un diagnostic.
- Parité exacte pour les formats et empreintes maintenus. Documenter l'équivalence métier
  pour les réponses non déterministes et publier les limites et la couverture. Déclarer
  séparément les ruptures prévues pour les plugins et le moteur Process natif.
- Performance mesurée en build Rust optimisé, conversion et workflow complet inclus,
  conditions identiques, distributions et dispersion ; aucune vitesse présumée du langage.
- Choix du moteur figé par opération ; retour après drainage/réconciliation. Les nouveaux
  checkpoints restent lisibles par le moteur de retour ou leurs runs gardent leur moteur.
- Repli uniquement sur un échec de sélection avant effet démontré. Une exception après
  démarrage natif ne déclenche jamais automatiquement la même opération en Python.
- Réduire les anciennes dépendances et les baselines lorsqu'elles disparaissent ; ne pas
  conserver indéfiniment deux moteurs par commodité. Aucun délai global fiable avant R01–R03.

Exemples de contrôles existants à sélectionner selon le lot :

```bash
make tests ARGS='app/incident/tests'
make tests ARGS='app/harness/tests/test_checkpoint.py app/harness/tests/test_runtime_cancellation.py app/harness/tests/test_call_recovery.py'
make tests ARGS='app/agent/tests/test_driver_testkit.py app/agent/tests/test_driver_boundary.py'
make tests ARGS='app/llm/tests/test_pydantic_ai_utils.py app/llm/tests/test_structured_service.py'
make typecheck
make architecture-check
make docs-prepare
git diff --check
```

Ces commandes sont des exemples ciblés, pas une orchestration à exécuter intégralement
pour chaque lot. Exécuter le workspace avec `make tests-rust` et les parcours concernés avec `make tests`.
La validation complète reste réservée à l'utilisateur ; ne pas lancer `make validate`.

Pour ce plan : revue des sources et de la cohérence, neuf sondes Rig isolées et suites
Galaris ciblées ci-dessus, préparation documentaire et diff.
Aucun comportement utilisateur/navigation ne change ; aucun nouveau parcours FR/EN à créer.
Les parcours et guides seront mis à jour avec chaque changement effectivement réalisé.

## Références externes et limites de l'étude

Sources primaires du plan initial revues les 25–27 octobre 2026 ; leurs pages courantes ne remplacent pas
la vérification des versions retenues lors d'une implémentation :

- [PyO3 — introduction](https://pyo3.rs/main/) : modules natifs Python et construction avec Maturin.
- [PyO3 — parallélisme](https://pyo3.rs/main/parallelism) : détachement de l'interpréteur et limites des accès Python depuis les threads Rust.
- [PyO3 — async](https://pyo3.rs/main/async-await) : interface native encore présentée comme expérimentale dans cette documentation.
- [pyo3-async-runtimes](https://docs.rs/pyo3-async-runtimes/latest/pyo3_async_runtimes/) : pont entre deux modèles de boucles, contexte et durées de vie à qualifier.
- [Pydantic AI — historique](https://pydantic.dev/docs/ai/core-concepts/message-history/) et
  [outils différés](https://pydantic.dev/docs/ai/tools-toolsets/deferred-tools/) : capacités à conserver, pas un format Rust déjà disponible.

Les sources Rig, rust-genai, Distri, Monty et validation sont liées directement dans
l'étude comparative du 27 octobre. Les capacités déclarées et exemples upstream servent
à sélectionner une expérience ; ils ne constituent pas des résultats sur Galaris.

La lecture du dépôt établit des couplages et des garanties recherchées. Elle ne démontre
ni un gain de performance, ni une compatibilité PyO3 avec toute la stack, ni l'existence
d'un remplacement Rust équivalent à Pydantic AI. Si un candidat ne satisfait pas un
contrat, la qualification doit départager une adaptation de ce candidat, un autre
composant Rust ou une implémentation dans le module propriétaire. La coexistence
permet de poursuivre les autres portages, mais ne change pas la cible du serveur.
