# Migration progressive du backend vers Rust

- Statut : `in-progress`
- La [décision 0334](../decisions/0334-standalone-rust-backend.md) engage un serveur
  indépendant dans `back/`. La première tranche porte sur la configuration,
  l’accès PostgreSQL, les sondes de santé et les tests isolés.

## Point de reprise du 17 décembre 2026

Le checkout ne contient plus le serveur Python. Le [suivi des parcours](../../rust-migration-todo.md)
conserve les écarts connus. Pour vérifier le serveur actuel, utiliser les cibles
de domaine de [Make](../../tooling/make/dev.mk), notamment `make tests-rust-agent`
pour l’inférence et le Chat, `make tests-rust-auth-http` pour la compatibilité des
identifiants et `make tests-rust-upgrade` pour la convergence sur données existantes.

## Bilan du 13 décembre 2026

Le serveur actif est Rust dans `back/`. La [décision 0343](../decisions/0343-retire-python-server.md) décrit les contrôles de compatibilité actuels. Les mesures de ce plan sont historiques.

Le relevé du 13 décembre distingue 215 contrats branchés, 44 partiels et
2 absents. Vingt parcours ont été ajoutés au registre, dont neuf écarts
qui n’étaient pas comptés séparément. Ces chiffres décrivent le branchement
du code et ne constituent pas une recette de tous les modules.

- **Objectifs et travail.** Le test PostgreSQL
  `postgres_goal_referrer_waits_reminds_and_resumes_once` exerce le Chat,
  Matrix, Telegram, WhatsApp, Talk et OneBot avec des serveurs simulés. Le référent externe doit
  disposer d’un compte lié et avoir déjà échangé en privé avec l’agent.
  Le test vérifie la reprise unique malgré le rejeu de la réponse. Sur
  Telegram, il répond à la relance puis à la question initiale après la
  clôture. Cette dernière réponse doit rester hors de la file de conversation.
  Le parcours Telegram vérifie aussi le refus d’un autre salon et le retrait
  du compte. Une réponse Matrix à la question livrée annule la relance
  différée sans attendre sa prochaine tentative. Sur WhatsApp, le test
  reçoit une question libre puis une relance par modèle après 24 heures.
  Il rejoue deux fois la même requête signée sur le webhook Rust avec les
  accusés de lecture et de livraison. Sur Nextcloud Talk, le test part
  d’un échange privé importé. Le serveur vérifie les participants et lit
  les réponses à la question ou à ses relances sans marquer le salon comme lu.
  Une réponse d’un tiers et un message destiné à un autre échange sont ignorés.
  La réouverture de l’historique conserve le destinataire et la réponse admise.
  Sur OneBot, le WebSocket Rust reçoit une réponse privée avant l’accusé
  de la relance et la traite une seule fois malgré un doublon. Le test
  vérifie le refus d’un mauvais secret et ignore les réponses mal corrélées.
  Le test du déchiffrement des notifications PostgreSQL du relais Python
  a été retiré avec ce relais. Le parcours WebSocket et les deux tests
  d’annuaire couvrent le transport natif et la sélection des résultats.
- **Conversations privées.** Le même scénario commence par un message texte
  ordinaire reçu deux fois par webhook WhatsApp signé ou par WebSocket OneBot.
  Les deux parcours aboutissent à une seule tentative et une réponse livrée
  au bon contact, puis la réponse à la relance reste réservée à l’objectif.
  Le premier essai WhatsApp échouait lors de la revérification des droits.
  Le moteur ajoutait le délai réseau à la requête admise avant de la comparer
  à l’original. Seul l’appel réseau reçoit désormais ce délai. Les tests de
  livraison Telegram et Matrix passent aussi sur cette version. Les tests
  qui préparaient directement un résultat ne traversaient pas ce contrôle.
  Sur Nextcloud Talk, le test interrompt l’écoute après la découverte du
  salon puis la relance. Le curseur persistant écarte l’ancien message.
  L’écho du compte et le message d’un tiers sont ignorés. Deux exemplaires
  du même texte produisent une seule réponse. Le lecteur OCS interroge
  les salons privés toutes les cinq secondes sans marquer les messages lus.
  Il enregistre la progression et les nouveaux messages dans la même
  transaction. Un envoi sans légende de deux fichiers, rejoué deux fois,
  conserve deux liens et une observation par URI du service de réception.
  Le test lit les octets via l’URI observée et le dossier WebDAV du compte
  destinataire. Une substitution de compte réutilisant le même identifiant
  de fichier et la même taille rendait des octets étrangers. Les vérifications
  antérieures couvraient le retrait en cours de lecture, sans remplacer le
  compte entre la réception et la lecture. Le catalogue et le téléchargement
  comparent désormais le serveur et le login au premier point de reprise Talk.
  La rotation du mot de passe conserve l’accès. Les archives sans point de
  reprise conservent leurs contrôles historiques, sans preuve rétroactive
  de l’identité du compte à la réception.
  Les pièces jointes restent hors du traitement automatique du texte.
  Sur OneBot, le même identifiant externe désigne deux salons distincts
  selon le type privé ou groupe. Le test vérifie les deux réponses, leur
  contexte et le rejet d’un événement de groupe sans identifiant. Le pont
  relit les membres avant l’envoi au groupe. Une image et un enregistrement
  audio sans légende reçus deux fois conservent leurs deux positions et
  leurs tailles. Les fichiers OneBot et Talk utilisent le même journal.
  File Share peut lire une pièce jointe OneBot par son URI si l’adaptateur
  renvoie les octets en base64 via `get_file` (3 142 656 octets au maximum).
  Les chemins et les URL seuls sont refusés. Le test sur adaptateur simulé
  vérifie la lecture de 12 octets, le refus après changement de compte et
  le rejet des octets si la pièce est retirée pendant le transfert.
  Sur MCP HTTP et dans un Work interne, `file_info` décrit la pièce jointe
  sans charger son contenu et `file_read` lit l’URI exacte reçue. Chaque
  outil exige ses propres droits File Share. Le Work appelle chaque outil
  séparément. La reprise vérifie le journal et l’empreinte du compte sans
  redemander les octets. Un changement de compte invalide le résultat
  enregistré. Les appels MCP des exécuteurs externes et les conversations
  directes restent hors de ce parcours. En test,
  l’image OneBot est rendue en base64. Un autre salon, une connexion File
  Share absente ou un retrait pendant le transfert empêchent la lecture.
  Le lecteur borne le binaire à 1 Mio et la source texte à 16 Mio, avec
  pagination par caractères. Sur OneBot, le départ de l’expéditeur ou du
  bot avant l’envoi termine la livraison en `SKIPPED` sans message sortant.
  La recherche revérifie le compte et le WebSocket avant de conserver
  les résultats. Deux comptes simulés de même identifiant et de secrets
  distincts restent isolés. Le test refuse aussi une identité ambiguë et
  conserve le dernier événement reçu pendant une recherche interrompue.
  Le remplacement du WebSocket en pleine relance Goal reste à qualifier.
  Les groupes des autres canaux, la signalisation HPB des messages et le
  traitement différé des médias restent ouverts.
- **Outils agentiques.** Les commandes de travail, la recherche en mémoire
  privée, les compétences, les captures d’écran avec consentement et les
  appels sortants Talk et Matrix ont des parcours natifs. Restent à exposer
  l’exécution et le contrôle de commandes Console.
- **Navigateur.** Le test `postgres_work_http_browser_session_is_private_and_released`
  pilote Chromium via un travail HTTP, un modèle simulé et une page locale.
  Les dix outils utilisent la session du travail et renvoient les captures
  sous forme de fichiers privés. Avec les politiques par défaut, le travail
  attend un accord ponctuel avant chaque ouverture, navigation, saisie,
  pression de touche ou clic. L’exécuteur compare la révision, l’URL et la
  cible éventuelle avant d’agir. Le parcours vérifie aussi le rejet d’une
  révision périmée, une capture en plusieurs fichiers et la libération des
  sessions à la fin du travail. La reprise après interruption reste à qualifier.
- **Messages vocaux.** `messenger_send_audio_message` utilise la voix de
  l’agent pour envoyer un MP3 au demandeur du travail dans son Chat privé.
  La politique par défaut demande une approbation. La sélection du dernier
  salon externe et la livraison audio via les passerelles restent à porter.
- **Lab.** `lab_process_campaign_start` passe par le planificateur Rust.
  Le lancement exige l’approbation humaine, l’accès de l’agent au document
  et la capacité automatique `process_start`. Le test PostgreSQL
  `postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope`
  enchaîne `lab_process_dataset_generate` et une campagne simulée.
  Il vérifie la création d’un document privé, le refus sans capacité de
  lancement, la valeur obtenue en sortie et un unique appel au fournisseur
  simulé malgré le rejeu. Aucun effet réel ni fournisseur payant n’a été
  sollicité. Après une interruption de la génération, la clé reste réservée
  pour éviter une seconde facturation. Les entrées de fichiers en mode réel
  restent indisponibles.
- **Catalogue de services.** `service_catalog_refresh` utilise le même index
  que l’administration des connexions. Le test PostgreSQL
  `postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope`
  vérifie la sélection par service et par agents, le refus hors périmètre,
  l’approbation humaine et le rejeu sans nouvelle indexation.
- **Appels Matrix.** Le test PostgreSQL
  `postgres_voice_outbound_matrix_negotiates_once_and_handles_rejection`
  couvre la réservation unique, la sélection de l’appareil, le refus et
  le blocage des salons chiffrés. Deux pairs WebRTC locaux échangent un
  signal audio via un fournisseur simulé. La vérification en conditions
  réelles avec relais TURN et client Matrix reste ouverte.
- **Parcours à terminer.** Les processus externes, les reprises de travaux historiques et les effets
  différés des fournisseurs restent à qualifier sur les parcours concernés.
  Les rubriques historiques plus bas conservent leurs résultats d’origine.

## Cible de réception

Le travail se poursuit dans l’artefact `dbadmin-rust2`. Le résultat attendu est le
remplacement du backend Python. Les mêmes fonctionnalités doivent être accessibles
aux mêmes consommateurs et avec les mêmes droits, données et effets durables. Deux
écarts sont intentionnels : DbAdmin Rust élargit la couverture et travaille directement
sur PostgreSQL sans Atlas, et l’exécution agentique peut être remaniée autour de Rig
Core selon la [décision 0335](../decisions/0335-unified-rust-agent-inference.md).
Le backend Python reste la référence de comparaison, pas le moteur de repli final.

### Modules reçus à 100 %

Inscrire un module dès que les fonctionnalités de référence, ou les remaniements
explicites ci-dessus, sont qualifiés sur l’artefact. Pour chaque entrée, noter la
révision ou empreinte du code, les parcours et commandes effectivement réussis et
la preuve de conservation des droits, données et effets quand elle s’applique.
Un succès sur un sous-ensemble, la seule présence de sources ou une preuve issue
d’un autre checkout ne vaut pas réception. Un module reçu n’est pas réattribué
sauf régression confirmée ou changement qui invalide la preuve.

- **`app.dashboard` — reçu à 100 % le 8 décembre 2026.** Le seul contrat du
  module Python est `GET /api/dashboard?month=…`, une lecture sans autre effet.
  Les quatre tests du module passent sur PostgreSQL 17 convergé avec DbAdmin
  (`cargo test --release --locked --offline app::dashboard:: -- --include-ignored --test-threads=1`,
  instantané `051ee4f9…`, sources du module et verrou Cargo `8b06bd3e…`). Ils
  qualifient les compteurs et usages persistés, les mois courants et précédents,
  le calendrier local, la forme des réponses et erreurs et les droits propres,
  globaux et révoqués. La lecture a également été exercée sur le serveur Rust
  assemblé, sur l’instantané `12176e2e…`. Le widget distinct d’activité en direct
  dépend de Work, Agent, LLM et WebSocket ; la réception de cette route ne
  valide pas ces contrats ni la page complète.
- **`bridge.cerebras` — reçu à 100 % le 8 décembre 2026.** Le profil de
  catalogue et la politique Chat du bridge Python sont portés sur Rig Core.
  Les deux tests ciblés (`cargo test --release --locked --offline --config profile.release.package.galaris-backend.opt-level=0 cerebras`,
  sources testées `2a8c3aa7…`) couvrent 48 combinaisons modèle–effort comparées
  au SDK Python épinglé, puis quatre requêtes HTTP de bout en bout avec
  une seule soumission, le streaming et la comptabilité des tokens. Les options
  Chat conservées ou ignorées suivent la politique du bridge. Le proxy OpenAI
  historique et sa surface de paramètres bruts restent à qualifier dans
  `app.llm`, sans réattribuer le bridge.
- **`app.webhook` — reçu à 100 % le 8 décembre 2026.** Le contrat actif du
  module Python est le retrait du webhook générique. Sur le serveur Rust
  assemblé `0ff21e82…`, après convergence PostgreSQL 17, les trois requêtes
  de référence renvoient 404 et ne créent aucun Work, même avec le jeton
  partagé obsolète (`run-frozen-webhook-retired.sh`, sortie 0). Le test de
  non-régression est branché dans la porte Rust. Le traducteur Python dormant
  n’a aucun consommateur de production et n’est pas réactivé. Les webhooks
  dédiés restent à la charge de leurs modules respectifs.
- **`app.onboarding` — reçu à 100 % le 8 décembre 2026.** Sur `0ff21e82…`
  (manifeste des quatorze sources `2f8073b7…`), le `GET /api/onboarding/overview`
  restitue la langue, les six statuts et leurs deux alias selon les droits
  courants. Neuf tests ciblés couvrent notamment les profils LLM signés par
  code, URL ou alias, la clé requise, l’ambiguïté et le retrait. Le rejeu Chromium
  contre le même serveur confirme les vraies lectures, la persistance de la
  langue et la confirmation de Welcome après rechargement. L’exécution de la
  première mission et la compatibilité des anciens plugins restent à la charge
  des modules qui les fournissent.
- **`bridge.models_dev` — reçu à 100 % le 8 décembre 2026.** Les quatre
  contrats historiques sont reliés aux consommateurs Rust de découverte,
  de métadonnées et de rafraîchissement nocturne. Six requêtes de référence
  Python et neuf tests Rust ciblés passent, dont deux sur PostgreSQL (sources
  du bridge et de ses consommateurs `e3f20713…`). La découverte préserve
  identifiants, valeurs explicitement fournies et variante Codex `:fast`,
  complète les modalités inconnues et récupère après panne. Le lot nocturne
  ne persiste ni tarif d’alias ni tarif de cache périmé. L’invalidation empêche
  une réponse ancienne de repeupler le cache. Le repli d’inférence hors
  catalogue Rig reste à la charge d’`app.llm`.
- **`bridge.groq` — reçu à 100 % le 8 décembre 2026.** Les tests de bridge
  couvrent le profil, Chat et Responses, l’effort par modèle, la vision, la
  reprise sans identifiants distants et la transcription Whisper multipart.
  Les douze cas supplémentaires sur les options brutes concordent avec
  le SDK Python (`b6205b92…`), et les tests Rig du manifeste `a9c94da5…`
  rejouent les chemins Chat et Responses concernés. Le test HTTP PostgreSQL
  du proxy confirmant le transport Chat avec la connexion Groq enregistrée
  passe également. Les autres entrées du proxy générique restent dans `app.llm`.
- **`bridge.perplexity` — reçu à 100 % le 8 décembre 2026.** Vingt cas de
  référence Python et le lot Rust (`a9c94da5…`) couvrent le profil et l’alias,
  l’ajout de `/v1` pour un code explicite, les options Chat et Responses,
  les instructions inline et la reprise avec identifiants d’outils portables.
  Le rejeu comprend 43 tests Rig, la découverte et deux scénarios PostgreSQL.
  Le repli 400/404/422 donne deux appels journalisés, sans nouvelle soumission
  après ouverture du flux. Le proxy Chat atteint aussi le chemin Perplexity
  avec la clé correcte. Les autres entrées OpenAI partagées restent dans `app.llm`.
- **`bridge.mistral` — reçu à 100 % le 8 décembre 2026.** Quatre tests
  ciblés (`9192865c…` pour le bridge) comparent la politique d’effort et les
  contrôles Chat, le streaming, la vision Pixtral et les embeddings au
  comportement Python. Le lot Rig ultérieur rejoue les trois scénarios
  Mistral, et le test HTTP PostgreSQL du proxy confirme les contrôles du
  profil Mistral sans donner ces capacités à une connexion générique.
  Les entrées multimodales et outils du proxy partagé restent ouvertes dans `app.llm`.
- **`bridge.cohere` — reçu à 100 % le 8 décembre 2026.** Les contrats
  Python actifs sont le catalogue de modèles, Chat et embeddings, sans
  rerank. L’oracle Python épinglé à Pydantic AI 2.61.0 vérifie onze cas
  d’effort, le rejet avant envoi d’un effort invalide pour un modèle de
  raisonnement et les échanges HTTP de ces trois contrats. Le lot Rust
  (bridge `f4c50747…`, intégration Rig testée `20c70a11…`) passe les
  45 tests Rig, le catalogue et deux parcours HTTP sur PostgreSQL. Chat
  conserve les options admises et la comptabilité en JSON comme en flux.
  Les embeddings appellent `/compatibility/v1/embeddings` et vérifient
  dimensions, ordre et usage. Les deux parcours refusent l’accès hors
  périmètre. Les entrées génériques multimodales et outils restent dans
  `app.llm`.
- **`bridge.together` — reçu à 100 % le 8 décembre 2026.** Le contrat
  propre au bridge couvre le catalogue `togetherai` et Chat par clé API.
  L’oracle Python épinglé à Pydantic AI 2.61.0 vérifie dix adaptations,
  deux refus, la découverte et les transports JSON et SSE. Les 47 tests
  Rig et le parcours HTTP sur PostgreSQL passent sur un overlay de
  `f28a7308…` (bridge `28857254…`, intégration Rig testée `d6177ce8…`).
  Le chemin enregistré `/together/V1/chat/completions` est conservé sans
  suffixe ajouté, ainsi que l’effort, les options acceptées, le journal
  et le refus hors périmètre. Le bridge ne déclare pas de transport
  Responses natif. Les extensions du proxy générique restent dans `app.llm`.
- **`core.websocket` — reçu à 100 % le 8 décembre 2026.** Sur
  `f28a7308…` complété par le transport `9b36d583…` et ses fixtures, le
  vrai client Socket.IO et les tests Rust et Python passent. Le préflight,
  le passage polling vers WebSocket, la reconnexion après interruption
  PostgreSQL, le filtrage des salles et la révocation active sont vérifiés.
  Le polling transmet 520 adhésions et récupère les avis après la 128e.
  Une projection de plus de 48 ko est remise seulement à un abonné
  autorisé, après commit. L’avis PostgreSQL ne transporte que sa référence
  et un avis trop grand est explicitement refusé. Les producteurs métier
  restent dans leurs modules, et le format des identifiants historiques
  est qualifié séparément dans `core.user`.
- **`bridge.fireworks` — reçu à 100 % le 8 décembre 2026.** Les contrats
  du bridge couvrent catalogue `fireworks-ai`, Chat, Responses sans
  références distantes, vision, embeddings et diffusion des cinq modèles
  SDXL. L’oracle Python avec Pydantic AI 2.61.0 vérifie les contrôles par
  protocole, le rejeu Responses et 25 choix de taille. Sur l’overlay final
  de `f28a7308…` (bridge `e21c0d13…`, adaptateur image `3028a578…`), 46
  tests Rig/Catalogue, 5 tests Image et 2 parcours PostgreSQL passent.
  Les deux parcours couvrent Chat JSON/SSE et vision sous droits vivants,
  puis embeddings avec dimensions, ordre et coût associés au reçu. La
  publication des fichiers et les contrats génériques du proxy restent à
  leurs propriétaires.

- **`bridge.byteplus` — reçu à 100 % le 12 décembre 2026.** Sur l’instantané
  Rust `a10896b2…` (bridge, catalogue, transport, contrats et verrou Cargo
  `60b49b40…`), le binaire de tests a réussi les trois scénarios sélectionnés
  par `byteplus asynchronous_providers_reuse_authenticated_task_ids_and_never_resubmit_on_poll --test-threads=1`.
  La découverte expose les quatre modèles vidéo et exclut le Chat. Un serveur
  HTTP synthétique contrôle la soumission authentifiée, le texte, les images
  initiale et finale, les limites de durée, de format et de résolution, puis
  la consultation avec identifiant opaque. Une attente ne relance pas la
  facturation. Une annulation ou un échec ne publie aucun fichier.
  Cette réception concerne le contrat fournisseur. La résolution des fichiers
  et leur autorisation relèvent de `app.multimedia`, dont le worker autonome
  refuse encore les demandes avec images de référence.

- **`bridge.deepseek` — reçu à 100 % le 12 décembre 2026.** Sur l’instantané
  Rust `8541cb5c…` (bridge, catalogue, transports, consommateurs et verrou
  Cargo `43e4f26f…`), les sept scénarios DeepSeek du lot
  `bash artifacts/memory-lexical/bridges-next-focus.sh` passent. La référence
  Python sous Pydantic AI 2.61.0 couvre 132 combinaisons de modèle, protocole,
  effort et choix d’outil. Les échanges HTTP synthétiques vérifient les options
  Chat et Responses des familles V4, R1 et Chat, le refus d’un outil imposé
  pendant le raisonnement V4, la correction d’un appel sans identifiant privé
  et l’absence de stockage demandé. La découverte et les soldes utilisent la
  clé de la connexion enregistrée, y compris pour un crédit nul en CNY et une
  dette en USD. Sur PostgreSQL jetable, le proxy Chat protège la connexion
  privée, comptabilise chaque réponse JSON et SSE et libère le permis.
  Les entrées supplémentaires du proxy OpenAI restent du ressort de `app.llm`.
- **`bridge.ollama` — reçu à 100 % le 12 décembre 2026.** Sur l’instantané
  Rust `8541cb5c…` (bridge, catalogue, transports, consommateurs et verrou
  Cargo `71d577bb…`), les quatre scénarios Ollama du lot
  `bash artifacts/memory-lexical/bridges-next-focus.sh` passent, dont trois
  sur PostgreSQL jetable. La référence Python couvre neuf variantes d’effort
  et la découverte, l’installation et la suppression avec et sans clé.
  Les serveurs HTTP synthétiques vérifient le chemin Chat sous `/v1`, la clé
  facultative, les options de génération, les réponses JSON et SSE et les
  embeddings sans clé. Le proxy refuse l’usage d’une connexion privée par
  un tiers et journalise les jetons. L’administration conserve la clé chiffrée,
  filtre le catalogue `/api/tags` et réserve `POST /api/pull` et
  `DELETE /api/delete` aux titulaires du droit de modification. Une erreur
  amont ne divulgue pas la clé. Cette réception couvre le protocole et ses
  consommateurs testés, sans installation d’un modèle sur une machine réelle.
- **`bridge.nvidia` — reçu à 100 % le 12 décembre 2026.** Sur l’instantané
  Rust `8541cb5c…` (14 sources et fichiers Cargo `52057a9b…`), le lot
  `bridges-next-focus.sh` a réussi 24 tests puis sept scénarios PostgreSQL,
  dont cinq vérifications NVIDIA. Les 22 cas de référence Python avec
  Pydantic AI 2.61.0 et les requêtes HTTP synthétiques qualifient le catalogue,
  les six niveaux de raisonnement, la sélection des paramètres Chat et
  Responses, les instructions intégrées, les outils, le JSON structuré
  et la correction sans identifiant de raisonnement distant. Les deux modes
  Responses omettent `store` et une erreur ne relance aucun appel Chat.
  Le proxy refuse le tiers et l’effort invalide avant envoi. Les réponses JSON
  et SSE respectent le plafond le plus strict, inscrivent les tokens au
  journal et libèrent les permis. La première exécution a reproduit le refus
  de `top_p` par Rig. Son envoi explicite a corrigé les deux parcours.
- **`bridge.xai` — reçu à 100 % le 12 décembre 2026.** Sur `8541cb5c…`
  (14 sources et fichiers Cargo `c1bf93e4…`), les cinq vérifications xAI du
  même lot `bridges-next-focus.sh` passent. La référence Python avec
  Pydantic AI 2.61.0 couvre 234 adaptations et quatre préparations de
  requête. Sur 17 noms Grok, les 34 requêtes HTTP synthétiques vérifient
  les niveaux de raisonnement, les paramètres d’échantillonnage et
  l’absence de repli. La correction conserve le raisonnement chiffré et
  l’appel d’outil. Trois compactages vérifient le chemin configuré, les
  instructions système, les éléments opaques et les tokens. La découverte
  conserve le chemin enregistré. Le proxy Chat vérifie l’accès privé, les
  refus avant émission, les réponses JSON et SSE, le journal et les permis.
  Ces deux réceptions concernent les bridges, avec fournisseurs simulés.
  La qualification de toute la surface du proxy relève de `app.llm`.

- **`bridge.azure_speech` — reçu à 100 % le 12 décembre 2026.** Sur l’instantané
  Rust `33711289…` (bridge, catalogue, transport, parcours personnel et
  verrou Cargo `95f2fa2d…`), les trois scénarios Azure de
  `bash artifacts/memory-lexical/qual48-focus.sh` passent. La référence
  Python et les échanges HTTP synthétiques vérifient le catalogue public
  sans clé avec les voix DragonHD, les voix régionales authentifiées avec
  leurs styles, la langue de la voix, les substitutions, la vitesse, la
  hauteur et l’échappement SSML. Sur PostgreSQL jetable, la lecture de
  `POST /api/llm/me/speech` utilise la voix personnelle, isole les comptes,
  rend le MP3 et les positions dans le seul texte éditorial et journalise
  l’appel. Ces preuves portent sur le bridge. Elles ne couvrent ni Azure
  réel ni l’intégration des réglages vocaux dans Messenger.

- **`bridge.calendar` — reçu à 100 % le 12 décembre 2026.** Sur `477cf182…`
  (15 fichiers, `652bd2f3…`), `audio50-focus.sh` a réussi 15 tests Agenda
  et un scénario PostgreSQL. `calendar-defaults.sh` a rejoué 18 échanges
  Python simulés Google Calendar et Microsoft Graph. Les tests Rust couvrent
  aussi l’abonnement iCalendar, CalDAV, les hôtes iCloud admis, les droits
  d’écriture, le contrôle DNS à chaque saut, les jetons incrémentaux,
  les créations réconciliées, les ETag et les exceptions de récurrence.
  Le premier essai Rust a reproduit la perte des rappels Google sur renommage.
  Le correctif les préserve. Le suivi retient les compteurs sans secrets,
  une perte de bail bloque l’appel suivant et une relecture divergente après
  écriture conserve les deux versions chiffrées en conflit. Les fournisseurs
  sont simulés. Le parcours complet de l’Agenda relève de `app.calendar`.
- **`bridge.elevenlabs` — reçu à 100 % le 12 décembre 2026.** Sur l’instantané
  Rust `477cf182…` (bridge, transports, catalogue, contrats audio et verrou
  Cargo `bd637dbd…`), les six scénarios ElevenLabs du lot
  `bash artifacts/memory-lexical/audio50-focus.sh` passent. La référence
  Python et les échanges HTTP et WebSocket synthétiques couvrent les voix
  paginées, les modèles, un solde négatif, la synthèse MP3 et PCM en flux,
  la transcription de fichier et Scribe en continu, la segmentation des
  tours et le silence, les compositions musicales et les effets sonores.
  Les parcours personnels PostgreSQL rejoués dans ce lot utilisent Azure
  et un fournisseur compatible. La réception concerne l’adaptateur.
  L’intégration des flux dans Voice et les appels à ElevenLabs réel
  restent hors de cette preuve.
- **`bridge.sunoapi` — reçu à 100 % le 12 décembre 2026.** Sur `477cf182…`,
  trois scénarios du lot `audio50-focus.sh` passent. La comparaison avec
  les contrats Python a mis en évidence deux écarts reproduits sur `33711289…`.
  La lecture du crédit respecte maintenant la base de la connexion.
  Un code applicatif 429 refuse la génération à la soumission et reste
  transitoire lors du suivi. Les échanges HTTP synthétiques vérifient les
  six modèles musicaux, le service de bruitage, la boucle, le rappel HTTPS,
  la durée du chant personnalisé, les paroles, le suivi sans nouvelle
  soumission, les erreurs de génération et de rappel et deux pistes audio.
  Aucun compte réel n’a été débité. Le worker relève de `app.multimedia`.

- **`core.team` — reçu à 100 % le 12 décembre 2026.** Sur `477cf182…`,
  le scénario PostgreSQL `postgres_team_management_preserves_membership_authorization_projection_and_audits`
  et les parcours Agent vérifient les lectures, la création, le déplacement,
  la délégation, les membres, les refus et les audits. Les dix opérations
  HTTP ont été rejouées avec Python, Rust et Nginx sur une base jetable.
  Le test a reproduit la perte de notification Mémoire à l’archivage, puis
  l’absence des deux notifications à la création d’un compte avec équipe.
  Les abonnés reçoivent désormais les invalidations Document et Mémoire
  après validation de la transaction. Un échec de projection annule la
  mutation et n’émet aucun événement. Un jeton API garde les droits
  autorisés pour la modification, la délégation exige une session Web.
  Les 31 tests Python ciblés du relais, des abonnements et de l’autorisation
  passent. Le serveur Socket.IO en coexistence reste celui de Python.

- **`app.harnesses` — reçu à 100 % le 12 décembre 2026.** Le périmètre de
  la décision 0335 couvre le catalogue, les affectations et les capacités
  effectives. Les quinze opérations HTTP existent dans le serveur autonome.
  Sur l’image `10092c58…` issue de `11d45d9e…`, les comparaisons Python,
  Rust et Nginx en réseau isolé ont exercé les réglages, les options et les
  blocages, puis 24 opérations d’affectation ou suppression et 16 opérations
  de découverte et d’édition, avec relecture des identifiants persistés.
  Les redirections et le transfert de secret à une autre cible sont refusés.
  Quinze requêtes supplémentaires sur l’arrêt des tâches en pause vérifient
  les refus 401 et 403, l’état en base et le rejeu sans effet. En coexistence
  Nginx laisse cet arrêt au worker Python et envoie les 14 autres opérations
  à Rust. Le serveur autonome assure lui-même les 15.
  Sur `f5fdd72a…`, les filtres `app::harnesses::` et `postgres_harness_` sur PostgreSQL
  jetable couvrent les conflits de révision, le changement de cible,
  les droits et la conservation des affectations occupées. Les scénarios
  `work::execution::tests::native_tools` et
  `postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope`
  exercent la consultation, les blocages, l’affectation et la réinitialisation
  sous délégation. La réception du moteur `app.harness`, du transport distant
  et du reste du catalogue MCP est suivie séparément.

- **`app.agent` — reçu à 100 % le 12 décembre 2026.** La décision 0335
  attribue au domaine les identités, les relations, les préférences et
  l’administration. Les 29 opérations sous `/api/agents` et les deux
  catalogues OpenAI Agent et Janus passent par Rust dans Nginx et Vite.
  Sur `7611f9e6…`, les commandes locales `agent130.sh 130` et
  `groups130.sh 130` dans `artifacts/memory-lexical/` ont exercé les
  11 tests PostgreSQL Agent, les changements de responsable, l’archivage,
  les portraits et les droits des équipes. Le parcours général Work couvre
  aussi les deux opérations de complétion JSON et SSE en mode autonome.
  Ces deux POST restent chez le propriétaire Python des travaux en
  coexistence. Le pilote Rust `c90a2662…` construit sur `75dff02f…`
  a été confronté à Python avec `RUST_COMMAND=serve-pilot` et
  `bash artifacts/agents-coexist/paired131.sh` sur réseau isolé.
  Les deux catalogues renvoient les mêmes 401, 403 et 200. Un agent créé
  de chaque côté apparaît dans le catalogue et disparaît après archivage.
  Les relectures croisées vérifient les appartenances, le transfert du
  responsable, les avatars et le provisionnement des connexions.
  Les parcours Disp-01 à Disp-05 sont détaillés plus bas. Cette réception
  ne couvre ni les travailleurs de Work et Conversation ni la totalité
  des outils montés par le harnais.

### Garanties vérifiées pour `app.llm` au 12 décembre 2026

La réception du module reste ouverte. Le serveur autonome expose les
78 opérations HTTP de référence. Sur le pilote, Nginx et Vite envoient les
78 opérations directes à Rust. Pour huit POST de génération, les demandes
munies d'un contexte Work ou Deep restent chez le serveur Python qui a
délivré leur autorisation. La suppression de cette exception suppose le
transfert des producteurs de ces contextes. La commande locale
`bash artifacts/llm-admin-coexist/verify.sh` compare le routage à la matrice.

- Les comparaisons sur PostgreSQL jetable et réseau interne avec le pilote
  `3ffa8d94…` donnent 217 lectures et relectures concordantes, dont les
  refus d’accès, les paramètres de modèles, les profils et les liaisons
  OAuth. Les huit POST directs imputent chacun un seul appel de 17 jetons.
  Les seize témoins de contexte géré invalide sont refusés. La synthèse,
  la transcription, les vecteurs et les décisions ont aussi été exercés.
- Après extinction de Python, l’image `89e5e12d…` reprend trois demandes
  gelées et rejoue les deux anciens protocoles Chat et Responses en texte
  sans flux sur la même base. Les sept appels physiques, dont deux avant
  extinction, sont imputés chacun une fois malgré les commandes répétées.
  Une notification d’arrêt perdue est compensée par réconciliation.
- Les tests PostgreSQL des lots 136 à 140 couvrent la révocation en cours
  d’appel, le transfert d’agent, les fonctions du client avec sorties
  structurées, les transports JSON et SSE et l’isolation des comptes Codex.
  Les refus Work et Deep sous verrou de 60 ms reproduits au lot 139 sont
  corrigés au lot 140. Les pauses programmées sont bornées à 127 ms hors
  SQL. Le retrait de CHAT_SEND pendant l’attente provoque un 403 avant
  admission. L’appel Deep autorisé impute cinq jetons à sa soumission.
- Sur le binaire `194a169e…`, les essais `batch142-media.sh 142` et
  `batch142-process.sh 142` dans `artifacts/memory-lexical/` confirment
  la reprise de la sortie opaque de Compact dans Responses, la conservation
  des couples appel et résultat et le refus des références distantes.
  Les deux sélecteurs Process ne renvoient que les données de choix
  autorisées, y compris via les alias historiques.
- Sur PostgreSQL jetable, la condition LLM d’une exécution Process
  déclenchée par le calendrier, refusée au lot 144, passe aux lots 145
  et 146. Deux passages du worker produisent un seul appel de dix jetons
  imputé à l’exécution. Une annulation répétée ou un retrait d’accès avant
  envoi empêchent l’appel. Sur le binaire `7d897c01…`, `batch146-process.sh 146`
  vérifie aussi la mise à jour typée d’un entier de 12 à 13 et le refus
  d’une sortie non déclarée sans modification des variables ni de leur journal.
- Au lot 148, un demandeur récupérait le créneau qu’il venait de libérer
  devant un second demandeur. Au lot 149, `batch149-provider.sh 149`
  confirme la rotation sur deux modèles du même fournisseur. Un passage
  à chaud de un à quatre créneaux débloque la requête suivante. Trois
  appels sont comptés pour 30 jetons, la quatrième demande arrêtée en
  attente ne part pas et aucun permis ne subsiste. L’ordre de passage
  concerne les demandes concurrentes du même processus Rust. PostgreSQL
  conserve le contrôle du plafond partagé, des droits et du budget.
- Le second appel de transcription personnelle, refusé en HTTP 503 à
  saturation au lot 150, attend désormais la libération de la place.
  Au lot 151, `batch151-media.sh 151` confirme la réussite des deux
  transcriptions autorisées et le refus HTTP 401 de celle dont le jeton
  a été révoqué en file. La synthèse vocale conserve son découpage.
  Seuls ces essais audio sont retenus ici, le témoin Chat de ce lot
  ayant révélé une redondance dans le journal des fragments.
- Le rejeu du lot 152 (`replay152-media.log`) après indisponibilité des
  réseaux Docker confirme la conservation du texte SSE et une seule fin de
  flux. Une rafale de 32 deltas comme un texte UTF-8 de 100 001 octets
  occupent chacun au plus deux transactions de journal contenant du texte.
  Chaque fragment reste dans la limite de 65 536 octets. Ces bornes ont
  été vérifiées sur Chat avec les réponses locales de ces deux scénarios.
- Les deux essais de `batch154-pricing.sh 154` exercent le catalogue HTTP
  local et les tarifs de modèles. Le premier appel de dix jetons conserve
  son taux d’entrée de 1 USD par million et sa valorisation de 0,000010 USD.
  Le suivant applique le nouveau taux de 2 et vaut 0,000017 USD. Une
  édition plus récente, un alias ambigu et une indisponibilité du catalogue
  ne remplacent pas les tarifs établis.
- Au lot 155, un fichier UTF-8 embarqué dans Chat échouait en HTTP 422
  avant l’évaluation de la fenêtre. Au lot 156, la même demande laisse
  le fournisseur intact quand le budget est insuffisant (413), cite les
  passages lexicaux pertinents à 3 200 jetons et fournit tout le texte à
  48 000 jetons. Le test Responses conserve aussi la fonction déclarée par
  le client. Le test unitaire couvre les accents, les offsets Unicode et
  le refus d’un résultat fondé sur la seule identité de la personne.
- Les lots 157 et 159 retrouvent en fin de document un passage dont la
  formulation diffère des mots de la question. Le calcul vectoriel porte
  sur le profil partagé, libère sa place et impute huit jetons soit
  0,016 USD au demandeur. Au lot 159, le test Chat de `batch159-media.sh`
  relie l’inférence à cet appel sans copier d’extrait dans son événement
  d’ouverture. Un budget nul donne un 429 avant tout nouvel envoi.
  Les deux essais de tarification de `batch159-pricing.sh` confirment
  aussi l’exclusion des prix manuels et le déclenchement à 3 h locales
  aux deux changements d’heure à Paris.
- Le refus immédiat des vecteurs à saturation, reproduit au lot 159, est
  corrigé au lot 160. Dans `batch160-pricing.sh`, deux utilisateurs
  attendent une place occupée par une première requête. Seul celui qui
  garde son autorisation obtient sa réponse. L’autre reçoit un 403.
  Les deux requêtes effectivement envoyées coûtent chacune 0,016 USD.
  L’attente partage la file de la synthèse et de la transcription sans
  conserver de transaction ouverte.
- Dans `batch161-evidence.sh`, le test de supervision HTTP additionne
  10 001 appels archivés, soit 10,001 USD. Dès que le dernier appel ne
  relève plus de l’agent, l’API refuse le relevé entier à son jeton.
- Au lot 161, un coût de 0,00028 USD reçu après la clôture du bail
  restait inconnu. Au lot 163, `batch163-evidence.sh` confirme la prise
  en compte unique de ce coût sans réouverture de la réponse ni nouvelle
  publication. La découverte des modèles refuse également la publication
  après modification du fournisseur (409) ou retrait des droits (403).
  Sur les appels OpenAI Responses, la limite de sortie publiée s’applique
  aux petites entrées sans ignorer la taille des outils du client.
- Au lot 165, `batch165-process.sh` exerce une condition Process avec un
  modèle de décision OpenRouter explicite. L’appel est imputé à l’exécution
  pour dix jetons et 0,02 USD. Le changement de capacité du modèle avant
  admission ferme l’exécution sans appeler le fournisseur.
- Le lot 166 refusait le profil de décision d’une condition Process.
  Au lot 167, après indisponibilité HTTP 503 du modèle principal, le
  second modèle de décision gelé à l’admission produit la seule branche
  « non ». Les deux appels restent séparés dans le journal. Le retrait du
  profil de repli avant démarrage empêche tout envoi.
- Au lot 167, l’appel MCP `document_analyze` après accord traite 500
  passages textuels en deux lots et une synthèse. Le rechargement du
  travail à chaque lot, l’appel répété du worker et la relecture du
  résultat ne produisent que trois appels physiques pour 30 jetons.
  Aucun n’est associé à un Process. Une fois le partage retiré, le
  résultat enregistré devient inaccessible.
- Le lot 172 exerce Poppler sur un PDF de 500 pages avec une page blanche
  puis l’analyse du fichier publié dans un Chat direct. Après réouverture
  entre les lots, la synthèse exploite le dernier passage, trois appels
  au total. Une réponse blanche donne `document_inference_empty` sans
  refacturation. Un arrêt sous bail en attente de conversion libère la
  demande sans nouvel appel. Le retrait de FILE_ACCESS bloque la relecture.
  Cette preuve couvre l’extraction textuelle, pas les figures manuscrites.
- Le lot 173 vérifie la continuité d’un sujet Dream dans un Chat direct.
  La reprise du worker garde un seul appel de 0,0002 USD. Une modification
  manuelle avant la publication prévaut sur la réponse tardive, et le
  retrait des droits avant exécution empêche tout envoi.
  Au lot 175, un changement de sujet déclenche un deuxième appel pour
  choisir parmi les sujets existants. Un seul reçu cumule les deux
  coûts à 0,0004 USD.
  Le lot 176 vérifie aussi le choix initial sans sujet précédent et
  l’absence de facturation rétroactive lors de l’activation du profil.
  Le worker réserve les messages des tours Chat directs terminés avec
  succès, sans Work ni Deep. Ces deux consommateurs exigent encore une
  entrée sans sujet pendant leur exécution.
- Le lot 176 analyse un fichier texte privé `file://` en deux appels et
  refuse la relecture du résultat après le retrait de son propriétaire.
  Le lot 178 exerce `file_search` sur ce même fichier. Les extraits
  conservent leurs bornes en caractères. Une deuxième recherche réutilise
  l’index lexical, un index incomplet est reconstruit et le retrait de la
  dernière référence efface la projection. Le parcours du proxy Chat avec
  recherche vectorielle passe aussi après mutualisation du classement.
- Les lots 179 et 181 exercent le classement hybride de `file_search` sur
  un fichier détenu et une pièce jointe Document partagée. Une seconde
  recherche vectorise uniquement la question. Sur le fichier détenu,
  trois requêtes totalisent 24 jetons et 0,048 USD au tarif synthétique.
  La suppression du fichier pendant le calcul empêche de recréer son
  index. Le retrait du partage pendant la recherche sur la pièce jointe
  bloque la réponse et la relecture. Son alias `file://` reste refusé.
  Les outils Work utilisent encore le classement lexical seul.
- Le lot 183 exerce `audio_listen` et `video_read` via MCP sur un WAV,
  une vidéo MP4 et des sous-titres SRT. Les deux analyses représentent
  deux appels facturés pour 0,002 USD au tarif synthétique. La relecture
  depuis la mémoire de l’agent ne facture aucun appel. La perte d’accès
  au fichier SRT bloque la réutilisation et la désactivation du compte
  multimédia bloque celle de l’audio.

Les fournisseurs et l’émetteur OAuth sont simulés localement. Les médias
incorporés qualifiés sont PNG, JPEG ou PDF ou un fichier texte UTF-8
seul dans le dernier tour utilisateur, dans la limite HTTP de 2 Mio.
La poursuite d’un état opaque combiné à des
médias, les extensions arbitraires de fournisseur et la reprise historique
des flux restent hors preuve. Restent à qualifier les anciennes analyses
documentaires en cours, la création de sujets par Dream, la reconstruction
après corruption d’un index vectoriel File Share et les synthèses
segmentées audio et vidéo via MCP.

## Premier parcours utilisable sous Rust

Le [pilote local de dbadmin-rust2](../../pilot-rust/README.md) assemble le
frontal existant et le backend Rust sur son propre volume PostgreSQL géré
par DbAdmin, sans Atlas. Le 8 décembre 2026, la recette Chromium réussit
contre le runtime `ef3ac4bb…` (`pilot-rust/pilot.sh check`, sortie 0).
Elle confirme la connexion, le tableau de bord, l’envoi et la relecture
de messages Chat, ainsi que la création, l’autosauvegarde et la
réouverture d’un document Texte. La réponse Chat est produite par Rig
avec un fournisseur simulé. Le compte lecteur ouvre bien la bibliothèque
mais n’y voit pas le document privé, et sa lecture directe renvoie 403.
Le sélecteur de propriétaires répond aux éditeurs sans exposer son catalogue
aux lecteurs. Sur `5986b54d…`, la même recette confirme aussi le classement
à la racine par le frontal (`PUT /api/documents/{id}/tags`, 204). La porte
`make tests-rust-document` passe sur PostgreSQL 17 et vérifie le catalogue
privé, la racine explicite, le déplacement en dossier, la révocation
immédiate d’un accès hérité et la conservation du contenu et des
classements personnels d’un autre compte.

Sur ce même runtime, la recette du 8 décembre 2026 ouvre aussi le carnet
Contacts du frontal. Elle crée un correspondant synthétique pour l’agent,
modifie son nom et retrouve le nom et l’adresse après rechargement. Le
compte de contrôle, sans privilège Contact, reçoit un 403 sur la fiche.
Ce parcours valide la gestion courante via le frontal, pas le module Contact
complet. Les écritures agentiques `contact_create` et `contact_update`
restent à porter avec leurs droits et modes d’approbation.

Ce jalon d’assemblage complète le suivi des lots. Il ne valide pas
un module à 100 % ni la bascule de `dev`.

### Stockage du serveur Rust en coexistence

Lors d’une mise à jour depuis les sources ou des images qualifiées, le
programme Rust `storage-compose` lit la configuration Compose résolue sur
l’entrée standard. Le journal de mise à jour conserve dans
`artifacts/updates/compose.storage.json` uniquement la surcharge nécessaire
au service Rust. Elle reprend l’UID et le GID de `app` dans l’image du
backend sélectionnée et les montages effectifs de Mémoire, Fichiers, Skills,
catalogue des Services, catalogue des extensions et vignettes. Rust monte
aussi `/data/chat` en lecture seule pour compter les pièces historiques et
prendre le même verrou de capacité que Python lors de la publication des
brouillons. Un montage dédié prévaut sur le volume parent. Les volumes
nommés utilisent le sous-répertoire correspondant. Les répertoires hôtes
doivent déjà exister. Le système de fichiers du conteneur reste en lecture
seule en dehors des montages autorisés.

La configuration de l’opérateur reste inchangée. DbAdmin et la création des
services emploient la même surcharge, régénérée à chaque mise à jour. Un
démarrage sans recréation, un redémarrage et la consultation des journaux
conservent les montages du conteneur. Si les montages de l’ancien pilote
sont incomplets, `make start` déclenche la mise à jour. Un simple
redémarrage Docker ne crée aucun montage. Un changement de disque ou d’image
passe par `make update`. L’initialisation prépare les répertoires racine
sans modifier récursivement les droits des fichiers existants. Avant
d’accepter les suppressions, Rust vérifie le marqueur du FileStore et lie
le stockage historique aux références encore présentes dans PostgreSQL.
Une discordance doit bloquer le démarrage. Le nettoyage reprend depuis le
journal persistant après interruption.

Les contrôles isolés couvrent un volume parent, un volume dédié et un
répertoire hôte séparé pour les fichiers. Sur PostgreSQL jetable, après un
refus sans `MEMORY_EDIT`, l’oubli autorisé d’un Contact a retiré un souvenir,
son ancien fichier natif et sa pièce jointe gérée. Seul l’abonné autorisé a
reçu l’invalidation vide. Une fusion puis une suppression de Sujet ont aussi
retiré leurs deux fichiers respectifs après validation de la transaction.
Les anciens fournisseurs non natifs et les manifestes incohérents restent
refusés. Dans les pilotes isolés sans volumes, l’oubli d’un Contact renvoie
403 sans les droits et 503 avec les droits. Les Sujets qui exigent un
nettoyage physique y restent intacts.

### Bibliothèque Mémoire et preuves de lecture

Le pilote Rust autonome exerce la création de notes, l'indexation asynchrone,
le rappel hybride et les projections de Contacts, Sujets et Documents Texte.
En mode autonome, Rust traite les travaux `semantic_index` pris en charge
et les travaux `source_projection` des Agents et des Objectifs. Une transaction
relit la source, actualise le souvenir privé en lecture seule et ses révisions,
puis publie l'intention d'indexation. La mise à jour des références ne change
pas la révision éditoriale de l'Objectif. Ses 100 cycles les plus récents
gardent un compte rendu et un lien `cycle_of`. Les autres projections et
la réconciliation globale restent à qualifier.
Lors de la déduplication d'une note privée avec un Sujet public ou un
Document partagé, la trace reste dans `memory_candidates` de l'agent.
Publier sa référence dans les sources du Sujet l'exposerait à d'autres lecteurs.

La lecture native refuse individuellement les preuves de conversation
invérifiables avant de compter les résultats. Pour les analyses de médias et
les fichiers du catalogue, le contrôle intervient sur les emplacements paginés.
Une page peut donc contenir moins de lignes que sa limite. Une panne Console
peut encore provoquer un 503. Il n'y a pas de nouvelle requête vers Python
sur erreur.

Le journal local couvre les pièces jointes Chat, Matrix, OneBot et Talk dans
les configurations prises en charge. Pour Telegram et WhatsApp, la lecture
vérifie aussi le compte distant. Des tests HTTP avec des serveurs simulés
couvrent la révocation de ce compte pendant la requête, la lecture WebDAV
Nextcloud avec contrôle de révision et de contenu, et la session AFFiNE
pour les fichiers du catalogue. AFFiNE ne fournit pas l'empreinte nécessaire
aux analyses de médias.

Pour les Services Mail simples, le catalogue exige les droits du lecteur,
un reçu autorisé de même génération et une configuration toujours conforme
au consentement enregistré. Un serveur IMAP de test vérifie la lecture TLS
en mode lecture seule de la boîte INBOX, de sa génération et de l'identifiant
du message. L'empreinte de contenu concerne uniquement le corps indexé du
message. Les configurations Mail combinées à d'autres protocoles et Samba
restent à qualifier avant la bascule. Les analyses imbriquées sont limitées
à 1 024 dépendances. Les bonus de graphe, d'autorité et de fraîcheur du
classement historique restent à comparer.

### Contacts et Sujets en coexistence

Nginx et Vite délèguent les routes HTTP de ces deux annuaires à Rust. Le
relais Socket.IO Python reçoit des notifications PostgreSQL validées au
commit. Il applique les abonnements, les droits et les périmètres courants
avant diffusion. Il ne lance aucune écriture à partir d’une notification.
Une coupure d’écoute ou une file saturée peut perdre un événement. La
réouverture HTTP restitue l’état enregistré.

L’ouverture des souvenirs d’un Sujet sans projection vérifie les droits et
sérialise la création initiale. L’affectation directe modifie le Document
canonique avec contrôle de version et audit. L’alias Dataset vise le même
Document de type Data. Le classement simple ou par lot conserve les effets
des observateurs après commit. Il déclenche les deux actions d’indexation et
de mise à jour des Documents, et avance la révision des Objectifs liés. Une
panne d’observateur laisse le classement acquis et produit un avertissement.
Les traitements différés de structure et la diffusion Socket.IO dépendent
encore de Python.

Sur données synthétiques, les essais du 12 décembre 2026 comparent au
backend historique les statuts et effets persistés de 16 affectations et
12 classements. Ils couvrent les conflits de version, les accès refusés,
les documents Texte et Data et les lignes historiques isolées. Les clients
Socket.IO non abonnés ou hors périmètre ne reçoivent aucun événement.
Les Objectifs notifiés ne contiennent pas de catégorie personnelle. Les
tests PostgreSQL vérifient aussi le rejet atomique d’un lot en conflit et
la création unique d’une projection lors d’ouvertures concurrentes.

### Documents en coexistence

Rust expose les collections de dossiers, les liens vers les Documents Data et
les Process, les comparaisons de révisions et les délégations explicites du
propriétaire à un agent. Le lien vers une autre ressource ne confère aucun
droit sur sa cible. Une révocation masque les informations de la cible sans
empêcher le retrait du lien.

Les applications HTML demandent le consentement du lecteur pour chaque alias.
Le serveur verrouille le Document hôte et vérifie sa révision, le consentement
de ce lecteur et les droits actuels sur le Document Data. Les écritures partagent
le quota de la ressource et vérifient la révision des données. Le relais Socket.IO
relit les droits à la diffusion et conserve l’ordre des versions lors des
modifications rapprochées du partage.

Les comparaisons HTTP sur données synthétiques couvrent 42 lectures de dossiers,
22 opérations de liaison, 38 comparaisons de révisions, 20 opérations de partage
et 27 demandes d’applications. Ces essais vérifient les statuts, les données
utilisées par le client et, pour les écritures, l’état enregistré et les
notifications. Les messages détaillés de validation ne sont pas tous comparés.
Le contrôle des références Process vérifie la présence de la définition et les
droits. Il ne recompile pas le BPMN lors de la lecture.

La bibliothèque, les facettes, le détail et la source, les révisions, le
résumé, les métadonnées des pièces jointes, le renommage, les icônes et les
mots-clés passent également par Rust. Pour le classement personnel, les
placements et les demandes de projection Memory sont enregistrés dans la
même transaction. Le parcours de 20 requêtes sur deux dossiers et deux
Documents a donné les mêmes réponses, 16 demandes de projection et 13
notifications privées sur les deux serveurs. Aucun des trois autres sockets
n’a reçu ces notifications.

Les téléchargements de pièces jointes pouvant demander une conversion et
leur suppression restent sous Python en coexistence. Le serveur autonome
conserve les pièces référencées par les révisions lors d’une suppression et
nettoie les dérivés si la racine des miniatures est configurée. L’arrêt
des tâches de conversion Python en cours reste à traiter avant la bascule
de cette suppression. Le catalogue des formats chargé en coexistence reste
celui de Python pour conserver les extensions exécutables.

### Comptes, modèles et budgets en coexistence

Les règles communes à Nginx et Vite couvrent les préférences personnelles et
administrées, les listes de voix, le consentement ChatGPT et le plafond commun
des appels ChatGPT. Le catalogue général et l’authentification OAuth restent
sur Python. Les deux cibles DbAdmin conservent les connexions par utilisateur,
le défi OAuth et le plafond commun. En son absence, Rust reprend la première
limite explicite non supprimée, puis la valeur par défaut de dix appels.
Zéro désactive la limite. Le verrou PostgreSQL et la notification de libération
sont communs à tous les comptes ChatGPT.

Les six routes de budget utilisent les mêmes comptes et les mêmes règles de
supervision que le worker. Le contrôle de coexistence couvre les doubles demandes,
la validation concurrente et la répétition d’un octroi identifié. La recette
d’authentification couvre aussi le changement de responsable et les refus.
La réception complète du domaine LLM attend encore la qualification des autres
fournisseurs et des traitements en arrière-plan.

Le journal Rust sert les listes, le détail, l’historique et l’aperçu de la
rétention. L’usage d’une exécution inclut ses appels archivés. Pour un jeton
interne, chaque appel doit appartenir à l’agent du jeton. L’arrêt et la purge
restent sur Python pendant la coexistence, le temps de transférer le traitement
des commandes et la diffusion des suppressions au serveur natif.

### Lab IA et Chat en coexistence

Le Lab conserve une référence au travail, jamais une seconde copie de son
contenu. Après un changement de propriétaire, une référence inaccessible reste
visible sans son contenu. Les diagnostics et le retrait exigent l’accès courant.
Les jeux et les cas sont isolés par mécanisme, y compris les routes dédiées du
Dispatcher. Le retrait d’un jeu archive ses cas sans détruire les résultats.
Les schémas publics de l’éditeur et les valeurs initiales sont conservés dans
`app/lab/datasets` côté Rust. Les consignes d’un jeu sont figées à la création.
Pour les anciens jeux sans configuration, la lecture reprend les paramètres
en vigueur. Les campagnes, l’inférence et le jugement restent à qualifier.

Dans Chat, les profils d’agents, avatars, identités liées et émojis fréquents
passent par Rust. Le relais PostgreSQL transmet à Socket.IO les changements
de portée et les renommages de pièces jointes après validation de la transaction.
Une identité devenue agent peut perdre son lien utilisateur sans perdre son
affectation à l’agent. La saisie d’un identifiant distant reste déclarative.

### Contrôles de coexistence du 12 décembre 2026

Le binaire de test `07a69a6f79ae` (préfixe SHA-256, sources Rust
`de62b116034c` avant sélection des tests) a passé 89 scénarios
ciblés après deux convergences DbAdmin sur PostgreSQL 17 jetable. Le test
du routeur assemblé vérifie la présence des méthodes et le refus sans
identité. Les tests HTTP des domaines vérifient les lectures et écritures
authentifiées sur des données synthétiques. Cette compilation ne sélectionne
qu'une partie des tests du dépôt.

- Process couvre le catalogue paginé, les définitions externes, les révisions,
  les partages, les exécutions, la provenance, les enfants et l'export filtré.
  Après révocation, une ancienne valeur d'accès global ne doit ouvrir ni
  l'exécution ni la planification.
- Documents et Données couvrent les partages directs et hérités, les conflits
  de version et le transfert de propriété. Les aperçus par extension et les
  suppressions nécessitant l'annulation d'une conversion restent dans Python.
- Mémoire couvre les sources révoquées, les révisions et la sauvegarde
  concurrente de la disposition du graphe. Chat couvre les brouillons privés,
  les identités liées et le changement de titulaire d'un abonnement. La
  distribution Web Push en coexistence dépend encore du worker Python.

Sur le binaire précédent `3360ebd7ee59`, la révocation de l’accès global
par un administrateur qui en dépendait renvoyait 404 et laissait le contenu
public. Sur le binaire corrigé, la modification renvoie 200 et la relecture
par un tiers renvoie 404. La création de données accepte un entier de
4 300 chiffres et refuse 4 301 chiffres, comme le décodeur Python.
Le parcours des dépôts de salon a été rejoué avec OpenSSH et Git, y compris
après révocation d’une identité distante. Le décodeur Python `http_ece`
a relu deux enveloppes Web Push chiffrées indépendamment par Rust.

Le binaire ciblé `15fd5e873297` (sources `3eb23a03b59f`) a passé
117 scénarios groupés et un scénario n8n isolé. Ce dernier vérifie la
révocation des droits pendant l’appel fournisseur, les annulations concurrentes
et la reprise après expiration de la réservation. Le serveur autonome reçoit
aussi les callbacks avec journalisation, déduplication et reprise de l’attente
Work. Le parcours de recherche Mémoire vérifie les droits sur les ressources
indexées. Le classement avancé et les effets asynchrones restent à qualifier.

Sur le binaire `c6baf4704fa3` (sources `f5c8f991bc19`), 47 tests ciblés
et cinq tests n8n isolés ont réussi. L’admission HTTP d’une exécution n8n,
la livraison différée sur un fournisseur synthétique, les callbacks et la
reprise des attentes Work ont été exercés dans le serveur autonome de test.
Les fichiers d’entrée sont limités à File Share local. La remise d’un résultat
déjà acquis survit à un bail Work actif. Un arrêt uniquement local préserve
le reçu d’autorisation si l’issue distante est incertaine.
Le rejeu des trois régressions sur le code antérieur (binaire de test
`444789688225`) a retrouvé les états erronés `running` et `cancelling`
après confirmation distante, et un permis déclaré en échec alors que
l’issue restait inconnue. Le scénario de contrôle est passé sur les deux versions.

Le lot Process suivant (binaire `09f03896efdd`, sources `c73001b73fe2`,
Lab figé à la version précédente) a passé 32 scénarios. Après découverte du
workflow, une annulation, une modification de configuration ou une révocation
de l’accès au fichier empêche l’envoi. Une clé de lancement ne permet pas
de rattacher une attente à un autre Work. Le contrôle de l’identité du workflow
précède la demande d’arrêt. Les essais utilisent un fournisseur local synthétique.

Le même lot vérifie les liens Mémoire après révocation et les appels Chat
avec configuration TURN synthétique. Le gestionnaire des appels en cours
reste en Python. Dans Documents, sur une liste historique de 50 références
identiques, l’ajout d’une 51ᵉ entrée renvoyait 200 et le retrait renvoyait
409. Le rejeu HTTP après correction donne 422 puis 200 et une liste vide.

Le lot Lab et Chat (binaire `f1b35c8225af`, sources `a4048c188800`) a
passé 44 tests ciblés. Les captures Lab issues du journal, des travaux
et des appels vérifient les droits et la confirmation après changement de
configuration. Deux restaurations identiques conservent la révision.
Les cas qui exigent une analyse documentaire distante ou la découverte
complète des outils externes demeurent sur Python en coexistence.
La lecture et la mise en sourdine d’un salon modifient seulement l’adhésion
de l’utilisateur, même depuis une vue déléguée. La progression du curseur
déclenche une notification privée. Le relais Python vers le fournisseur
externe est sans garantie de livraison et ne rejoue pas un curseur identique.
Deux tests avec fournisseur simulé vérifient ce relais et la révocation.

Le lot suivant (binaire `227d626d6679`, sources `17d2d9efc332`) a passé
61 tests ciblés. Les dix mécanismes Lab exposent les candidats, la restauration
des cas, la reprise et le nouveau jugement. Un plan de onze niveaux ou de
251 feuilles est refusé sans changer la révision. La comparaison avec les
prompts Python a détecté puis vérifié la correction d'une date répétée
dans les consignes Conversation et Voice.

Sur PostgreSQL 17 jetable, le planificateur Python a consommé une campagne
Dispatcher créée par Rust. Les quatre empreintes et les entrées figées
correspondent au lancement témoin Python. Après modification du corpus,
quatre candidats et quatre jugements ont abouti en huit cycles, sans nouveau
traitement au cycle suivant. Les appels aux modèles sont simulés. Le réveil
du planificateur après validation de la transaction dépend encore de Python.

Sur le binaire `2098f498daea` (sources `f743b4760a4d`), le lancement HTTP
et la prévisualisation couvrent les dix mécanismes. Le planificateur Python
a consommé les captures Rust et les campagnes témoins Python sur douze
variantes, dont deux avec décision et génération DREAM. Les 26 cas et
les 26 jugements de chaque série ont abouti avec un fournisseur simulé.
Les empreintes ont été recalculées sur les captures brutes. Pour comparer
les configurations des trois exécuteurs, le test aligne uniquement l'heure
de lancement sur une copie. Le premier rejeu mélangeait les profils de
deux variantes consécutives. Leur restauration et le contrôle de l'isolation
avant chaque lancement ont éliminé ces écarts.

La réconciliation des liens Mémoire vérifie les droits d'administration,
la conservation des liens manuels et la convergence sur une base isolée.
Dans Chat, les contrôles couvrent la lecture des salons, le filtrage des
identités externes, les changements de sujet et les choix d'interaction
privés. La liste d'activité dépend toujours des flux en mémoire de Python.
Le lot groupé a passé 99 scénarios sur 102. Les deux tests de flux Chat
héritaient d'une compétence globale et le test de recherche Dream retrouvait
une projection publique créée par Lab. Le rejeu de ces scénarios sur des
données isolées a permis de cibler les corrections des fixtures.

Sur les 859 couples méthode et chemin HTTP, hors anciens alias retirés,
733 ciblent Rust sur toutes les variantes échantillonnées, 12 sont mixtes
et 114 ciblent Python. À périmètre constant, le point de départ était
596, 9 et 254 respectivement. Vite et Nginx ont chacun passé 1 840 contrôles
sur les 140 contrats dont la destination a changé. Une règle de proxy
ne prouve ni la parité des effets asynchrones ni la réception du module.
Restent notamment le moteur BPMN général, la bascule des lancements et
callbacks externes avec leurs workers, les conversions
par extension, les fournisseurs de fichiers distants et la remise des messages.

### Démarrage autonome sur une installation existante

Sur une installation depuis les sources, laisser finir les travaux Python
avant de lancer `make start` avec le même `APP_ENV` que d'habitude.
La commande construit le serveur et le frontal, arrête les conteneurs
applicatifs et synchronise la base avec le catalogue de coexistence.
Le frontal envoie ensuite les deux destinations HTTP et Socket.IO au serveur
Rust. Le lanceur récupère l’identité numérique du compagnon Rust installé.
La nouvelle image Rust vérifie la configuration et les volumes existants
avant l’arrêt du trafic. L’API et le planificateur Python restent arrêtés.
`make start` et `make restart` conservent les conteneurs autonomes installés.
Utiliser `make update` pour reconstruire le serveur Rust. La coexistence ne peut plus être activée.

Ce mode est destiné à la qualification des parcours déjà portés.
Il n'assure ni la reprise des points de contrôle propres à Python ni
la disponibilité des fonctions sans implémentation Rust. Les lots de publication
doivent avoir passé la qualification autonome.

Sur deux bases PostgreSQL 17 jetables, dont une avec le catalogue de
coexistence, le serveur autonome `915f74f65fd8` a répondu aux sondes
directes et via Nginx. Après connexion, le rejeu de la même requête Chat
a conservé un seul échange et un seul appel au fournisseur simulé.
Un travail EXEC a atteint SUCCESS et une relecture après redémarrage
a conservé le résultat sans relancer le modèle.

### Reprise du 13 décembre 2026

Priorité demandée en fin de séance du 12 décembre, faire fonctionner les
parcours essentiels avec le backend Python arrêté. La refonte agentique est
différée. Repartir du répertoire de travail de `dev` (base `23290f6f`),
avec les modifications non commitées et les fichiers nouveaux. Vérifier
`git status --short` avant toute intervention. Les changements simultanés
du frontal Chat et le retrait des anciens alias Process sont à préserver.

Sur `b45200e93b7e`, Chromium a reçu les événements Chat via WebSocket
derrière Nginx et Vite à chaud. Après rechargement, les deux messages
conservent leurs identifiants. Les 22 lectures de commandes ont répondu
200. Une écriture concurrente bloquante provoquait un 500 sur la version
précédente. La lecture reprend désormais avec une nouvelle transaction
et un nouveau contrôle des droits. À froid, les rechargements automatiques
de Vite pendant l’optimisation ont interrompu la navigation après connexion.

Sur ce premier essai, la création, le lancement et la fin d’un travail
manquaient dans le flux temps réel. Le serveur corrigé `b2020141cff7`
a livré au propriétaire les quatre révisions attendues en WebSocket
(création, édition, EXEC et SUCCESS). Le résultat final correspond à la
relecture HTTP, avec un seul appel simulé et un bail libéré. Un autre
compte disposant de WORK_ACCESS, sans droit sur cet agent, n’a pu ni
rejoindre le salon ni recevoir ses événements. Le rejeu du Chat et la
lecture concurrente des commandes ont également réussi sur cette version.

Les contrôles de lancement utilisent des doublures Docker dans
`make tests-update`. Les contrôles navigateur utilisent un vrai serveur
Rust non optimisé, des bases jetables et un fournisseur simulé. Il reste à
qualifier la commande complète depuis les sources puis le retour par
`make start` sur une installation isolée. Ne pas basculer une installation
contenant des travaux actifs. La pile habituelle n’a pas été modifiée.

`make project-context-check` passe après régénération. La préparation
documentaire reste bloquée par la dépendance frontale `app/chat` vers
`app/llm` dans `AgentExecutionTrace.vue`. Coordonner ce point avec le
chantier frontal avant de relancer `make docs-prepare`.

Le binaire de tests ciblés `d59eea07593b` précède la dernière correction
des notifications Work. Sur PostgreSQL jetable, 60 tests groupés ont réussi
et 2 ont échoué. Les 3 tests isolés Mémoire et Messenger ont réussi.
Le lot plus large avait dépassé la mémoire disponible à la compilation.
Le contrôle final `cargo check --tests` sur les sources complètes a réussi
avec avertissements. Il ne lance pas les tests. Les deux piles jetables
ont été supprimées à la fin de la séance.

1. Rejouer séparément `postgres_lab_executor_replays_only_simulated_tool_receipts`
   et `postgres_lab_worker_recovers_and_rejudges_without_rerunning_candidate`.
   Tous deux signalent « The Lab inference did not complete successfully. »
   Examiner la cause avant conversion en erreur générique et vérifier si
   le fournisseur simulé reçoit la requête. La cause reste à établir.
2. Recompiler le scénario
   `postgres_work_http_explicit_exec_uses_its_effort_and_keeps_one_durable_call`
   avec les assertions ajoutées pour les notifications PostgreSQL. Rejouer
   le parcours après démarrage autonome, avec un deuxième compte hors périmètre.
3. Les artefacts locaux ignorés `artifacts/port58/run.log`,
   `artifacts/port59/server.log`, `artifacts/port60/check-all.log` et
   `artifacts/rust-only-1212/` conservent les résultats et les harnais.
   Recréer les bases jetables pour le rejeu. Ne pas versionner ces artefacts.

### Contrôles du 13 décembre 2026

La reprise part du commit `7bd5bef2`. Sur les 859 couples méthode et chemin
déclarés par FastAPI, 807 correspondances statiques sont repérées dans le
serveur autonome. Les 52 écarts se répartissent entre Process (17), Chat (12),
Documents (9), Lab (9), Objectifs, Mémoire et Services (1 chacun) et le schéma
public et sa documentation (2). Ce décompte ne mesure ni les traitements
asynchrones ni la conformité des opérations présentes.

Les deux échecs du Lab se reproduisent séparément avec un profil demandant
un effort élevé et aucun appel physique enregistré. Sur les mêmes cas
synthétiques, retirer cet effort suffisait à débloquer le transport. Le
pilote des passerelles Chat compatibles sans fiche catalogue transmet
désormais l’effort validé dans le champ `reasoning_effort`. Le profil reste
inchangé. Le binaire de test `200a4eadcc74` passe les 37 contrôles ciblés du
worker Lab et du pilote, dont le rejeu des outils simulés, le nouveau jugement
et le contrôle du paramètre réellement reçu. Le scénario Work EXEC étendu
aux notifications de création, de lancement et de fin réussit séparément.

Sur une installation isolée avec volumes synthétiques, la commande
`make start-rust-only` a arrêté le serveur Python témoin et démarré le
serveur Rust. La base et le fichier témoins ont été conservés, la sonde de
disponibilité a répondu deux fois et les 560 pages ont été indexées. Cet
essai utilise des images locales et un serveur Python minimal. La reprise
avec la pile habituelle et les services optionnels reste à vérifier.

Les requêtes anonymes sur les 859 couples de référence détectent 49 absences
probables sur le binaire `e540a7fbb11f` et 29 sur `3d3f4ad5f445` (25 chemins
et 4 méthodes). Une requête OPTIONS distingue un chemin absent d’un objet
introuvable. Huit requêtes Code renvoient 503 avec une origine HTTP alors
que la configuration hors développement exige HTTPS. Une réponse
401 ne valide que le passage par le contrôle d’accès. Le schéma OpenAPI
reprend les contrats de référence et filtre les méthodes effectivement
montées. Les évolutions de format doivent être vérifiées séparément.

Les contrôles ciblés suivants confirment l’import d’image, l’export PDF
avec un navigateur simulé, les droits sur les aperçus de liens, le partage
de processus et la recherche Web avec et sans approbation. Le binaire
`232666257fcd` passe les douze essais ciblés de Chat, MCP Apps, génération
de compétences et recherche. Le délai de la console se reproduisait sur
base neuve. Les outils `console_status` et `search_web` étaient aiguillés
vers le catalogue externe. Leur réservation native rétablit le parcours.
Le binaire `35d771fdf829` passe six essais dont ce rejeu, la validation
OpenAPI et la reprise du Lab, puis les huit essais de données synthétiques
et la génération du résultat attendu sur deux bases distinctes.

Chromium et le transport Rust isolé ont échangé deux tonalités sur un
réseau Docker interne, en direct puis via coturn. Les statistiques du
navigateur confirment la sélection du relais sur les deux essais TURN.
Le navigateur a mesuré 796,875 Hz pour une sortie attendue de 800 Hz.
Ces essais du transport ne passent ni par le serveur HTTP complet ni par
un fournisseur vocal. Le serveur requiert un relais UDP en production.

Le rejeu sur le serveur `3d3f4ad5f445` derrière Nginx et avec une base
PostgreSQL neuve confirme la connexion, la réponse Chat en flux et la
déduplication d’un envoi, avec un seul appel au fournisseur local simulé.
Chromium retrouve les deux identifiants de message après rechargement
(95 requêtes, aucune erreur relevée). Le travail lancé explicitement atteint
SUCCESS avec un seul appel. La révision finale correspond à la lecture
HTTP et le second compte sans accès ne reçoit aucun événement. Ces essais
précèdent l’admission automatique des travaux et les nouveaux consommateurs
de files. Les rejouer avec un brouillon en pause pour le lancement manuel
et tester séparément le lancement automatique d’une demande non suspendue.

Le contrôle de compilation incluant les tests de l’instantané local
`port79` aboutit avec avertissements. La construction du binaire de tests
suivant, qui inclut les parcours voix, Process et Lab actualisés, a été
interrompue par manque de mémoire avant tout lancement de test. Séparer
la voix du lot Process et Lab. Les nouveaux consommateurs périodiques et
les écouteurs externes nécessitent une compilation et une qualification
propres. L’inventaire local `artifacts/standalone-1213/background.md`
recense les 12 composantes supervisées et 49 familles périodiques Python
avant ces branchements. Il sert à préparer le rejeu de chaque parcours.

Le serveur `4092d3773666` (sources Rust `8e1008f6d018`) inclut les nouveaux
traitements de fond et les écouteurs. PostgreSQL jetable et DbAdmin natif
ont permis deux passages sur les 859 opérations HTTP. Aucun chemin ou
méthode manquant détecté. L’origine HTTP produit toujours huit erreurs 503
sur Code. À exécuteur toujours absent, la seule modification de
`APP_HOST` vers une origine HTTPS correspondant à l’hôte du test donne
200 sur la page de lancement et 403 sur les sept accès sans cookie.
Ce contrôle derrière une origine déclarée ne teste pas une terminaison TLS.
Le deuxième passage donne 821 réponses 401, 8 réponses 403, 10 réponses
200, 7 réponses 404 de chemins reconnus, 3 réponses 400 et 10 réponses
422. Il reste à qualifier le contenu et les effets des routes protégées.

Sur ce serveur, Chromium termine le parcours Chat avec 98 requêtes et
aucune anomalie relevée. Le lancement manuel d’un brouillon en pause et
le départ automatique d’un travail non suspendu aboutissent chacun à un
résultat persistant, avec un seul appel au fournisseur local par travail.
Le compte hors périmètre ne reçoit aucun événement Work. L’essai utilise
Nginx et un frontal local déjà construit. Les quinze contrôles vocaux du
lot séparé `port83` passent, notamment l’appel HTTP avec deux pairs WebRTC,
la révocation et le raccrochage. Aucun fournisseur externe réel sollicité.

Le serveur `6adae9cf37b2` corrige les omissions OpenAPI. Le contrôle
retrouve 853 opérations publiques et 999 schémas. Le nouveau passage sur
859 couples méthode et chemin restitue les mêmes statuts avec l’origine
HTTPS déclarée et aucune erreur serveur. Le parcours Chat dans Chromium
termine avec 97 requêtes sans anomalie. Les deux modes de lancement Work
et l’isolement des événements entre comptes passent à nouveau.

Sur une installation source jetable avec un serveur HTTP Python témoin,
`make start-rust-only` retire le conteneur Python. Le frontal obtient
`ready` via Rust. La ligne PostgreSQL et le fichier témoins persistent.
Le compte applicatif peut écrire dans le volume Chat. Après `make stop`
puis un deuxième `make start-rust-only`, la sonde répond à nouveau et
les témoins PostgreSQL, Files et Chat persistent. Les événements Docker
de création et de démarrage relevés pour ce projet pendant le second
passage ne mentionnent aucun conteneur du backend Python. Ce scénario
vérifie la bascule d’une installation existante
et son redémarrage explicite en mode autonome. À ce stade du relevé,
`make restart` réactivait la coexistence. Il reste à qualifier une nouvelle
installation, le retour en coexistence et la reprise de files réelles
reproduites sur données synthétiques.

Le contrôle `cargo check --tests` des sources `bc271c6c7bb0` aboutit
avec 183 avertissements. Sur les 21 contrôles du lot `port86`, 20 passent
au premier essai. La préparation de base obsolète omettait la table
`projects`. Le lancement Work explicite échouait alors avec une erreur
500. Son rejeu isolé avec le DbAdmin du serveur et une base neuve passe
avec un seul appel durable.

Le relevé statique des traitements de fond du 13 décembre identifie
12 composantes supervisées et 49 familles périodiques côté Python.
Avant les derniers travaux de reprise, 31 familles ont un déclencheur
Rust actif, 15 sont partielles, 2 sont absentes et 1 est remplacée par
une lecture directe. Les lacunes incluent les activités Process REST
et outil, ainsi que l’exécuteur Python facultatif. Un déclencheur actif
ne prouve pas la reprise des lignes écrites par Python. Vérifier en
priorité les demandes sans tentative, les baux expirés, les effets
externes sans accusé et la sauvegarde hors ligne après bascule.

Le lot ciblé `port92` passe les dix contrôles sur base neuve. Le cycle
récurrent conserve l’identifiant du document de suivi sans ajouter de droit.
Les livraisons Matrix et Telegram simulées, la reprise des messages internes,
les notifications Process vers Chat et les tâches Document historiques
passent aussi. Les réservations REST expirées avant envoi redeviennent
disponibles. L’appel REST lui-même reste à porter.

Le serveur `22301943020d` retrouve les mêmes résultats sur les 859 sondes
HTTP et les 853 opérations OpenAPI. Chromium termine Chat avec 94 requêtes
sans anomalie. Les deux lancements Work et le refus au compte hors périmètre
passent encore. Cette construction précède le dernier durcissement des
conditions de reprise des travaux historiques.

`make tests-backup` et `make tests-update` passent. La sauvegarde et la
restauration autonomes ont été exercées avec PostgreSQL réel, des services
applicatifs simulés et les deux types de montage dans Docker jetable.
Après échec injecté de la sauvegarde, la reprise laisse l’API Python arrêtée.
L’outil hors ligne exige encore l’image locale du backend Python et le
conteneur SSH installé comme témoin du montage de données.

Le serveur `216b15c94789` inclut les contrôles de reprise des travaux
signés. Les 859 sondes HTTP, les 853 opérations OpenAPI et les deux
lancements Work donnent les mêmes résultats. Le parcours Chat dans
Chromium compte 97 requêtes sans anomalie. La bascule et le second
démarrage après arrêt passent sur une installation jetable avec
conservation des témoins. Aucun démarrage du service Python au second
passage. Les essais de cette série utilisent un modèle local simulé.

Les contrôles ciblés du lot `port95` confirment la reprise d’une
soumission signée sans effet déjà engagé, la conservation des droits
de lecture, la consolidation mémoire et le traitement Dream de la
structure documentaire. Les anciens travaux sans preuve de rôle ne
sont pas relancés automatiquement. Terminer les files avant la bascule
reste nécessaire. Le test MCP atteint le nettoyage puis échoue sur
l’autorisation de rendu PDF encore liée à l’agent synthétique.
Après correction du nettoyage par identifiant de demande, les trois
contrôles du lot `port97` passent sur base neuve. Ce rejeu vérifie le
parcours MCP, la reprise des baux et le lancement Work HTTP avec les
dernières conditions sur l’historique des outils.

### Bascule du 13 décembre 2026

Le serveur de `back/` est la seule destination de Vite et Nginx pour
HTTP et WebSocket. Les commandes publiques sont `make start`, `make restart`
et `make update`. Le profil historique sert à identifier les montages, à
préparer une ancienne installation et à comparer les comportements en test.
Le serveur Python ne fait plus partie du démarrage ni des images publiées.

Sur pile isolée, la création, la reprise après arrêt, la mise à jour et la
sauvegarde ont conservé les données témoins. Les sondes ont atteint 859
couples méthode et chemin. Le document OpenAPI compte 853 opérations et
999 schémas. Le scénario navigateur a vérifié la connexion, la réponse
progressive du chat, la réouverture et les travaux manuels et automatiques
avec fournisseur simulé. Il a observé 93 requêtes sans erreur. Ces résultats
ne garantissent pas la parité complète des effets externes.

Les commandes natives de sauvegarde et restauration utilisent les clients
PostgreSQL de l’image Rust. Sur base jetable, les deux formats d’archives
ont été relus et restaurés par Rust. L’initialisation des volumes, le contrôle
des secrets et la mise à jour des éditeurs intégrés disposent de commandes
natives. Restent notamment à qualifier la mise à jour d’éditeurs distants,
les processus externes, les médias et les anciens travaux interrompus.

## Lecture du dernier relevé comparatif

Le [relevé archivé](../../rust-migration-status.md) incluait les modifications locales
et les sources non ignorées. Les composants appelés directement
au démarrage sans déclaration dans `back/modules.rs`, comme
`core.websocket`, restent recensés et peuvent être reçus. Ils ne gonflent
pas le nombre de modules déclarés côté Python. Le relevé sépare trois mesures :

- **Empreinte de code** : fichiers Rust/Python et part Rust = Rust ÷ (Rust + Python).
  Les fichiers de test et le SQL Rust sont comptés séparément. Les déclarations
  (`mod.rs`, `lib.rs`, `models.rs`, `privileges.rs`, `schemas.rs`, `contracts.rs`) sont
  signalées au sein du total Rust. Un test Rust intégré ne crée pas un fichier de test.
  Le périmètre couvre `core/app/bridge` et les sources à la racine des deux backends,
  hors scripts et suites Python transversales, exécutables annexes et images
  `default-agent`. Aucun rapport un-à-un entre fichiers ni retrait de Python
  n’est déduit de ces comptes.
- **Branché** : contrats recensés dont le parcours décrit est accessible dans le
  candidat autonome ÷ contrats recensés pour le module. Un contrat absent, partiel
  ou non relié ne compte pas au numérateur. Les dénominateurs restent visibles pour
  distinguer l’arrivée d’un contrat et l’avancement à périmètre constant.
- **Vérifié** : parmi ces mêmes contrats, seuls les contrats couverts par une porte
  réussie dans le relevé comptent. `0/N` indique l’absence de preuve positive dans ce
  relevé et `N/D` l’absence de périmètre recensé. Aucune des deux valeurs ne signifie
  que le module est complet. Même `N/N` sur un pilote ne remplace pas la réception du
  module ni la recette de bascule ci-dessus.

Le registre et les commandes de comparaison ont été retirés. Les identifiants
du relevé permettent encore de retrouver les garanties à vérifier dans les
parcours Rust. Le routage mixte décrit dans les anciens lots a pris fin.

## Portage du socle

- Le registre Rust couvre les modules déclarés dans `back/modules.py`. Les schémas
  et privilèges sont déclarés dans leur module `core`, `app` ou `bridge`. DbAdmin
  génère la cible PostgreSQL, prend le verrou partagé et compare les catalogues.
  Les tables hors catalogue restent sous la responsabilité de leur propriétaire actuel.
  `ddl models` exporte la cible canonique et le filtre des tables gérées. Le
  catalogue réel s’exporte séparément avec `ddl export` et ses filtres optionnels.
  La comparaison PostgreSQL vérifie 224 tables, 144 codes de privilège, 2 682
  colonnes, 1 197 contraintes, 1 089 index et 635 valeurs par défaut, expressions
  calculées ou modes d’identité.
- La commande de synchronisation et la suite Docker exercent la convergence du
  périmètre activé. Les datasets préservent les valeurs administrées. La clé de
  signature reste dans Params et utilise le même format Fernet et la même dérivation
  de la clé maître que Python.
- Le portage HTTP couvre des lectures de profils et de rôles, la révocation et la
  rotation des sessions existantes, et plusieurs réglages du cœur. La suite à compléter
  couvre la connexion initiale, les inscriptions, les invitations, MFA, les mutations
  des comptes et droits, et les paramètres propres aux autres domaines.
- La sonde Rust distingue l’état PostgreSQL, du moniteur et des workers
  effectivement lancés. Deux tests ciblés vérifient la dégradation sur arrêt
  d’un worker optionnel, l’indisponibilité sur panne critique et une sonde
  `/live` qui reste disponible sans PostgreSQL. Le serveur assemblé
  `4a41bf73…` passe de 200 à 503 puis à 200 à la reconnexion de PostgreSQL,
  sans redémarrage du processus HTTP. Cinq tests ciblés couvrent désormais
  le redémarrage contrôlé d’une racine, ses délais, l’exclusion de générations
  concurrentes et l’arrêt sans reprise tardive. La purge des sessions est
  la première racine raccordée. Son assemblage et les autres racines restent
  à qualifier.
- Le driver PostgreSQL de BddAdmin sert de référence au moteur Rust. Le moteur couvre
  l'export, le diff et l'application de DDL JSON sur les objets catalogués ainsi que
  la fusion de données JSON. La mise en service attend la parité des routes et de
  l'administration, les actions et reconcilers historiques de DbAdmin, et le rejeu
  intégral sur une base Python peuplée. Python reste le mode par défaut.
- Montée directe de DbAdmin rejouée le 8 décembre 2026 avec `make tests-rust-upgrade`
  sur une base synthétique produite par l’image de qualification Python 0.3.1
  (`sha256:d33e66ac…`). Rust n’a ouvert aucun journal de convergence tant que Python
  détenait le verrou partagé. Le dry-run a laissé le catalogue intact. L’application
  puis son rejeu sans delta ont conservé identités, droits, réglages, clé de signature,
  UUID et URI Work, lien causal, bail, tentative réservée et quota. Ce parcours
  ne passe pas par `make update`. Son rejeu sur `4a41bf73…` sort à 0 et
  confirme aussi la conservation des identifiants SMTP chiffrés.
- Le scénario distinct `make tests-rust-deployment` a passé le vrai `make update`
  en développement sur une pile jetable avec Python `d33e66ac…` et Rust `2919c781…`
  épinglés par identifiant Docker. Un verrou PostgreSQL a bloqué la convergence et
  le démarrage des deux services. Le journal a gardé le code `55P03`. Après
  libération, le schéma a convergé, la sonde Rust a répondu et le second passage
  n’a apporté aucun delta. L’ancienne base a été restaurée dans une base distincte
  et acceptée par le vrai DbAdmin Python. Les tests de commande simulés exercent
  l’ordre et la préservation des diagnostics en développement et en production.
  Cette preuve ne couvre ni le proxy et les fichiers utilisateur réels, ni la
  bascule du corpus complet sur cette image. Sur un nouvel instantané
  `06fa9d4b…` (image Rust `743efe…`), le scénario réel a signalé l’indexation
  native des 555 pages et 4 678 passages, le rejeu, la restauration Python et
  le rejet d’une révision attendue volontairement différente. L’ancien index
  est resté intact. Le scénario a imprimé `PASS` et nettoyé la pile. L’enveloppe
  de lancement a néanmoins renvoyé 1. Le même scénario a ensuite passé de bout
  en bout, avec sortie 0, sur l’instantané `4a41bf73…` et l’image `7e80027a…`
  en vérifiant aussi la révision du corpus embarqué et le nettoyage de la pile.
  Sur `a58b8b7f…`, la suite intégrée DbAdmin dépasse les scénarios SQL/MED,
  RLS et réplication,
  puis s’arrête sur la vérification du rejeu après révocation d’un droit
  dans `module-actions.sh`. Le rejeu ciblé conserve le droit révoqué sans
  réécrire les lignes. Le test rejetait l’action Skill indépendante signalée
  `already_satisfied` alors qu’elle ne modifiait rien. Les fixtures RBAC et Mail
  passent après correction sur le même binaire. Elles vérifient l’absence de
  réapplication et la conservation des données. La suite complète corrigée
  `make tests-rust-dbadmin` sort à 0 sur `628edcb0…`, y compris les deux tests
  terminaux de convergence et de contraction. Cette capture précède le
  provisionnement des huit services obligatoires. La montée depuis Python
  sur `ee3075ed…` a reproduit le blocage explicite sur le service historique
  `conversation` avant son transfert vers Chat. La recette passe ensuite de
  bout en bout sur `0ff21e82…` avec la seule correction SQL du seed Voice
  `ddd1f438…`. Le vrai `AfterExpand` contribue avant le dataset, et le verrou,
  la conservation des données et la répétition de la montée sont vérifiés.
  `make tests-rust-upgrade` repasse ensuite sur le gel `12e34959…` sans
  overlay, depuis l’image Python peuplée `d33e66ac…`. Les identités et droits,
  la configuration, les secrets chiffrés et la tentative Work restent lisibles.
  Le rejeu passe aussi sur `f28a7308…` avec le nouveau comportement des
  datasets et le verrou historique, sans overlay.
- Un second contrôle du catalogue géré en fin de transaction empêche désormais
  une contribution de valider une dérive introduite après l’expansion. Un test
  PostgreSQL ciblé reproduit l’ancien faux succès, puis vérifie que le correctif
  annule le DDL, le dataset et les actions, conserve le diagnostic et permet un
  nouveau passage. Le statut CLI d’un journal vide a aussi été vérifié avec un
  code 1. `make tests-rust-dbadmin` passe ensuite sur `0ff21e82…`, y compris
  cette vérification finale, le renommage Work et les trois scénarios PostgreSQL
  dédiés. Le moteur des datasets à dépendances nommées passe son test dédié
  sur PostgreSQL jetable, avec cycle et dépendance inconnue refusés avant
  écriture, branche facultative isolée, dépendants bloqués et rollback global
  si un dataset obligatoire échoue. Les 16 tests unitaires DbAdmin passent
  aussi sur cet overlay. Un second test PostgreSQL prouve
  que le dataset indépendant et le reconciler continuent après l’échec
  obligatoire lorsque le point de sauvegarde est restauré. Le descendant est
  bloqué, le rollback global efface les écritures et le SQLSTATE reste dans
  le journal. Un test dédié valide aussi l’occultation des secrets dans
  l’événement immédiat, le JSON CLI et `dbadmin_issues`, sans perdre phase,
  clé, SQLSTATE et fin du diagnostic borné. Les 17 tests unitaires associés
  passent. Sur la même base, un autre scénario reproduit la dégradation,
  durcit uniquement la colonne du dataset indépendant réussi, puis converge
  après retrait du défaut. Les lignes indépendantes et le rejeu sont vérifiés
  sans réécriture. `make tests-rust-dbadmin` sort à 0 sur `f28a7308…`, avec
  les 17 tests unitaires, les scénarios CLI et les cinq tests PostgreSQL
  requis, dont la reprise de dataset dégradé. Ce gel précède la correction
  des traces d’actions historiques ouvertes en cas d’échec avant rejeu.
  Avec l’exécutable ciblé `0bdcaa5…`, les deux tests d’occultation et la
  fixture PostgreSQL `module-actions.sh` passent. La cause est conservée
  avant l’effacement d’un reçu compatible, et les deux actions encore
  ouvertes sont signalées avant un refus, sans restituer les secrets.
  Un audit de parité a ensuite reproduit un autre écart. Une colonne
  déjà présente, encore nullable et avec `DEFAULT`, échoue en `23502`
  avant la contribution de reprise des lignes. Le test PostgreSQL et les
  18 tests unitaires passent après correction. Sans reprise, la colonne
  existante reste nullable et son `NULL` est conservé. Une contribution
  `AfterExpand` ou un dataset déclaré peut la remplir avant le durcissement.
  Une nouvelle colonne obligatoire avec `DEFAULT` reste non nullable dès
  l’expansion, comme dans la référence Python. Une première tentative de
  qualification commune `de3c4fb7…` a réutilisé par erreur le binaire
  Cargo de la base malgré l’overlay des sources. Le succès de la montée
  et l’échec du diagnostic historique sur ce binaire ne qualifient donc
  pas la combinaison. Sur le binaire réellement recompilé `df7de984…`
  (`c106804c…`), le scénario de `module-actions.sh` passe avec les causes
  historiques préservées et occultées. `make tests-rust-upgrade` sort à 0
  avec le même binaire. Il respecte le verrou Python et conserve l’accès,
  la configuration, les secrets SMTP chiffrés, la clé de signature et le
  Work en attente. La porte moteur sur cette paire sort aussi à 0, avec
  18 tests unitaires, cinq scénarios PostgreSQL dédiés, le rejeu des reçus
  et l’arrêt brutal. Cela qualifie la montée et le moteur de ce gel.
  La transition PostgreSQL `NOT VALID` vers validé est auditée en dehors
  de cette preuve. La référence `df7de984…` exigeait une reconstruction
  qui changeait les identités et perdait les commentaires des contraintes.
  Le rejeu ciblé `fd627d95…` valide désormais CHECK et FK en place. Il
  vérifie la portée, le rollback des lignes invalides, les identités et
  commentaires préservés et la seconde application sans réécriture. La
  suite intégrée ne contient pas encore ce scénario dédié.
- Sur `f28a7308…`, le
  vrai processus CLI est tué après expansion DDL et écriture de dataset
  constatées par PostgreSQL. La sortie 137 ne publie aucun succès, la
  transaction est annulée, le verrou est libéré et `status --latest`
  conserve le reçu valide. Le rejeu converge sur la même base sans
  réécrire les lignes indépendantes. Cette preuve est intégrée à la suite
  DbAdmin pour les prochaines captures.
- Sur le runtime assemblé `12e34959…`, la contribution Memory `BeforeExpand`
  refuse une archive contradictoire sans perdre les lignes Task. Après
  correction de la fixture, elle normalise les références et le renommage
  Task vers Work conserve les contraintes, les liens et l’audit. Le second
  passage ne rejoue pas l’action. Le même runtime qualifie le seed Agent
  des titres et le transfert du pointeur historique `galaris.agent_id` avant
  contraction, avec rollback en cas de conflit. Cela ne qualifie pas encore
  le provisionnement avec les autorisations Services réelles.
- La porte DbAdmin intégrée `12e34959…` refuse un état de test qui mélange
  la table `tasks` et la colonne native `memory_usages.work_id`. Les fixtures
  Agenda et Work reconstruisent désormais aussi la colonne et l’index du
  schéma Python. Chacune repasse sur le même binaire avec une base neuve.
  Agenda conserve le lien d’usage Memory vers la tâche migrée et ne la
  redéclenche pas. Work conserve également l’identité de l’index, le compte
  Service, sa portée et les tentatives. La garde Memory reste inchangée.
  La porte intégrée repasse sur `f28a7308…` avec ces fixtures.

## Inférence agentique native

Le [socle de l’architecture agentique dans Galaris](https://galaris.lecluse.net/documents?document_id=a98c2f28-d01e-4715-a300-abd245836f1e)
fixe un principe de base pour le chantier Rust : **The show must go on.**
On exige du LLM le minimum et on ne rejette jamais une sortie pour sa seule
forme. Un HTML mal formé est accepté comme contenu, quitte à le reparser ou
à le normaliser sans rappeler le modèle. On poursuit avec la partie
exploitable, sans inventer ce qui manque ni autoriser un effet indéterminé.

La [décision 0335](../decisions/0335-unified-rust-agent-inference.md) fixe le contrat
commun de prompts, d’historique, de paramètres et de résultats côté Rust. Le portage
priorise les tours de conversation ordinaires sur Rig Core et le harnais Claude Agent
embarqué pour les soumissions Deep et les tentatives de Task. Chaque domaine conserve
son autorité sur l’exécution et applique le résultat à son propre état.

La cible `make tests-rust-agent` exécute les tests unitaires Rust, les tests
d’intégration de l’inférence dans PostgreSQL et les scénarios avec le CLI Claude
épinglé, sur une pile Docker jetable.

L’activité en direct lit les appels LLM en cours et se rafraîchit après une
invalidation Socket.IO native. Sur `4a41bf73…`, la lecture HTTP et les deux
transports Socket.IO relisent la même autorité. La notification n’embarque ni
prompt ni résultat, ne part qu’après commit et est refusée hors portée, même
après révocation sur une session déjà connectée. Cinq scénarios Chromium
ciblés couvrent le rafraîchissement du composant. Cette preuve ne qualifie pas
les autres événements WebSocket ni les autres vues du journal LLM.

Le test différentiel, retiré depuis, démarrait les deux serveurs et un
fournisseur synthétique sur un réseau Docker isolé.

Le corpus comparatif a rejoué 92 appels fournisseur simulés entre les deux
backends. Trente appels couvrent quinze routes texte par backend, dont Ollama
sans clé. Les autres couvrent le texte, les sorties structurées, les décisions
par profil et le Chat. Le corpus vérifie aussi quatre refus de schéma avant tout
appel fournisseur. Deux images PNG et JPEG déjà publiées passent chez
le même fournisseur synthétique pour les deux backends. Le test compare les octets,
le texte, la réponse et l’usage, et vérifie que le rôle sans accès au fichier
ne provoque aucun appel. Le scénario texte direct crée et ouvre un salon, lit
la réponse partielle dans l’activité, puis retrouve les deux messages du tour
dans l’historique. Le scénario de secours rejoue un refus `429` puis une réponse
du modèle secondaire avec un quota d’une seule requête logique. Les deux appels
physiques du tour conservent leurs reçus et leur coût.
Six appels d’embeddings supplémentaires comparent le protocole OpenAI-compatible
et Ollama, l’ordre des vecteurs, les formats JSON et base64 et la comptabilité.
Il vérifie la reprise SSE au curseur, les droits d’accès, la comptabilisation et
les corrections en modes JSON et outil avec différents plafonds de requêtes.
Les décisions par profil couvrent le résultat OpenRouter, le secours texte et
les refus sans secours. Les 273 tests Python ciblés couvrent aussi
le harnais Claude et le cycle de vie des inférences. Le test Anthropic natif côté
Rust fait partie du corpus synthétique. Le CLI Claude Agent 2.1.328 est exercé
via la passerelle locale et PostgreSQL pour une tentative Task et pour la reprise
d’un échange Deep contenant un appel gouverné à `team_list`. Pour une demande
d’approbation de cet outil, le scénario Web vérifie l’accord, le refus et le
rejeu de la décision. Le CLI reprend la soumission et sa session initiales. Le
test vérifie un seul reçu d’exécution après accord et aucune lecture de
l’annuaire après refus.

Le scénario HTTP `@steer` interrompt un vrai flux du CLI Claude, traite la
réorientation avant le message déjà en file, puis ouvre une branche au niveau
de la réponse réorientée. La branche contient la demande interrompue et la
réorientation. Le scénario vérifie aussi le retrait d’une ancienne entrée et
la révocation du droit du rôle qui avait demandé la réorientation. Un ancien
tour avec `team_list` autorisé précède aussi les tests d’approbation de
`team_list` et `team_members`, sans rejouer son reçu.
Avec la fonction `agent_list` active sur la connexion Agent, le CLI Claude
consulte également l’annuaire. Une révocation d’appartenance après la lecture
bloque le reçu avant l’appel modèle suivant.
Dans Permissions, l’annulation de `team_list` ou `team_members` avant
consommation ferme la soumission en attente. Le test avec le CLI épinglé
vérifie l’absence d’appel et de lecture supplémentaires, ainsi que la
conservation d’une règle précédemment mémorisée.

Un plan texte plat peut partir du mode `PLAN` forcé. Le test HTTP vérifie la
tentative de décision à coût nul, deux feuilles, leur synthèse et l’absence
d’appel au modèle de dispatch. La référence Python confirme les mêmes phases.
Le mode `EXEC` forcé vérifie également `CREATE` à coût nul, puis l’inférence
d’exécution sous un nouveau bail avec le modèle de profil figé.

Le Chat standard traite les demandes de tâche texte explicites pour un agent interne,
`@task @exec @standard` et `@task @exec @high`. Le parcours HTTP vérifie la même
admission pour un marqueur écrit dans le message et pour l’option structurée du
Chat. L’inférence de préparation et l’exécution ont des reçus distincts. Un
rejeu retrouve le message d’origine et conserve un seul accusé de création et
une seule notification finale dans le salon.
L’arrêt pendant la préparation ferme la tentative sans créer de tâche. La
reprise peut consommer un résultat validé et enregistré avant l’échéance du
bail, en vérifiant que le rôle, la demande et le tour sont toujours autorisés.
Avec un dispatcher configuré, `@task` seul laisse le modèle choisir l’exécution
standard, l’exécution haute ou un plan texte plat. Le parcours du plan vérifie
les appels de préparation, de dispatch, de planification, d’exécution d’une feuille
et de synthèse. La tâche parente publie la notification finale dans le salon.
Si le scheduler est saturé, le Chat enregistre la tâche et son accusé de
réception. Le test PostgreSQL vérifie une seule reprise de la même tâche
quand une place se libère. Une annulation via l’API Task pendant l’attente
clôt la tâche avant la première tentative.

### Administration des agents et frontière d’exécution

Les **29 opérations HTTP** de l’inventaire Python sous `/api/agents` sont
routées par la configuration commune à Nginx et Vite. Le 12 décembre 2026,
l’image de développement `9d269017…` a été confrontée à Python sur une base
jetable partagée, en direct et derrière Nginx. Les parcours vérifient la
création avec provisionnement SSH, la lecture croisée, les changements
de responsable et d’équipe, les révisions d’avatar, l’archivage, les
catalogues, les jetons MCP et les refus sur un autre compte. Le pilote
OpenAI Messages annonce les interfaces de flux et d’annulation. Leurs
capacités effectives restent propres à l’affectation du harnais.

Les cinq refus de génération de portrait renvoient les mêmes statuts
sur les trois accès. Le succès et la préservation des modifications
concurrentes ont été exercés séparément sur `36e87b3b…` avec un fournisseur
d’image synthétique. Les 270 vérifications de routage sur Nginx et Vite
et les 246 sondes de coexistence avec Rust arrêté passent. Ces sondes
contrôlent le choix du backend. Elles ne qualifient pas les effets métier.

La qualification d’administration ne clôt pas la migration des appelants
Python. `app.dispatch` porte les règles de décision et de décomposition,
`app.harnesses` les affectations et réglages, `app.harness` les contrats
d’exécution. Les adaptateurs Claude et OpenAI Messages vivent dans `bridge`.
Work et Conversation recontrôlent les droits avant toute remise de résultat.

### Qualification du harnais au 12 décembre 2026

Les identifiants suivent « Qualification de la cible Rust » dans le dossier
d’architecture agentique Galaris. Les empreintes identifient les sources Rust
et les manifestes Cargo avant filtrage des tests. Les scénarios ciblés utilisent
des données synthétiques et des fournisseurs locaux déterministes.

| Scénario | Parcours observé | Limite de la preuve |
| --- | --- | --- |
| Disp-01 et Disp-02 | Sur `02f30a98…`, admission atomique d’un Goal, repli bas, EXEC et PLAN imposés sans appel décisionnel, rejet d’une cible remplacée pendant la décision. Sur `7611f9e6…`, le parcours général de Work couvre les choix incompatibles et la réponse mal formée. | Fournisseurs synthétiques. Le coût et l’identité des appels sont contrôlés en base. |
| Disp-03 | Sur `02f30a98…`, deux précisions successives complètent les exigences du travail. Le doublon retrouve la même réponse. Les essais refusent un autre auteur, la question précédente et une réponse après échéance. | Sur `75dff02f…`, le responsable annule la question. Une réponse tardive reçoit 409 sans lancer l’exécuteur. |
| Disp-04 | Sur `02f30a98…`, exécution directe, jalons, groupes ordonnés et collections par vagues. La relance ne reproduit pas les feuilles déjà réglées. | Sur `75dff02f…`, le planificateur insère une alternative dans le groupe bloqué, ou une alternative en plusieurs feuilles. Toute répétition de l’objectif bloqué dans ce groupe est refusée. |
| Disp-05 | Sur `02f30a98…`, le pair interne reçoit une demande déléguée avec son propre périmètre. Une révocation avant synthèse empêche la livraison. Sur `75dff02f…`, le contrôle du journal Messenger et le tour humain sans appel de décision passent. | Les ponts natifs actifs n’admettent pas d’entrée de Conversation externe provenant d’un autre agent. |
| Format-01 | Sur `37236247…`, un paragraphe non fermé faisait échouer la préparation. Sur `c5558421…`, le parcours HTTP Chat vers Work et le plan conservent le contexte et les objectifs malgré des balises non fermées. Les références interdites restent refusées. | Reste à vérifier le rendu final dans les deux interfaces. |
| Format-02 | Sur `36e87b3b…`, la sortie structurée tolère les délimiteurs Markdown et les retours CRLF. Le test de correction préserve l’historique et distingue l’ambiguïté d’une panne fournisseur. | Reste à prouver la poursuite avec des données métier partielles. |
| Eff-01 et Eff-02 | Sur `95fe8c58…`, les cinq scénarios PostgreSQL passent. Deux propositions, accord et refus dans les deux ordres, création de contact, relecture des reçus et refus des réponses révoquées dans Work et Chat Deep externe. | Une transaction annulée et un changement de tentative ne reproduisent pas tous les arrêts brutaux du processus. |
| Flux-01 | Sur `36e87b3b…`, le contrat coupe après le premier résultat et transforme la fermeture prématurée en échec. Les cinq scénarios du CLI Claude officiel passent en boucle locale, dont deux interruptions et la restauration de la décision sans nouvel effet. | Reconnexion, rejeu et transfert entre propriétaires restent à éprouver sous charge. |
| Compte-01 | Sur `36e87b3b…`, PostgreSQL conserve les reçus et les sorties partielles. Sur `95fe8c58…`, un harnais externe ne crée aucun appel physique fictif. | Contrôler les agrégats sur repli, reprise et appels imbriqués. |

Le banc `36e87b3b…` a exécuté 53 tests ciblés et 8 scénarios PostgreSQL,
puis séparément les 5 scénarios du CLI. Il ne mesure pas la qualité du modèle
distant. Le banc `95fe8c58…` corrige une fuite constatée sur `445b2097…`
dans les messages après révocation. Aucun de ces résultats ne transfère un
bail Python à un worker Rust.

Sur `4e75f141…`, 77 tests ciblés et 10 scénarios PostgreSQL passent après
extraction du dispatcher. Le parcours de clarification vérifie la réponse,
l’expiration et le refus d’une réponse tardive, y compris dans le plan.
La passerelle Claude en boucle locale conserve le même parent sur tous les
événements physiques, sans exposer de bail. Sur `c5558421…`, Work reprend
deux décisions successives sur de nouvelles tentatives, sans modifier
les deux attentes déjà closes. Le test vérifie deux appels physiques au total
et le refus du rejeu après mutation. Sur ce même instantané, la lecture
d’un Document jamais modifié échoue. La correction traite la date de
modification facultative. Le parcours de lecture, la vérification des deux
comptes et le contrôle de révocation passent sur `e9adeeb0…`, sans changer
le schéma.

La révocation du modèle pendant une attente laissait une autorisation
ouverte sur `c9140944…`. Sur `858402a3…`, Work révoque la demande et
efface les arguments enregistrés. Le plafond d’outils permettait encore un
quatrième contact sur `935ab439…`. Sur `2d2cc656…`, l’exécution s’arrête
au plafond et conserve le coût des tentatives. Sur ce dernier instantané,
le changement de profil en cours de décision lançait encore une exécution.
Sur `1f1e21df…`, le parcours HTTP Chat s’arrête après la décision.

Sur `d4e5bdec…`, les lectures d’annuaire de Chat sont soumises aux droits
courants, y compris au moment de publier la réponse. Le test Socket.IO
d’un objectif vérifie la relecture du titre, l’absence de catégorie privée
et l’absence de livraison à un tiers. Les deux plans séquentiels échouaient
avant la première feuille. Sur `4ab4fba6…`, les deux scénarios HTTP passent
avec PostgreSQL, y compris la reprise dans le deuxième groupe et la clôture
sans synthèse après une feuille en erreur. La compilation de tous les tests
Rust passe sur ce même instantané après le retrait des réexports de contrats
dans `app.agent`. L’arrêt forcé restait bloqué sur une trace LLM ouverte.

Sur `b79ce4c2…`, l’arrêt attendait un verrou exclusif sur le travail
alors qu’une trace physique conservait une référence. Sur `5801dabc…`,
la révocation sans changement de clé termine sans attendre cette trace.
Sur `addacbe9…`, seul le correspondant attendu dans le bon salon réveille
le parent et le rejeu ne duplique pas la réponse. La perte d’un rappel
laissait encore le parent en attente sur `31da1304…`. Le parcours passe
sur `8e684a83…` après réconciliation des enfants terminés.

Sur `522513b5…`, un message après le résultat, un bail expiré et un échec
après une mise à jour de progression pouvaient conduire à une publication
ou à un parent encore ouvert. Sur `1b958017…`, 108 tests ciblés passent.
Le harnais attend la fermeture du flux avant de valider la conclusion.
Un message tardif ou une deuxième conclusion produit un échec unique.
Le parent conserve les coûts des tentatives et la progression acquise.

### Affectation et autorisation des harnais

Sur `079723b7…`, les quatre scénarios HTTP PostgreSQL de `app.harnesses`
passent. Ils couvrent les écritures concurrentes, les anciennes limites,
la découverte des modèles sans transfert de secret, les sélections désactivées,
la révocation de la cible précédente et les travaux bloquants. Les quinze
opérations HTTP sont montées en autonome. En coexistence, quatorze sont
routées vers Rust. L’arrêt des travaux en pause reste chez le propriétaire
de l’exécution Work. L’interface de flux du pilote OpenAI Messages et sa
disponibilité effective sur une affectation font l’objet de contrôles distincts.

Sur ce même instantané, les trois scénarios d’outils Work, les sept scénarios
HTTP MCP et les quinze parcours Work et Chat des groupes de préparation,
planification, exécution et accès externe passent sur des bases jetables.
Ils incluent les réponses JSON et SSE d’Agent/Janus et la révocation d’un
droit en cours de traitement. Les essais de Chat et de planification sans
guide utilisent un catalogue de guides vide. Le CLI officiel est interrogé
avec un fournisseur synthétique local. Aucun tarif réel n’est engagé.
Les tests de lecture et de mutation de harnais sous délégation vérifient
la portée de l’équipe, le refus sur travail ouvert, le retour arrière
en cas de secret indéchiffrable, l’accord ponctuel et le rejeu du reçu.
Ces essais ne prouvent pas la reprise des sessions Python en cours.

Sur `639eae3f…`, un même binaire de tests ciblés a passé 188 tests unitaires
et 32 scénarios sur PostgreSQL éphémère. Les filtres `postgres_work_http_external_text`
et `postgres_work_force_terminate` couvrent la perte de bail, la reprise du
même acteur distant sans deuxième création, l’arrêt forcé, le retrait du
mandat et le refus de réutiliser ce mandat si l’objectif change. La découverte
des modèles OpenAI et Anthropic sur les deux préfixes exige le contexte
courant du principal système. Les tests de proxy vérifient les fonctions
Chat et Responses en JSON et en flux, la validation des arguments, les
images et le décompte des appels physiques avec fournisseurs locaux simulés.

Les trois scénarios `work::execution::tests::native_tools` comprennent la
création d’un Document Data privé avec File Sharing explicitement activé,
sa révision attribuée à l’agent et son rattachement au Work. Une autre tâche
ne peut pas exploiter la seule URI. Les sept scénarios `app::mcp::tests`
incluent le parcours HTTP tiers avec découverte paginée, lecture de ressources,
prompts, accord, refus et rejeu. Les trois parcours `postgres_work_http_plan`
ont été exercés sans guides partagés, dont une reprise après échec de feuille
et la révocation de l’accès à l’annuaire. Cette preuve ne couvre ni tout
le catalogue MCP Python, ni la facturation du proxy pour les exécutions
distantes, ni la bascule des routes dont Python détient encore les workers.

Sur `0cca7096…`, 190 tests unitaires ciblés et 24 scénarios PostgreSQL
ont réussi, dont la publication ordonnée d’une collection sans ajout
d’URI technique dans l’objectif éditorial. Sur `24ab77e8…`, 191 tests
unitaires et 26 des 27 scénarios PostgreSQL ont réussi. L’échec reproduit
le refus de relance d’un élément bloqué par le filtre
`postgres_work_http_plan_inventory_retries_only_the_blocked_item`.

Le scénario `postgres_work_http_external_text` passe par les quatre routes
de contrôle du runtime. Même si la personne répond immédiatement, l’action
reste en attente jusqu’à la suspension de la tentative et à la reprise du
même acteur. Une seule revendication aboutit et un second reçu ne change pas
le résultat. Les tests de découverte MCP vérifient les services réellement
montés. Le chargement isolé des déclarations FastMCP de référence donne
307 noms distincts. Les 47 noms exposés par le serveur Rust à cette étape
ne suffisent pas à établir la parité du catalogue ni des effets.

Sur `7c1f0dfd…`, les deux parcours de collection passent. La relance ne
refait que l’élément bloqué, conserve les résultats précédents et refuse
une révision périmée. Le test `postgres_chat_http_plain_work` vérifie
également la directive humaine isolée et le refus d’un émetteur IA sur
le compositeur humain. L’essai des permissions distantes a identifié
une lecture concurrente du verrou pendant le retour arrière d’une
requête rejetée. Le retour arrière explicite et une attente bornée lors
de la vérification ont été rejoués dans les deux lots suivants.

Sur `11d45d9e…` puis `2ac52ab7…`, `postgres_work_http_external_text`
exige le principal système dès l’admission de Work. La session humaine
peut mémoriser son choix, le remplacer par une interdiction puis revenir
au mode de demande ponctuelle. L’arrêt forcé pendant une attente retire
le mandat et efface le secret scellé. Deux requêtes HTTP, une JSON et une
SSE, passent par le proxy géré sur un fournisseur synthétique. Après
changement de bail, le résultat agrège les deux appels physiques une
seule fois. Le second lot vérifie aussi le refus du troisième appel
après épuisement du plafond, la fermeture du contexte et la synthèse
après consolidation d’un enfant déjà enregistré. Le test injecte cet
enfant en base et ne qualifie pas sa création via MCP.

Les 191 tests unitaires ciblés de `2ac52ab7…` et les cinq essais du
CLI Claude en isolement passent. La lecture MCP d’annuaire après une
modification du poste d’un collègue et la relance d’un plan après erreur
fournisseur ont échoué sur cet instantané. Le scénario de collection et
celui du rapport bloqué ont des garanties distinctes. Les résultats
ci-dessus ne constituent donc pas une réception globale du moteur.

Sur `f5fdd72a…`, les groupes PostgreSQL de création, modification,
transfert et archivage Agent passent, ainsi que les trois tests des outils
Work et les sept tests MCP. La lecture de l’annuaire après édition est
désormais exercée avec des agents synthétiques distincts pour les deux
opérations. Le catalogue contient 58 noms publics, 60 utilisables dans Work
et 3 dans Chat. Ces ensembles se recouvrent. Le protocole du proxy distant
est vérifié pour Chat et Responses en JSON et en SSE. La cinquième requête
est refusée au plafond de quatre appels. La fin de la tâche retire le droit
d’utiliser la passerelle. Une pause utilisateur pendant l’attente d’un enfant
reste effective même après la fin de cet enfant.

Les profils et modèles LLM ont fait l’objet de 43 comparaisons HTTP
sur l’image `10092c58…`. Sept opérations supplémentaires sont routées
vers Rust, soit 28 sur 78 au total pour le domaine. L’activation d’un
profil et sa suppression restent gérées par Python tant que ses workers
conservent en mémoire le profil actif.

Sur `93faaadb…`, les quatre lectures de connexions et de services de
l’agent passent dans le scénario PostgreSQL `app::mcp::tests::`. L’image
`b5d54ccd…` passe les 53 comparaisons HTTP avec Python et Nginx. La liste
des fournisseurs et le détail d’un fournisseur rejoignent les routes
communes à Vite et Nginx, soit 30 opérations LLM sur 78. Les essais
couvrent les filtres, les accès anonymes et refusés, les identifiants
absents et le masquage des secrets.

Le parcours `postgres_work_http_explicit_exec` échouait sur `93faaadb…`
après une pause prise à la suite d’une décision de routage. La reprise
cherchait la référence propre à Chat sur une demande autonome. Sur
`22bba642…`, le test passe aussi pour l’effort explicite et le choix
sans dispatcher. Les scénarios de reprise de collection, de synthèse
après épuisement des tentatives et de questions dans Chat passent avec
un répertoire de compétences vide. Les dialogues entre agents, les plans
imbriqués et les changements dynamiques de plan restent à qualifier.

Sur ce même instantané, `postgres_work_http_external_text` passe avec
deux cycles d’autorisation successifs. Le premier accord ne peut être
consommé pendant le second arrêt. Il reste utilisable une fois après
le refus de la deuxième action. Chat, Responses, Compact et Messages
emploient le modèle du profil de l’agent. Les sept appels facturables
coûtent au total 1,75 crédit synthétique. Le huitième est refusé.
Les 191 tests unitaires ciblés et les cinq essais du CLI passent.
Le scénario MCP reste en échec lors de la création d’une connexion
après approbation. La suite doit être rejouée avec le type de paramètre
attendu par le service de calendrier.

Le rejeu avec un paramètre de calendrier de type mot de passe est vert.
Sur `b6ae4c6f…`, les sept scénarios MCP et les quatre scénarios Work
valident notamment le portrait généré avec accord, le changement de
tarif avant exécution, l’annulation et le rejeu sans second paiement.
Les 35 outils du service Agent sont enregistrés pour MCP et Work.
Le test de révocation pendant un flux SSE détecte toutefois un appel
facturable absent du journal. Sur `a0eeb546…`, les huit appels à 0,25
sont comptés, la réponse révoquée reste inaccessible et le neuvième
appel est refusé. Le parcours Work explicite reprend un premier accord
depuis un journal v1 puis le suivant depuis un checkpoint Rig v2.

Sur `51a8a55b…`, le binaire commun de tests lancé avec
`cargo test --locked --offline --bin galaris-backend --no-run` puis
exécuté par filtres sur PostgreSQL éphémère valide les quatre scénarios
de récupération d’inventaire, les quatre scénarios Codex et de repli,
la liste et le détail Work dans Chat et la révocation avant livraison.
Une pause Work reste à rejouer avec le compte réactivé dans sa fixture.
Le rapprochement de l’inventaire FastMCP dénombre 82 noms enregistrés
sur 307, dont 75 en MCP public, 81 dans Work et 5 dans Chat avec
recouvrement. Cet inventaire mesure la découverte et ne garantit pas
l’exécution de toutes les variantes. Avec l’image `3260ce6f…`, les
98 comparaisons de lecture LLM à travers Nginx concordent, dont
10 refus anonymes, 10 refus de droits et 6 absences. Le routage
de trois chemins supplémentaires de découverte porte le pilote à
34 chemins LLM sur 78.

Sur `6f1211ae…`, les quatre scénarios Work et les sept scénarios
MCP passent. Les écritures de modèles ont été comparées à travers
Nginx avec l’image `f17d5a24…`, y compris un doublon, les refus et
le retrait des références au profil après suppression. Les trois
écritures portent le pilote à 37 routes LLM sur 78.

Sur `93ff4afe…`, le même binaire ciblé passe 191 tests unitaires,
5 essais CLI et 50 exécutions de tests PostgreSQL. Le scénario
`postgres_chat_http_plain_work` soumet deux fois le même `work_run`,
observe un seul Work, son dispatch, son exécution et la notification.
Le scénario `postgres_chat_text_directory` vérifie les contrôles
après suppression du plafond fixe de deux appels au profit du budget
configuré. Dans `postgres_work_http_external_text`, un jeton de
runtime et son contexte permettent de déléguer un objectif texte à
un autre agent interne du même propriétaire dans la même équipe.
Un rejeu renvoie la même URI, des arguments différents sont refusés,
la sortie de l’équipe retire la lecture de l’enfant. Après exécution,
la pause humaine est conservée jusqu’à la reprise et la synthèse
intègre la réponse de l’enfant. La délégation de ressources et les
changements de travail en cours restent à qualifier.

Sur `2383669e…` puis `3da6c4a5…`, le test HTTP Work interrompt la
génération après `contact_create`. La reprise relit la transcription
chiffrée et vérifie les reçus du harnais. Les trois appels physiques
ne créent qu'un contact. La délégation entre responsables distincts
fonctionne dans une même équipe sans emprunter le fournisseur privé
du destinataire. Le second binaire passe 247 contrôles ciblés, dont
l'amendement Chat et le refus d'une révision périmée. L'image
`5502cf4d…` passe 165 comparaisons LLM et les essais d'effets Ollama
sur serveur synthétique. Les 47 routes LLM transférées incluent
la gestion des modèles et les écritures de fournisseurs.

Sur `73f13b62…`, 248 contrôles ciblés passent. Le parcours
`postgres_work_http_internal_delegation_waits_for_one_proven_contribution`
suspend la tentative du parent pendant l'exécution de son unique
enfant, puis reprend la synthèse. Le parcours Chat remplace un travail
terminé. L'image `d83b53bf…` passe 196 comparaisons de lectures et
huit comparaisons de comptage Anthropic sans ouvrir d'appel facturable.
Nginx et Vite orientent alors 53 routes LLM sur 78 vers Rust.

Sur `6ceb0154…`, 248 contrôles passent et deux échouent sur la
création déléguée de connexions Services. Le contrôle de portée
réutilisait les choix d'Agent et rejetait la portée personnelle de
Services. La série PostgreSQL inclut le remplacement en file occupée,
la vérification du contenu de la synthèse et la révocation d'un
observateur en cours de flux. Ces parcours ne qualifient pas encore
la reprise après perte de bail, ni toutes les mutations MCP.

Sur `ad8754cd…`, les 251 contrôles du lot passent, dont les deux
créations de connexion précédemment refusées. Le catalogue MCP expose
106 noms publics, 107 dans Work et neuf dans Chat. Leur union contient
108 des 307 noms de la référence. Une inscription au catalogue ne
qualifie pas toutes les variantes de l'outil. Les douze lectures du
Lab incluent les mécanismes, modèles, jeux de données, cas, exécutions,
résultats et campagnes. Le reçu Work devient inutilisable après retrait
de l'autorisation. Les images `6db37fde…` puis `f73d848a…` passent
respectivement 211 et 217 comparaisons LLM. Les essais de déconnexion
acceptent les deux représentations historiques d'un défi absent.
Le remplacement du profil actif réconcilie la mémoire, la suppression
d'un autre profil ne déclenche pas de demande. 59 routes LLM sur 78
sont alors dirigées vers Rust dans Nginx et Vite.

Sur `5808441d…`, les cinq parcours Chat passent, dont la création
d'un travail avec décision EXEC, sa délégation, la synthèse puis
la notification du parent seul. Quatre lectures MCP supplémentaires
couvrent les paramètres par défaut du Lab, les évaluations humaines
et agentiques et les opérations paginées par caractère. L'essai de
mise à jour de service échoue avant le nettoyage des fixtures. Les
scénarios de passerelle Work et d'appel de fonction Chat échouent
en parallèle puis passent séparément sur le même binaire. La cause
de ces deux échecs reste à établir.

Sur `908266a9…`, les 217 lectures LLM concordent et les deux
opérations OAuth sont exercées avec un émetteur synthétique et
18 comparaisons des refus. Le pilote Nginx et Vite atteint 61 routes
LLM sur 78. La reprise de Chat après révocation du collègue laisse
une livraison en attente. Sur `b0c50c41…`, le même parcours clôt
le travail en erreur et écarte la livraison. Les 209 contrôles ciblés
passent, dont la mise à jour de service et la reprise de Work après
création d'un contact, sur pause ou perte du bail d'inférence.

Sur `c3837ef5…`, la lecture MCP des paramètres par défaut du Lab
échoue après mutualisation de la pagination. Sur `d04962c3…`, les
221 contrôles ciblés passent avec le même scénario, huit lectures
Process et six lectures Lab supplémentaires. L'union des catalogues
MCP public, Work et Chat couvre 131 noms sur 307. Les essais HTTP
de délégation couvrent une décision du modèle et une exécution
forcée, chacune avec et sans révocation. Le scénario Work de double
expiration des baux conserve le reçu de création du contact. Celui
de reprise après accord retrouve aussi la lecture autorisée. Chacun
vérifie un seul nouveau contact, un identifiant logique stable, une
nouvelle tentative et la somme des dépenses. Les commandes locales
`bash artifacts/memory-lexical/groups128.sh 128` et
`bash artifacts/memory-lexical/units91.sh 128` utilisent le même
binaire de test sur des données synthétiques. Le premier script
inclut le second.

Sur `02f30a98…`, les commandes locales `groups129.sh 129` et
`dispatch129.sh 129` dans `artifacts/memory-lexical/` exercent 236
contrôles ciblés. Après pause ou expiration, le travail dont la décision
EXEC venait du modèle réutilise le reçu sans rouvrir le dispatch.
Sur `7611f9e6…`, les 11 tests PostgreSQL d’administration Agent, les
quatre tests Harnesses et les parcours de contrôle utilisateur passent.
Le test de passerelle externe dépasse le délai du fournisseur puis passe
isolément sur le même binaire. Le scénario étendu des plans expire son
jeton de test de 120 secondes. Les parcours suivants émettent chacun un
jeton indépendant de même durée.

Sur `75dff02f…`, les contrôles d’accès MCP et Work couvrent aussi
les révisions BPMN. Le catalogue atteint 143 noms distincts sur 307,
dont 139 publics, 141 dans Work et 10 dans Chat. Les mêmes noms
peuvent figurer dans plusieurs catalogues. Cette mesure compte les
inscriptions et ne prouve pas la parité de chaque variante.

Le pilote LLM construit sur `6cd2f6a4…` couvre les 78 routes directes.
Les 217 comparaisons HTTP Python, Rust et Nginx et la reprise autonome
des trois commandes sur données synthétiques ont abouti. En coexistence,
les huit points d’entrée de génération avec contexte Run ou Deep restent
attachés au propriétaire de l’exécution. Le contrôle par les en-têtes
est également exercé avec Vite. Les résultats HTTP ne qualifient pas
tous les formats des fournisseurs.

Sur `53b1f2a3…`, un transfert d’agent laissait une commande de gestion
passer sous son ancien propriétaire. Sur `3e5fd68e…`, les tests
`postgres_inference_http_management_visibility_does_not_transfer_execution_authority`
et `postgres_inference_historical_owned` refusent la commande et le
débit après transfert. Le test
`postgres_agent_work_inference_stays_with_its_lease` vérifie la reprise
du texte historique et le refus d’une substitution sur le travail ou
sa tentative. Les versions Pydantic 1 à 5 restent lisibles. Seuls les
tours textuels compatibles avec l’entrée autorisée sont repris.
Les historiques d’outils étrangers restent chez leur propriétaire.

Le même lot vérifie les mutations de Skills et le lancement Process
depuis MCP sur PostgreSQL jetable. Les trois montages de stockage ont
été exercés en lecture et écriture croisées avec l’image `90bbc01a…`.
Le catalogue atteint 155 noms sur 307 dont 151 publics, 153 dans Work
et 10 dans Chat. Deux échecs restent à rejouer sur ce lot de 227 tests,
l’accord d’annulation documentaire et la sortie structurée avec appel
de fonction dans Responses.

Sur `8b179986…`, le contrat `app.harness/durable-resume` est branché.
Les tests PostgreSQL `postgres_work_http_explicit_exec` et
`postgres_work_native_recovers_durable_results_and_preserves_cancellation`
ont retrouvé les reçus après interruption, pause ou expiration des deux
baux. Le nombre de contacts créés reste inchangé à la reprise. Le coût
antérieur reste imputé et un résultat tardif ne remplace pas l’annulation.
Le CLI Claude épinglé a repris un historique Python, puis les scénarios
d’accord et de refus de lecture d’équipe avec et sans lecture antérieure.
Ces contrôles ciblés laissent ouvert le contrat de parité du catalogue.

Sur `1c014dfd…`, quatre scénarios PostgreSQL avec le CLI Claude officiel
ont exercé le répertoire de l’agent en Deep et les décisions du navigateur
pour `team_list`, `team_members` et `agent_list`. Le refus ne livre aucune
ligne de l’annuaire. Le rejeu HTTP avec l’image `89e5e12d…` a repris cinq
demandes historiques après arrêt de Python. Les commandes répétées n’ont
pas doublé les appels au fournisseur synthétique.

Sur `c55a4bcd…`, le scénario
`postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope`
vérifie la lecture et la comparaison de versions, le partage avec version
attendue, ainsi que l’analyse de texte natif et son annulation. Le
fournisseur HTTP synthétique reçoit un appel d’extraction et une synthèse.
Les documents visuels et les anciennes délégations opaques restent à qualifier.

Les refus sous verrou de 60 ms reproduits sur ce lot ont disparu sur
`d0c620fc…` avec les mêmes tests Work et Deep. La révocation pendant
l’attente interdit toujours l’appel. Les sept tests PostgreSQL de
`app::mcp::tests::` passent, y compris le graphique éditable et les
réessais Process. Le test des mutations Work a exigé une pile élargie
pour son rejeu isolé. Le retour de Compact dans Responses a reproduit
une erreur 422. Le relevé de 178 noms sur 307 mesure l’enregistrement,
sans garantir la parité des effets ni des accords.

Sur `985298c1…`, la reprise de Compact dans Responses réussit.
Le lanceur de qualification sélectionne désormais l’exécutable annoncé
par Cargo. Le changement de dépendance pour les décimaux avait modifié
le nom du binaire. Les résultats du premier passage sur l’ancien binaire
sont écartés. Le rejeu du bon exécutable passe sur la pile standard.
Sur `a735466d…`, les cinq parcours Work et les sept scénarios MCP passent.
`postgres_work_documentation_reads_require_both_accounts_and_bound_source`
interroge la ressource Data créée par le Work, refuse une version périmée
et invalide le reçu après révocation du compte File Sharing. Les tests de
`app::document::data_query` couvrent les totaux décimaux avant pagination,
les champs absents, les valeurs nulles et la limite de taille.

Sur `4f199d15…`, les trois parcours du CLI officiel passent, dont
`postgres_agent_official_claude_deep_resumes_agents_ask_after_enabled_list`.
Après une première lecture autorisée de `team_list`, le navigateur peut
autoriser ou refuser `agent_list`. La révocation du premier droit après
accord termine la demande sans nouvel appel au modèle ni reçu d’annuaire.
Les trois échecs restant sur ce lot de 223 tests concernent la décision
Process par modèle et les accords de modification Agenda et Lab.

Sur `a0a03ad7…`, les 225 tests ciblés passent. Le lot regroupe 198 tests
hors base et 27 scénarios sur PostgreSQL jetable, dont un avec le CLI
Claude. Les filtres `app::mcp::tests::` et
`app::work::execution::tests::native_tools::` vérifient les accords par
couple Service et outil, l’identité du demandeur et le rejeu sans double
effet. Les onze commandes Lab couvrent la création, la modification,
la copie et la suppression d’expériences et de cas, la notation attribuée
à l’agent et l’arrêt puis la suppression d’un benchmark. La validation
des cas prêts reste limitée à Dispatcher et au suivi d’objectif.
Les tests `postgres_process_model_gate_releases_only_the_current_branch`
et `postgres_services_calendar_starts_linked_process_once_and_checks_live_authority`
couvrent les sorties typées, la révocation avant appel et l’unicité
de l’exécution liée à un événement. Le relevé de 203 noms MCP sur 307
ne vaut pas réception du transport. La coexistence conserve le point
d’entrée MCP public et les contextes d’exécution chez leur émetteur.

Sur `5fa28e54…`, les filtres PostgreSQL `app::mcp::tests::` et
`app::work::execution::tests::native_tools::` passent chacun sept
scénarios. Le transport MCP sur données synthétiques exerce les sept
outils Topic, dont le déplacement, la scission et la fusion avec décision
et rejeu. Le reçu distingue la sélection avant accord de sa destination
après exécution. Le catalogue et les éléments sont filtrés par agent,
les documents exigent aussi les droits du responsable. Les tests Lab
couvrent désormais le rattachement et le retrait d’un Work, ses diagnostics,
la pagination Unicode du contenu et l’annulation d’une opération en file.
Le lot 154 a obtenu 237 réussites sur 238 au premier passage. Le filtre
`postgres_work_http_external_text_keeps_one_call_and_discards_revoked_answers`
est passé isolément sur le même binaire. Le lot 155 vérifie également
`voice_turn_get` avec accord et refus de réutiliser un reçu après modification
de l’objectif. Sur ce lot, 219 des 307 noms de référence sont enregistrés
dans au moins un contexte. Ce décompte ne mesure ni les variantes de schéma
ni les droits par moteur.

Sur `d713f55c…`, le lot 160 (`groups160.sh 160` dans
`artifacts/memory-lexical/`) a obtenu 253 réussites sur 254 avec la
pile standard. Les sept scénarios MCP et huit scénarios d’outils Work
passent, dont la consultation multimédia sous accord, le filtrage des
appels d’un tour Chat et la recherche lexicale de documents Texte.
La recherche par nom ne renvoie aucun extrait. La révocation du partage
retire le résultat et interdit de reprendre le reçu. Les filtres
`postgres_deep_native_sources_recheck_agent_and_requester` et
`postgres_agent_origin_permissions_and_leases` vérifient ces droits en
Chat et Deep interne. Les sept parcours `postgres_chat_http_plain_work`
et la synthèse mémoire avec envoi en salon passent aussi. Le test
d’admission des embeddings en saturation, en échec sur `8c384714…`,
confirme désormais l’attente et le refus après révocation.

L’échec restant du lot 160 est le HTTP 409 sur une réponse libre à une
question Process dans Chat. Le relevé du lot compte 230 noms sur 307
dans au moins un contexte, dont les 37 noms Process. Cette couverture
du catalogue ne garantit donc pas la réussite de chaque parcours.

Sur `8de88659…`, le parcours `postgres_chat_process_inputs_only_launch_the_assessed_dossier`
passe avec le worker d’extraction actif. Le lot 166 (`35d13244…`,
`groups166.sh 166` dans `artifacts/memory-lexical`) confirme ce parcours
et 254 autres scénarios. Le seul échec est le nouveau cas de repli du
profil de décision Process après indisponibilité du premier modèle.

Les neuf scénarios Work et les sept scénarios MCP de `batch166-ports.sh`
couvrent notamment le contrôle des deux comptes, les écritures Texte et
Data après approbation, la copie privée sans héritage des grants et le
rejeu sans nouvelle révision. La création du deuxième Work du test de
portée est effective depuis ce lot, car chaque révision initiale référence
désormais le Work auteur. Le parcours Goal hebdomadaire publie une seule
fois le verdict dans le document protégé. Le scénario
`postgres_goal_referrer_waits_reminds_and_resumes_once` vérifie la
libération du bail, le rappel, le refus après révocation et la reprise.
Le relevé `registration-166.tsv` recense 241 noms sur 307, dont 219 en
MCP public, 234 en Work et 43 en Chat. Ces ensembles se recoupent.

Le lot 167 (`fdb49098…`) valide le repli Process et les 256 autres
scénarios ciblés. Le lot 173 (`a60644ff…`) valide 28 scénarios, dont les
16 parcours Work et MCP des ports. Le seul échec concerne la réponse
humaine à un choix Chat. Après correction de la vérification de la
décision, les 31 scénarios de `groups175.sh 175` passent sur le lot 175
(`2a8b2cf2…`). Ils couvrent notamment la création d’un jeu de données
Process privé, l’annulation de campagne, la comparaison de runs Lab,
l’import de messages, la restauration d’un cas et la lecture IMAP.
Le test `registered_tool_definitions_are_unique_and_have_usable_input_schemas`
contrôle les noms et schémas du catalogue compilé. Sur les 307 noms de
référence, 256 sont enregistrés dans au moins un contexte et 231 sur le
serveur MCP public. Cette mesure ne garantit ni la parité des arguments
ni celle des effets dans chaque contexte.

Le lot 178 (`91a95e16…`, `groups177.sh 178`) isole les changements
agentiques sur la base compilable 176 pendant les modifications de
l’éditeur. Les 35 contrôles ciblés passent, dont la correction de la
référence JSON Schema imbriquée des traces mémoire, le refus du rejeu
après modification du message source et les mutations IMAP sous accord.
Sur le dépôt réuni, le lot 179 (`93fb79eb…`) passe 34 contrôles sur 35.
Le journal SMTP exige les deux compteurs de destinataires dès la
création. Le lot 181 (`2a2cfda4…`, éditeur et console du lot 179)
atteint 266 noms dont 241 publics. Sur 35 contrôles, deux restent
rouges à cette étape, le scénario SMTP et l’ancienne attente HTTP 405
pour DELETE Work. Le pilote expose désormais cette route et le rôle
limité à WORK_ACCESS reçoit un refus 403.

| Parcours | Qualification attendue |
| --- | --- |
| Inférence textuelle et structurée | Comparer les requêtes sémantiques, le flux `AIMessage`, le résultat `AIResult`, les compteurs d’usage et les erreurs avec les scénarios Python `back/tests/test_text_inference.py` et `back/tests/test_structured_inference.py`. Vérifier que la validation locale refuse une sortie hors schéma. |
| Fournisseurs | Rejouer les mêmes réponses synthétiques avec Pydantic AI et Rig Core. Qualifier chaque protocole et capacité avec son propre corpus, y compris les refus, les flux incomplets et les différences de paramètres et d’authentification. |
| Conversation | Vérifier les messages entrelacés, le résultat final, l’interruption et la confidentialité des métadonnées de runtime depuis le parcours ordinaire. Les `back/app/conversation/tests/test_runtime_stream.py` servent de référence. |
| Claude Agent | Exercer le CLI épinglé, le gateway Anthropic local et un fournisseur synthétique. Vérifier la filiation et le refus d’un appel tardif après perte du lease, la reprise Deep, l’arrêt et la préservation des reçus. Réutiliser les scénarios Python de `back/tests/test_embedded_claude_lineage.py`, de `back/tests/test_embedded_claude_deep.py` et de `back/tests/test_embedded_claude_rollback.py`. |
| Journal durable | Rejouer préparations, commandes idempotentes, pauses, arrêts, échéances et reprises en PostgreSQL. Vérifier le curseur SSE, l’unicité du résultat terminal, l’immuabilité des tentatives terminées et l’attribution des coûts aux appels physiques. Référence `back/tests/test_inference_lifecycle.py`. |
| Effets d’outil | Injecter un arrêt entre la réservation et l’effet, puis entre l’effet et son reçu. Vérifier les droits de l’appel repris, le reçu durable et le nombre d’effets externes. Référence `back/app/harness/tests/test_claude_mcp.py`. |

## Parité du domaine Travaux

La lecture Rust ne dépend plus de l’identité du scheduler qui a exécuté le
travail. Le parcours à rejouer part d’une base précédemment peuplée par Python,
ouvre la liste, un travail et ses enfants, puis lit sa dernière tentative et ses
coûts. Un rôle détenteur du privilège mais hors périmètre agent ne lit ni le
travail, ni ses descendants, ni leurs appels. `make tests-rust-work` cible les
scénarios HTTP et d’exécution propres au domaine. La suppression logique d’un
sous-arbre terminé conserve ses tentatives et exclut les descendants d’un autre
agent. La restauration concerne le travail sélectionné. Une exécution ou une
livraison encore engagée empêche la suppression. Un brouillon natif peut être
enregistré en pause. Sa reprise enlève la pause et réserve sa première tentative
dans la même transaction.

Les plafonds d’admission Rust comptabilisent les appels physiques de la lignée,
y compris ceux des travaux archivés, et réservent de la capacité pour les baux
encore ouverts. Une décision de dispatch acquise attend la capacité sans garder
son bail ni rejouer le modèle. La purge définitive ne vise que les succès dans
le périmètre autorisé. Elle préserve les résultats retenus, les reçus de plan et
la comptabilité nécessaire aux lignées encore ouvertes.

Le suivi de démarrage relit les jalons historiques et les intervalles réels du
journal LLM, sans charger leurs prompts ni les messages. Une mesure non observée
reste inconnue. Les intervalles qui se chevauchent ne sont comptés qu’une fois.

La commande HTTP `force-terminate` révoque le bail et ferme la tentative en
cours même depuis une vue périmée. Elle ne modifie ni une tentative déjà
terminée ni le résultat déjà enregistré. Les tests PostgreSQL exercent les
refus de droits, une trace qui conserve ses verrous de référence, une requête
Claude en attente et le rejet d'un résultat fournisseur tardif. Le suivi causal
des cycles Goal est branché après le commit Work et contrôlé par révision.
Quatre scénarios ciblés passent sur PostgreSQL jetable (`57bf1d6c…` avec
corrections de compilation Services seulement). Ils couvrent l’arrêt Work par
HTTP, la contention Topic–Work, la reprise de l’arrêt Goal après interruption
ou révision périmée et la conservation d’un objectif en pause ou terminé.
La reprise des autres effets durables reste à qualifier.

La route `retry` reprend un échec stabilisé du Work texte natif avec un reçu
physique exact. Trois essais ciblés sur PostgreSQL vérifient notamment qu’un
double POST ne crée qu’une admission, que la file attend un slot, que
l’ancienne tentative reste intacte et que seul le nouvel essai appelle le
fournisseur. Le rejeu des autres types de travaux et des effets distants,
`recover-call` et les outils MCP Work restent à porter.
La suspension sous bail, la suppression active et l’adoption des checkpoints
Python demandent une recette avec appel ou effet engagé, réponse tardive et
reprise sans rejouer l’effet déjà acquis. Il reste à enregistrer tous les
jalons natifs et à restituer le journal d’amendement et les attentes liées aux
autres travaux.
Le frontend reste partagé avec le backend Python de cette branche et
sélectionne le contrat à partir du mode de l’instance.
Dans le Chat, les 15 tests ciblés du client ont vérifié le choix de `@work` et
`work_requested` en mode Rust, et le maintien de `@task` et `task_requested` en
mode Python. TypeScript et la parité des catalogues i18n sont passés sur cette
copie. Les 27 scénarios Chromium ciblés de brouillon et d’accueil Chat passent
aussi avec le banc de composants. Ils ne qualifient pas le parcours Chat de
l’application assemblée. Sur l’instantané Rust `4bb178512623…`, les 268 tests
unitaires et cinq scénarios CLI passent. Sur PostgreSQL, 106 scénarios passent et
trois échouent dans Chat, Conversation et Services. Leurs trois scénarios
ciblés passent après correction des fixtures. Pour Conversation, le transport
simulé vérifie que l’effort explicite atteint la préparation et l’exécution du
Work. Le rejeu intégré `4f156bfd…` s’est arrêté avant les tests sur une erreur
de compilation Topic depuis corrigée. Le rejeu `8ce7df30…` a compilé le
backend et fini avec 318 tests unitaires et cinq scénarios CLI réussis. Sur
PostgreSQL, 141 scénarios ont réussi dont les trois régressions ci-dessus. Deux
ont échoué, dans l’annuaire Mail et dans la fixture des équipes. L’annuaire
repasse sur sa fixture corrigée (5 tests Mail réussis au total avec le statut
et le journal entrant). Après correction de la fixture Team, trois filtres
HTTP passent sur les binaires de l’instantané `a58b8b7f…`, chacun sur une base
PostgreSQL neuve. Ils couvrent l’administration des équipes, l’appartenance des
agents avec révocation des droits Document et rollback, et la lecture privée
des appels LLM en cours. Aucun de ces résultats ciblés ne vaut réussite d’un
nouveau rejeu intégré complet ni réception de ces modules.

Le rejeu `4a41bf73…` a terminé avec 323 tests unitaires, cinq scénarios CLI
et 149 scénarios PostgreSQL réussis sur 152. Mail et Team repassent dans ce
lot. Les trois échecs concernent le transfert de gestionnaire Agent, le suivi
Multimédia et un scénario Work. La fixture Agent a été corrigée après
reproduction isolée. La fixture Work et le correctif de l’identifiant du jeton
Multimédia passent séparément sur PostgreSQL jetable. Le test du worker
Multimédia confirme zéro appel fournisseur sur un montage en lecture seule,
puis une seule livraison et un reçu durable sur son équivalent inscriptible.
Le volume partagé reste en lecture seule et l’admission MCP publique de ce
worker n’est pas branchée.

Le rejeu `0ff21e82…` termine avec 342 tests unitaires, cinq scénarios CLI et
175 scénarios PostgreSQL réussis sur 177. Les parcours Agent, LLM et Contact
précédemment rouges passent. Les deux échecs restants concernent les fixtures :
le rôle supplémentaire du test Goal ne renseignait pas `is_default`, et le
filtre Agent sélectionnait un test de définition DbAdmin qui exige sa base
dédiée. Sur le même code de production, les trois tests ciblés de `run-now`
repassent après correction des fixtures Goal. Ils vérifient le refus et la
reprise après rollback, l’admission concurrente sans double création de cycle
et l’exécution Work unique avec un fournisseur de test. Le scénario DbAdmin
passe dans sa porte dédiée. La suite intégrée complète reste à rejouer.

La cadence Goal est désormais projetée dans Agenda et matérialisée par le
worker supervisé. Sept tests ciblés couvrent l’heure locale et les transitions
DST, les UUID de passage, les refus sous droits révoqués, la concurrence,
la reprise et la non-régression de `run-now`. Le port Work terminal est
aussi éprouvé via le vrai worker. Il transmet l’essai, la révision, le coût
et le contexte du cycle exact après libération du bail, sans rouvrir l’issue.
La clôture applique le résultat au cycle et à la révision exacts, préserve
la pause et le contexte, et continue sans appel uniquement si aucun modèle
Decision n’est configuré. Cinq tests ciblés passent. Six autres tests
PostgreSQL sur un overlay de `f28a7308…` qualifient le modèle Decision
configuré. Il reçoit le texte entier du document de preuve et produit un
verdict `CONTINUE` ou `STOP` journalisé. Un changement de révision, de
portée ou de pause invalide le verdict. Le même jeu de preuves payé n’est
pas resoumis. Un fournisseur synthétique qui renvoie 503 laisse Goal en
`CONTINUE` sans repli texte. Work et les droits de lecture LLM sont rejoués.

Le gel suivant `f834ff41…` s’arrête à la compilation et n’exécute aucun
test. Le builder omettait le portrait incorporé de l’agent intégré, et le
fichier qui expose la politique d’effort Groq n’était pas encore dans la
capture. Le builder corrigé embarque exactement les octets du portrait de
référence (`f4b53553…`, vérifié dans l’image sans réseau). L’export Groq est
présent dans les sources, mais le prochain gel doit encore compiler et rejouer
le proxy et Rig avant la réception du bridge.

Le gel `12e34959…` compile et passe 357 tests unitaires, cinq scénarios CLI
et 183 scénarios PostgreSQL sur 184. Les deux échecs du gel précédent sont
résolus. L’unique échec actuel survient avant l’appel HTTP du proxy LLM : la
fixture ne renseigne pas `llm_profiles.created_at`. Corrigés et recompilés,
ce scénario et le nouveau scénario Mistral atteignent la route mais renvoient
502. Un rejeu loopback sur le runtime assemblé isole la cause. Le fournisseur
répond 200, Rig comptabilise l’usage et rend la raison `length`, puis la
façade agentique stricte rejette le texte. Avec le correctif, les deux tests
HTTP PostgreSQL passent, proxy générique et Mistral. Le proxy conserve le
texte, l’usage et la raison de fin sur le trajet autonome. Un test dédié
confirme que la sortie agentique et la sortie structurée restent strictes.
Le test unitaire de
sélection et d’effort Groq passe sur ce gel. Un banc fournisseur ciblé plus récent
confirme séparément les douze cas Chat/Responses, dont l’omission de `null`
et le rejet avant réseau pour un modèle à raisonnement. Le test PostgreSQL
suivant confirme que le proxy appelle le transport Chat pour les connexions
API-key OpenAI, Groq, Perplexity et Anthropic, conserve la limitation Codex
et ne modifie pas le repli Perplexity du pilote natif. Le trajet catalogue
vers `/api/profile/openai/chat/completions` passe aussi sur PostgreSQL. Il
applique le modèle, la clé et l’effort exacts du sélecteur publié, vérifie
le budget et retire le choix à la désactivation. Le chemin texte JSON
Responses est maintenant distinct du proxy Chat. Cinq tests proxy sur
PostgreSQL, deux tests unitaires proxy et trois tests de non-régression
Agent, Codex et Perplexity passent sur un overlay de `f28a7308…`. Le
fournisseur reçoit le vrai `/v1/responses`, la clé et le plafond admis.
Identifiants et usage natifs sont conservés dans le JSON et le journal,
et les réponses incomplètes et le budget sont vérifiés. Le flux public
SSE texte Responses par clé API passe ensuite sur un overlay de
`f28a7308…`. Le vrai point d’entrée conserve les identifiants de réponse et
d’item et transmet un fragment déjà journalisé avant le terminal. Il ne
réémet ni terminal doublonné ni réponse tronquée comme un succès. Le
test couvre aussi l’annulation de la connexion, la réponse 429 et le refus
de rejeu après soumission. Le lot proxy PostgreSQL passe sept scénarios.
Sur `df7de984…` complété par un aiguillage réseau de test uniquement, le
vrai parcours Codex OAuth SSE passe aussi avec un émetteur synthétique.
Le propriétaire, le compte, le jeton et la variante rapide atteignent
le fil. Le second compte et le jeton révoqué sont refusés, sans soumission
supplémentaire. Les outils de Responses, Compact, l’entrée Anthropic
externe et les charges multimodales ou outils de Chat restent à qualifier.
Les deux routes Compact ont un port unary et un test écrit, mais aucun
rejeu fonctionnel positif n’est acquis à l’arrêt.

Le gel assemblé `f28a7308…` passe 376 tests unitaires, cinq scénarios CLI
et 203 scénarios PostgreSQL sur 209. Les six échecs se répartissent entre
l’isolation du compte Catalogue dans le test Documentation, la fixture
antérieure à la correction du sélecteur de profil, et quatre collisions
de fixture sur le code fournisseur `openai-codex`. Les deux tests de repli
repassent avec le même binaire sur une base neuve. Sur ce gel complété par
les corrections ciblées, le test Documentation réussit en présence d’un
autre compte Catalogue actif et le lot du sélecteur de profil réussit ses
neuf tests. Les cinq scénarios tarif → repli → OAuth passent consécutivement
sur la même base sans laisser de connexion Codex active. La contrainte SQL
reste inchangée. Le gel suivant `6c2f9b5a…` n’a pas lancé les tests, car le
worker et sa façade Agent appelaient des noms différents pour le même port.
Le gel `34e17be2…` a passé les deux contrôles Cargo sur les sources alignées,
mais le transfert Compose a réintroduit un fichier Rust périmé. Le runner
local envoie désormais une archive Rust nommée par son empreinte et vérifie
les fichiers dans chaque image avant compilation. Sur `40c7500e…`, le
binaire normal passe le contrôle, mais le nouveau test SSE Responses
s’arrête à la compilation. `efcb398e…` inclut les corrections du test, mais
pas encore la seconde moitié du nouveau raccord au driver. Ces instantanés
n’ont pas exécuté les tests intégrés et ne remplacent pas la preuve `f28a7308…`.
Le gel `df7de984…` compile les images runtime et de tests. La suite intégrée
passe 386 tests unitaires puis s’arrête sur les trois tests rouges Fireworks
introduits pour reproduire des écarts de transport. Les correctifs ne sont
pas dans ce gel. Le rejeu indépendant sur les mêmes images sort à 0 avec
les cinq scénarios CLI et les 231 scénarios PostgreSQL. Il ne rend pas les
trois unitaires Fireworks verts. Le correctif Fireworks passe ensuite ses
tests ciblés. Le nouvel assemblage `17285b63…` n’a pas lancé ses tests
car le reconciler du nouveau journal Memory ne compilait pas. Son
callback est corrigé. Le gel `6feb16db…` dépasse ce point, mais n’exécute
pas encore les tests intégrés. Il a capturé les raccords incomplets du
port documentaire MCP et de l’admission Conversation externe. Ces deux
raccords sont à vérifier ensemble avant le prochain assemblage. Le port
documentaire passe ses deux tests PostgreSQL ciblés après correction,
dont le refus après révocation pendant une réponse fournisseur 502.

Le transport natif Mistral a été comparé au bridge Python. Quatre tests
ciblés valident Chat, la vision Pixtral, la comptabilité et les embeddings
sur fournisseur HTTP synthétique. Les lots Rig (38) et embedding (3) passent
sur le même overlay. Le test de la façade OpenAI externe couvre maintenant
les contrôles de génération Mistral, mais pas les entrées vision/outils du
proxy partagé.

### Reprise des travaux et erreurs d’outils

Les deux signalements ci-dessous ont fait l’objet de reproductions sur données
synthétiques. Le bilan des 17 et 18 décembre 2026 figure à la suite des hypothèses
initiales.

- **Refus de validation MCP pris pour un effet incertain — cause confirmée.**
  Claude Agent a appelé `file_create` avec une URI de dossier au lieu de
  `document://`. Le serveur a refusé la création avant l’écriture, mais le
  journal a classé le refus en `outcome_unknown`. Le modèle n’a pas pu corriger
  l’appel. La reprise Claude n’a pas pu réconcilier cet effet inexistant, puis
  le changement de harnais a rendu le checkpoint incompatible. Le contrat Rust
  doit rendre au modèle le refus corrigible, préserver le brouillon et les
  reçus acquis, et bloquer le rejeu seulement si l’issue de l’effet est
  réellement incertaine. Un checkpoint incompatible ne doit être ni écarté
  silencieusement ni transmis à un autre harnais comme s’il était portable.
- **`work_resume` depuis le Chat sans relance observable — incident signalé,
  cause à établir.** Tracer du round à la tentative réelle : appel MCP, reçu
  (`resumed`, `retried` ou `unchanged`), état persisté, prise en charge par le
  scheduler et résultat visible. Un reçu de relance ne suffit pas à prouver
  que le travail a redémarré. Si la reprise n’est pas possible, le motif doit
  être visible depuis le Chat.

**Résultats du 17 décembre 2026.** Les contrôles utilisent PostgreSQL jetable,
le CLI Claude épinglé, le serveur Rust en profil `local` et des fournisseurs
simulés.

- [Création de document](../../back/app/work/native_router/tests/claude/documents.rs).
  En mode direct et sur approbation, le premier refus est journalisé comme
  `rejected`. Le modèle reçoit la racine attendue et réutilise le contenu.
  Une seule création est enregistrée, seul l’appel valide peut demander l’accord.
- [Relance depuis le Chat](../../back/app/conversation/work_command/tests/http/resume.rs).
  L’échec sans effet d’une exécution directe peut être relancé. L’arrêt du
  planificateur pendant les demandes répétées, puis son redémarrage, laissent
  une seule nouvelle tentative réussie et conservent l’échec initial à l’identique.
  Une pause manuelle se lève et une attente de clarification garde son motif.
  Un changement de révision par le planificateur n’invalide plus le reçu déjà
  accepté. Une nouvelle commande exige toujours une lecture à jour et les
  droits courants. La cause exacte du signalement initial reste inconnue.
- [Commande SSH](../../back/app/work/native_router/tests/claude/console.rs).
  Après perte de bail pendant une écriture, l’effet distant subsiste une seule
  fois et le serveur refuse la relance automatique.

**Complément du 18 décembre 2026.** Les parcours précédents ont été étendus
aux interruptions et aux changements de harnais.

- La passerelle de test intercepte le reçu de création après l’écriture et
  avant sa transmission au fournisseur. Avec ou sans approbation, une seule
  révision subsiste avec le contenu initial. Le journal conserve le refus et
  la création. Une relance reçoit HTTP 409. Cette coupure ne simule pas la
  destruction du journal chiffré.
- Une tentative Claude portant un ancien point de reprise interne reste
  intacte. Deux demandes depuis le Chat donnent `unchanged` avec un motif.
  Les [brouillons de la file historique](../../back/app/work/native_router/tests/legacy_handoff.rs)
  conservent leur protection contre les tickets copiés et les reprises ambiguës.
- Après réaffectation à OpenAI Messages, l’API acceptait une relance Claude
  sans effet et passait le Travail en `DISPATCH` avant le contrôle du
  planificateur. Le [contrôle d’admission](../../back/app/work/native_text/retry.rs)
  vérifie maintenant l’affectation avant d’émettre le ticket. Le planificateur
  répète le contrôle pour couvrir un changement ultérieur. L’API doit refuser
  la relance avec HTTP 409 et le Chat doit expliquer que rien n’a été relancé.
  Le retour au harnais initial permet de reprendre depuis la révision conservée.
- Avec deux rôles autorisés, retirer celui de la demande après l’admission
  permettait encore une troisième tentative et quatre appels au fournisseur
  synthétique. Le ticket de relance HTTP conserve désormais le rôle sélectionné.
  Le planificateur recontrôle ce rôle avant la capacité et la réservation.
  Les anciens tickets sans rôle restent lisibles.

## Parité du domaine Documents

### Suivi des routes HTTP

La référence contient **75 couples méthode/chemin** sur le routeur Python
`/api/documents`. Ce décompte ne comprend pas le relais `/api/datasets`, les
outils MCP ni les routes d’autres domaines. Le raccord d’une route Rust ne
signifie pas encore la parité de tous ses formats ou de l’ensemble de ses
branches d’erreur.

Sur `c40e9be4…`, **27 couples sont raccordés**, dont 12 ajoutés pour la
bibliothèque. `make tests-rust-document` passe sur PostgreSQL 17 jetable. Le
lot couvre création, renommage, déplacement et suppression confirmée des
dossiers, affectations unitaires, sous-documents, icônes privées et choix de
dossiers et mots-clés sous les droits de l’agent. Il vérifie les cycles, les
droits d’un autre compte, la révocation d’un accès hérité, le refus d’image
invalide et la préservation des sources. Dans Chromium, un dossier créé et
renommé depuis la bibliothèque est toujours visible après rechargement.

Sur `6604af14…`, **31 couples sont raccordés sur 75**. Les quatre lectures
supplémentaires exposent le partage d’un document ou d’un dossier, la
liste des pièces jointes et leur fiche. La même porte passe et vérifie que
le lecteur n’obtient pas les options d’administration du propriétaire,
que l’accès disparaît après révocation et que la liste n’inclut pas les
pièces jointes conservées uniquement pour l’historique. Elle exerce aussi
les métadonnées des pièces jointes Données et refuse un identifiant
appartenant à un autre document. Ce résultat porte sur les lectures, pas
sur la modification des partages ou des fichiers.

Sur `af09b142…`, **32 couples sont raccordés sur 75**.
`PUT /api/documents/{id}/summary` enregistre un résumé manuel indépendant
avec le profil éditorial 1. `make tests-rust-document` passe et vérifie le
refus des clients non compatibles, des versions périmées et des lecteurs,
le contenu UTF-8 ou base64, les mots-clés, la recherche, la temporisation
et l’absence de nouvelle révision du contenu principal. Chromium confirme
la saisie, l’enregistrement et la réouverture depuis l’éditeur Texte. Sur
ce même pilote, deux requêtes de bout en bout passent aussi pour Données et
Carte mentale sans créer de nouvelle révision. Les formats non raccordés
à la projection de résumé ne sont pas qualifiés par ce lot.

Sur le runtime `72b55b8e…`, **33 couples sont raccordés sur 75**.
`PATCH /api/documents/{id}/folder` modifie ou retire le chemin logique
`metadata.document_path` sans toucher au contenu, aux autres métadonnées,
aux droits ni au classement personnel. La porte `make tests-rust-document`
passe sur ce même binaire avec le banc corrigé (`baf058e8…`, contexte Rust
identique). Elle vérifie l’accès via un agent géré, le refus en lecture
seule, la réapparition du chemin dans les choix de l’agent et les éditions
concurrentes sur une même version. Elle couvre Texte, Données et Carte
mentale. La recette Chromium confirme par API le déplacement et la
conservation du classement à la racine.

Les familles qui restent à fermer incluent le tri et les actions en lot,
les mutations des partages et de la propriété, la suppression d’un document,
les révisions, le catalogue des formats et les imports
et exports, les opérations et aperçus de pièces jointes, les collections
partagées et les permissions des applications intégrées. Aucun de ces lots
ne doit être clos sur la seule présence des routeurs.

**`POST /api/documents/library/keywords` est porté.** Sur l’image
`130494555c50…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie le remplacement et le retrait
en lot pour Texte et Données, la casse Unicode, les droits humains et Agent
en vigueur, l’atomicité face aux refus et aux conflits, et un seul succès
entre deux requêtes concurrentes. Le contenu, les révisions et le classement
personnel restent inchangés. La bibliothèque et l’index PostgreSQL relisent
le résultat canonique. La projection secondaire du graphe reste à traiter
dans `app.memory`.

**`POST /api/documents/order/batch` est porté.** Sur l’image
`6751feb72f49…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie l’ordre de sélection sur
210 documents, le déplacement en dossier, sous un document ou à la
racine, le tri sans déplacement, et le rejet d’un lot entier en cas
d’ancre périmée, de cycle ou de document inaccessible. Les droits hérités
sont accordés puis révoqués au déplacement du propriétaire. La position
personnelle du lecteur, le contenu et les révisions restent intacts.

**`PUT /api/documents/order` est porté.** Sur l’image
`68c262108c61…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours HTTP vérifie le glisser-déposer
unitaire de dossiers et documents, la conservation de l’ordre des éléments
masqués par les filtres, les dossiers avant les documents, les ancres périmées
et le rejet des cycles. Le tri de liste préserve le classement personnel et
les documents. Le déplacement d’un dossier accorde puis retire les droits
hérités à ses descendants sans effacer le classement du lecteur.
Le déplacement en lot repasse sur la même image.

**`PUT /api/documents/order/sort` est porté.** Sur l’image
`bf8e5d12fdd2…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie les deux sens du tri, les
accents, les graphies Unicode équivalentes et l’ordre des éléments à la
réouverture. Les dossiers restent en tête et les documents en lecture
seule participent au tri. Le tri de la racine ne modifie ni les
sous-dossiers ni la liste personnelle. Le contenu, les versions et le
classement d’un autre compte restent intacts. Les déplacements unitaire et
en lot repassent sur la même image.

**`PUT /api/documents/{id}/sharing-level` est porté.** Sur l’image
`669741ca8c5b…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie la réouverture du partage,
les droits privés, publics et d’équipe, un gérant d’agent sans privilège
administrateur et le refus d’un rédacteur qui ne gère pas le partage.
Un enregistrement à l’identique ne transforme pas les droits hérités en
droits directs. La révocation retire immédiatement les droits hérités sur
les descendants sans retirer le droit direct de lecture. Deux modifications
sur une même version donnent un succès et un conflit. Les sources et
révisions des documents restent inchangées.

**`PUT /api/documents/{id}/sharing` est porté.** Sur l’image
`fed33b888b66…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie la modification et le retrait
d’un droit individuel pour un utilisateur, un agent ou une équipe. Seul un
`null` explicite demande le retrait. Le retrait d’un droit direct ne retire
pas celui qui reste hérité et laisse intacts les autres destinataires,
le niveau public et la règle historique de groupe. Un changement sur une
version périmée est refusé. Les sources et les révisions restent inchangées.
Le remplacement complet du partage repasse sur la même image.

**`PUT /api/documents/tags/{id}/sharing` est porté.** Sur l’image
`d78dcaaf6d8e…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le partage se propage aux sous-dossiers et
aux documents du propriétaire, même sous un document reçu qu’il ne
republie pas. Une révocation retire l’héritage sans effacer les droits
directs. Une erreur injectée sur un descendant annule toute l’opération.
Le test vérifie aussi le conflit de version, l’accès du seul propriétaire
à la gestion du dossier et l’absence de modification du contenu.
Les routes de partage des documents repassent sur la même image.

**`PATCH /api/documents/{id}/owner` est porté.** Sur l’image
`d9230dc1044c…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie les transferts entre
utilisateur et agent autorisés, le maintien du droit d’écriture de
l’éditeur réel et le retrait du droit direct redondant du nouveau
propriétaire. Les droits hérités suivent le nouveau propriétaire et les
placements personnels restent intacts. Les mots-clés modifiés sont
normalisés et recherchables sans nouvelle révision. Une erreur injectée
dans la projection annule le transfert. Le test vérifie les versions
périmées et le refus du transfert d’un document contrôlé par un Goal.

**`POST /api/documents/library/owners` est porté.** Sur l’image
`dfcda2d054cc…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie le transfert à la limite du
contrat de 5000 documents, les refus d’accès, les versions périmées, la
protection des documents de Goal et l’annulation de tout le lot si la
projection échoue. Le cas parent et descendant sélectionnés recalcule
leurs droits à partir des propriétaires finaux, sans modifier les
placements ni les sources. Un changement de mots-clés dans le même lot
ne force pas de transfert. Le transfert unitaire repasse sur la même image.

**`PATCH /api/documents/{id}/global-access` est porté.** Sur l’image
`7d3a176a1124…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours reprend les requêtes versionnées de
la sauvegarde automatique de l’éditeur et vérifie les niveaux privé, lecture
et écriture. Un agent créé après l’ouverture reçoit le droit en vigueur.
La révocation retire immédiatement l’accès global, y compris aux
descendants, et préserve le droit direct de lecture. Le réglage local d’un
descendant reste distinct du droit hérité. Une mise à jour concurrente
fondée sur la même version est refusée. Les sources, les révisions et le
classement personnel restent inchangés.

**`PUT /api/documents/{id}/collaborators/{agent_id}` est porté.** Sur l’image
`bea65eac5104…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie l’octroi et la modification
du droit provenant de l’éditeur, pour un document détenu par un utilisateur
ou un agent. Un agent hors périmètre, un rédacteur non gestionnaire,
un droit redondant sur l’agent propriétaire et une version périmée sont
refusés. La sauvegarde en tant qu’agent réussit en écriture et est refusée
en lecture seule. La modification atteint les descendants autorisés et
laisse les autres droits, les placements, le contenu et les révisions intacts.

**`DELETE /api/documents/{id}/collaborators/{agent_id}` est porté.** Sur l’image
`92ee0678c171…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours retire le droit direct sur un enfant
sans annuler sa lecture héritée, puis retire le droit sur le parent et vérifie
la révocation sur les deux documents. Un retrait répété ne change pas la
version. Deux retraits concurrents avec la même version donnent un succès
et un conflit. Les autres droits et l’accès implicite du propriétaire
restent intacts. Un administrateur qui retire son seul accès ne reçoit pas
la fiche devenue inaccessible. L’octroi d’un droit repasse sur la même image.

**Point de reprise (2026-12-08) — migration en pause sur `dbadmin-rust2`,
branche `rust2`.** Le retrait d’un collaborateur ci-dessus est acquis. La
prochaine route, **`DELETE /api/documents/{id}`**, a été analysée côté Python
mais n’est ni implémentée ni testée en Rust. Reprendre par l’autorisation du
propriétaire ou de l’acteur explicitement sélectionné, la protection des
documents gérés et le recalcul des droits hérités chez les descendants. Le
contrat distingue la suppression logique d’un document Données par son
acteur et l’effacement du contenu et des références dans le cas général.
Vérifier que les fichiers encore référencés ne sont pas supprimés, puis
qualifier la route avec `make tests-rust-document` avant de l’inscrire parmi
les contrats validés.

La collecte Python de `back/app/document/tests` donne 476 cas, variantes
paramétrées comprises. Les consommateurs hors de ce répertoire, notamment le
relais Dataset, les outils de fichiers, Chat et Process, font partie de la
recette de bascule lorsqu’ils utilisent les façades Document. Chaque lot doit
associer ses scénarios Rust aux garanties de la suite Python correspondante.

La première tranche Rust ouvre un document existant, liste ses révisions
de contenu et lit une révision scellée. La récupération native renvoie les octets d’une source courante
ou historique, même si son format n’est plus enregistré. Le scénario
`make tests-rust-document` vérifie les droits directs et hérités, la révocation
malgré une projection obsolète, l’intégrité du contenu courant et l’exclusion
des brouillons de l’historique. Il s’inspire des scénarios de récupération de
`test_formats.py`, des restrictions de `test_document_grants.py` et de la
visibilité des révisions de `test_revision_batching.py`. Il ne remplace pas ces
suites complètes.

La deuxième tranche crée et rouvre les Documents vierges Texte, Données et
Carte mentale. Le scénario vérifie la première révision, la propriété humaine
ou d’agent, l’absence de droit implicite pour un agent désigné sur un document
humain et le rollback du document et de sa configuration de partage si la
première révision échoue. La création à partir d’une source reste à porter.

Les routes de lecture et de régénération du résumé sont branchées. Un scénario
HTTP sur PostgreSQL jetable et Rig relié à un fournisseur synthétique vérifie
la conservation du contenu, de la révision et des mots-clés, ainsi que l’absence
d’écriture après modification concurrente, révocation ou sortie rejetée.
Huit tests unitaires Document passent sur le même lot ciblé. L’édition manuelle
du résumé et les formats spécifiques aux plugins n’en font pas partie.

L’éditeur commun sauvegarde désormais un Document Données par
`PATCH /api/documents/{id}`. Deux scénarios HTTP ciblés sur PostgreSQL passent
pour le nouveau chemin et le relais historique Dataset. Ils vérifient les
octets JSON, les conflits, les droits vivants et la publication de la révision
par le worker existant. La restauration native d’une révision Données scellée
passe aussi sur PostgreSQL. Une seule des deux restaurations concurrentes
écrit, la révision restaurée est publiée à l’octet près, et les versions
antérieures, métadonnées et droits restent intacts. Le Texte riche et le
parcours complet de la bibliothèque restent ouverts. La route des branches
par agent est désormais branchée et vérifiée sur PostgreSQL. Elle calcule
comptes et mots-clés sous les droits actuels sans charger les corps. Les
retraits d’équipe et droits s’appliquent même si la projection est périmée.
Le `POST /api/documents/library` du frontend passe aussi sur PostgreSQL.
Il porte les filtres et facettes, le tri et les pages de 50 à 500 sans lire
les corps. Les métadonnées sont retirées dès révocation, même avec une
projection périmée. Pour le Texte riche, un test HTTP sur PostgreSQL et
disque, superposé à `f28a7308…`, reproduit le 404 de l’image intégrée
puis passe après raccord du GET de pièce jointe. Il qualifie les octets
exacts du SVG, sa CSP, le code servi en texte inerte, le périmètre du
document et l’accès historique révoqué. Deux contrôles File Share sur le
même binaire restent verts. Le PATCH de l’éditeur Texte passe ensuite sur
HTTP et PostgreSQL. Il conserve les images et les versions scellées,
normalise le HTML comme la référence sur 49 cas, refuse une annexe
étrangère et protège contre une écriture concurrente ou une révocation
en attente de publication. Les deux tests Données du même binaire sont
verts. La restauration Texte, son rendu navigateur, le seuil de
réindexation du résumé et les aperçus convertis restent ouverts.

La tranche suivante doit terminer l’édition et la restauration des Documents
Texte et Données par l’API native, y compris les conflits de versions et la séparation
des droits. Restent aussi la bibliothèque et ses actions,
l’administration des partages, les formats et conversions, les pièces jointes,
les applications Document, les intégrations MCP et fichiers, les automatismes
et la reprise complète des migrations historiques. La présence des modèles,
des privilèges et de tests DbAdmin ne démontre pas la parité applicative.

## Parité fonctionnelle d’Agenda, Services et Connexions

Le parcours d’un rappel lié à un processus doit aller de l’enregistrement de
l’événement à un résultat consultable, sans créer de Work. Pour le profil BPMN
local déterministe, Agenda relie le rappel au run dans la même transaction que
l’admission. Process fige la révision, avance les nœuds et journalise le résultat.
L’autorisation du processus est vérifiée à l’admission puis au démarrage. Un
rappel créé par un agent exige en plus un état permanent `enabled` pour
`process_start` sur sa connexion Process. Sur PostgreSQL jetable,
`make tests-rust-calendar` relit le résultat par l’API Process, vérifie que le
rejeu ne réserve qu’un run et un job, puis contrôle qu’une révocation avant
démarrage empêche l’exécution. Ce parcours n’appelle aucun fournisseur distant.

Ce profil n’exécute pas le BPMN général ni les processus n8n. Il ne remplace pas
non plus la découverte et l’exécution MCP. Avant la bascule, reprendre les
scénarios de `back/app/calendar/tests` pour les outils d’agent, l’agenda Mémoire,
les délégations et les fournisseurs distants. La parité de Services et
Connexions demande encore le catalogue administrable complet, la découverte et
le diagnostic MCP externes, et OAuth pour les connexions non Agenda.
Le prochain parcours de bascule doit faire découvrir puis lire le même agenda
par un agent via MCP, et vérifier qu’une révocation retire à la fois l’outil et
les occurrences fournies automatiquement. Les contrats de référence sont
`back/app/calendar/tests/test_context.py` et
`back/app/services/tests/test_agent_registry.py`. Pour l’administration, suivre
notamment les scénarios de `test_service_catalog.py`,
`test_service_deletion_http.py` et `back/app/connection/tests/test_mcp_oauth.py`.

Le provisionnement des huit comptes obligatoires passe sur PostgreSQL jetable.
Il est appelé dans la transaction de création Agent et respecte les choix
explicites existants. La preuve ciblée couvre le cas du renommage Task–Work et
la conservation d’un canal Chat historiquement inactif. Sur le serveur assemblé
`ee3075ed…`, `POST /api/agents` refuse l’anonyme puis crée l’agent et les huit
comptes, sa rétrospective, le document de suivi privé et le plan futur. Le rejeu
du test HTTP ciblé couvre aussi le rollback des effets, les droits et la course
sur le code. Sur `0ff21e82…`, les trois filtres HTTP de préparation, édition
et archivage passent avec les projections Document et Skills. Édition et
archivage sont raccordés depuis ce rejeu. Le smoke HTTP sur le serveur assemblé
`12e34959…` confirme création et relecture, quatre catalogues, édition puis
archivage masqué en 404, en conservant l’ancienne identité après recréation du
même code. L’écran et le bootstrap de l’agent intégré restent à qualifier.
Le routeur d’ajout et suppression manuels d’avatar est également monté
après trois tests ciblés. Ces tests vérifient quatre formats, l’orientation,
la lecture du JPEG enregistré et les refus sous droits révoqués. Sur le
serveur assemblé `df7de984…`, le parcours HTTP confirme ajout, JPEG
enregistré et relu à l’identique, effacement et refus après révocation.
Le port de génération passe un test HTTP ciblé sur `f28a7308…` complété
par ses sources, ainsi que la non-régression de l’ajout manuel. Le modèle
image, le budget et la portée sont vérifiés avant soumission. Le fournisseur
synthétique observe le permis et l’appel durable avant de répondre. Le JPEG
est ensuite relu sous les droits habituels. Une révocation ou une édition
en vol préserve l’ancien portrait, sans effacer l’usage du fournisseur.
L’assemblage de ce nouveau trajet et les autres fournisseurs ou entrées MCP
restent à qualifier.
La montée depuis la base Python de référence transfère Voice et Conversation vers Chat sans
écraser les politiques. Les combinaisons historiques conflictuelles sont
refusées plutôt que supprimées.

### Suivi des routes Auth

| Route | État dans `dbadmin-rust2` | Preuve et suite |
|---|---|---|
| `POST /api/auth/register` | Assistant initial raccordé et exercé sur installation neuve | Image Rust `d8f688260577` et PostgreSQL 17 jetable. Le 201 donne accès à l’assistant géré et à son JPEG, avec 17 connexions actives et trois compétences spécialisées. Un échec injecté dans un droit laisse le compte créé, annule l’assistant et permet à DbAdmin de reprendre. Une modification du compte ne recrée pas l’assistant historisé. Le transfert des éventuels Services historiques et le provisionnement Console automatique ne sont pas qualifiés par ce test. |
| `GET /api/agents/{id}` et `GET /api/agents/{id}/avatar` | Cas de l’assistant après inscription exercé | Rejoués avec le jeton du premier administrateur sur cette image. Ce résultat ne remplace pas la qualification des autres rôles et agents. |
| `POST /api/auth/login`, `POST /api/auth/login-json`, `POST /api/auth/refresh`, `POST /api/auth/logout`, MFA et profil | Présents, avec preuves Auth historiques ci-dessous | Conserver ces implémentations et les preuves déjà consignées. Si le rejeu courant échoue, traiter uniquement l’écart reproduit. |

Sur l’image `d8f688260577` de ce checkout, les scénarios de `make tests-rust-auth`
sont arrivés au bout, y compris les refus de renouvellement invalides, la
révocation et la bascule Python → Rust des identifiants. La capture secondaire
du journal a renvoyé un code non nul faute de droits d’écriture dans son
dossier de destination, sans interrompre les scénarios ni leur nettoyage.

Le test HTTP ciblé de l’observateur `core.user` passe sur PostgreSQL jetable
avec un refus déclenché au `COMMIT`. L’observateur ne reçoit que l’état validé
(inscription, activation, langue et acceptation d’invitation), et sa propre
erreur ne change pas la réponse. Ce test existait avant son raccordement au
bootstrap de production décrit ci-dessus. La porte complète `make tests-rust-auth`
passe sur `12e34959…`. Elle vérifie les modes SMTP et les invitations, les
droits de salon Socket.IO et la bascule d’une session Python vers Rust, avec
préservation de la clé de signature, du MFA et de l’avatar, puis rotation et
révocation des identifiants migrés. Un rejeu ciblé sur le même runtime couvre
aussi l’expiration et le renouvellement des invitations, les anciens liens
invalidés après changement d’adresse et le 204/400 de deux acceptations
concurrentes. Seul le mot de passe de la demande gagnante est enregistré.
La même fixture de sécurité passe sur Rust et sur le code Python User de
référence. Le changement de mot de passe par l’utilisateur révoque les deux
familles de session existantes. Les cinq mutations MFA refusent les jetons API
et la rotation invalide même un ancien code jamais consommé. La forme exacte
des erreurs `PasswordValue` est alignée sur cinq routes avec la même fixture
Python/Rust. La valeur n’apparaît ni dans `detail` ni dans les journaux.
72 octets UTF‑8 sont conservés sans troncature et 73 sont rejetés. Les
jetons historiques qui portent l’identifiant signé et les cinq variantes
invalides de renouvellement sont vérifiés dans les deux transports. Le repli
Socket.IO Python sur la seule adresse n’est pas branché. Aucun émetteur de
production vérifié ne produit ce format et il ne prouve pas l’identité après
réattribution de l’adresse.
Sur `f28a7308…`, les scénarios HTTP Rust, SMTP, invitations, MFA et le
contrôle des salons Socket.IO passent, mais la porte Auth s’arrête sur un
avis LLM inattendu. Le rejeu forcé a identifié une invalidation publique
du worker Chat émise pendant le test négatif, sans diffusion de la notice
privée. Le test négatif est maintenant joué avant le premier appel Chat,
sans modifier les droits ni retirer d’assertion. La fixture Socket.IO
complète passe sur la même image et échoue toujours si la notice de test
est rendue publique. La porte Auth entière sort ensuite à 0 sur l’image
de la même empreinte, sans recompilation Rust, avec la fixture réordonnée.
Ce rejeu vérifie également la clé de signature, la session navigateur,
le jeton API, le MFA et l’avatar migrés, puis rotation et révocation.
Un overlay de transport sur ce runtime corrige ensuite deux écarts
reproduits avec le vrai client Socket.IO. Le préflight autorisé est accepté
et le réabonnement après interruption PostgreSQL attend que le relais
soit prêt. Le test JavaScript du transport et la fixture complète passent.
La qualification suivante vérifie les limites de taille des avis et le
nombre de salles du contrat actif. Elle confirme les 520 adhésions, le
découpage des paquets par le client et la remise d’une longue projection
après réautorisation. Le transport est reçu au registre.

Le parcours Welcome a été rejoué dans Chromium contre le serveur Rust assemblé
`0ff21e82…` et PostgreSQL 17 jetable. Le statut reflète la clé requise et la
sélection effective d’un fournisseur signé natif par code, URL ou alias sans
appeler de fournisseur. La compatibilité des autres familles de plugins est
hors du périmètre Onboarding et reste ouverte dans Plugin/LLM.

Les outils MCP natifs lisent le catalogue et les résultats lexicaux du corpus
local. Deux scénarios HTTP sur PostgreSQL jetable vérifient le parcours de la
recherche à la lecture par URI, l’identité de la révision, la pagination en
caractères et le refus immédiat après révocation. Lire la source exige les droits
de catalogue et de lecture File Share sur leurs comptes exacts, indépendamment
du droit de recherche. Cette preuve ne couvre ni les autres schémas File Share
ni la recherche sémantique ou hybride.
Un second test ciblé couvre la recherche documentaire hybride. Il trouve
une source sans correspondance lexicale via un fournisseur HTTP synthétique,
revient à la recherche lexicale en cas d’indisponibilité et ne restitue pas
de résultat après révocation pendant l’appel fournisseur. Le réindexeur
vectoriel traite au plus huit passages, n’empêche pas les recherches,
libère le verrou après interruption et reprend le même lot après une panne.
Deux tests ciblés sur PostgreSQL passent. Le réindexeur est monté comme
worker supervisé non critique. Sur le serveur `f28a7308…`, la readiness
confirme son état sain. Le rafraîchissement indexe les 4 681 passages du
corpus embarqué, et une révision divergente est refusée sans toucher à
l’index. Deux autres preuves ciblées valident le dédoublonnage des traductions
sans masquer un plan distinct et le rollback/rejeu du rafraîchissement sous
vrai verrou PostgreSQL. Les sources sont montées en lecture seule en dev
Rust seulement. Le test ciblé du cache détecte un changement sans
redémarrage, invalide l’ancien curseur et conserve un corpus immuable en
production. Un scénario sur le serveur dev assemblé `f28a7308…` reproduit
le corpus figé après le remplacement d’une source montée en lecture seule.
Le témoin sur la même image hors développement vérifie cette immutabilité.
Le banc HTTP PostgreSQL de navigation `file_info` et `file_list` passe
sur un overlay du même gel. La racine masque le corpus sans son droit et
l’ancien curseur est invalidé après changement de contenu. Trois tests
`file_read` passent sur ce même binaire. Le serveur assemblé `df7de984…`
relit ensuite la source montée sans redémarrage en dev. Catalogue,
Recherche et lecture directe présentent la nouvelle révision, l’ancien
curseur est refusé et le nouveau est accepté. Hors dev, le même test
conserve la révision, la lecture et le curseur. Les autres URI File Share
restent à qualifier. Un test PostgreSQL et
HTTP SSE prouve sur un overlay `f28a7308…` que Rig reçoit effectivement
`galaris-knowledge` pour un tour Chat texte quand la compétence est
attribuée et le Catalogue autorisé. Il vérifie le retrait avant l’appel
après révocation postérieure à la mise en file, et conserve la requête
durable d’origine. La boucle d’outils documentaires du harnais et les
parcours Deep et Work ne sont pas prouvés par cette injection du guide.
Sur `df7de984…`, le même agent utilise avec succès catalogue, recherche
et lecture par MCP, mais la requête physique Chat à Rig contient le
guide et aucun outil. La prochaine preuve doit porter l’appel et la
continuation sous le même bail et le même budget, pas la seule annonce
du schéma.

Les outils natifs `contact_list` et `contact_get` sont aussi vérifiés sur
`0ff21e82…`. Ils distinguent la permission d’utiliser l’outil des droits sur
le carnet et recalculent la portée après une sortie d’équipe. La suite couvre
les lectures MCP et la non-régression des routes Contact. Elle ne qualifie
ni l’oubli des contacts ni les autres écritures MCP.
Le `POST` Contact normalise maintenant les équivalences email Unicode,
Punycode et NFC, comme le validateur Python. Le test HTTP vérifie le refus
du doublon et l’absence de projection résiduelle. Les deux tests ciblés
du port Memory valident la purge des seuls fichiers natifs historiques
après commit, le rejeu sans doublon, la préservation des références et le
refus des liens symboliques. La normalisation téléphonique concorde avec
1 425 valeurs synthétiques de la référence Python 9.0.42 sur 245 régions.
Un test PostgreSQL sur `f28a7308…` complété par le port Contact synchronise
un worker avec le verrou de la transaction d’oubli. Il vérifie le rollback,
le refus du résultat tardif après commit et la préservation des contenus
Messenger, Conversation, Work et Agenda et des liens d’autres contacts.
L’oracle HTTP Python démontre aussi que l’oubli conserve un fichier géré
encore partagé, purge les octets d’un fichier géré retiré et compte la
purge avec les fichiers natifs historiques. Un seul DELETE concurrent
réussit. Le port Rust FileStore passe deux tests sur un overlay
`f28a7308…`. Ils vérifient les références vivantes et archivées, le
verrouillage d’un retrait concurrent, l’identité et les octets du bon
volume et la reprise après effacement physique sans validation SQL.
Le vrai CLI Rust qualifie ensuite la liaison du magasin. Il reconnaît un
volume peuplé par Python, refuse un marqueur absent ou incompatible et
adopte le même UUID après un arrêt brutal entre l’écriture du marqueur
et sa validation PostgreSQL. Il ne purge aucun fichier pendant cette
phase transactionnelle. Trois tests PostgreSQL ciblés vérifient ensuite
le balayage des seuls tombstones orphelins. Il attend le commit de
l’intention Memory, protège son fichier et reprend après l’erreur d’un
objet indépendant. Ce balayage n’est pas branché automatiquement et le
journal Memory de reprise lors d’un retour à Python reste à qualifier.
Quatre tests PostgreSQL Rust de ce journal passent. Après convergence avec
le vrai CLI Python, le consommateur Python traite son intention propre
sans prendre le reçu Rust ni supprimer ses octets. L’aller-retour complet
reste non validé. La dernière phase a renvoyé `ENOENT` lors d’un scénario
dont le nettoyage attendait le dossier déjà retiré par Python. La fixture
accepte désormais ce cas, sans affaiblir les assertions de reprise, mais
n’a pas été relancée à l’arrêt.
Sur Python réel, les avis `memory.delete` de cet oubli sont émis vers
zéro client autorisé, même avec des abonnés actifs. Le port ne crée donc
pas de nouvelle diffusion. L’API Rust reste non montée tant que le worker
Memory, l’identité du magasin et son montage inscriptible ne sont pas
qualifiés ensemble. Un banc HTTP Contact sur PostgreSQL confirme déjà
les droits, la concurrence et les effacements legacy sur de vrais
fichiers. Il refuse explicitement le manifeste FileStore non encore relié,
sans supprimer la fiche ni les octets. Ce banc ne monte pas la route
dans le serveur utilisé par les opérateurs.

Le lecteur MCP `service_list` passe dans un banc HTTP sur PostgreSQL jetable
avec les surfaces Services, Connexions et transport exactes. Seuls une
connexion active, le permis de cette fonction et une portée locale accordée
donnent accès aux métadonnées publiques des Services. Une révocation est
prise en compte à l’appel suivant. La définition intégrée Services reste
facultative et ne crée ni compte supplémentaire ni droit d’administration.
Le lecteur `service_connection_list` passe dans le même banc. La portée
actuelle filtre la page et son total, et seuls code, agent, état et éventuelle
adresse Mail publique sont renvoyés. Une valeur historique mal typée qui
correspond à un mot de passe n’apparaît pas dans la réponse.
Le troisième test HTTP qualifie `service_get`. La projection omet secrets,
identifiants d’URL et commande stdio. Le reçu opaque change après mutation
privée sans révéler sa valeur. Ce reçu de lecture n’est pas compatible avec
le jeton Python et n’autorise pas encore de mutation Rust.

Le cycle d’abonnement Web Push de Chat est vérifié sur le gel `12e34959…`
en montant son routeur dans le banc HTTP. VAPID reste stable et chiffré, le
propriétaire seul désactive son abonnement et la réinscription concurrente
ne crée pas de doublon.
La file d’envoi passe séparément un test PostgreSQL de rollback et rejeu,
de concurrence entre réplicas et de reprise après expiration d’un bail.
Elle revérifie droits, lecture et propriétaire de l’abonnement avant envoi.
Le port transactionnel Messenger passe depuis la publication canonique
d’une réponse native. Le rollback annule message et livraison, le reçu
rejoué n’ajoute pas de notification et une publication sans ancre est refusée.
Le codec d’enveloppe reproduit le vecteur RFC 8291 et un déchiffreur Python
ouvre les deux enveloppes de test. La signature VAPID est vérifiée sans
requête externe. Le transport vérifie la destination HTTPS et refuse les
redirections. Huit tests ciblés couvrent Inbox, la file, la présence réelle
Socket.IO et le comportement si l’identité VAPID est absente ou corrompue.
Inbox reste disponible, les abonnements demeurent intacts et le worker
reprend avec le même secret restauré, sans épuiser le compteur de tentatives
pendant l’incident. Routes, observateur et worker facultatif sont raccordés
dans `main.rs`. Sur `df7de984…`, Chromium ouvre les non-lus après
authentification, inscrit un appareil synthétique et le retrouve après
rechargement. PostgreSQL conserve un unique abonnement chiffré. Le
test substitue le fournisseur Push, sans expédition réseau réelle.
Deux tests HTTP sur PostgreSQL vérifient les préférences personnelles
et le marqueur de lecture sur un overlay de `f28a7308…`. Le mute empêche
l’envoi d’un Push déjà réservé et la restauration conserve le compteur
non lu. Renommer, masquer les aperçus et archiver n’altèrent pas les
préférences de l’autre membre.

L’admission Calendar et le worker Process notifient désormais `process_run`
après commit. Un test Socket.IO réel sur PostgreSQL confirme l’absence
d’avis après rollback ou rejeu, la révocation d’un partage sur un socket
déjà ouvert et l’absence de données privées dans l’avis. Ce parcours
qualifie le rafraîchissement du run natif, pas les commandes métier Process
ni les callbacks des moteurs externes.
Pause et reprise disposent maintenant d’un contrat HTTP ciblé. Le reçu
assure le rejeu, la révision survit à la prise en charge par le worker,
et une commande ne modifie pas un run terminal. Le panneau peut désormais
les proposer avec les points d’arrêt du plan figé. Trois scénarios PostgreSQL
prouvent l’arrêt avant la bonne occurrence, la reprise qui franchit ce seul
point, le 200/409 concurrent, la révocation et la non-régression Socket.IO.
Le pas à pas ne fait avancer qu’une occurrence sous concurrence et conserve
le point d’arrêt suivant. Le panneau peut également annuler le profil local
Agenda. Le commit empêche le démarrage ou l’occurrence prête, conserve les
résultats acquis et émet une seule invalidation Socket.IO. Cinq tests ciblés
passent. La route générique d’annulation et les moteurs externes restent ouverts.

L’historique Voice porte les trois lectures natives de liste, de conversation
avec transcription et de détail d’un tour. Le banc Axum/PostgreSQL vérifie
le filtrage et les refus 401/403/404, l’isolation par agent et la révocation
sur la prochaine lecture. Le routeur est monté dans la racine du serveur
depuis cette preuve. Les trois lectures et le `PUT` de changement de sujet
passent sur le serveur assemblé `f28a7308…`. Le rejeu couvre le 401 sans
identité, le refus d’écriture avec le seul droit de lecture, l’affectation,
le rejeu, le filtre par sujet, l’effacement et le 403 après révocation,
sans modifier le résultat persistant. L’export HTTP sur PostgreSQL passe
sur un overlay de ce gel, avec 503 appels dont une trace de 9 Mio, sans
troncature. Le flux conserve les quatre blocs du contrat Python. L’export
et le compteur excluent les traces privées, archivées ou de lignée
incohérente. La lecture LLM en cours reste verte. Le panneau des appels
LLM, le raccrochage, la suppression et la voix en direct restent ouverts.
Le noyau du raccrochage passe un scénario PostgreSQL multi-connexion sur
un overlay de `f28a7308…`. Le verrou propriétaire est calculé comme dans
la référence Python. Le commit ferme la session et ses tours actifs,
révoque les deux clés Services, annule les appels de cette lignée et libère
leurs permis. Il ne confirme l’arrêt audio qu’après libération du
propriétaire. La route et le rafraîchissement destiné aux autres clients
sont maintenant raccordés. Le POST passe le test HTTP et Socket.IO ciblé
sur PostgreSQL. Il couvre deux opérateurs concurrents, le rollback sans
avis, la révocation d’un abonné et le rejeu sans doublon. Le nouveau
raccord au registre est présent, mais l’image assemblée n’a pas été rejouée
pour ce parcours.

Un échec terminal de `@deep` crée un incident agentique après la transition
durable, sans copier prompt, historique ou jeton de bail. Le rejeu est
dédupliqué et l’indisponibilité du journal ne modifie pas le tour. Neuf tests
ciblés couvrent ce chemin et les non-régressions Deep/Incident. Trois tests
PostgreSQL qualifient aussi un incident unique pour l’exécution Work acceptée,
sans classer les annulations ou refus ni changer l’issue si le journal échoue.
Les terminaux hors de ce périmètre et les erreurs des outils restent à porter.
Les lecteurs MCP Incident exigent leur approbation propre avant exposition.

## Qualification de DbAdmin PostgreSQL

Le périmètre de référence est le driver PostgreSQL de BddAdmin et les parcours que
ses managers exposent. Le protocole PostgreSQL et les tests des filtres de la
référence locale `refs/unicaen-bddadmin` à la révision `25e8d6b` servent à
identifier ces parcours. Chaque compatibilité doit être attestée sur PostgreSQL
par un aller-retour du JSON, une seconde application sans changement et, lorsque
l'opération touche des données, une vérification des lignes et du rollback.

| Parcours | Preuve ou travail restant |
| --- | --- |
| Catalogue et filtres | `make tests-rust-dbadmin` exerce les familles du driver PostgreSQL de BddAdmin, les identités d’un instantané, les filtres cumulés de mise à jour, les dépendances des tables et les exclusions prioritaires. Un filtre de famille peut être `null`, comme dans BddAdmin. Un test de concurrence vérifie que l’export lit un état unique du catalogue lorsqu’une autre session valide une DDL en cours de lecture. Les filtres SQL/MED sélectionnent séparément wrappers, serveurs et correspondances. |
| Cycle de vie des objets de BddAdmin | Rejeu isolé des renommages des schémas, tables, routines, vues, séquences, index et triggers, avec bascule d’un trigger et effacement contrôlé d’un schéma. Le fichier JSON de positions se rejoue à la création. Les transitions LOGGED et UNLOGGED couvrent les dépendances, les séquences et les migrations conditionnelles. Les autres transitions des managers restent à qualifier. |
| ENUM | Création, ajout, renommage, réordonnancement et retrait mappé sur des tables peuplées. La reconstruction traverse les schémas et les partitions et conserve les défauts locaux et les index. Les défauts calculés sont réanalysés sans être évalués pendant la migration. Les vues ordinaires aux types de sortie inchangés conservent leur identité. Les vues et vues matérialisées qui exposent l’ENUM sont reconstruites avec leurs métadonnées et leurs index. Les scénarios PostgreSQL 17 couvrent le remplacement groupé et la reconstruction d’un arbre `LIST`/`HASH` complet avec clés étrangères entrantes et sortantes. Ils vérifient les hooks, le veto d’un écouteur, le routage, la reprise des identités, les cascades et le rollback après violation de contrainte. Les arbres publiés, les vues liées aux anciens OID et les références `NOT VALID` vers une branche restent des cas protégés. |
| Objets PostgreSQL supplémentaires | Partitions, domaines, composites, ranges, collations, statistiques étendues, agrégats personnalisés, extensions, règles, politiques RLS et objets SQL/MED testés sur PostgreSQL. L’héritage couvre les parents multiples, les colonnes et contraintes fusionnées, la sauvegarde et la portée des modifications. Les publications, abonnements et slots logiques sont exercés entre deux bases de test. Les scénarios PostgreSQL 17 des casts, des triggers d’événements et de la recherche plein texte vérifient les filtres, les dépendances, le rollback et la portée des sauvegardes. Le plein texte couvre aussi les options des dictionnaires, le résultat de la tokenisation, l’ordre des dictionnaires et le rejeu d’un index GIN avec colonne calculée. L’évolution avancée de l’héritage, la promotion d’un éditeur de secours et les autres familles hors catalogue restent à qualifier. |
| Privilèges PostgreSQL | Les droits directs et délégués des schémas, relations, routines, agrégats, ENUM, domaines, composites, ranges, wrappers et serveurs étrangers se rejouent lors du rapprochement et de la restauration. Les tests couvrent les surcharges, les droits par colonne, les séquences `SERIAL` et `IDENTITY` et le retrait d’une délégation par colonne qui a survécu au retrait du droit de table. Les privilèges par défaut se gèrent par schéma et à l’échelle de la base. Le manifeste rejoue les appartenances et les paramètres globaux ou par base. Le renommage conserve l’identité, les droits, les paramètres et le mot de passe SCRAM. La portabilité des délégations entre instances et la capture des droits des autres familles restent à compléter. |
| Datasets | Le merge des lignes propres à un parent traditionnel et la mise à jour à travers les partitions sont testés. L’export, la comparaison et l’application préservent les bornes des tableaux dans les clés, les filtres et les valeurs transformées. La sélection SQL délimite les lignes existantes du merge. L’application retourne les identifiants générés sur demande. Les scénarios vérifient le périmètre, le rollback et l’idempotence. Le manifeste choisit les sources par table et par action, avec sources JSON en ligne, fichiers, répertoires et requêtes. Le merge compare aussi des projections calculées tout en ciblant les lignes réelles. Le rapport et les notifications PostgreSQL exposent les actions réelles du merge et suivent la transaction englobante. Le rejeu de toutes les contributions Galaris reste à qualifier. |
| Extensions et migrations | Le rejeu suit les écarts DDL, les écouteurs et les hooks conditionnels avant et après. La suite teste les copies intermédiaires de tables, l’inspection et la répétition d’un script nommé avec rollback. Les modules Rust déclarent leurs actions et reconcilers. Les deux découpages historiques des privilèges, la conservation des droits Document et les identités d’agents du journal Mail ont été rejoués sur PostgreSQL 17. Les scénarios vérifient la reprise avec le checksum historique, la conservation des révocations et la journalisation d’une panne après rollback. Les autres actions et reconcilers historiques restent à rejouer. |
| Administration et bascule | La suite couvre la copie, la sauvegarde, la restauration, les séquences et les vues matérialisées. Le filtrage au moment de la sauvegarde, de la copie ou de la restauration vérifie le périmètre des lignes, des objets et de l’état des séquences. Une dépendance manquante annule l’opération cible. Les transformations SQL de lignes couvrent les trois commandes, les valeurs par défaut, l’exclusion de lignes, les bornes des tableaux et la reprise des séquences après modification des identifiants. Les tests vérifient l’annulation d’une transformation ambiguë et la lecture seule de la source. L'image Python de référence a initialisé un PostgreSQL de test sur lequel deux synchronisations Rust ont convergé en préservant la clé de signature et un réglage existant. Les autres chemins historiques et les contributions de données restent à qualifier avant de retirer Atlas de la distribution. |

Le rejeu depuis l’image Python 0.3.1 crée un utilisateur, un rôle, son
affectation et un réglage synthétiques en plus des données de référence. Sur
PostgreSQL 17, la suite DbAdmin avec le backend Rust complet vérifie la montée
des modules Calendar, Connection, Services, Document et Process. Le passage suivant
est sans effet et la clé de signature, le réglage et l’affectation sont préservés.
Le transfert de documents et de processus peuplés est vérifié sur une fixture
du schéma historique. DbAdmin archive désormais les reçus d’agenda encore
`pending` ou `error` lorsque l’identité et le propriétaire prouvent qu’une
Task terminale correspondante existe déjà. PostgreSQL conserve les lignes
historiques et l’action ne relance aucune Task. Les agendas avec droits
d’écriture, les règles actives et les autres déclenchements en attente restent
à porter. Un refus préserve leurs données.
Sur la base 0.3.1, le mode `--dry-run` projette les préparations structurelles
des agendas, des connexions et des Services dans une transaction annulée. Le
test vérifie que le catalogue, les identifiants, les réglages et le journal
restent intacts. La prévisualisation renseigne sur la structure. Les conditions
métier telles que les anciens déclenchements d’agenda sont vérifiées à l’application.

Le scénario des migrations nommées vérifie que `after_dataset` voit les
lignes chargées et la copie des anciennes, y compris en répétition. Un échec
du traitement annule la convergence et les écritures. Le placement des tables,
index, contraintes et vues matérialisées dans des tablespaces existants a
passé le rejeu DDL et la restauration de données sur PostgreSQL 17.

Des tests distincts qualifient les types incomplets PostgreSQL et leur
définition en place, avec conservation des identités et des fonctions qui les
référencent. Le MERGE accepte les métadonnées historiques explicites sur les
lignes insérées et vérifie le rejeu sans effet avec un horodatage fourni.
Le test de maintenance cible les séquences par table ou par nom et rejoue un
filtre dérivé d’une DDL pour rafraîchir une seule vue matérialisée. Il vérifie
les dépendances entre schémas et le retour aux valeurs précédentes en cas
d’échec d’une des vues sélectionnées.
Le scénario Domaines applique un changement de défaut, de nullabilité et
de contraintes à un domaine utilisé par une table peuplée. Il vérifie la
conservation des identités, des valeurs et des droits, ainsi que l’annulation
d’une contrainte incompatible avec les lignes existantes.
Le scénario des composites vérifie les changements d’attributs en place,
le renommage déclaré et la conservation des vues externes. Le scénario des
modèles Rust compile les séquences avant les tables qui les utilisent, vérifie
le lien `OWNED BY` dans le JSON et préserve le compteur lors d’un changement
d’incrément et de départ. Le rapprochement refuse une séquence possédée
par une colonne hors catalogue.
Le scénario des colonnes générées vérifie le recalcul des lignes, la
reconstruction des index, la conservation des valeurs lors du retrait de
l’expression et le rollback après erreur. La suppression dans un arbre
contrôle également le périmètre et la génération demandée pour les descendants.
La [reconstruction ENUM sur une clé RANGE composite](../../back/tests/dbadmin/enum-partition-range.sh)
qualifie les options de table, de TOAST et de colonne conservées ou
réinitialisées, la conservation de la méthode d’accès de chaque relation,
les expressions de génération propres aux feuilles et le
rollback lorsqu’un réglage invalide ou une expression échoue.
Le [scénario LIST/HASH](../../back/tests/dbadmin/enum-partitions.sh)
vérifie aussi la conservation des modes et commentaires propres aux clones
de triggers pendant une reconstruction.
Le [scénario des politiques](../../back/tests/dbadmin/alter-policies.sh)
qualifie les modifications en place, les droits effectifs et le rollback.
Le [test de tolérance du merge](../../back/tests/dbadmin/dataset-float-tolerance.sh)
qualifie le seuil historique sur les flottants finis, la précision des
décimaux et des clés PostgreSQL et l’horodatage préservé au rejeu.
Les modèles Rust déclarent aussi les collations `builtin`, `libc` et `icu`
utilisées par des types et des colonnes. Les scénarios de convergence et de
rejeu JSON vérifient la conservation des identités, des propriétaires et des
commentaires configurés en base. Les fichiers JSON historiques gardent le
comportement explicite de remplacement des commentaires.
La restauration des données d’extension conserve les lignes préinstallées et
charge dans une seule instruction les tables liées par des clés étrangères
immédiates cycliques. Les tests vérifient le rollback après une référence
invalide et le cas d’un filtre dépendant d’une autre table chargée.

### Correspondance des composants BddAdmin

La référence de cette comparaison est le code des managers PostgreSQL du
PHP à la révision indiquée ci-dessus. Les méthodes d’activation des clés
primaires, uniques et étrangères du driver PHP ne font aucune modification.
Le protocole de tests PHP ne couvre qu’un sous-ensemble des méthodes publiques.
Les scénarios Rust complètent ce protocole par des tests de données, de droits
et de périmètre sur PostgreSQL 17.

L'audit méthode par méthode de `Table::makeWhere`, `Table::merge`,
`Table::copy`, `Table::load`, `DdlDiff::toScript` et
`MigrationAction::utile` s'appuie sur le code PHP de cette révision. La
réservation d'un identifiant par `nextval` peut faire avancer une séquence
lorsque les écritures sont annulées. Les tests de portage vérifient donc les
lignes et le compteur séparément. Les filtres appliqués à une DDL JSON
utilisent les mêmes motifs `LIKE` que l'export Rust. Le PHP emploie
implicitement des expressions régulières dans `DdlFilter::match` et des
motifs `LIKE` dans `DdlFilter::toSql`. Un motif historique contenant des
métacaractères ou un caractère `_` demande une vérification avant sa
réutilisation.

| Composant PHP | Point d’entrée Rust | Écarts à traiter |
| --- | --- | --- |
| `Driver/Postgresql/Driver.php` | `core/dbadmin/driver/postgresql/` porte la connexion SQLx, la lecture du catalogue, le format des lignes et l’échappement SQL. `core/dbadmin/ddl/` assemble et compare les DDL. Les managers de tables, datasets et sauvegardes réutilisent le pilote. | Qualifier les types et familles d’objets hors catalogue et les parcours de connexion aux versions PostgreSQL prises en charge. |
| `Ddl/Ddl.php` et `Ddl/DdlDiff.php` | `ddl export` lit le catalogue et `ddl models` compile les déclarations des modules. Le [test de rejeu des modèles](../../back/tests/dbadmin/model-row-security.sh) vérifie la conservation d’une politique de ligne active et de ses effets sur un rôle. Le [parcours répertoire](../../back/tests/dbadmin/ddl-directory.sh) vérifie l’actualisation atomique. Les [suggestions hors connexion](../../back/tests/dbadmin/rename-suggestions.sh) couvrent les tables simples. `ddl compare --sql` produit un [script transactionnel rejouable par psql](../../back/tests/dbadmin/ddl-script.sh) pour les plans structurels à ordre fixe. | Étendre l’inférence aux familles que `Bdd::alterDdlObject` sait reconnaître. Qualifier les autres familles déclarables et leurs évolutions sur données peuplées. Le rejeu des plans nécessitant les gardes de catalogue, un ordre ajusté aux dépendances ou des migrations de données passe par `ddl apply`. |
| `Ddl/DdlFilter.php` et `Ddl/DdlFilters.php` | `core/dbadmin/ddl/filter.rs` gère les inclusions, exclusions, identités exactes, filtres de famille et dépendances des tables. Le [scénario de filtrage hors connexion](../../back/tests/dbadmin/ddl-filter.sh) applique un filtre supplémentaire à une DDL existante et vérifie que le rejeu sous `--prune` préserve les objets et droits hors périmètre. | Étendre les scénarios de portée aux nouvelles familles à chaque ajout au catalogue. |
| `Driver/Postgresql/SchemaManager.php` | Le protocole du runner crée et renomme un schéma, exporte son contenu, puis vérifie la suppression explicite. Les tests de droits vérifient le propriétaire, les commentaires et les délégations. | Comparer les méthodes de listage et d’effacement avec des propriétaires distincts et les sélections de la référence PHP. |
| `Driver/Postgresql/TableManager.php` | Le runner teste les colonnes sur tables peuplées, les fichiers de positions, `LOGGED`/`UNLOGGED`, l’héritage et les partitions. Il vérifie la conservation des données et la restauration des dépendances autorisées. Le [scénario des options de colonnes](../../back/tests/dbadmin/column-options.sh) vérifie leur export, leur rejeu, la portée par partition et les remises aux défauts. Le test des modèles confirme la conservation des options administrateur omises. | Rejouer chaque évolution de table du protocole PHP et les transitions PostgreSQL dont le changement de parent. |
| `ViewManager.php` et `MaterializedViewManager.php` | Le protocole exerce création, renommage et suppression. Les scénarios PostgreSQL couvrent les [options et droits des vues ordinaires](../../back/tests/dbadmin/view-metadata.sh), le [remplacement d’une vue matérialisée avec ses index](../../back/tests/dbadmin/materialized-view-rebuild.sh) et le [rafraîchissement après restauration sous les propriétaires déclarés](../../back/tests/dbadmin/materialized-backup-owner.sh). | Les changements de type de sortie des vues ordinaires avec dépendances restent à porter. |
| `FunctionManager.php` et `ProcedureManager.php` | Le scénario des routines vérifie renommages par signature, remplacement, permissions, sauvegarde et rollback. | Étendre le rejeu aux changements de signature ou de type de retour sur des routines référencées. |
| `IndexManager.php`, `PrimaryConstraintManager.php`, `UniqueConstraintManager.php` et `RefConstraintManager.php` | Le protocole vérifie les renommages des index et les contraintes exportées. Les fixtures d’ENUM vérifient les clés étrangères multiples et les actions référentielles. Le [scénario des index incomplets](../../back/tests/dbadmin/incomplete-partition-indexes.sh) préserve les attachements, l’unicité des feuilles indexées et le périmètre de restauration. | Porter l’évolution déclarative des topologies attachées existantes et vérifier les changements de clés référencées par d’autres tables. |
| `Driver/Postgresql/TriggerManager.php` | La [fixture des modes](../../back/tests/dbadmin/trigger-modes.sh) qualifie activation, désactivation et sélection par identité. Le [remplacement sur table partitionnée](../../back/tests/dbadmin/partition-trigger-replacement.sh) et le [changement de granularité](../../back/tests/dbadmin/trigger-granularity.sh) vérifient le périmètre de l’arbre, les métadonnées des triggers et le rollback. Le [scénario d’archive](../../back/tests/dbadmin/trigger-clone-archive.sh) qualifie le rejeu des clones. | La conversion qui supprime des clones exige l’autorisation explicite et un périmètre incluant tout l’arbre. |
| `Driver/Postgresql/SequenceManager.php` | `sequence next` appelle `nextval` pour l’identité qualifiée. Le scénario PostgreSQL vérifie la réservation concurrente, les valeurs 64 bits, les noms quotés et la distinction entre les droits `SELECT` et `USAGE`. La DDL gère les changements de définition. Les restaurations qui transforment un `id` réparent sa séquence, y compris les séquences historiques `<table>_id_seq` non possédées et dédiées à la table. | Qualifier les conventions historiques hors de ce périmètre. |
| `Table.php` | `core/dbadmin/table.rs` expose les sélections SQL en lecture seule, les écritures directes et le vidage. Les [formats de sélection](../../back/tests/dbadmin/table-select-formats.sh) qualifient la première ligne et l’indexation par clé simple ou composite. Les [transformations NDJSON](../../back/tests/dbadmin/table-row-transform.sh), [à l’écriture](../../back/tests/dbadmin/table-audit.sh) et [dans les critères de sélection](../../back/tests/dbadmin/table-query.sh) préservent les valeurs typées. Le [chargement et la copie](../../back/tests/dbadmin/table-transfer-metadata.sh) appliquent les métadonnées d’écriture dans la destination avec rollback. La [réservation d’identifiants historiques](../../back/tests/dbadmin/table-legacy-id.sh) préserve les séquences partagées et les défauts natifs. Le [scénario du merge historique](../../back/tests/dbadmin/dataset-legacy-id.sh) vérifie l’allocation sur insertion, la préservation des identifiants existants, le rejeu et l’annulation des écritures après une erreur. | Qualifier les données historiques Galaris et les différences de comparaison avec `Table::mergeDiff`. Le PHP tient compte d’une tolérance absolue pour les flottants. |
| `Data/DataManager.php` | `core/dbadmin/dataset/sources.rs` exécute les actions et choisit les sources. `dataset make` produit du JSON. Le [test d’attribution](../../back/tests/dbadmin/dataset-attribution.sh) vérifie la source héritée sur insertion et le rollback d’une contrainte. Le [test de projection historique](../../back/tests/dbadmin/dataset-bddadmin-projection.sh) rejoue l’export des lignes actives, écarte les lignes dont une transformation legacy rend vide un champ obligatoire, préserve les clés et vérifie l’idempotence. | Rejouer les contributions Galaris et qualifier les options de transformation propres à chaque contribution. |
| `Migration/MigrationManager.php` | `core/dbadmin/ddl/migrate.rs` évalue les changements. Le planificateur exécute les hooks transactionnels, les copies intermédiaires et la répétition d’une migration nommée. Le [scénario de recalcul](../../back/tests/dbadmin/migration-before-ddl.sh) conserve la colonne renommée par `before` et qualifie `migration test`, qui évalue l’applicabilité ou force une seule phase en annulant la transaction. Le [scénario de réparation](../../back/tests/dbadmin/ddl-sequence-repair.sh) vérifie l’ordre DDL, séquences, merge, puis `after_dataset`, le veto avant `RESTART`, l’évaluation de `after_dataset_when`, le rollback et le rejeu. | Rejouer les scripts historiques sur une base peuplée et porter les reconcilers des modules. La référence permet de garder une copie intermédiaire persistante. |
| `Command/ClearCommand.php` et `Bdd::drop` | `ddl clear` prévisualise puis applique sur demande le [vidage des objets sélectionnés](../../back/tests/dbadmin/ddl-clear.sh), y compris dans `public`. Le moteur vérifie les dépendances hors sélection et protège les objets d’extension. `ddl apply --prune` gère les autres contrats de suppression explicite de la DDL. | Qualifier le vidage de toutes les familles et de tous les objets d’une base de test. |

Le placement des relations dans des tablespaces existants est qualifié. Le
cycle de vie des tablespaces, celui des bases depuis une connexion de
maintenance, les ACL de paramètres et les labels de sécurité restent hors
du manifeste DDL général. Le catalogue des tables ne conserve pas encore le
lien d’une table typée créée par `CREATE TABLE … OF` ni son choix `CLUSTER ON`.

Le passage d’un trigger par instruction à un trigger par ligne refuse de
rattacher un trigger local homonyme. La conversion inverse retire la racine
et ses clones sous contrôle du périmètre, puis recrée le trigger par
instruction. Les commentaires des triggers racines sont rejoués par la
restauration et un commentaire inséré dans le SQL de définition ne force pas
une nouvelle application lorsque le catalogue a déjà convergé.

## Trajectoire étudiée le 4 décembre 2026

Cette trajectoire reposait sur la reprise de la branche `rust` et la coexistence
au sein du backend Python. La décision 0334 la remplace.

1. **DbAdmin et schémas.** Reprendre le pilote Rust de DbAdmin et garder un seul schéma PostgreSQL `public`,
   partagé par les deux runtimes. Pendant la transition, Rust peut appliquer via Atlas le SQL produit
   par les modèles SQLAlchemy de `dev`. Faire ensuite du SQL déclaratif la référence commune et
   vérifier la compatibilité des mappings Python et des accès Rust sur PostgreSQL. Chaque module déclaré
   fournit ses schémas, actions de migration, datasets et reconcilers. `make update` reste le point d'entrée
   pour les montées en version. Qualifier la montée depuis une base de la version précédente peuplée,
   la préservation des données et la convergence lors d'une seconde exécution.
2. **Inférence et exécution agentique.** Reprendre `galaris-llm` derrière la façade Python
   `back/app/llm/facade.py`. Enregistrer les fournisseurs par driver et utiliser
   `rig-core` pour les capacités qualifiées. Commencer par un résumé de document structuré, puis exercer
   le streaming du Chat avant de remplacer le harnais Pydantic AI. Garder `app.agent` comme façade
   d'exécution. Vérifier depuis les façades la validation, les retries, les coûts, les outils,
   l'annulation et la reprise avant chaque bascule.
3. **Memory.** Reprendre `galaris-memory` derrière la façade Python
   `back/app/memory/facade.py`. Porter d'abord le rappel en lecture avec
   `search_memory`, puis les écritures et les révisions. Conserver la portée et l'isolation par agent,
   les droits sur les sources, le classement et les transactions. Les documents partagés restent sous
   la responsabilité de Document.

Les façades Python gardent les contrats existants pendant le portage. Le backend Rust pourra ensuite
appeler les mêmes bibliothèques directement. Les routes et privilèges restent déclarés dans leurs
modules, et la compatibilité de l'API reste vérifiée avec les tests existants.

## Étude exploratoire du 27 octobre 2026

Les sections suivantes conservent les hypothèses, les sondes et la numérotation des lots de l'étude
d’octobre. Les options hybrides et le choix de framework évoqués ci-dessous sont
historiques. La cible actuelle est la destination C, avec Rig Core selon les
décisions 0334 et 0335 et les critères de réception définis en tête du plan.

### Résultat recherché par l'étude

Évaluer si un noyau Rust améliore la fiabilité de la concurrence, la consommation de
ressources et la maintenance de Galaris, en conservant les comportements existants.
Porter progressivement les dépendances autonomes, puis leurs consommateurs. Chaque
tranche doit pouvoir être qualifiée et conservée sans engager une réécriture totale.

L'étude proposait des expériences et des critères de qualification avant chaque décision de bascule.

Trois destinations doivent rester distinctes :

| Destination | Python restant | Condition de choix |
|---|---|---|
| A — Backend hybride | API, ORM, Pydantic AI et adaptateurs autour d'un noyau Rust. | Les gains utiles sont acquis sans remplacer les bibliothèques structurantes. |
| B — Runtime métier Rust | Hôte Python pour Pydantic AI, certains providers et la compatibilité historique. | Le runtime natif apporte un gain démontré et la frontière Python reste maîtrisable. |
| C — Backend entièrement Rust | Aucun interpréteur Python nécessaire au fonctionnement du backend. | Tous les consommateurs, protocoles, données et opérations d'administration ont un remplacement qualifié. |

Conserver A ou B est une issue valable. Un binaire Rust qui embarque CPython et Pydantic AI
reste hybride. Retirer Pydantic AI est une décision indépendante, tardive et facultative.
Aucun framework agentique Rust de remplacement n'est choisi. Rig est le premier candidat
sondé, sans priorité acquise sur ADK-Rust, AutoAgents et Swiftide ; le maintien hybride
reste la référence et une solution de repli.

## Sources et contraintes établies

Consulter à nouveau ces sources au démarrage de chaque lot : le checkout évolue.

- [Modules activés](../../back/modules.rs), [cartographie générée](../../docs/fr/architecture/generated/project-map.md)
  et [invariants](../../docs/fr/architecture/invariants.md) : les couches sont `core/app/bridge` ;
  les cycles existants interdisent de supposer un ordre topologique module par module.
- `back/app/agent/contracts.py` et
  `back/app/harness/driver.py` : une frontière de driver existe déjà,
  indépendante du runtime concret ; son implémentation actuelle est Python.
- [Flux agentique](../../docs/fr/architecture/flows/agent-execution.md) et
  [machines d'état](../../docs/fr/architecture/state-machines.md) : les leases, commandes,
  checkpoints et journaux PostgreSQL portent la reprise, pas la mémoire du processus.
- `back/app/harness/runtime.py`,
  `back/app/harness/checkpoint.py`,
  `back/app/llm/structured_service.py` et
  `back/app/llm/provider_facade.py` : Pydantic AI est utilisé au-delà
  de `app.harness`. `ModelProfile` apparaît même dans une interface publique de providers.
- [ADR 0095](../decisions/0095-pydantic-ai-request-ownership.md) : la construction des requêtes
  et la lecture des réponses ont été confiées au SDK pour éviter de maintenir localement
  les particularités des modèles. Les contrats actuels et le verrou de dépendances font foi.
- [Catalogue des tests](../../docs/fr/dev/functional-tests.md),
  `back/app/agent/tests/test_driver_testkit.py`,
  `back/app/harness/tests/test_checkpoint.py` et
  `back/app/harness/tests/test_runtime_cancellation.py` : réutiliser
  les garanties existantes avant d'ajouter de la couverture.
- [Dockerfile](../../back/Dockerfile) et `back/pyproject.toml` : le
  backend utilise Python 3.14 ; l'intégration Cargo/PyO3/Maturin reste à concevoir.

La lecture de ces fichiers ne constitue pas une validation de leur comportement actuel.
Les changements locaux d'autres travaux doivent être conservés ; figer une référence
isolée avant toute comparaison ou expérience.

## Architecture de transition proposée

```text
API, orchestration et dépendances Python conservées
                      |
           interfaces Python publiques existantes
                      |
          adaptateurs PyO3 minces et typés
                      |
     bibliothèques Rust autonomes par responsabilité
```

1. Le noyau Rust ne dépend pas de PyO3, de Pydantic ou d'objets SQLAlchemy. Ses données,
   erreurs et règles se testent sans initialiser Python.
2. L'adaptateur convertit les entrées, erreurs et résultats ; il ne devient pas un second
   service métier. Fournir des annotations Python vérifiées par Pyright.
3. Les appels Rust vers Rust deviennent directs lorsque les deux responsabilités sont
   migrées. Préserver `core` indépendant de `app/bridge`, y compris entre crates.
4. Une opération cohérente traverse la frontière en une fois lorsque possible. Mesurer
   conversions, copies et allocations ; ne pas imposer JSON comme format interne universel.
5. Les threads Rust possèdent leurs données. Les callbacks Python et leurs `ContextVar`
   restent attachés à l'hôte approprié ; aucune session SQLAlchemy partagée avec un worker.
6. Libérer l'interpréteur pendant une fonction longue ne suffit pas à préserver la
   réactivité du thread `asyncio` : prévoir une exécution déportée ou un pont async qualifié.
7. Le code natif partage le processus Python. Un crash natif peut arrêter tout le backend ;
   PyO3 n'est pas un mécanisme d'isolation ni une garantie de reprise après arrêt brutal.

Un workspace candidat serait `back/native/`, avec des bibliothèques de domaine et une
crate de liaison Python. Ce chemin et ce découpage sont à confirmer au lot R02 ; ne pas
créer une crate par fichier ni un nouveau système d'activation concurrent à `modules.py`.

## Ordre des lots étudiés en octobre 2026

```text
R00 référence -> R01 risque Pydantic AI -> décision sur l'expérience native
R02 outillage -> R03 première règle -> R04 dépendances pures -> R05 état métier
R06 pont async -> R07 premier worker -> R08 pilote du harnais
R09 extension des domaines -> destination A ou B possible
R10 remplacement facultatif de Pydantic AI -> R11 persistance et socle HTTP
R12 retrait final de Python, seulement pour la destination C
```

R01 étudie tôt le risque principal ; il ne remplace pas Pydantic AI. R08 démontre un
parcours agentique borné avant de généraliser la migration du runtime. R09 peut porter
des parties indépendantes sans attendre R08, mais aucun consommateur ne dépend d'une
capacité expérimentale non qualifiée. Chaque lot peut être subdivisé en livraisons.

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
du runtime Rust. Décider si l'on poursuit vers A, explore B ou étudie C ; une difficulté
sur C ne bloque pas les lots utiles de A. Aucune promesse de suppression du SDK.

### R02 — Construire une extension native reproductible

1. Choisir et verrouiller Rust, PyO3, Maturin et les dépendances ; vérifier Python 3.14,
   les plateformes effectivement prises en charge et les licences. Évaluer l'ABI retenue.
2. Ajouter un workspace minimal et une liaison Python typée, puis construire les wheels
   en étapes Docker dédiées. Garder les compilateurs hors de l'image de production.
3. Intégrer des cibles Make ciblées pour formatage, analyse Rust, tests et construction.
   Ces cibles sont à créer ; elles n'existent pas à la date de ce plan. Ne rien installer
   sur l'hôte et ne pas modifier l'orchestration de `make validate` pour la reproduire.
4. Vérifier import et exécution de la vraie extension dans les images dev, tests et prod ;
   exercer wheel absente, version incompatible et erreur de chargement avec diagnostic utile.
5. Définir reconstruction native en dev, cache de compilation et association exacte entre
   code Python et binaire. Le hot reload Python ne recompile pas spontanément Rust.

**Sortie :** une image construite à neuf charge l'extension exacte, Pyright voit ses types,
les erreurs natives prévues deviennent des erreurs Python identifiables. Les défaillances
de build/install conservent commande, étape, cause et statut sans dépendre de la télémétrie.
**Retour :** ancienne image cohérente ; aucun changement de données.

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
2. Définir propriétaire et durée de vie des runtimes, threads, travaux, buffers et clients.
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

### R08 — Démontrer un harnais Rust en conservant Pydantic AI

1. Utiliser le contrat `AgentDriver` existant pour un candidat distinct, expérimental et
   explicitement sélectionné. Garder l'identité et les checkpoints du driver interne actuel.
2. Première expérience : un run Rust appelle un run complet Pydantic AI hébergé en Python.
   Vérifier événements, annulation et ressources ; comptabiliser cette étape comme un pont,
   pas comme une boucle d'agent migrée ou un gain de performance acquis.
3. Deuxième expérience, seulement si utile : une boucle Rust demande des inférences
   élémentaires à un adaptateur Python qui conserve Pydantic AI pour les messages, profils
   et protocoles. Désigner une seule boucle propriétaire des appels d'outils et des retries.
4. Exécuter texte -> outil de lecture -> suite -> résultat unique, puis erreur d'outil,
   JSON invalide, réponse incomplète, interruption, reprise et autorisation différée.
5. Conserver les façades `app.agent`, `app.llm`, `app.services` et le journal des effets.
   Chaque appel physique reste comptabilisé ; aucune route fournisseur directe de contournement.
6. Réutiliser le testkit de driver. Qualifier d'abord la compatibilité déterministe puis
   un parcours assemblé avec de vrais services et, dans une campagne distincte, fournisseurs.

**Sortie :** faisabilité mesurée de B et liste précise de ce qui reste fourni par Python.
Une expérience texte simple ne qualifie ni les médias, ni la voix, ni les anciens checkpoints.
**Retour :** nouvelles opérations sur le driver Python ; opérations existantes attachées à
leur moteur, version et autorité, sans conversion implicite d'un checkpoint actif.

### R09 — Étendre par groupes de consommateurs

Le registre R00 fixe l'ordre réel après chaque extraction. Ce tableau est une proposition
de vagues ; il couvre aussi les modules qui peuvent rester Python à la destination A/B.

| Vague candidate | Surfaces à inventorier et traiter séparément |
|---|---|
| Infrastructure autonome | Utilitaires purs de `core`, budgets, erreurs et contrats ; adaptateurs Python conservés. |
| Ressources et référentiels | `incident`, `share`, `document`, `dataset`, `memory`, `contact`, `topic`, `storage`, `file_share` ; droits et formats de chaque propriétaire. |
| Outils et intégrations techniques | `tools`, `connection`, `mcp`, `console`, `code`, `browser`, `skill`, `documentation`, `bridge.samba`, `bridge.code_server`, `bridge.harness` ; exécution et autorisations restent dans leurs domaines. |
| Médias et fournisseurs | `multimedia`, `image`, `audio`, `llm` et toutes les entrées de `LLM_PROVIDER_MODULES`, avec profil, auth, transport et comptabilité qualifiés par capacité. |
| Agent et travaux | `agent`, `work`, `goal`, `harness`, `harnesses`, `dream`, `process`, puis les bridges de harnais Hermes/Claude/Codex/DeepSeek et `bridge.n8n`. |
| Conversations et bridges | `messenger`, `conversation`, `chat`, `voice`, Mail/Calendar, Matrix/OneBot/Nextcloud/Telegram/WhatsApp ; journal canonique, médias et curseurs conservés. |
| Composition et administration | `user`, `team`, `authorize`, `params`, `dbadmin`, API/websocket/runtime, `dashboard`, `lab`, `onboarding`, `main.py`, déclarations et surfaces historiques comme `webhook`. |

Pour chaque module : sélectionner une responsabilité, recenser entrants/sortants,
relever la transaction, reprendre les contrats/tests, migrer ses dépendances admissibles,
exercer un parcours complet, mesurer puis retirer l'adaptateur devenu inutile. Un module
peut traverser plusieurs vagues. Les cycles se résolvent par ports ou extraction d'un
ensemble cohérent ; ne pas augmenter les baselines pour forcer la progression.

**Sortie par module :** état `Python`, `mixte`, `Rust avec adaptateur` ou `Rust autonome`,
preuves et dépendances restantes. Aucun pourcentage fondé seulement sur les lignes portées.

### R10 — Remplacer Pydantic AI seulement après une décision séparée

1. Refaire l'inventaire R01 ; vérifier l'ensemble des consommateurs, pas seulement le
   driver expérimental. Évaluer conserver Python, adopter une bibliothèque Rust maintenue
   ou posséder les composants nécessaires ; comparer contrats et coût de suivi upstream.
2. Définir la matrice des capacités réellement prises en charge. Un retrait de capacité
   ou de provider est une évolution produit explicite, jamais une réussite de migration.
3. Remplacer un élément à la fois : représentation portable et historique, validation
   structurée, outils/différés, boucle d'agent, puis adaptation des protocoles/providers.
   Conserver le SDK en Python pour les éléments non encore qualifiés ; ajuster cet ordre
   aux dépendances démontrées, sans double boucle ni doubles retries.
4. Exécuter la matrice de conformité ci-dessous sur chaque capacité, puis sur les parcours
   Work, Goal, texte, voix par tours, Process et Lab qui la consomment.
5. Qualifier l'ancien historique et les checkpoints dans les deux sens si un retour est
   annoncé possible. Garder les versions opaques et leurs lecteurs ; bloquer explicitement
   une reprise incompatible. Ne pas réinterpréter un checkpoint comme une nouvelle mission.
6. Comparer qualité, effets réels, coûts/appels, latences et stabilité. Les essais simulés
   couvrent les branches ; les essais réels qualifient les providers et la qualité sémantique.
7. Retirer `pydantic-ai` du manifest/verrou uniquement après disparition des imports,
   réexports, callbacks et formats encore dépendants, avec recette de l'image finale.

**Sortie :** chaque ligne de la matrice est démontrée ou la dépendance reste maintenue.
Une ADR acceptée doit précéder le changement structurel ; le présent plan n'en tient pas lieu.

### R11 — Porter la persistance et le socle applicatif restant

1. Choisir une stratégie DB qualifiée : accès natifs par domaines, transactions, niveaux
   d'isolation, contraintes, JSONB, vecteurs, notifications, pools et annulation des requêtes.
2. Maintenir d'abord DbAdmin comme unique autorité du schéma public. Si les modèles Python
   sont retirés, concevoir leur source déclarative de remplacement avec `database` et
   `core-dbadmin` ; aucune seconde autorité ni migration SQL manuelle parallèle.
3. Qualifier convergence sur base vide et synthétique existante, datasets, reconcilers,
   grants, historisation, reprise et échecs d'update/install. Ne supprimer les descriptions
   Python qu'après prise en charge de tous leurs objets et données.
4. Porter authentification/RBAC, paramètres, i18n, HTTP, Socket.IO/WebSocket et MCP en
   conservant leurs protocoles : un WebSocket générique ne remplace pas Socket.IO.
5. Rebrancher bootstrap, superviseur, readiness, arrêt et commandes d'exploitation.
   Vérifier les preuves locales d'échec, le rollback et les erreurs de diagnostic elles-mêmes.

**Sortie :** installation et mise à jour réelles sur environnement isolé, mêmes données et
droits, transports compatibles avec le frontend existant. **Retour :** compatibilité de
schéma démontrée ; une ancienne image ne suffit pas à annuler des transformations de données.

### R12 — Retirer Python si la destination C reste justifiée

1. Vérifier que le registre couvre tous les modules actifs, imports différés, scripts,
   outils CLI, contributions d'installation, plugins/skills et formats historiques.
2. Construire une image candidate sans Python. Exercer démarrage, update, index documentaire,
   administration et tous les groupes de consommateurs concernés, avec pannes et reprise.
3. Vérifier les intégrations externes qui peuvent conserver leur runtime propre : les
   inventorier séparément du backend, sans prétendre réécrire Hermes ou n8n dans ce chantier.
4. Faire une qualification combinée des changements cumulés et une répétition du retour
   arrière sur données synthétiques. Les seuls tests ciblés de chaque lot ne suffisent pas.
5. Retirer adaptateurs, descriptions et dépendances Python devenus inutiles, puis actualiser
   ADR, documentation FR/EN, cartes, installation et exploitation.

**Sortie :** backend fonctionnel sans CPython, sans lecteur historique nécessaire manquant,
avec preuve de compatibilité, exploitation et mesure globale. Si cette preuve manque,
conserver A/B et documenter les dépendances restantes.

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
**2.61.0** dans `back/uv.lock`. La page des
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
| Boucle d'agent | `PydanticAgent`, hooks, `ToolSearch`, `ProcessHistory`, token d'annulation dans `back/app/harness/runtime.py`. | Piloter modèles/outils, conserver gardes, budgets, compaction, interruption et sortie unique. Difficulté élevée, mais frontière `AgentDriver` déjà présente. |
| Validation et inférence structurée | `PromptedOutput`, `ModelRetry`, validateurs et contexte durable dans `back/app/llm/structured_service.py` et `back/app/llm/output_registry.py`. | Reproduire modes tool/prompted, validation métier et feedback borné. Désérialiser un JSON dans une struct ne suffit pas. |
| Protocoles et profils fournisseurs | Construction Chat/Responses, profils et paramètres dans `back/app/llm/pydantic_ai_utils.py`, `back/app/llm/protocol_inference.py`, `back/app/llm/provider_facade.py` et les bridges. | Qualifier les requêtes réellement envoyées, authentification, raisonnement, refus, sorties incomplètes, coûts et annulation, pour chaque capacité et route. Risque transversal très élevé. |
| Historique et reprise | Messages SDK, `DeferredToolResults`, identités et versions 1 à 5 dans `back/app/harness/checkpoint.py`. | Conserver l'existant, les parties opaques et les arguments approuvés ; rattacher les reçus au bon tour. Conversion à perte interdite. |
| Compétences et découverte | Capabilities chargées à la demande ou eager dans `back/app/harness/skills.py`, outils MCP filtrés dans le runtime. | Préserver instructions, catalogue autorisé, chargement et révocation. Une liste dynamique d'outils ne démontre pas cette sémantique. |

En revanche, Galaris possède déjà les contrats de driver, les droits, les travaux, les leases,
les décisions de routage et les journaux durables. Ces responsabilités restent dans leurs
domaines ; les fonctionnalités « multi-agent », « mémoire » ou « workflows » d'un framework
ne justifient pas de remplacer `app.work`, `app.memory` ou `app.process`.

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
| Choix des paramètres, alias des plafonds, effort et protections des champs fonctionnels | `back/app/llm/request_parameters.py`, appliqué par `back/app/llm/proxy_service.py`. | Réutiliser ces règles et leur corpus ; ne pas les remplacer par les réglages par défaut de Rig. |
| Capacités sur lesquelles ces politiques sont fondées | Bridges, par exemple `back/bridge/openai/parameters.py` et `back/bridge/deepseek/parameters.py`, qui interrogent les profils Pydantic AI. | Le code d'adaptation est Galaris, mais sa source de capacités reste partiellement SDK. Ne pas supprimer ces imports sans une source qualifiée équivalente. |
| Négociation après rejet explicite d'un paramètre facultatif | `_send_best_effort` dans le proxy ; conservation des budgets/outils/schémas, retrait borné, aucun retry sur flux partiellement reçu. | Conserver la négociation existante ; ne pas ajouter une autre couche de retry payant. |
| Authentification, renouvellement et adaptation d'endpoint | Contrats de `provider_facade.py`, bridges et `back/bridge/openai/codex.py`. | Garder leur propriétaire, avec le même endpoint et les mêmes droits pendant la comparaison. |
| Complétion des arguments fragmentés Responses | `back/app/llm/responses_stream.py`, appelé par le proxy avant lecture SDK. | Réutiliser cette garantie ; un candidat doit refuser un suffixe terminal contradictoire avant effet. |
| Mappage des messages, schémas, parties natives et lecture des réponses | Modèles Pydantic AI reliés par `back/app/llm/pydantic_ai_utils.py` et `protocol_inference.py`. | C'est cette couche SDK qu'un remplacement doit reproduire, même si le gateway reste inchangé. |

L'ADR 0095 ne transfère donc pas toute la compatibilité au SDK. Elle retire la copie locale
du constructeur/décodeur, tout en conservant le gateway et les bridges. Le test actuel
`test_sdk_inference_composes_with_provider_contract` vérifie justement cette composition.
Un essai Rig doit l'emprunter : remplacer uniquement le client et comparer son comportement
après les mêmes adaptations Galaris, avant d'élargir la migration.

### Options réellement différentes

| Option | Ce qu'elle apporte | Coût ou limite pour Galaris | Position proposée |
|---|---|---|---|
| Rust + Pydantic AI conservé | Migration des règles/runtime sans abandonner les adaptateurs et formats SDK actuels. | Deux runtimes et leur pont ; Python reste nécessaire. | Référence de comparaison ; destination A/B pleinement valable. |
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
| [ADK-Rust](https://github.com/zavora-ai/adk-rust/blob/v2.3.0/README.md) | Agents, outils, modèles multiples, sessions, callbacks, graphes avec checkpoints/approbations et voix temps réel. | Candidat à examiner pour la couverture des contrats et la reprise. Vérifier les capacités de la version publiée, l'exécution des validateurs et le feedback des erreurs, sans remplacer les domaines Work/Process de Galaris. |
| [AutoAgents](https://github.com/liquidos-ai/AutoAgents) | Exécuteurs Basic/ReAct, outils et sorties structurées, streaming, mémoire, hooks, orchestration par acteurs et outils WASM ; bindings Python. | Candidat pour une boucle agentique native et une transition Python/Rust. Vérifier validation locale, correction après erreur, états durables, annulation et coût ; les capacités diffèrent selon le fournisseur. |
| [Swiftide](https://github.com/bosun-ai/swiftide/blob/master/README.md) | Harnais agentique, historique, hooks, MCP, approbation humaine, suspension/reprise, graphes typés et pipelines RAG. | Candidat pour des composants adaptables à un hôte Galaris. Vérifier le contrat exact de validation/reprise et la frontière du contexte/exécuteur d'outils. Le projet annonce explicitement des API encore pré-1.0. |
| [Distri](https://github.com/distrihub/distri) | Framework agents/skills/outils/MCP avec son serveur et son orchestration. | Garder dans l'inventaire ; examiner l'extraction des composants sans créer un second propriétaire des travaux, des droits ou des sessions. |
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
   cas accepté peut aussi être une régression. Récupérer les données structurées non
   ambiguës et préserver le contenu partiel. Ne pas présenter une structure non
   validée comme validée. Aucun effet non autorisé, doublé ou attribué à un autre
   traitement n’est admissible.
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
| R01-d — parcours et coût total | Relier le candidat au testkit de driver, puis Work, texte et consommateurs structurés ; étendre ensuite à Goal, Process, Lab et voix. Comparaison scriptée puis campagne réelle distincte. | Vérifier succès métier et droits avant CPU/RSS, p95 et coût par réussite ; publier la couverture restante et l'effort d'adaptation/upstream. Choisir A/B/C sur ces résultats. |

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
Sans bénéfice démontré ou si la parité impose trop de code de compatibilité, conserver
Pydantic AI avec un noyau Rust reste la conclusion technique recommandée.

## Pydantic AI : matrice de remplacement à compléter dès R01

Les liens ci-dessous pointent vers des couvertures existantes à examiner et paramétrer ;
ils ne signifient pas que ces tests sont suffisants ni qu'ils ont été exécutés ici.

| Capacité et risque | Preuve requise avant remplacement | Points d'appui existants |
|---|---|---|
| Construction Chat/Responses et profils | Même sémantique de messages/outils/effort, paramètres retirés ou envoyés, erreurs HTTP, limites et auth ; requêtes réelles des bibliothèques candidates. | `back/app/llm/tests/test_pydantic_ai_utils.py`, `back/tests/test_provider_parameters.py`, bridges providers. |
| Historique et compaction | Rôles, ordre, instructions, fragments, résultats d'outils, références médias, contenu natif et signatures opaques conservés ; aller-retour de l'existant. | `test_agent_history_compaction.py`, `test_local_executor_history.py`, `test_checkpoint.py` dans `app/harness/tests`. |
| Sorties structurées | Normalisation des variantes non ambiguës, validation des données effectivement appliquées et restitution des résultats partiels. Correction bornée seulement si une donnée indispensable reste inexploitable. | `back/app/llm/tests/test_structured_service.py`, `structured_service.py`, `decision_service.py`. |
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
7. Conversation simultanée avec Work/Goal/Process ; tour vocal interrompu ; changement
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
- Parité exacte pour les formats/hashes contractuels ; équivalence métier documentée pour
  les réponses non déterministes, avec limites et couverture explicitement publiées.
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
pour chaque lot. Les tests Rust et de liaison doivent être intégrés aux cibles Make à R02.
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
d'un remplacement Rust équivalent à Pydantic AI. Ces inconnues motivent les portes de
décision précoces et la possibilité de rester durablement hybride.
