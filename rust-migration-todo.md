# Migration Python → Rust · point de reprise du 18 décembre 2026

Le service Compose `back` assure l’API et les traitements de fond en Rust.
Pour une installation encore nommée `rust-backend`, suivre la
[procédure de bascule](INSTALL.md#updating-a-stopped-installation).
Les exécuteurs isolés, les clients de
test et les outils autonomes ont un cycle de vie distinct. La
[décision 0343](project/decisions/0343-retire-python-server.md) détaille les
contrôles de remplacement et les parcours encore à qualifier.

**Telegram.** Le [lecteur](back/bridge/telegram/live.rs) enregistre désormais les
pièces jointes et le curseur dans la même transaction Messenger. Avant correction,
le [scénario de réception](back/bridge/telegram/live/tests.rs) échouait sur
`MediaPending` avant le texte suivant. Après correction, les 12 tests filtrés par
`telegram` et deux tests Messenger de téléchargement et de livraison passent
avec PostgreSQL jetable et des fournisseurs simulés, en profil Rust `local`.
Ils couvrent le rejeu d’un album, l’annulation de la transaction sur échec du
curseur, la réouverture d’une photo par son URI et le consentement. Les légendes
restent dans l’historique sans déclencher de réponse automatique. Le test avec
un vrai compte Telegram et le traitement multimodal restent à qualifier.

**Console.** Les deux parcours classés absents le 13 décembre sont maintenant
couverts. Le [scénario Travaux](back/app/work/native_router/tests/claude/console.rs)
a abouti sur le serveur Rust en profil `local` avec le CLI Claude épinglé, un
fournisseur Anthropic simulé, PostgreSQL, OpenSSH et l’exécuteur signé v3.
L’opérateur refuse une commande, en approuve deux et vérifie le code de sortie,
les deux flux, une entrée, la reprise par curseur et le double arrêt. Une autre
tâche ne peut pas piloter la session. Une perte de bail après écriture laisse
un seul effet et interdit la relance HTTP. Le test du routeur MCP interdit
également les commandes avec un jeton public. Le shell standard et l’ancien
exécuteur v2 ont été contrôlés séparément. La qualification des éditeurs et
du terminal interactif reste ouverte.

**Relance depuis le Chat.** Le [scénario HTTP](back/app/conversation/work_command/tests/http/resume.rs)
enchaîne un échec Claude sans effet, une relance, une pause et une reprise
depuis le Chat. Le planificateur redémarré consomme un seul ticket, conserve
la tentative en échec et enregistre le résultat visible. Une attente de
clarification reste bloquée avec son motif. Le [contrôle des reçus](back/app/conversation/inference/postgres_tests.rs)
vérifie aussi le changement de révision et la révocation des droits. Ces
reproductions synthétiques ne permettent pas d’attribuer l’incident initial.
Un ancien point de reprise incompatible reste intact et le Chat renvoie
`unchanged` avec un motif. Le passage à un harnais externe pouvait placer
une relance en file avant son refus par le planificateur. Le serveur vérifie
désormais l’affectation dès la demande et à nouveau au moment de l’exécution.
Le planificateur vérifie aussi le rôle sélectionné pour la relance HTTP.
La révocation de ce rôle doit empêcher tout nouvel appel au modèle.

**Travaux demandés depuis le Chat.** Sept tests HTTP sur base jetable
couvrent les [consignes et remplacements](back/app/conversation/work_command/tests/http/plain.rs)
et la [délégation](back/app/conversation/work_command/tests/http/plain/delegation.rs).
Après la décision de Rig, Claude peut demander une contribution. Le serveur
enregistre le reçu, le Travail enfant et l’attente dans la même transaction.
Le planificateur reprend la synthèse sans outils avec les droits courants.
Le retrait d’une équipe ou d’un compte pendant le traitement empêche la
publication. Une ancienne décision compatible retrouve sa notification
unique, un reçu portant le mauvais bail est refusé.
Les [commandes explicites](back/app/conversation/work_command/tests/http.rs)
passent par le protocole Anthropic local pour la préparation Rig et le CLI
Claude. Les deux niveaux d’effort, la correction d’un objectif invalide, le
passage à OpenAI Messages et l’arrêt en cours de préparation sont couverts.

**Exécution directe et reprise.** Les [scénarios HTTP EXEC](back/app/work/native_router/tests/explicit_exec.rs)
séparent désormais les nouvelles demandes Claude des tentatives Rig déjà
en file. L’ancien test attendait HTTP 201 pour un `EXEC high` avec un
fournisseur incompatible. Le refus HTTP 409 avant tout appel reste attendu
dans ce cas. Le test des nouveaux départs utilise le CLI Claude épinglé
et un fournisseur Anthropic simulé pour vérifier les deux efforts, le
repli, la facturation et la relance. Les [données historiques synthétiques](back/app/work/native_text/runtime/historical.rs)
permettent de tester la reprise avec les workers Rust actuels, sans rouvrir
la création de nouvelles exécutions agentiques Rig.

Les neuf parcours HTTP de `app::work::native_router::tests::explicit_exec::`
ont réussi ensemble sur PostgreSQL 17 jetable. Les trois lancements Claude
(standard, high et repli) ont chacun produit un seul appel facturé. Après une
réponse tronquée, la relance aboutit une fois le service rétabli. Le test Rig
verrouille le Travail avant sa tentative pour éviter qu’un verrou concurrent
fasse ignorer la ligne au démarrage.

**Reprises et droits.** Les [contrôles de reprise](back/app/work/native_router/tests/explicit_exec/recovery.rs)
vérifient qu’un retrait de droits après la mise en file bloque le prochain
appel au modèle. Une reprise refusée conserve la pause. La lecture d’un accord
et l’arrêt depuis la fiche Agent peuvent chacun aboutir pendant le contrôle
du planificateur. Un jeton révoqué pendant la vérification des travaux
bloquants ne permet plus de les arrêter. Les [parcours de vérification](docs/fr/dev/functional-tests.md)
couvrent aussi la session Chromium pendant l’attente d’un accord et la perte
d’accès aux pièces jointes, y compris aux miniatures déjà en cache.

**Création de document.** Dans le [scénario Claude Agent](back/app/work/native_router/tests/claude/documents.rs),
`file_create` refuse une URI de dossier, puis le modèle corrige son appel vers
`document://` avec le même brouillon. Une seule création est persistée, avec
et sans demande d’accord. Seul l’appel valide peut solliciter l’opérateur.
Si le reçu est intercepté avant de parvenir au fournisseur, l’écriture et son
journal restent consultables. L’API refuse la relance avec HTTP 409 sans créer
de seconde révision.

**Routes du serveur unique.** Les tests HTTP des Travaux, de la génération
de compétences, des dépôts de code et des notifications Web Push utilisent
les routes de l’application. La [reprise de file](back/app/work/native_router/tests/legacy_handoff.rs)
démarre sur des données historiques synthétiques et vérifie aussi le refus
d’un ticket copié ou d’un état incompatible. Un rejeu de génération conserve
les droits historiques, une nouvelle demande autorise seulement `file_create`.
Voir les [contrôles retirés](project/decisions/0343-retire-python-server.md#verification-and-retired-checks).

**Périmètre du relevé.** Les chiffres ci-dessous sont ceux du dernier relevé
comparatif. Son générateur a été retiré avec le serveur Python. Les parcours
vérifiés depuis figurent ci-dessus et dans le [bilan des reprises](project/plans/migration-progressive-rust.md#reprise-des-travaux-et-erreurs-doutils).

## Inventaire historique du 13 décembre 2026

- HEAD : `7d9bea80`. Empreinte des entrées locales : `41f78ee60474992ad762c5168a7e47d8d0d0617be423cfc6f67e5a48352cdeff`.
- [Rapport statique](rust-migration-status.md) · [Plan et preuves de réception](project/plans/migration-progressive-rust.md)

**Au 13 décembre, 53 des 76 modules déclarés restaient à réceptionner.** Les 23 autres étaient reçus, ainsi que `core.websocket` hors liste. Rust recevait déjà le trafic HTTP et WebSocket. La réception porte sur les fonctionnalités, les droits, les données et les effets durables observés par les consommateurs.

| Situation des modules déclarés | Nombre | Travail restant |
|---|---:|---|
| Au moins un contrat absent | 1 | Les deux parcours Console sont couverts depuis le relevé. Qualifier le terminal. |
| Contrats partiels sans absence recensée | 32 | Vérifier les parcours, corriger les écarts et compléter les preuves |
| Aucun périmètre recensé | 16 | Établir la comparaison décrite en section 3 |
| Tous les contrats recensés branchés, réception ouverte | 4 | Qualifier Browser, Documentation, Goal et Skill |
| **Total ouvert** | **53** | Les composants hors liste sont traités séparément. |

Le registre compte **261 contrats** dont **2 absents, 44 partiels et 215 branchés**. Les 44 incluent la supervision hors liste de `core.runtime`. Chaque contrat ouvert figure une fois dans les deux premières sections. Les contrôles proposés précisent les critères de réussite. Ce relevé statique ne démontre ni l’échec ni la réussite de chaque scénario.

## Rapport de reprise du 13 décembre 2026

**Exploitation.** [Nginx](front/nginx.conf) et [Vite](front/backendProxy.ts) ciblent `back:8000`. La [configuration autonome](compose.rust-only.yaml) utilise uniquement le serveur Rust. Ce bilan décrit le dépôt, sans contrôle du déploiement.

**Blocage observé le 13 décembre.** Le refus des fichiers Telegram empêchait
l’avancement du curseur. Voir la correction et les contrôles du 17 décembre en
tête de ce document.

| Parcours restant à vérifier ou compléter | Contrats ouverts | Résultat attendu |
|---|---:|---|
| Agentique, Work, conversations, LLM, MCP, services et harness | 7 | Reprise après interruption, accords et refus respectés, exécution unique malgré les retours tardifs. |
| Chat, Messenger, Mail, voix, audio, image et multimédia | 10 | Réception durable, traitement différé, lecture et envoi autorisés sur le compte d’origine. |
| Calendrier, contacts, données, documents, fichiers, mémoire, partage et sujets | 11 | Édition, recherche, révisions et droits cohérents en HTTP et MCP. |
| Console, code, connexions, Lab, plugins, processus et n8n | 11 | Qualifier le terminal et vérifier installation, annulation et reprise des intégrations. |
| Incidents, autorisations, DbAdmin, paramètres, supervision et comptes | 7 | Vérifier restauration, convergence répétée, récupération de compte et erreurs durables sur données synthétiques. |
| **Total** | **46** | **44 partiels et 2 absents.** |

**Ordre de reprise proposé.** Compléter la qualification des reprises Work et des effets MCP, puis des intégrations, des données existantes et de la restauration. Les 16 modules sans inventaire et les 33 composants hors liste peuvent révéler d’autres écarts. Les 215 contrats branchés nécessitent encore les preuves décrites en section 6.

**Dernière vérification.** Six tests ciblés réussis sur le code de ce lot avec PostgreSQL isolé et adaptateurs simulés. Ils couvrent la lecture des pièces jointes, le refus après retrait, les annuaires, les réponses privées et de groupe, les départs avant envoi et la fermeture pendant une recherche. Les fournisseurs réels et les huit suites du relevé restent à qualifier.

## 1. Les deux parcours classés absents

### `app.console/agent-command-execution` · Exécution

- [x] Exposer `console_exec` et `console_start` selon les droits de l’agent. Vérifier résultat immédiat, identifiant de commande longue et refus avant exécution.

### `app.console/agent-session-controls` · Commande en cours

- [x] Relire la sortie avec `console_poll`, fournir une entrée avec `console_write` et arrêter avec `console_stop`. Vérifier l’isolation des commandes, la fin de session et le double arrêt.

Les [capacités Console](back/app/services/native_capabilities/console.rs) sont distinctes du contrôle de disponibilité. Voir les [scénarios de réception](docs/fr/dev/functional-tests.md) pour les commandes, les approbations et l’isolation des sessions.

## 2. Les 44 contrats partiels

Pour chaque ligne, vérifier le parcours de référence depuis son consommateur, corriger uniquement les écarts constatés et joindre le scénario de réception. Les liens indiquent le point de départ Rust du registre.

### Contrôles prioritaires transversaux

- [ ] **Mise à niveau et restauration.** Sur une installation synthétique issue de Python, faire converger Rust deux fois. Comparer les données, fichiers, droits révoqués, secrets historiques, actions et jeux de référence. Restaurer et rouvrir les ressources via le proxy. Vérifier les diagnostics après un échec.
- [x] **Incompatibilité de reprise.** Refus motivé depuis le Chat pour un ancien point de reprise, HTTP 409 après changement de harnais et révision conservée.
- [x] **Création de document sous Claude Agent.** Refus corrigible avant écriture et interruption du reçu après écriture avec et sans approbation.
- [x] **Reprise des anciennes tentatives Rig avec outils.** Le test `postgres_work_http_explicit_exec_reopens_historical_rig_turns` a réussi sur PostgreSQL jetable. Les 17 scénarios d’outils couvrent notamment les accords, les révocations et la reprise après écriture. Une perte de bail ne duplique pas le contact. Un lot hors budget est refusé avant la première écriture.
- [x] **Relance depuis Chat.** Pause, échec relançable sans effet, attente, double appel et redémarrage couverts par [le scénario HTTP](back/app/conversation/work_command/tests/http/resume.rs). Les tentatives historiques avec effets et changements de harnais restent suivies séparément dans le [plan](project/plans/migration-progressive-rust.md#reprise-des-travaux-et-erreurs-doutils).
- [ ] **Processus externes.** Vérifier lancement, révocation, annulation et retour tardif ou répété. Conserver un seul effet et un résultat terminal immuable.
- [ ] **Médias et canaux.** Rejouer réception, traitement différé et livraison après interruption. Contrôler les droits au moment de l’effet, la conservation de la ressource et l’absence de doublon.
- [ ] **Éditeurs distants.** Qualifier la mise à jour sur une installation existante, la reconnexion, les droits et la reprise après interruption.

### Détail par contrat

| Contrat et source | Résultat à qualifier |
|---|---|
| [`app.audio/file-transcription`](back/app/audio/transcription.rs) | Transcrire une ressource autorisée après normalisation et livrer verbatim et synthèse par MCP. Vérifier la libération des fichiers temporaires après échec. |
| [`app.calendar/agent-and-provider-parity`](back/app/calendar/provider_codec.rs) | Comparer événements et délégations depuis MCP et le fournisseur distant. Contrôler les projections Memory après modification et suppression. |
| [`app.chat/drafts-and-other-media`](back/app/chat/message_router.rs) | Rouvrir les brouillons, pièces jointes, messages vocaux et autres médias après interruption. Vérifier les échecs de transfert. |
| [`app.code/checkout-and-editor-parity`](back/app/code/checkout.rs) | Ouvrir une copie de travail dans l’éditeur, interrompre puis reprendre la session en préservant les changements et les droits. |
| [`app.connection/other-oauth-and-mcp`](back/app/connection/mcp_oauth.rs) | Relier les comptes OAuth hors Agenda et diagnostiquer la connexion depuis MCP après expiration ou révocation. |
| [`app.console/terminal-and-lifecycle-parity`](back/app/console/manager.rs) | Ouvrir, reconnecter et fermer un terminal depuis l’interface. Vérifier les droits sur chaque session et la libération après déconnexion. |
| [`app.contact/private-address-book`](back/app/contact/router.rs) | Créer, lire, modifier, scinder, fusionner et oublier un contact privé. Vérifier les références encore valides et l’isolation entre agents. |
| [`app.conversation/all-entry-points`](back/app/conversation/deep_control.rs) | Comparer chaque origine de conversation et type de session avec ses participants, autorisations et contrôles métier. |
| [`app.conversation/resume-and-approval`](back/app/conversation/approval_wait.rs) | Interrompre une conversation en attente d’accord. Reprendre après réponse, vérifier notifications, refus et réponse tardive sans effet double. |
| [`app.dataset/classification-sharing-and-tools`](back/app/document/data_lifecycle.rs) | Vérifier classements, délégations, utilisations, pièces jointes et outils Données avec des droits indépendants du Texte qui les référence. |
| [`app.document/edit-and-library`](back/app/document/mod.rs) | Éditer et restaurer le Texte riche. Rejouer les actions de bibliothèque, conflits de révision, partage et retrait d’accès. |
| [`app.document/formats-mcp-and-effects`](back/app/document/mod.rs) | Rejouer les imports, conversions, aperçus, pièces jointes, automatismes, applications et outils MCP. Vérifier les effets et l’historique après erreur. |
| [`app.file_share/read-write-api-mcp`](back/app/file_share/managed.rs) | `file_info` et `file_read` passent sur une pièce jointe OneBot simulée via MCP interne et Work. Étendre aux autres canaux, aux conversations et aux exécuteurs externes. Pour chaque protocole, comparer navigation, lecture, écriture, déplacement et suppression par HTTP et MCP. Vérifier quotas et conflits. |
| [`app.harness/tool-and-approval-parity`](back/bridge/claude_agent/mod.rs) | Exercer les outils montés avec approbation, refus, annulation et reprise sur chaque harnais. Contrôler le nombre d’effets. |
| [`app.image/pdf-page-managed-conversion`](back/app/image/pdf.rs) | Convertir une page PDF autorisée en PNG durable. Vérifier la cote, le reçu, la reprise et la lecture via le service d’agent. |
| [`app.incident/automatic-capture`](back/app/incident/mod.rs) | Capturer et classer une erreur sous quota. Vérifier que la saturation ou la panne de collecte préserve le résultat métier. |
| [`app.lab/experiment-lifecycle`](back/app/lab/repeatability.rs) | Configurer, exécuter, comparer et réviser une expérience en conservant les jeux de données, résultats et droits. |
| [`app.llm/provider-full-surface`](back/app/llm/profile_selection.rs) | Comparer modèles, paramètres, permissions, budgets, coûts et usages pour les fournisseurs et consommateurs hors pilote. |
| [`app.mcp/reference-tools-and-approvals`](back/app/mcp/principal.rs) | Comparer la découverte et l’appel réel des outils, ressources et sessions. Vérifier les accords différés, le refus et les droits au moment de l’exécution. |
| [`app.memory/index-and-projections`](back/app/memory/models.rs) | Reconstruire les index et projections sur données existantes. Comparer classement et fraîcheur après correction et suppression. |
| [`app.memory/library-and-tools`](back/app/memory/mod.rs) | Rejouer bibliothèque, graphe, agenda et outils MCP privés. Comparer notamment les mises à jour de métadonnées seules et les formats acceptés. |
| [`app.messenger/audio-message-tool`](back/app/mcp/native/audio_message.rs) | Le Chat personnel couvre le MP3, le refus hors destinataire et l’accord humain. Porter la sélection du dernier salon externe, le routage par compte et la livraison audio. Vérifier la révocation et la reprise sans double envoi. |
| [`app.messenger/canonical-inbound-and-dispatch`](back/app/messenger/external_ingress.rs) | Les doublons de texte privé WhatsApp, Talk et OneBot aboutissent à une réponse unique en test isolé. Par canal, journaliser avant acquittement, dédupliquer et acheminer vers le bon agent. Rejouer après interruption. |
| [`app.messenger/deferred-media-and-policy`](back/app/messenger/native_resources.rs) | Conserver les URI de réception, vérifier les droits lors du traitement différé et empêcher toute double livraison. |
| [`app.multimedia/full-provider-and-effects-parity`](back/app/multimedia/provider.rs) | Comparer capacités par fournisseur, autorisations différées, facturation et livraison unique en cas de réponse tardive. |
| [`app.multimedia/native-generation-admission`](back/app/multimedia/admission.rs) | Faire suivre une génération autorisée de son admission à sa prise en charge par le planificateur puis au résultat durable. |
| [`app.plugin/installation-lifecycle`](back/app/plugin/mod.rs) | Installer, activer, désactiver et retirer depuis l’administration. Contrôler la reprise après installation interrompue. |
| [`app.plugin/signed-catalogue`](back/app/plugin/catalogue.rs) | Vérifier signature, échéance et révocations du catalogue avant affichage. Rejouer avec un catalogue périmé ou révoqué. |
| [`app.process/external-run-callback`](back/app/process/external_callback.rs) | Lancer un processus externe et traiter annulation, retour dupliqué ou tardif en conservant le résultat terminal. |
| [`app.process/native-definition-runtime`](back/app/process/bpmn_linear_compiler.rs) | Éditer une définition BPMN, exécuter, interrompre et reprendre en conservant versions, historique, permissions et activités déjà réalisées. |
| [`app.services/remote-mcp-and-catalog-parity`](back/app/services/catalog_validation.rs) | Administrer et importer le catalogue complet. Vérifier découverte et diagnostic du MCP distant avec le compte sélectionné. |
| [`app.share/document-folder-and-migration`](back/app/share/policy.rs) | Migrer les partages de dossiers, Documents et Données. Comparer héritage, projections et révocations sur les descendants. |
| [`app.topic/catalogue-and-effects`](back/app/topic/mod.rs) | Administrer les sujets, actualiser les projections Memory et conserver les relations documentaires après reclassement. |
| [`app.topic/mcp-and-dream`](back/app/topic/tools.rs) | Rejouer lectures et écritures MCP, reclassement par agent et détection séquentielle de Dream dans le Lab. |
| [`app.voice/history-mutations-and-live-audio`](back/app/voice/mod.rs) | Exporter et purger l’historique, vérifier le raccrochage depuis chaque consommateur et les opérations audio en direct. Qualifier les appels Matrix sortants avec un client réel et un relais TURN. |
| [`app.work/lifecycle-and-effects`](back/app/work/native_control.rs) | Reprendre un ancien travail avec pause, checkpoint et effets en cours. Distinguer refus corrigible, reçu perdu et réponse tardive. Vérifier le résultat durable après relance depuis Chat. |
| [`bridge.mail/canonical-inbound-and-send`](back/bridge/mail/mod.rs) | Recevoir, traiter et envoyer depuis la bonne boîte. Vérifier journal, reçus, droits renouvelés et reprise sans envoi dupliqué. |
| [`bridge.n8n/webhook-start-poll-stop`](back/bridge/n8n/engine.rs) | Relier lancement, interrogation, arrêt et retour n8n à Process. Vérifier l’autorisation et la persistance après redémarrage. |
| [`core.authorize/all-authority-boundaries`](back/core/authorize/catalogue_admin.rs) | Rejouer les succès, refus et révocations depuis chaque consommateur, y compris les opérations différées. |
| [`core.dbadmin/cutover-and-restore`](back/core/dbadmin/mod.rs) | Qualifier sur pile assemblée la bascule et la restauration avec fichiers, proxy et historique synthétique représentatif. |
| [`core.dbadmin/python-schema-parity`](back/modules.rs) | Comparer déclarations, actions, jeux de référence et réconciliations historiques. Vérifier la seconde convergence sans perte ni réactivation de droits. |
| [`core.params/legacy-encryption`](back/core/params/crypto.rs) | Relire les paramètres chiffrés d’une installation historique synthétique après mise à niveau et vérifier leur utilisation par la connexion. |
| [`core.runtime/supervision-restarts`](back/core/health.rs) | Interrompre les workers, contrôler disponibilité, redémarrage et reprise des tâches en cours sans doublon. |
| [`core.user/account-recovery-and-mfa`](back/core/user/mfa.rs) | Comparer récupération de compte, invitation et authentification multifacteur, y compris expiration, réutilisation et annulation. |

### Trois points où le code précise le registre

- **Memory.** Le schéma Python admet une modification sans contenu et décrit plusieurs formes de contenu. Le [routeur Rust](back/app/memory/item_router.rs) peut retourner HTTP 501 sans contenu ou avec certains formats. Rejouer une modification du seul titre et comparer les formats réellement pris en charge par les deux services avant de décider des adaptations.
- **Lab.** Le [test du parcours MCP](back/app/mcp/tests/administration/lab.rs) contient déjà des assertions sur l’absence d’appel avant accord et sur le contenu généré. Vérifier le rejeu, la facturation et la reprise avant de solder le contrat.
- **Travaux.** [La route de récupération](back/app/work/native_router.rs) et [son scénario](back/app/work/native_router/tests/explicit_exec/recovery.rs) existent. Concentrer la qualification sur les anciennes tentatives et l’incertitude des effets.

## 3. Les 16 modules déclarés sans contrat recensé

Les contrôles suivants proviennent de la comparaison statique des sources et des tests disponibles. Pour chacun, relever le résultat Python, le comparer à Rust, identifier les différences intentionnelles, puis inscrire le contrat et son test dans le registre. Les liens donnent un point de départ par côté.

### app.dream

Référence Python · [Point de contrôle Rust](back/app/dream/scheduler/tests.rs)

- [ ] Rejouer les déclenchements, pauses, délais et reprises avec reçus.
- [ ] Comparer extraction des pièces jointes, souvenirs de conversation et de voix, bilan des travaux, contacts, résumés, mémoire obsolète, classement des sujets et audience des événements en direct.

### app.project

Référence Python · [Point de contrôle Rust](back/app/project/tests.rs)

- [ ] Comparer les 17 actions Projet, de la consultation à la configuration.
- [ ] Rejouer édition concurrente, transfert, héritage, commentaires, pièces jointes, temps, archivage et liens depuis MCP et l’interface.

### bridge.anthropic

Référence Python · [Point de contrôle Rust](back/app/llm/provider_resources.rs)

- [ ] Vérifier découverte des modèles et appel via le profil compatible OpenAI.
- [ ] Comparer paramètres par modèle, budget de réflexion et exclusion des paramètres d’échantillonnage incompatibles.

### bridge.code_server

Référence Python · [Point de contrôle Rust](back/app/console/deployment/update.rs)

- [ ] Découvrir la cible, installer puis mettre à niveau l’éditeur distant.
- [ ] Rejouer ouverture, interruption, reconnexion et erreur de mise à jour en préservant les fichiers et les diagnostics.

### bridge.google

Référence Python · [Point de contrôle Rust](back/bridge/google/native_image.rs)

- [ ] Comparer catalogue, paramètres de modèle, dimensions et lecture des images générées.
- [ ] Qualifier séparément synthèse vocale et diffusion continue avec les voix disponibles.

### bridge.huggingface

Référence Python · [Point de contrôle Rust](back/bridge/huggingface/audio.rs)

- [ ] Vérifier le choix de la route par modèle et capacité, puis les erreurs de fournisseur indisponible.
- [ ] Comparer transcriptions, voix, images et vecteurs avec les résultats attendus.

### bridge.mammouth

Référence Python · [Point de contrôle Rust](back/app/llm/provider_specialized.rs)

- [ ] Comparer URL, profils, catalogue enrichi, métadonnées et quotas.
- [ ] Rejouer génération d’image et analyse multimédia avec les limites du modèle sélectionné.

### bridge.matrix

Référence Python · [Point de contrôle Rust](back/bridge/matrix/incoming.rs)

- [ ] Vérifier recherche d’utilisateurs, synchronisation, journal avant acquittement, réponse et révocation.
- [ ] Distinguer appel entrant et appel sortant, puis tester la reprise des questions Goal.

### bridge.nextcloud

Référence Python · [Point de contrôle Rust](back/bridge/nextcloud/webdav.rs)

- [ ] Le [lecteur Talk](back/bridge/nextcloud/talk/inbox.rs) reprend le texte privé après interruption et journalise les fichiers sans légende. La lecture WebDAV refuse le remplacement du compte après le premier point de reprise. Qualifier les archives antérieures, les changements de participants, les groupes, les médias différés et la signalisation HPB.
- [ ] Comparer historique, annuaire et cycle de vie des appels.
- [ ] Vérifier les fichiers WebDAV, dossiers de réception, versions concurrentes et droits.

### bridge.one_bot

Référence Python · [Point de contrôle Rust](back/bridge/one_bot/directory/transport.rs)

- [ ] Les réponses privées et de groupe sont séparées en test, y compris avec un même identifiant. L’image et l’audio sont journalisés sans doublon. File Share lit les octets de `get_file` renvoyés en base64 et rejette un retrait pendant le transfert. Les tests MCP et Work couvrent `file_info` et `file_read` sur les URI reçues. Le Work refuse de réutiliser les deux résultats après changement de compte. Le départ de l’expéditeur ou du bot avant envoi produit `SKIPPED`. Qualifier la perte de l’accusé après envoi.
- [x] Deux comptes simulés de même identifiant avec secrets distincts ont des annuaires séparés. Seule la bonne connexion reçoit le dernier événement avant fermeture.
- [ ] Identité ambiguë, trame invalide et recherche interrompue sont couvertes. Vérifier la substitution du WebSocket pendant une relance Goal et la restitution de l’annuaire dans l’interface.

### bridge.openai

Référence Python · [Point de contrôle Rust](back/bridge/openai/codex)

- [ ] Comparer profils, modèles rapides, renouvellement OAuth Codex, quotas et réponses.
- [ ] Vérifier images, transcription et temps réel, y compris interruption du flux.

### bridge.openrouter

Référence Python · [Point de contrôle Rust](back/bridge/openrouter/generation.rs)

- [ ] Comparer choix du modèle, décisions, quotas, usage et coût réellement signalé.
- [ ] Rejouer image, transcription et multimédia jusqu’au résultat final ou à l’échec.

### bridge.samba

Référence Python · [Point de contrôle Rust](back/bridge/samba/client.rs)

- [ ] Comparer découverte des partages, navigation, métadonnées, lecture partielle et intégrité.
- [ ] Vérifier les mutations, conflits et suppressions dans les limites du partage sélectionné.

### bridge.telegram

Référence Python · [Point de contrôle Rust](back/bridge/telegram/polling.rs)

- [x] Lever le blocage `MediaPending`, vérifier le curseur à la reprise et la réponse dans le même salon avec une API simulée.
- [x] Distinguer lecture rejouable, limitation explicite et envoi ambigu à ne pas répéter avec une API simulée.
- [ ] Qualifier le parcours sur un compte Telegram de test et vérifier séparément le traitement multimodal.

### bridge.whatsapp

Référence Python · [Point de contrôle Rust](back/bridge/whatsapp/receive.rs)

- [ ] Vérifier sélection du compte, validation des événements et déduplication des messages.
- [ ] Rejouer médias sans légende, consentement, historique et livraison sortante.

### core.storage

Référence Python · [Point de contrôle Rust](back/core/storage/lifecycle.rs)

- [ ] Migrer un volume avec marqueur historique et contrôler identité, noms, ressources et dérivés.
- [ ] Relire les versions conservées, vérifier rétention et suppression sans perdre les fichiers référencés.

## 4. Les quatre modules entièrement branchés à réceptionner

- [ ] **`app.browser` · 1/1.** Vérifier les refus, la reprise après interruption et l’expiration de la session pendant une demande d’accord. Vérifier la fermeture configurée sur demande.
- [ ] **`app.documentation` · 4/4.** Rafraîchir le corpus, interrompre et reprendre l’indexation, comparer recherche lexicale et vectorielle, puis retirer le droit de lecture avant remise de l’extrait.
- [ ] **`app.goal` · 8/8.** Vérifier le retrait d’un participant Talk et les erreurs réseau après envoi. Sur WhatsApp, vérifier les envois ambigus, les textes longs et l’absence de modèle après 24 heures. Sur OneBot, remplacer la connexion pendant une relance.
- [ ] **`app.skill` · 3/3.** Créer, importer, éditer, réviser, télécharger et charger une compétence dans le moteur. Vérifier le périmètre de droits et la conservation des versions au fil du parcours.

## 5. Les 33 composants hors liste sans inventaire

Pour chacun, rattacher les garanties aux parcours consommateurs ou documenter une réception autonome si nécessaire. Certains sont des utilitaires ou des supports de test.

- **app** · `app.dispatch`, `app.progress_metrics`, `app.realtime`, `app.util`
- **bridge** · `bridge.affine`, `bridge.claude_agent`, `bridge.file_locator`, `bridge.openai_messages`, `bridge.youtube`
- **core** · `core.api`, `core.backup_validation`, `core.backup`, `core.database`, `core.document`, `core.editorial`, `core.failure_journal`, `core.health`, `core.http`, `core.i18n`, `core.logging`, `core.observability`, `core.outbound_https`, `core.preview`, `core.rate_limit`, `core.release`, `core.scheduling`, `core.secrets`, `core.server_mode`, `core.settings`, `core.tests`, `core.update_diagnostics`, `core.util`
- **bootstrap** · `bootstrap`

## 6. Constituer les preuves de réception

- [ ] Pour les **125 contrats branchés sans suite associée**, identifier les tests existants, compléter les garanties manquantes et consigner les preuves.
- [ ] Rejouer les huit suites associées aux **90 autres contrats** sur la même empreinte. Aucune n’a été exécutée pour ce relevé.
- [ ] Comparer les parcours dans l’application assemblée avec données existantes, erreurs, refus, reprises et effets persistés. Dater les résultats et préciser la révision, les limites et les écarts intentionnels.
- [ ] Mettre à jour les réceptions module par module dans le plan, puis régénérer le rapport. Conserver l’archive Python comme référence de comparaison.

## Annexe · Les 215 contrats branchés par mode de vérification

Ces identifiants permettent de retrouver les résultats attendus dans le [rapport détaillé](rust-migration-status.md#contrats-et-preuves). Les modules déjà reçus figurent ici pour la non-régression. L’absence de suite associée au registre laisse ouverte la possibilité d’une couverture par d’autres tests.

### auth (non exécutée) · 28

- [ ] `app.agent/administration`
- [ ] `app.agent/atomic-creation`
- [ ] `app.agent/editing-and-archive`
- [ ] `app.agent/generated-avatar`
- [ ] `app.agent/management-reads`
- [ ] `app.agent/manual-avatar`
- [ ] `app.agent/shared-catalogues`
- [ ] `app.agent/team-memberships`
- [ ] `app.lab/evaluation-datasets`
- [ ] `app.lab/human-review`
- [ ] `app.lab/work-selection`
- [ ] `app.llm/account-budgets`
- [ ] `app.llm/call-supervision`
- [ ] `app.llm/chatgpt-capacity`
- [ ] `app.llm/run-usage`
- [ ] `app.mcp/browser-credentials`
- [ ] `core.authorize/current-grants`
- [ ] `core.team/all-team-management`
- [ ] `core.team/human-team-administration`
- [ ] `core.team/user-memberships`
- [ ] `core.user/directory`
- [ ] `core.user/help-dismissals`
- [ ] `core.user/mfa-lifecycle`
- [ ] `core.user/personal-api-tokens`
- [ ] `core.user/profile-avatar`
- [ ] `core.user/session-reads`
- [ ] `core.user/web-session`
- [ ] `core.websocket/socketio-transport`

### calendar (non exécutée) · 6

- [ ] `app.calendar/scheduled-process`
- [ ] `app.calendar/sync-concurrency`
- [ ] `app.connection/manage-and-policy`
- [ ] `app.process/calendar-local-run`
- [ ] `app.services/catalog-admin`
- [ ] `bridge.calendar/remote-events`

### console-admin (non exécutée) · 1

- [ ] `app.console/admin-transport`

### dbadmin (non exécutée) · 8

- [ ] `app.webhook/generic-webhook-retirement`
- [ ] `app.work/work-db`
- [ ] `core.dbadmin/data-transfer`
- [ ] `core.dbadmin/datasets`
- [ ] `core.dbadmin/ddl-plan`
- [ ] `core.dbadmin/fresh-schema`
- [ ] `core.dbadmin/module-actions`
- [ ] `core.dbadmin/named-dataset-dependencies`

### document (non exécutée) · 20

- [ ] `app.document/create-blank`
- [ ] `app.document/editor-sharing-and-attachment-reads`
- [ ] `app.document/global-access`
- [ ] `app.document/library-agent-facets`
- [ ] `app.document/library-keywords-batch`
- [ ] `app.document/logical-folder-relocation`
- [ ] `app.document/managed-agent-collaborator-grant`
- [ ] `app.document/managed-agent-collaborator-revocation`
- [ ] `app.document/manual-editorial-summary`
- [ ] `app.document/ownership-batch-transfer`
- [ ] `app.document/ownership-transfer`
- [ ] `app.document/personal-library-alphabetical-sort`
- [ ] `app.document/personal-library-batch-order`
- [ ] `app.document/personal-library-manual-order`
- [ ] `app.document/personal-library-organization`
- [ ] `app.document/personal-library-placement`
- [ ] `app.document/read-existing-source`
- [ ] `app.document/sharing-level-replacement`
- [ ] `app.document/sharing-personal-folder`
- [ ] `app.document/sharing-single-grant`

### inference (non exécutée) · 7

- [ ] `app.chat/images`
- [ ] `app.chat/streamed-reply`
- [ ] `app.harness/inference-contract`
- [ ] `app.llm/decision-profile`
- [ ] `app.llm/embedding-profile`
- [ ] `app.llm/structured-stream`
- [ ] `app.llm/text-stream`

### memory (non exécutée) · 14

- [ ] `app.memory/library-calendar-window`
- [ ] `app.memory/library-chat-document-evidence`
- [ ] `app.memory/library-chat-media-sources`
- [ ] `app.memory/library-chronology`
- [ ] `app.memory/library-console-catalogue`
- [ ] `app.memory/library-conversation-evidence`
- [ ] `app.memory/library-filter-options`
- [ ] `app.memory/library-findings-and-defaults`
- [ ] `app.memory/library-hybrid`
- [ ] `app.memory/library-lexical`
- [ ] `app.memory/library-media-analysis-sources`
- [ ] `app.memory/library-point-browse`
- [ ] `app.memory/note-deduplication`
- [ ] `app.memory/semantic-indexing`

### work (non exécutée) · 6

- [ ] `app.browser/agent-browser-session`
- [ ] `app.harness/external-text`
- [ ] `app.work/force-terminate`
- [ ] `app.work/management-reads`
- [ ] `app.work/native-text-execution`
- [ ] `app.work/plan-execution`

### Sans suite associée · 125

- [ ] `app.agent/directory-tools`
- [ ] `app.agent/dispatch-and-plan`
- [ ] `app.calendar/events-and-feeds`
- [ ] `app.chat/deep-controls`
- [ ] `app.chat/desktop-screen-consent`
- [ ] `app.chat/external-deep`
- [ ] `app.chat/profile-and-emojis`
- [ ] `app.chat/rooms-and-history`
- [ ] `app.chat/web-push-delivery`
- [ ] `app.code/read-repositories`
- [ ] `app.connection/agent-lookup-by-parameter`
- [ ] `app.connection/calendar-oauth`
- [ ] `app.contact/directory-reads`
- [ ] `app.contact/managed-contacts`
- [ ] `app.contact/native-forget-with-storage-recovery`
- [ ] `app.conversation/deep-claude-worker`
- [ ] `app.conversation/standard-admission`
- [ ] `app.dashboard/monthly-overview`
- [ ] `app.dataset/legacy-http-document-lifecycle`
- [ ] `app.dataset/organization-tags-and-facets`
- [ ] `app.dataset/sharing-and-owner-reads`
- [ ] `app.document/format-data-migration`
- [ ] `app.document/native-data-autosave`
- [ ] `app.document/native-data-restore`
- [ ] `app.document/native-library-metadata`
- [ ] `app.document/structured-summary`
- [ ] `app.documentation/native-hybrid-retrieval`
- [ ] `app.documentation/packaged-corpus`
- [ ] `app.documentation/retrieval-tools`
- [ ] `app.documentation/supervised-vector-indexing`
- [ ] `app.file_share/console-browser`
- [ ] `app.file_share/managed-owner-download`
- [ ] `app.goal/categories-and-cycle-history`
- [ ] `app.goal/chat-referrer-reply`
- [ ] `app.goal/creation-and-manual-intent`
- [ ] `app.goal/external-referrer-admission`
- [ ] `app.goal/goal-runner-and-mcp`
- [ ] `app.goal/matrix-referrer-reply`
- [ ] `app.goal/other-external-referrer-replies`
- [ ] `app.goal/recurring-agenda-admission`
- [ ] `app.harness/durable-resume`
- [ ] `app.harness/embedded-claude`
- [ ] `app.harnesses/configuration-parity`
- [ ] `app.harnesses/execution-configuration`
- [ ] `app.harnesses/external-endpoints`
- [ ] `app.incident/deep-terminal-capture`
- [ ] `app.incident/journal-and-review`
- [ ] `app.lab/campaign-start-tool`
- [ ] `app.lab/repeatability-read`
- [ ] `app.lab/run-history`
- [ ] `app.lab/synthetic-dataset-tool`
- [ ] `app.llm/durable-control`
- [ ] `app.llm/external-chat-provider-selection`
- [ ] `app.llm/external-chat-text`
- [ ] `app.llm/personal-options`
- [ ] `app.llm/running-call-journal`
- [ ] `app.mcp/documentation-file-read`
- [ ] `app.mcp/local-documentation-lexical`
- [ ] `app.mcp/native-scoped-team-read`
- [ ] `app.mcp/scoped-contacts-read`
- [ ] `app.memory/contextual-recall`
- [ ] `app.memory/exact-owned-reference`
- [ ] `app.memory/mutations-and-revisions`
- [ ] `app.memory/owned-recall`
- [ ] `app.memory/private-file-recall`
- [ ] `app.messenger/chat-native-persistence`
- [ ] `app.messenger/room-tools`
- [ ] `app.multimedia/callback-and-delivery`
- [ ] `app.onboarding/overview-visibility`
- [ ] `app.plugin/signed-provider-v3-lifecycle`
- [ ] `app.process/committed-run-invalidation`
- [ ] `app.process/document-format-transfer`
- [ ] `app.process/external-run-read`
- [ ] `app.process/native-definition-sharing`
- [ ] `app.process/native-local-run-cancel`
- [ ] `app.process/native-run-breakpoints`
- [ ] `app.process/native-run-pause-resume`
- [ ] `app.process/native-run-step`
- [ ] `app.services/agent-authorization-read`
- [ ] `app.services/catalog-refresh-tool`
- [ ] `app.services/data-migrations`
- [ ] `app.share/process-definition-policy`
- [ ] `app.skill/archive-mutations-and-runtime`
- [ ] `app.skill/native-archive-management`
- [ ] `app.skill/native-catalogue`
- [ ] `app.topic/monthly-catalogue`
- [ ] `app.topic/references-and-detail`
- [ ] `app.topic/resource-classification`
- [ ] `app.topic/topic-write-commands`
- [ ] `app.voice/call-list-and-stop`
- [ ] `app.voice/conversation-history-read`
- [ ] `app.voice/conversation-turn-topic`
- [ ] `app.voice/outbound-matrix-call`
- [ ] `app.voice/outbound-talk-call`
- [ ] `app.work/archive-and-edit`
- [ ] `app.work/extended-commands-and-mcp`
- [ ] `app.work/legacy-checkpoint-assessment`
- [ ] `app.work/legacy-dispatch-recovery`
- [ ] `app.work/retry-settled-native-text`
- [ ] `bridge.azure_speech/regional-and-public-speech`
- [ ] `bridge.byteplus/seedance-video`
- [ ] `bridge.cerebras/native-chat-policy`
- [ ] `bridge.deepseek/chat-responses-and-balance`
- [ ] `bridge.elevenlabs/audio-and-realtime`
- [ ] `bridge.groq/irrelevant-reasoning-option`
- [ ] `bridge.groq/native-chat-responses-and-audio`
- [ ] `bridge.mail/managed-imap-mailboxes`
- [ ] `bridge.mail/status-and-inbound-journal`
- [ ] `bridge.mistral/native-chat-vision-and-embedding`
- [ ] `bridge.models_dev/live-catalogue-and-metadata`
- [ ] `bridge.models_dev/nightly-pricing-and-cache`
- [ ] `bridge.n8n/external-catalogue`
- [ ] `bridge.n8n/setup-read-only`
- [ ] `bridge.nvidia/chat-and-responses`
- [ ] `bridge.ollama/local-models-and-inference`
- [ ] `bridge.perplexity/provider-discovery-and-protocol-policy`
- [ ] `bridge.sunoapi/music-sounds-and-credits`
- [ ] `bridge.xai/chat-responses-and-compaction`
- [ ] `core.authorize/manage-roles`
- [ ] `core.authorize/read-roles`
- [ ] `core.dbadmin/deployed-upgrade`
- [ ] `core.params/read-write`
- [ ] `core.runtime/readiness-observed-components`
- [ ] `core.user/admin-and-tokens`
- [ ] `core.websocket/active-llm-invalidation`
