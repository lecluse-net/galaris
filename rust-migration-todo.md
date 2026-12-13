# Migration Python → Rust · reste à faire au 13 décembre 2026

- HEAD : `12432118`. Empreinte des entrées locales : `bcdf8bf2d4cd4aad74ca9e9c9fa2f6c6f51df4e21f12c614ae2fdbf9b62a59a4`.
- [Rapport statique](rust-migration-status.md) · [Registre des contrats](tooling/rust-migration/contracts.txt) · [Plan et preuves de réception](project/plans/migration-progressive-rust.md)

**53 des 76 modules déclarés restent à réceptionner.** Les 23 autres sont reçus, ainsi que `core.websocket` hors liste. Rust reçoit déjà le trafic HTTP et WebSocket. La réception porte sur les fonctionnalités, les droits, les données et les effets durables observés par les consommateurs.

| Situation des modules déclarés | Nombre | Travail restant |
|---|---:|---|
| Au moins un contrat absent | 4 | Livrer les cinq parcours de la section 1. Console et Voice ont aussi des contrats partiels. |
| Contrats partiels sans absence recensée | 31 | Vérifier les parcours, corriger les écarts et compléter les preuves |
| Aucun périmètre recensé | 16 | Établir la comparaison décrite en section 3 |
| Tous les contrats recensés branchés, réception ouverte | 2 | Qualifier Documentation et Skill |
| **Total ouvert** | **53** | Les composants hors liste sont traités séparément. |

Le registre compte **261 contrats** dont **5 absents, 44 partiels et 212 branchés**. Les 44 incluent la supervision hors liste de `core.runtime`. Chaque contrat ouvert figure une fois dans les deux premières sections. Les contrôles proposés précisent les critères de réussite. Ce relevé statique ne démontre ni l’échec ni la réussite de chaque scénario.

## 1. Les cinq parcours classés absents

### `app.browser/agent-browser-session` · Navigation par l’agent

- [ ] Ouvrir une session et naviguer avec `browser_open`, `browser_navigate` et `browser_back`.
- [ ] Lire et capturer la page avec `browser_content` et `browser_screenshot`. Vérifier l’enregistrement de la capture dans une destination autorisée.
- [ ] Interagir avec la page via `browser_click`, `browser_type`, `browser_press` et `browser_scroll`.
- [ ] Fermer avec `browser_close`, libérer la session en fin de travail et refuser son utilisation par un autre agent.

Comparer les [dix outils Python](back-python/app/browser/mcp.py) au [rendu Rust](back/app/browser/render.rs). Un rendu isolé ne démontre pas la continuité d’une session.

### `app.console/agent-command-execution` · Exécution

- [ ] Exposer `console_exec` et `console_start` selon les droits de l’agent. Vérifier résultat immédiat, identifiant de commande longue et refus avant exécution.

### `app.console/agent-session-controls` · Commande en cours

- [ ] Relire la sortie avec `console_poll`, fournir une entrée avec `console_write` et arrêter avec `console_stop`. Vérifier l’isolation des commandes, la fin de session et le double arrêt.

Comparer les [outils Console Python](back-python/app/console/mcp.py) au [contrôle de disponibilité Rust](back/app/services/native_capabilities/console.rs). La reconnaissance d’un ancien appel lors d’une reprise ne prouve pas qu’un agent peut lancer une nouvelle commande.



### `app.voice/outbound-matrix-call` · Appel Matrix sortant

- [ ] Étendre [`voice_call_start`](back/app/services/native_capabilities.rs) à Matrix. Contrôler le salon direct et le compte à la prise en charge. Vérifier connexion, refus, fin et absence de double appel.
- [ ] Rejouer les [appels Talk existants](back/app/voice/listeners/outgoing.rs) et les [appels Matrix entrants](back/bridge/matrix/voice.rs) pour préserver leur fonctionnement.

### `app.goal/other-external-referrer-replies` · Questions externes

- [ ] Inventorier les canaux directs éligibles dans [la sélection des référents](back/app/goal/referrers.rs). Examiner Talk, OneBot, Telegram et WhatsApp selon les capacités réellement proposées au référent.
- [ ] Pour chaque canal retenu, livrer question et relance, rattacher la réponse explicite à la bonne attente, refuser une réponse étrangère et reprendre une seule fois après rejeu. Le [traitement externe actuel](back/app/goal/mcp/question/external.rs) cible Matrix. Préserver les parcours Chat et Matrix.

## 2. Les 44 contrats partiels

Pour chaque ligne, vérifier le parcours de référence depuis son consommateur, corriger uniquement les écarts constatés et joindre le scénario de réception. Les liens indiquent le point de départ Rust du registre.

### Contrôles prioritaires transversaux

- [ ] **Mise à niveau et restauration.** Sur une installation synthétique issue de Python, faire converger Rust deux fois. Comparer les données, fichiers, droits révoqués, secrets historiques, actions et jeux de référence. Restaurer et rouvrir les ressources via le proxy. Vérifier les diagnostics après un échec.
- [ ] **Anciens travaux interrompus.** Reprendre une tentative avec son état sauvegardé, ses brouillons et ses reçus. Rendre explicite toute incompatibilité après changement de harnais.
- [ ] **Erreurs MCP.** Distinguer un refus avant écriture d’un effet dont le reçu a été perdu. Autoriser la correction du premier et empêcher le doublon dans le second. Rejouer avec Claude Agent et le harnais interne.
- [ ] **Relance depuis Chat.** Suivre `work_resume` jusqu’à la tentative persistée ou au motif de blocage. Couvrir pause, échec relançable, attente, double appel et redémarrage. La cause du signalement reste à établir. Voir le [chantier différé](project/plans/migration-progressive-rust.md#reprise-des-travaux-et-erreurs-doutils--chantier-différé).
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
| [`app.file_share/read-write-api-mcp`](back/app/file_share/managed.rs) | Pour chaque protocole, comparer navigation, lecture, écriture, déplacement et suppression par HTTP et MCP. Vérifier quotas et conflits. |
| [`app.harness/tool-and-approval-parity`](back/bridge/claude_agent/mod.rs) | Exercer les outils montés avec approbation, refus, annulation et reprise sur chaque harnais. Contrôler le nombre d’effets. |
| [`app.image/pdf-page-managed-conversion`](back/app/image/pdf.rs) | Convertir une page PDF autorisée en PNG durable. Vérifier la cote, le reçu, la reprise et la lecture via le service d’agent. |
| [`app.incident/automatic-capture`](back/app/incident/mod.rs) | Capturer et classer une erreur sous quota. Vérifier que la saturation ou la panne de collecte préserve le résultat métier. |
| [`app.lab/experiment-lifecycle`](back/app/lab/repeatability.rs) | Configurer, exécuter, comparer et réviser une expérience en conservant les jeux de données, résultats et droits. |
| [`app.llm/provider-full-surface`](back/app/llm/profile_selection.rs) | Comparer modèles, paramètres, permissions, budgets, coûts et usages pour les fournisseurs et consommateurs hors pilote. |
| [`app.mcp/reference-tools-and-approvals`](back/app/mcp/principal.rs) | Comparer la découverte et l’appel réel des outils, ressources et sessions. Vérifier les accords différés, le refus et les droits au moment de l’exécution. |
| [`app.memory/index-and-projections`](back/app/memory/models.rs) | Reconstruire les index et projections sur données existantes. Comparer classement et fraîcheur après correction et suppression. |
| [`app.memory/library-and-tools`](back/app/memory/mod.rs) | Rejouer bibliothèque, graphe, agenda et outils MCP privés. Comparer notamment les mises à jour de métadonnées seules et les formats acceptés. |
| [`app.messenger/audio-message-tool`](back/app/mcp/native/audio_message.rs) | Le Chat personnel couvre le MP3, le refus hors destinataire et l’accord humain. Porter la sélection du dernier salon externe, le routage par compte et la livraison audio. Vérifier la révocation et la reprise sans double envoi. |
| [`app.messenger/canonical-inbound-and-dispatch`](back/app/messenger/external_ingress.rs) | Par canal, journaliser avant acquittement, dédupliquer et acheminer vers le bon agent. Rejouer après interruption. |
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
| [`app.voice/history-mutations-and-live-audio`](back/app/voice/mod.rs) | Exporter et purger l’historique, vérifier le raccrochage depuis chaque consommateur et les opérations audio en direct. |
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

- **Memory.** Le [schéma Python](back-python/app/memory/schemas.py) admet une modification sans contenu et décrit plusieurs formes de contenu. Le [routeur Rust](back/app/memory/item_router.rs) peut retourner HTTP 501 sans contenu ou avec certains formats. Rejouer une modification du seul titre et comparer les formats réellement pris en charge par les deux services avant de décider des adaptations.
- **Lab.** Le [test du parcours MCP](back/app/mcp/tests/administration/lab.rs) contient déjà des assertions sur l’absence d’appel avant accord et sur le contenu généré. Vérifier le rejeu, la facturation et la reprise avant de solder le contrat.
- **Travaux.** [La route de récupération](back/app/work/native_router.rs) et [son scénario](back/app/work/native_router/tests/explicit_exec/recovery.rs) existent. Concentrer la qualification sur les anciennes tentatives et l’incertitude des effets.

## 3. Les 16 modules déclarés sans contrat recensé

Les contrôles suivants proviennent de la comparaison statique des sources et des tests disponibles. Pour chacun, relever le résultat Python, le comparer à Rust, identifier les différences intentionnelles, puis inscrire le contrat et son test dans le registre. Les liens donnent un point de départ par côté.

### app.dream

[Référence Python](back-python/app/dream/tests) · [Point de contrôle Rust](back/app/dream/scheduler/tests.rs)

- [ ] Rejouer les déclenchements, pauses, délais et reprises avec reçus.
- [ ] Comparer extraction des pièces jointes, souvenirs de conversation et de voix, bilan des travaux, contacts, résumés, mémoire obsolète, classement des sujets et audience des événements en direct.

### app.project

[Référence Python](back-python/app/project/mcp.py) · [Point de contrôle Rust](back/app/project/tests.rs)

- [ ] Comparer les 17 actions Projet, de la consultation à la configuration.
- [ ] Rejouer édition concurrente, transfert, héritage, commentaires, pièces jointes, temps, archivage et liens depuis MCP et l’interface.

### bridge.anthropic

[Référence Python](back-python/bridge/anthropic/parameters.py) · [Point de contrôle Rust](back/app/llm/provider_resources.rs)

- [ ] Vérifier découverte des modèles et appel via le profil compatible OpenAI.
- [ ] Comparer paramètres par modèle, budget de réflexion et exclusion des paramètres d’échantillonnage incompatibles.

### bridge.code_server

[Référence Python](back-python/bridge/code_server/deployment.py) · [Point de contrôle Rust](back/app/console/deployment/update.rs)

- [ ] Découvrir la cible, installer puis mettre à niveau l’éditeur distant.
- [ ] Rejouer ouverture, interruption, reconnexion et erreur de mise à jour en préservant les fichiers et les diagnostics.

### bridge.google

[Référence Python](back-python/bridge/google/speech.py) · [Point de contrôle Rust](back/bridge/google/native_image.rs)

- [ ] Comparer catalogue, paramètres de modèle, dimensions et lecture des images générées.
- [ ] Qualifier séparément synthèse vocale et diffusion continue avec les voix disponibles.

### bridge.huggingface

[Référence Python](back-python/bridge/huggingface/inference.py) · [Point de contrôle Rust](back/bridge/huggingface/audio.rs)

- [ ] Vérifier le choix de la route par modèle et capacité, puis les erreurs de fournisseur indisponible.
- [ ] Comparer transcriptions, voix, images et vecteurs avec les résultats attendus.

### bridge.mammouth

[Référence Python](back-python/bridge/mammouth/resources.py) · [Point de contrôle Rust](back/app/llm/provider_specialized.rs)

- [ ] Comparer URL, profils, catalogue enrichi, métadonnées et quotas.
- [ ] Rejouer génération d’image et analyse multimédia avec les limites du modèle sélectionné.

### bridge.matrix

[Référence Python](back-python/bridge/matrix/tests) · [Point de contrôle Rust](back/bridge/matrix/incoming.rs)

- [ ] Vérifier recherche d’utilisateurs, synchronisation, journal avant acquittement, réponse et révocation.
- [ ] Distinguer appel entrant et appel sortant, puis tester la reprise des questions Goal.

### bridge.nextcloud

[Référence Python](back-python/bridge/nextcloud/tests) · [Point de contrôle Rust](back/bridge/nextcloud/webdav.rs)

- [ ] Comparer Talk, historique, annuaire, comptes, signalisation et cycle de vie des appels.
- [ ] Vérifier les fichiers WebDAV, dossiers de réception, versions concurrentes et droits.

### bridge.one_bot

[Référence Python](back-python/bridge/one_bot/tests/test_router_routing.py) · [Point de contrôle Rust](back/bridge/one_bot/directory.rs)

- [ ] Vérifier la recherche et la coexistence de plusieurs comptes, avec une seule connexion destinataire.
- [ ] Rejouer les événements et les réponses sur la bonne session, y compris les identités ambiguës et les trames invalides.

### bridge.openai

[Référence Python](back-python/bridge/openai/tests) · [Point de contrôle Rust](back/bridge/openai/codex)

- [ ] Comparer profils, modèles rapides, renouvellement OAuth Codex, quotas et réponses.
- [ ] Vérifier images, transcription et temps réel, y compris interruption du flux.

### bridge.openrouter

[Référence Python](back-python/bridge/openrouter/usage.py) · [Point de contrôle Rust](back/bridge/openrouter/generation.rs)

- [ ] Comparer choix du modèle, décisions, quotas, usage et coût réellement signalé.
- [ ] Rejouer image, transcription et multimédia jusqu’au résultat final ou à l’échec.

### bridge.samba

[Référence Python](back-python/bridge/samba/tests) · [Point de contrôle Rust](back/bridge/samba/client.rs)

- [ ] Comparer découverte des partages, navigation, métadonnées, lecture partielle et intégrité.
- [ ] Vérifier les mutations, conflits et suppressions dans les limites du partage sélectionné.

### bridge.telegram

[Référence Python](back-python/bridge/telegram/tests/test_delivery_retry.py) · [Point de contrôle Rust](back/bridge/telegram/polling.rs)

- [ ] Vérifier réception, curseur, reprise après arrêt, réponse dans le même salon et médias.
- [ ] Distinguer lecture rejouable, limitation explicite et envoi ambigu à ne pas répéter.

### bridge.whatsapp

[Référence Python](back-python/bridge/whatsapp/tests) · [Point de contrôle Rust](back/bridge/whatsapp/receive.rs)

- [ ] Vérifier sélection du compte, validation des événements et déduplication des messages.
- [ ] Rejouer médias sans légende, consentement, historique et livraison sortante.

### core.storage

[Référence Python](back-python/core/storage/tests) · [Point de contrôle Rust](back/core/storage/lifecycle.rs)

- [ ] Migrer un volume avec marqueur historique et contrôler identité, noms, ressources et dérivés.
- [ ] Relire les versions conservées, vérifier rétention et suppression sans perdre les fichiers référencés.

## 4. Les deux modules entièrement branchés à réceptionner

- [ ] **`app.documentation` · 4/4.** Rafraîchir le corpus, interrompre et reprendre l’indexation, comparer recherche lexicale et vectorielle, puis retirer le droit de lecture avant remise de l’extrait.
- [ ] **`app.skill` · 3/3.** Créer, importer, éditer, réviser, télécharger et charger une compétence dans le moteur. Vérifier le périmètre de droits et la conservation des versions au fil du parcours.

## 5. Les 33 composants hors liste sans inventaire

Pour chacun, rattacher les garanties aux parcours consommateurs ou documenter une réception autonome si nécessaire. Certains sont des utilitaires ou des supports de test.

- **app** · `app.dispatch`, `app.progress_metrics`, `app.realtime`, `app.util`
- **bridge** · `bridge.affine`, `bridge.claude_agent`, `bridge.file_locator`, `bridge.openai_messages`, `bridge.youtube`
- **core** · `core.api`, `core.backup_validation`, `core.backup`, `core.database`, `core.document`, `core.editorial`, `core.failure_journal`, `core.health`, `core.http`, `core.i18n`, `core.logging`, `core.observability`, `core.outbound_https`, `core.preview`, `core.rate_limit`, `core.release`, `core.scheduling`, `core.secrets`, `core.server_mode`, `core.settings`, `core.tests`, `core.update_diagnostics`, `core.util`
- **bootstrap** · `bootstrap`

## 6. Constituer les preuves de réception

- [ ] Pour les **123 contrats branchés sans suite associée**, identifier les tests existants, compléter les garanties manquantes et consigner les preuves.
- [ ] Rejouer les huit suites associées aux **89 autres contrats** sur la même empreinte. Aucune n’a été exécutée pour ce relevé.
- [ ] Comparer les parcours dans l’application assemblée avec données existantes, erreurs, refus, reprises et effets persistés. Dater les résultats et préciser la révision, les limites et les écarts intentionnels.
- [ ] Mettre à jour les réceptions module par module dans le plan, puis régénérer le rapport. Conserver l’archive Python comme référence de comparaison.

## Annexe · Les 212 contrats branchés par mode de vérification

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

### work (non exécutée) · 5

- [ ] `app.harness/external-text`
- [ ] `app.work/force-terminate`
- [ ] `app.work/management-reads`
- [ ] `app.work/native-text-execution`
- [ ] `app.work/plan-execution`

### Sans suite associée · 123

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
