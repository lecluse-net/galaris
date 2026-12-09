# Suivi de la migration Rust

- HEAD : `75f91848`. Empreinte des entrées locales : `909ad18b8d45f21fe6e53d09468210c841a59f3c84a44ebc64c1cf6e1b529946`.
- Portes du relevé : `inference` **non exécutée**, `dbadmin` **non exécutée**, `work` **non exécutée**, `document` **non exécutée**, `calendar` **non exécutée**, `auth` **non exécutée**, `console-admin` **non exécutée**.
- **12 modules reçus à 100 %** dans le [registre de réception](project/plans/migration-progressive-rust.md). Ces preuves restent liées à leurs instantanés documentés.

**80 modules déclarés côté Python**. 49 lignes disposent d’un périmètre fonctionnel recensé.
**813 fichiers Rust / 1657 Python** hors tests, soit **32.9%** des fichiers de code dans ce périmètre.

Les fichiers historiques `app/task` (Python) sont attribués à `app.work`. Les API et schémas ne sont pas déclarés équivalents.

## Inventaire par module

Branché et vérifié portent sur les contrats recensés. « N/D » signifie que le périmètre fonctionnel n’est pas encore recensé.
La réception consignée et les vérifications rejouées sur l’empreinte du relevé sont indépendantes.
Les déclarations Rust sont incluses dans les fichiers Rust. Les tests intégrés à un fichier de production ne sont pas des fichiers séparés.
Les scénarios et utilitaires du banc Rust sont comptés dans Tests Rust, même s’ils sont écrits en shell ou en Python.

| Module | Déclaré Python | Fichiers Rust/Py | Part Rust | Décl. Rust | Tests Rust/Py | SQL Rust | Branché | Vérifié au relevé | Réception consignée |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `app.agent` | oui | 27/75 | 26.5% | 4 | 13/46 | 2 | 7/9 (77.8%) | 0/9 (0.0%) | — |
| `app.audio` | oui | 4/10 | 28.6% | 2 | 1/3 | 0 | 0/1 (0.0%) | 0/1 (0.0%) | — |
| `app.browser` | oui | 2/11 | 15.4% | 2 | 0/5 | 0 | N/D | N/D | — |
| `app.calendar` | oui | 18/25 | 41.9% | 3 | 1/13 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.chat` | oui | 22/20 | 52.4% | 3 | 22/14 | 5 | 4/6 (66.7%) | 0/6 (0.0%) | — |
| `app.code` | oui | 6/11 | 35.3% | 3 | 1/1 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.connection` | oui | 13/23 | 36.1% | 3 | 3/9 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.console` | oui | 17/21 | 44.7% | 3 | 6/8 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.contact` | oui | 17/17 | 50.0% | 3 | 6/9 | 0 | 0/1 (0.0%) | 0/1 (0.0%) | — |
| `app.conversation` | oui | 40/42 | 48.8% | 3 | 28/23 | 0 | 2/4 (50.0%) | 0/4 (0.0%) | — |
| `app.dashboard` | oui | 5/5 | 50.0% | 2 | 1/2 | 1 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `app.dataset` | oui | 7/30 | 18.9% | 2 | 0/12 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.document` | oui | 33/128 | 20.5% | 3 | 10/40 | 19 | 7/9 (77.8%) | 0/9 (0.0%) | — |
| `app.documentation` | oui | 8/8 | 50.0% | 2 | 3/1 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.dream` | oui | 3/45 | 6.2% | 3 | 0/16 | 0 | N/D | N/D | — |
| `app.file_share` | oui | 13/57 | 18.6% | 3 | 2/26 | 1 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.goal` | oui | 18/29 | 38.3% | 3 | 8/17 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.harness` | oui | 12/34 | 26.1% | 1 | 6/25 | 0 | 1/3 (33.3%) | 0/3 (0.0%) | — |
| `app.harnesses` | oui | 6/24 | 20.0% | 3 | 1/13 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.image` | oui | 6/9 | 40.0% | 1 | 3/3 | 0 | 0/1 (0.0%) | 0/1 (0.0%) | — |
| `app.incident` | oui | 10/11 | 47.6% | 3 | 4/5 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.lab` | oui | 5/60 | 7.7% | 3 | 2/19 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.llm` | oui | 78/114 | 40.6% | 3 | 35/30 | 4 | 8/9 (88.9%) | 0/9 (0.0%) | — |
| `app.mcp` | oui | 7/10 | 41.2% | 3 | 6/2 | 0 | 4/5 (80.0%) | 0/5 (0.0%) | — |
| `app.memory` | oui | 16/80 | 16.7% | 3 | 7/59 | 6 | 2/5 (40.0%) | 0/5 (0.0%) | — |
| `app.messenger` | oui | 22/44 | 33.3% | 3 | 4/25 | 0 | 1/3 (33.3%) | 0/3 (0.0%) | — |
| `app.multimedia` | oui | 13/15 | 46.4% | 3 | 1/4 | 0 | 1/3 (33.3%) | 0/3 (0.0%) | — |
| `app.onboarding` | oui | 3/5 | 37.5% | 1 | 1/2 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `app.plugin` | oui | 10/12 | 45.5% | 3 | 2/2 | 0 | 1/3 (33.3%) | 0/3 (0.0%) | — |
| `app.process` | oui | 26/84 | 23.6% | 3 | 5/72 | 0 | 9/11 (81.8%) | 0/11 (0.0%) | — |
| `app.realtime` | — | 2/0 | 100.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `app.services` | oui | 37/81 | 31.4% | 3 | 13/37 | 4 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.share` | oui | 3/8 | 27.3% | 2 | 0/6 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.skill` | oui | 19/22 | 46.3% | 3 | 2/12 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.topic` | oui | 10/17 | 37.0% | 3 | 2/8 | 3 | 4/6 (66.7%) | 0/6 (0.0%) | — |
| `app.util` | — | 0/2 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `app.voice` | oui | 13/28 | 31.7% | 3 | 6/12 | 5 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.webhook` | oui | 1/7 | 12.5% | 1 | 0/2 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `app.work` | oui | 41/48 | 46.1% | 3 | 18/30 | 1 | 7/9 (77.8%) | 0/9 (0.0%) | — |
| `bootstrap` | — | 2/7 | 22.2% | 0 | 3/0 | 0 | N/D | N/D | — |
| `bridge.affine` | — | 0/2 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `bridge.anthropic` | oui | 1/3 | 25.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.azure_speech` | oui | 1/3 | 25.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.byteplus` | oui | 2/2 | 50.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.calendar` | oui | 4/6 | 40.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.cerebras` | oui | 1/1 | 50.0% | 1 | 1/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.claude_agent` | oui | 1/3 | 25.0% | 1 | 0/4 | 0 | N/D | N/D | — |
| `bridge.code_server` | oui | 1/4 | 20.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.codex` | oui | 3/5 | 37.5% | 1 | 1/4 | 0 | N/D | N/D | — |
| `bridge.cohere` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | N/D | N/D | 100 % |
| `bridge.deepseek_harness` | oui | 1/3 | 25.0% | 1 | 0/4 | 0 | N/D | N/D | — |
| `bridge.deepseek` | oui | 1/3 | 25.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.elevenlabs` | oui | 2/6 | 25.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.fireworks` | oui | 2/2 | 50.0% | 1 | 0/0 | 0 | N/D | N/D | 100 % |
| `bridge.google` | oui | 2/5 | 28.6% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.groq` | oui | 1/2 | 33.3% | 1 | 0/0 | 0 | 2/2 (100.0%) | 0/2 (0.0%) | 100 % |
| `bridge.harness` | oui | 1/10 | 9.1% | 1 | 0/5 | 0 | N/D | N/D | — |
| `bridge.hermes` | oui | 2/25 | 7.4% | 2 | 0/16 | 0 | N/D | N/D | — |
| `bridge.huggingface` | oui | 4/3 | 57.1% | 1 | 0/1 | 0 | N/D | N/D | — |
| `bridge.mail` | oui | 8/23 | 25.8% | 3 | 3/15 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `bridge.mammouth` | oui | 1/6 | 14.3% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.matrix` | oui | 1/9 | 10.0% | 1 | 0/4 | 0 | N/D | N/D | — |
| `bridge.mistral` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.models_dev` | oui | 2/2 | 50.0% | 1 | 0/0 | 0 | 2/2 (100.0%) | 0/2 (0.0%) | 100 % |
| `bridge.n8n` | oui | 4/8 | 33.3% | 1 | 1/3 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `bridge.nextcloud` | oui | 1/10 | 9.1% | 1 | 0/8 | 0 | N/D | N/D | — |
| `bridge.nvidia` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.ollama` | oui | 1/2 | 33.3% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.one_bot` | oui | 1/4 | 20.0% | 1 | 0/5 | 0 | N/D | N/D | — |
| `bridge.openai` | oui | 3/14 | 17.6% | 1 | 0/7 | 0 | N/D | N/D | — |
| `bridge.openrouter` | oui | 4/8 | 33.3% | 1 | 1/0 | 0 | N/D | N/D | — |
| `bridge.perplexity` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.samba` | oui | 1/4 | 20.0% | 1 | 0/2 | 0 | N/D | N/D | — |
| `bridge.sunoapi` | oui | 2/3 | 40.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.telegram` | oui | 6/6 | 50.0% | 1 | 2/2 | 0 | N/D | N/D | — |
| `bridge.together` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | N/D | N/D | 100 % |
| `bridge.whatsapp` | oui | 1/6 | 14.3% | 1 | 0/4 | 0 | N/D | N/D | — |
| `bridge.xai` | oui | 1/3 | 25.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.youtube` | — | 0/2 | 0.0% | 0 | 0/2 | 0 | N/D | N/D | — |
| `core.api` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.authorize` | oui | 7/27 | 20.6% | 3 | 2/19 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `core.backup` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.database` | — | 1/9 | 10.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.dbadmin` | oui | 91/18 | 83.5% | 5 | 87/13 | 27 | 7/9 (77.8%) | 0/9 (0.0%) | — |
| `core.document` | — | 0/13 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.editorial` | — | 8/0 | 100.0% | 1 | 1/0 | 0 | N/D | N/D | — |
| `core.failure_journal` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.health` | — | 2/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `core.http` | — | 2/0 | 100.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.i18n` | — | 0/3 | 0.0% | 0 | 0/2 | 0 | N/D | N/D | — |
| `core.logging` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.observability` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.outbound_https` | — | 1/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `core.params` | oui | 7/18 | 28.0% | 3 | 2/6 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `core.preview` | — | 0/8 | 0.0% | 0 | 0/6 | 0 | N/D | N/D | — |
| `core.rate_limit` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.runtime` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `core.scheduling` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.secrets` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.server_mode` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.settings` | — | 1/1 | 50.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.storage` | oui | 6/13 | 31.6% | 2 | 3/5 | 0 | N/D | N/D | — |
| `core.team` | oui | 5/6 | 45.5% | 3 | 1/1 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `core.tests` | — | 0/0 | — | 0 | 0/19 | 0 | N/D | N/D | — |
| `core.update_diagnostics` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.user` | oui | 14/23 | 37.8% | 3 | 9/13 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `core.util` | — | 0/24 | 0.0% | 0 | 0/8 | 0 | N/D | N/D | — |
| `core.websocket` | — | 1/1 | 50.0% | 0 | 2/0 | 0 | 2/2 (100.0%) | 0/2 (0.0%) | 100 % |

## Contrats et preuves

| Périmètre | Contrat observable | État | Indice dans le candidat | Porte |
|---|---|---|---|---|
| `app.agent/administration` | Retrouver toutes les mutations d’agents, profils et droits de la référence | partiel/non branché | `back-rust/src/app/agent/team_membership.rs` | — |
| `app.agent/atomic-creation` | Créer l’agent et ses dépendances propriétaires dans une seule transaction après contrôle des droits | branché | `back-rust/src/app/agent/creation.rs` | — |
| `app.agent/directory-tools` | Lire l’annuaire natif depuis les outils branchés du candidat | branché | `back-rust/src/app/agent/directory.rs` | — |
| `app.agent/dispatch-and-plan` | Relier la façade Agent aux drivers, au planning et à la reprise de tous les travaux pris en charge | partiel/non branché | `back-rust/src/app/agent/policy.rs` | — |
| `app.agent/editing-and-archive` | Modifier et archiver un agent avec droits actuels, protections de code et projections atomiques Document/Skills | branché | `back-rust/src/app/agent/edit.rs` | — |
| `app.agent/inference-contract` | Exposer le contrat d’appel, de streaming et de résultat aux consommateurs natifs | branché | `back-rust/src/app/agent/inference.rs` | — |
| `app.agent/management-reads` | Lister et consulter les agents et leurs avatars depuis les routes d’administration natives | branché | `back-rust/src/app/agent/management_read.rs` | — |
| `app.agent/manual-avatar` | Déposer, relire et retirer l’avatar d’un agent avec droits revérifiés et conservation de sa révision | branché | `back-rust/src/app/agent/avatar.rs` | — |
| `app.agent/team-memberships` | Lister les agents et gérer leur appartenance aux équipes avec droits courants, audit et projection Document | branché | `back-rust/src/app/agent/team_membership.rs` | — |
| `app.audio/file-transcription` | Matérialiser une ressource autorisée, la normaliser, transcrire et livrer verbatim et synthèse via MCP | partiel/non branché | `back-rust/src/app/audio/transcription.rs` | — |
| `app.calendar/agent-and-provider-parity` | Retrouver MCP, projections Memory, délégations et intégrations distantes de référence | partiel/non branché | `back-rust/src/app/calendar/provider_codec.rs` | — |
| `app.calendar/events-and-feeds` | Lire et modifier les événements et calendriers depuis les routes natives | branché | `back-rust/src/app/calendar/router.rs` | — |
| `app.calendar/scheduled-process` | Admettre une seule fois le processus d’un rappel et refuser le démarrage après révocation | branché | `back-rust/src/app/calendar/dispatch.rs` | calendar (non exécutée) |
| `app.calendar/sync-concurrency` | Synchroniser sans écraser les révisions en attente et refuser les baux périmés | branché | `back-rust/src/app/calendar/sync.rs` | calendar (non exécutée) |
| `app.chat/deep-controls` | Accéder au mode @deep et à ses commandes natives dans une salle | branché | `back-rust/src/app/chat/deep_router.rs` | — |
| `app.chat/drafts-and-other-media` | Conserver brouillons, autres médias, voix et pièces jointes au-delà du pilote | partiel/non branché | `back-rust/src/app/chat/message_router.rs` | — |
| `app.chat/images` | Envoyer un PNG/JPEG publié et vérifier contenu, usage et refus d’accès du corpus | branché | `back-rust/src/app/chat/message_router.rs` | inference (non exécutée) |
| `app.chat/rooms-and-history` | Ouvrir les salles natives et relire leur historique sous autorisation | branché | `back-rust/src/app/chat/history_router.rs` | — |
| `app.chat/streamed-reply` | Envoyer un message privé et observer une réponse streamée persistée, y compris le repli 429 du corpus | branché | `back-rust/src/app/chat/message_router.rs` | inference (non exécutée) |
| `app.chat/web-push-delivery` | Préserver les abonnements et remettre les avis Web Push après commit avec droits actuels et déduplication | partiel/non branché | `back-rust/src/app/chat/push_delivery.rs` | — |
| `app.code/checkout-and-editor-parity` | Retrouver les parcours complets de checkout et d’éditeur, y compris interruption et droits | partiel/non branché | `back-rust/src/app/code/checkout.rs` | — |
| `app.code/read-repositories` | Lire les dépôts accessibles depuis les routes natives | branché | `back-rust/src/app/code/repositories.rs` | — |
| `app.connection/agent-lookup-by-parameter` | Retrouver les agents visibles par la valeur effective d’un paramètre public de connexion | branché | `back-rust/src/app/connection/management_read.rs` | — |
| `app.connection/calendar-oauth` | Autoriser un compte Agenda via les routes OAuth natives | branché | `back-rust/src/app/connection/calendar_oauth.rs` | — |
| `app.connection/manage-and-policy` | Configurer des connexions et contrôler les héritages de fonctions dans le scénario Services/Connexions | branché | `back-rust/src/app/connection/policy_router.rs` | calendar (non exécutée) |
| `app.connection/other-oauth-and-mcp` | Ouvrir des connexions OAuth hors Agenda et les diagnostiquer depuis MCP | absent | — | — |
| `app.console/admin-transport` | Administrer et vérifier une connexion Console dans le scénario OpenSSH jetable | branché | `back-rust/src/app/console/router.rs` | console-admin (non exécutée) |
| `app.console/terminal-and-lifecycle-parity` | Rejouer le cycle de vie, les droits et tous les parcours de console de référence | partiel/non branché | `back-rust/src/app/console/manager.rs` | — |
| `app.contact/private-address-book` | Créer, lire, mettre à jour, scinder, fusionner et oublier dans le carnet privé avec références vivantes | partiel/non branché | `back-rust/src/app/contact/router.rs` | — |
| `app.conversation/all-entry-points` | Préserver les origines, types de session, droits et contrôles métier de dev | partiel/non branché | `back-rust/src/app/conversation/deep_control.rs` | — |
| `app.conversation/deep-claude-worker` | Traiter les sessions Claude @deep depuis la racine du serveur candidat | branché | `back-rust/src/app/conversation/execution.rs` | — |
| `app.conversation/resume-and-approval` | Rejouer les reprises, attentes d’accord et notifications de la référence sans doubler les effets | partiel/non branché | `back-rust/src/app/conversation/approval_wait.rs` | — |
| `app.conversation/standard-admission` | Admettre un tour de texte natif depuis Chat | branché | `back-rust/src/app/conversation/text_admission.rs` | — |
| `app.dashboard/monthly-overview` | Lire les compteurs Work et les usages physiques du mois local avec la portée de l’appelant | branché | `back-rust/src/app/dashboard/router.rs` | — |
| `app.dataset/classification-sharing-and-tools` | Retrouver classements, délégations, utilisations, pièces jointes et outils Données de référence | partiel/non branché | `back-rust/src/app/document/data_lifecycle.rs` | — |
| `app.dataset/legacy-http-document-lifecycle` | Lister, créer, modifier, sceller et restaurer le Document Données unique derrière data:// avec les droits courants | branché | `back-rust/src/app/dataset/router.rs` | — |
| `app.dataset/organization-tags-and-facets` | Gérer tags, dossiers, classement et facettes dans l’organisation personnelle autorisée | branché | `back-rust/src/app/dataset/router.rs` | — |
| `app.dataset/sharing-and-owner-reads` | Lire les partages et propriétaires visibles sans exposer de candidats de gestion aux simples lecteurs | branché | `back-rust/src/app/dataset/router.rs` | — |
| `app.document/create-blank` | Créer puis rouvrir Texte, Données et Carte mentale vierges, avec droits et rollback vérifiés | branché | `back-rust/src/app/document/create.rs` | document (non exécutée) |
| `app.document/edit-and-library` | Éditer et restaurer le Texte riche et qualifier les autres opérations de bibliothèque et de partage | partiel/non branché | `back-rust/src/app/document/mod.rs` | — |
| `app.document/format-data-migration` | Appliquer la migration des formats enregistrée dans le candidat | branché | `back-rust/src/app/document/format_migration.rs` | — |
| `app.document/formats-mcp-and-effects` | Conserver import, conversions, pièces jointes, automatismes, applications et outils MCP | partiel/non branché | `back-rust/src/app/document/mod.rs` | — |
| `app.document/native-data-autosave` | Sauvegarder un Document Données par le routeur commun avec contrôle de version et publier sa révision | branché | `back-rust/src/app/document/data_lifecycle.rs` | — |
| `app.document/native-data-restore` | Restaurer une révision scellée d’un Document Données sans écraser historique, métadonnées et droits | branché | `back-rust/src/app/document/data_lifecycle.rs` | — |
| `app.document/native-library-metadata` | Parcourir les branches Agent et la bibliothèque paginée en projetant les métadonnées et les droits en vigueur | branché | `back-rust/src/app/document/mod.rs` | — |
| `app.document/read-existing-source` | Lire un document existant, ses révisions scellées et la source avec droits directs, hérités et révocation | branché | `back-rust/src/app/document/source.rs` | document (non exécutée) |
| `app.document/structured-summary` | Régénérer et lire le résumé structuré sans écraser la source ni accepter un droit révoqué | branché | `back-rust/src/app/document/summary_http.rs` | — |
| `app.documentation/native-hybrid-retrieval` | Rechercher lexicalement et par vecteurs, puis revérifier l’accès avant de livrer des extraits | branché | `back-rust/src/app/documentation/search.rs` | — |
| `app.documentation/packaged-corpus` | Contrôler et rafraîchir le corpus empaqueté avec une preuve de révision et sans dépendre d’un modèle | branché | `back-rust/src/app/documentation/readiness.rs` | — |
| `app.documentation/retrieval-tools` | Rechercher et relire le corpus avec les outils de référence et le classement lexical ou vectoriel configuré | partiel/non branché | `back-rust/src/app/documentation/search.rs` | — |
| `app.documentation/supervised-vector-indexing` | Indexer par lots bornés sous verrou et reprendre après panne sans bloquer la recherche | branché | `back-rust/src/app/documentation/indexing.rs` | — |
| `app.file_share/console-browser` | Naviguer les fichiers Console à partir des routes natives | branché | `back-rust/src/app/file_share/console_browser.rs` | — |
| `app.file_share/managed-owner-download` | Télécharger un fichier indépendant avec streaming, plage d’octets, contrôle courant de l’agent et révocation | branché | `back-rust/src/app/file_share/downloads.rs` | — |
| `app.file_share/read-write-api-mcp` | Retrouver tous les protocoles, quotas et opérations HTTP et MCP File Share | partiel/non branché | `back-rust/src/app/file_share/managed.rs` | — |
| `app.goal/categories-and-cycle-history` | Administrer les catégories et lire l’historique des cycles sous droits | branché | `back-rust/src/app/goal/router.rs` | — |
| `app.goal/creation-and-manual-intent` | Créer l’objectif et son suivi privé, puis enregistrer une demande explicite sans fabriquer un cycle tant que Work n’est pas admis | branché | `back-rust/src/app/goal/router.rs` | — |
| `app.goal/goal-runner-and-mcp` | Relier l’admission durable à la planification, l’exécution, la reprise des cycles et les outils Goal | partiel/non branché | `back-rust/src/app/work/scheduled_admission.rs` | — |
| `app.goal/recurring-agenda-admission` | Projeter la cadence Goal et matérialiser son passage Agenda et son Work sans doublon sous droits actuels | branché | `back-rust/src/app/goal/calendar.rs` | — |
| `app.harness/durable-resume` | Relancer les tours en cours avec checkpoints compatibles, reçus et autorisations préservés | partiel/non branché | `back-rust/src/app/harness/checkpoint.rs` | — |
| `app.harness/embedded-claude` | Exécuter un tour natif borné avec le CLI Claude embarqué | branché | `back-rust/src/app/harness/claude_execution.rs` | — |
| `app.harness/tool-and-approval-parity` | Exécuter tous les outils montés avec accord, annulation et refus sans effet double | partiel/non branché | `back-rust/src/app/harness/claude.rs` | — |
| `app.harnesses/configuration-parity` | Retrouver tous les parcours de sélection, de réglage et de supervision des harnais | partiel/non branché | `back-rust/src/app/harnesses/configuration.rs` | — |
| `app.harnesses/execution-configuration` | Lire les options et enregistrer les configurations d’exécution natives | branché | `back-rust/src/app/harnesses/router.rs` | — |
| `app.image/pdf-page-managed-conversion` | Convertir une page PDF autorisée en PNG durable avec reçu, cote et reprise, puis rendre accessible via le service d’agent | partiel/non branché | `back-rust/src/app/image/pdf.rs` | — |
| `app.incident/automatic-capture` | Capturer et classer les erreurs sous quotas sans modifier le résultat métier | partiel/non branché | `back-rust/src/app/incident/mod.rs` | — |
| `app.incident/deep-terminal-capture` | Journaliser un échec Deep terminal une seule fois sans exposer de secrets ni changer le résultat | branché | `back-rust/src/app/conversation/execution.rs` | — |
| `app.incident/journal-and-review` | Lire, annoter et purger le journal en séparant les droits de consultation et d’effacement | branché | `back-rust/src/app/incident/router.rs` | — |
| `app.lab/experiment-lifecycle` | Retrouver configuration, exécution, comparaison et révision des expériences | partiel/non branché | `back-rust/src/app/lab/repeatability.rs` | — |
| `app.lab/repeatability-read` | Lire les preuves historiques de répétabilité avec autorisation courante | branché | `back-rust/src/app/lab/routes.rs` | — |
| `app.llm/decision-profile` | Appeler un profil décisionnel, contrôler le journal et vérifier le repli du corpus | branché | `back-rust/src/app/llm/decision_router.rs` | inference (non exécutée) |
| `app.llm/durable-control` | Exercer commandes, événements et annulation via le journal et le worker natifs | branché | `back-rust/src/app/llm/worker.rs` | — |
| `app.llm/embedding-profile` | Appeler les profils d’embedding OpenAI-compatible et Ollama du corpus | branché | `back-rust/src/app/llm/embedding_router.rs` | inference (non exécutée) |
| `app.llm/external-chat-provider-selection` | Emprunter le transport Chat des comptes à clé du proxy historique et conserver le routage Codex dédié | branché | `back-rust/src/app/llm/chat_proxy.rs` | — |
| `app.llm/external-chat-text` | Servir le texte OpenAI-compatible et son usage, y compris le budget et la terminaison par limite de tokens | branché | `back-rust/src/app/llm/chat_proxy.rs` | — |
| `app.llm/provider-full-surface` | Couvrir tout le catalogue dev, notamment permissions, budgets, coûts et usages des consommateurs hors pilote | partiel/non branché | `back-rust/src/app/llm/profile_selection.rs` | — |
| `app.llm/running-call-journal` | Lire les appels en cours du journal pour l’activité en direct sous droits et périmètre actuels | branché | `back-rust/src/app/llm/call_router.rs` | — |
| `app.llm/structured-stream` | Valider, corriger ou rejeter une sortie structurée en respectant le plafond d’appels du corpus | branché | `back-rust/src/app/llm/inference_router.rs` | inference (non exécutée) |
| `app.llm/text-stream` | Streamer une inférence texte jusqu’au résultat avec les fournisseurs synthétiques du corpus | branché | `back-rust/src/app/llm/rig.rs` | inference (non exécutée) |
| `app.mcp/documentation-file-read` | Lire la source d’un résultat documentaire par son URI sous les permis vivants de Catalogue et File Share | branché | `back-rust/src/app/mcp/transport.rs` | — |
| `app.mcp/local-documentation-lexical` | Découvrir et lire le catalogue et les résultats lexicaux du corpus local avec les politiques du même compte actif | branché | `back-rust/src/app/mcp/transport.rs` | — |
| `app.mcp/native-scoped-team-read` | Découvrir et appeler team_list avec un jeton de l’agent et les droits courants du service | branché | `back-rust/src/app/mcp/transport.rs` | — |
| `app.mcp/reference-tools-and-approvals` | Rétablir les outils natifs, ressources, sessions et accords différés autorisés derrière le transport de référence | partiel/non branché | `back-rust/src/app/mcp/principal.rs` | — |
| `app.mcp/scoped-contacts-read` | Consulter les contacts sous la politique Service et le périmètre actuel du carnet, sans réutiliser un droit révoqué | branché | `back-rust/src/app/mcp/tools.rs` | — |
| `app.memory/exact-owned-reference` | Lire une référence locale exacte par l’API native, sous les droits actuels de l’agent | branché | `back-rust/src/app/memory/router.rs` | — |
| `app.memory/index-and-projections` | Maintenir index, classement, projections et données existantes | partiel/non branché | `back-rust/src/app/memory/models.rs` | — |
| `app.memory/library-and-tools` | Servir la bibliothèque, le graphe, l’agenda et les outils MCP de Memory | absent | — | — |
| `app.memory/mutations-and-revisions` | Créer, modifier et relire les souvenirs et leurs révisions persistées sous les droits courants | branché | `back-rust/src/app/memory/item_router.rs` | — |
| `app.memory/owned-recall` | Exercer le rappel classé général avec isolation par agent et droits vivants sur les sources | partiel/non branché | `back-rust/src/app/memory/recall.rs` | — |
| `app.messenger/canonical-inbound-and-dispatch` | Recevoir, dédupliquer et router le journal entrant du modèle canonique pour les bridges | partiel/non branché | `back-rust/src/app/messenger/external_ingress.rs` | — |
| `app.messenger/chat-native-persistence` | Conserver les messages et réponses natifs du parcours Chat | branché | `back-rust/src/app/messenger/native_reply.rs` | — |
| `app.messenger/deferred-media-and-policy` | Conserver ressources, autorité et effets différés pour tous les canaux | partiel/non branché | `back-rust/src/app/messenger/native_resources.rs` | — |
| `app.multimedia/callback-and-delivery` | Vérifier le callback du fournisseur et suivre les livraisons par les routes natives | branché | `back-rust/src/app/multimedia/router.rs` | — |
| `app.multimedia/full-provider-and-effects-parity` | Retrouver les capacités fournisseurs, l’autorité différée et la livraison sans effet double | partiel/non branché | `back-rust/src/app/multimedia/provider.rs` | — |
| `app.multimedia/native-generation-admission` | Relier l’admission native d’une génération autorisée au planificateur et au suivi durable | partiel/non branché | `back-rust/src/app/multimedia/admission.rs` | — |
| `app.onboarding/overview-visibility` | Lire les six états de configuration qui s’appliquent au compte connecté et à son périmètre actuel | branché | `back-rust/src/app/onboarding/router.rs` | — |
| `app.plugin/installation-lifecycle` | Installer, activer et retirer un plugin via le parcours administrateur | partiel/non branché | `back-rust/src/app/plugin/mod.rs` | — |
| `app.plugin/signed-catalogue` | Vérifier signature, expiration et révocations du catalogue avant son exposition au client | partiel/non branché | `back-rust/src/app/plugin/catalogue.rs` | — |
| `app.plugin/signed-provider-v3-lifecycle` | Installer, activer, remplacer et retirer un fournisseur Chat déclaratif signé sous autorité du registre | branché | `back-rust/src/app/plugin/registry.rs` | — |
| `app.process/calendar-local-run` | Exécuter le profil BPMN local planifié et exposer son résultat au consommateur Agenda | branché | `back-rust/src/app/process/scheduled_worker.rs` | calendar (non exécutée) |
| `app.process/committed-run-invalidation` | Rafraîchir le run Process après commit via Socket.IO sous les droits actuels sans exposer son contenu | branché | `back-rust/src/app/process/realtime.rs` | — |
| `app.process/document-format-transfer` | Exécuter l’action de transfert de format déclarée au DbAdmin Rust | branché | `back-rust/src/app/process/document_format_migration.rs` | — |
| `app.process/external-run-callback` | Déclencher un processus externe et traiter les callbacks de façon idempotente | absent | — | — |
| `app.process/external-run-read` | Lire le détail et le résultat d’un run externe déjà enregistré sous droits courants | branché | `back-rust/src/app/process/run_router.rs` | — |
| `app.process/native-definition-runtime` | Éditer, exécuter et reprendre les définitions BPMN générales avec leur historique et leurs droits | partiel/non branché | `back-rust/src/app/process/bpmn_linear_compiler.rs` | — |
| `app.process/native-definition-sharing` | Lire et modifier les partages d’une définition native depuis les routes de Process | branché | `back-rust/src/app/process/sharing_router.rs` | — |
| `app.process/native-local-run-cancel` | Annuler un run Agenda local dans la même transaction que son reçu et respecter droits, rejeu et résultats acquis | branché | `back-rust/src/app/process/run_router.rs` | — |
| `app.process/native-run-breakpoints` | Arrêter le run avant une occurrence d’un point d’arrêt du plan figé et franchir ce seul point à la reprise | branché | `back-rust/src/app/process/run_router.rs` | — |
| `app.process/native-run-pause-resume` | Mettre en pause ou reprendre un run du profil BPMN local, avec révision, droits et reçu rejouable | branché | `back-rust/src/app/process/run_router.rs` | — |
| `app.process/native-run-step` | Exécuter exactement une occurrence d’un run local suspendu puis conserver la pause et le prochain point d’arrêt | branché | `back-rust/src/app/process/run_router.rs` | — |
| `app.services/agent-authorization-read` | Lire les autorisations de l’agent via le routeur natif | branché | `back-rust/src/app/services/authorization_read_router.rs` | — |
| `app.services/catalog-admin` | Administrer services et réglages avec maintien de l’autorité dans le scénario Services/Connexions | branché | `back-rust/src/app/services/administration.rs` | calendar (non exécutée) |
| `app.services/data-migrations` | Exécuter les migrations de noms et politiques enregistrées dans DbAdmin Rust | branché | `back-rust/src/app/services/naming_migration.rs` | — |
| `app.services/remote-mcp-and-catalog-parity` | Retrouver tout le catalogue administrable, les imports et le diagnostic ou la découverte MCP externe | partiel/non branché | `back-rust/src/app/services/catalog_validation.rs` | — |
| `app.share/document-folder-and-migration` | Conserver héritage, projections, droits et migration des partages Document, dossier et Données | partiel/non branché | `back-rust/src/app/share/policy.rs` | — |
| `app.share/process-definition-policy` | Administrer le partage d’une définition Process sans repartage indu ni résurrection d’un droit révoqué | branché | `back-rust/src/app/share/policy.rs` | — |
| `app.skill/archive-mutations-and-runtime` | Importer et modifier les compétences sans changer leur périmètre de droits et les charger dans le moteur natif | partiel/non branché | `back-rust/src/app/skill/mod.rs` | — |
| `app.skill/native-archive-management` | Créer, importer, éditer et réviser des paquets locaux dans la portée autorisée | branché | `back-rust/src/app/skill/router.rs` | — |
| `app.skill/native-catalogue` | Lister, lire et télécharger les compétences autorisées et leurs archives | branché | `back-rust/src/app/skill/router.rs` | — |
| `app.topic/catalogue-and-effects` | Administrer les sujets, maintenir les projections Memory et conserver les relations documentaires | partiel/non branché | `back-rust/src/app/topic/mod.rs` | — |
| `app.topic/mcp-and-dream` | Exercer la lecture et les écritures MCP gouvernées, les reclassements agentiques et la détection séquentielle du Dream au Lab | partiel/non branché | `back-rust/src/app/topic/tools.rs` | — |
| `app.topic/monthly-catalogue` | Afficher les usages attribués une seule fois par appel LLM sur le mois local, selon la portée de l’appelant | branché | `back-rust/src/app/topic/catalogue.rs` | — |
| `app.topic/references-and-detail` | Lire les références, sujets et dossiers avec les droits du consommateur natif | branché | `back-rust/src/app/topic/router.rs` | — |
| `app.topic/resource-classification` | Classer un Document ou un Jeu de données par version et reclasser un lot de documents atomiquement | branché | `back-rust/src/app/topic/router/assignment.rs` | — |
| `app.topic/topic-write-commands` | Créer, éditer, scinder, fusionner et supprimer un sujet avec les droits globaux et la projection Memory native | branché | `back-rust/src/app/topic/edit.rs` | — |
| `app.voice/conversation-history-read` | Lire la liste des appels, les transcriptions et le résultat d’un tour sous droits courants | branché | `back-rust/src/app/voice/history.rs` | — |
| `app.voice/conversation-turn-topic` | Affecter ou retirer le sujet d’un tour vocal sans modifier sa transcription ni son résultat | branché | `back-rust/src/app/voice/history.rs` | — |
| `app.voice/history-mutations-and-live-audio` | Exporter et purger l’historique, raccrocher un appel et rendre disponibles les opérations audio en direct | partiel/non branché | `back-rust/src/app/voice/mod.rs` | — |
| `app.webhook/generic-webhook-retirement` | Refuser le webhook partagé historique sans créer de Work ni exposer de jeton | branché | `back-rust/tests/webhook-retired.sh` | dbadmin (non exécutée) |
| `app.work/archive-and-edit` | Modifier, supprimer logiquement et restaurer des travaux depuis /api/work | branché | `back-rust/src/app/work/native_router.rs` | — |
| `app.work/extended-commands-and-mcp` | Exposer recover-call et les outils MCP Work au-delà des commandes HTTP déjà branchées | partiel/non branché | `back-rust/src/app/work/native_router.rs` | — |
| `app.work/force-terminate` | Révoquer un bail par l’API native et rejeter une réponse fournisseur tardive sans effacer les reçus de la tentative | branché | `back-rust/src/app/work/native_router.rs` | work (non exécutée) |
| `app.work/lifecycle-and-effects` | Reprendre les appels et effets engagés avec checkpoint Python, pause et réponses tardives | partiel/non branché | `back-rust/src/app/work/native_control.rs` | — |
| `app.work/management-reads` | Relire travaux, enfants et tentatives existantes en respectant le périmètre agent | branché | `back-rust/src/app/work/native_read.rs` | work (non exécutée) |
| `app.work/native-text-execution` | Exécuter un travail texte via /api/work et le worker natif du corpus | branché | `back-rust/src/app/work/native_text.rs` | work (non exécutée) |
| `app.work/plan-execution` | Exécuter un plan natif borné et restituer ses feuilles et sa synthèse | branché | `back-rust/src/app/work/native_plan.rs` | work (non exécutée) |
| `app.work/retry-settled-native-text` | Réserver une relance d’un Work texte natif avec reçu terminal exact sans écraser historique ni lancer deux tentatives | branché | `back-rust/src/app/work/native_text/retry.rs` | — |
| `app.work/work-db` | Migrer le scénario historique Task → Work en préservant identités, tentatives, droits et rejeu | branché | `back-rust/src/app/work/dbadmin.rs` | dbadmin (non exécutée) |
| `bridge.cerebras/native-chat-policy` | Résoudre le profil Cerebras et conserver ses règles de requête et de streaming sur Rig Core | branché | `back-rust/src/bridge/cerebras/mod.rs` | — |
| `bridge.groq/irrelevant-reasoning-option` | Ignorer le réglage de raisonnement inapplicable comme Python, sans admettre un effort invalide sur un modèle qui le prend en charge | branché | `back-rust/src/bridge/groq/mod.rs` | — |
| `bridge.groq/native-chat-responses-and-audio` | Préserver les règles de requête Groq, la vision, la reprise d’outil et le transport Whisper natif | branché | `back-rust/src/bridge/groq/mod.rs` | — |
| `bridge.mail/canonical-inbound-and-send` | Recevoir et traiter les messages avec journal, reçus, droits renouvelés et reprise sans doublon | partiel/non branché | `back-rust/src/bridge/mail/mod.rs` | — |
| `bridge.mail/managed-imap-mailboxes` | Lire les dossiers d’une connexion Mail administrable avec TLS, sans divulguer ni retenir une autorisation révoquée | branché | `back-rust/src/bridge/mail/administration.rs` | — |
| `bridge.mail/status-and-inbound-journal` | Afficher la disponibilité Mail et relire le seul journal entrant autorisé, sans accès aux secrets ni renvoi de messages | branché | `back-rust/src/bridge/mail/journal.rs` | — |
| `bridge.mistral/native-chat-vision-and-embedding` | Conserver la politique Chat Mistral, la vision Pixtral et l’usage des embeddings à travers les transports natifs | branché | `back-rust/src/bridge/mistral/mod.rs` | — |
| `bridge.models_dev/live-catalogue-and-metadata` | Compléter le catalogue actif sans écraser ses métadonnées ni rendre un modèle absent disponible | branché | `back-rust/src/bridge/models_dev/catalog.rs` | — |
| `bridge.models_dev/nightly-pricing-and-cache` | Rafraîchir seulement les prix portant le même identifiant et invalider le cache sans accepter de prix périmé | branché | `back-rust/src/bridge/models_dev/catalog.rs` | — |
| `bridge.n8n/external-catalogue` | Découvrir les workflows depuis l’administration Process sans créer de définition ou de run | branché | `back-rust/src/bridge/n8n/configuration.rs` | — |
| `bridge.n8n/setup-read-only` | Consulter les réglages publics et diagnostiquer la connexion autorisée sans exposer de secrets | branché | `back-rust/src/bridge/n8n/configuration.rs` | — |
| `bridge.n8n/webhook-start-poll-stop` | Relier l’adaptateur externe à l’autorisation, au traitement durable et aux callbacks du propriétaire Process | partiel/non branché | `back-rust/src/bridge/n8n/engine.rs` | — |
| `bridge.perplexity/provider-discovery-and-protocol-policy` | Préserver le profil, le chemin, les options Chat et Responses et les conditions du repli journalisé | branché | `back-rust/src/bridge/perplexity/mod.rs` | — |
| `core.authorize/all-authority-boundaries` | Rejouer les refus, révocations et garanties RBAC de tous les consommateurs de référence | partiel/non branché | `back-rust/src/core/authorize/catalogue_admin.rs` | — |
| `core.authorize/manage-roles` | Administrer les rôles et les affectations depuis les routes natives | branché | `back-rust/src/core/authorize/account_assignments.rs` | — |
| `core.authorize/read-roles` | Lire les privilèges et les rôles depuis l’API native | branché | `back-rust/src/core/authorize/mod.rs` | — |
| `core.dbadmin/cutover-and-restore` | Qualifier la bascule assemblée et la restauration avec fichiers, proxy et données historiques représentatives | partiel/non branché | `back-rust/src/core/dbadmin/mod.rs` | — |
| `core.dbadmin/data-transfer` | Transférer et restaurer des données en passant par les commandes Rust | branché | `back-rust/src/core/dbadmin/table.rs` | dbadmin (non exécutée) |
| `core.dbadmin/datasets` | Appliquer les datasets déclarés et conserver leur historique | branché | `back-rust/src/core/dbadmin/dataset.rs` | dbadmin (non exécutée) |
| `core.dbadmin/ddl-plan` | Comparer et appliquer des objets PostgreSQL avec blocages explicites et préservation | branché | `back-rust/src/core/dbadmin/ddl/mod.rs` | dbadmin (non exécutée) |
| `core.dbadmin/deployed-upgrade` | Converger avant la disponibilité avec make update, bloquer sur verrou et rejouer sur une base Python historique synthétique | branché | `back-rust/src/core/dbadmin/mod.rs` | — |
| `core.dbadmin/fresh-schema` | Converger le schéma natif sur un PostgreSQL jetable sans Atlas et rejouer la convergence | branché | `back-rust/src/core/dbadmin/mod.rs` | dbadmin (non exécutée) |
| `core.dbadmin/module-actions` | Exécuter des actions modulaires journalisées et rejouables | branché | `back-rust/src/core/dbadmin/module_actions.rs` | dbadmin (non exécutée) |
| `core.dbadmin/named-dataset-dependencies` | Ordonner les datasets nommés, isoler un échec facultatif et annuler une convergence si un dataset obligatoire échoue | branché | `back-rust/src/core/dbadmin/dataset_schedule.rs` | dbadmin (non exécutée) |
| `core.dbadmin/python-schema-parity` | Retrouver toutes les déclarations, actions, datasets et reconcilers encore requis par dev | partiel/non branché | `back-rust/src/modules.rs` | — |
| `core.params/legacy-encryption` | Relire et conserver les secrets historiques après une vraie montée de version | partiel/non branché | `back-rust/src/core/params/crypto.rs` | — |
| `core.params/read-write` | Lire et modifier les paramètres depuis l’API native | branché | `back-rust/src/core/params/routes.rs` | — |
| `core.runtime/readiness-observed-components` | Distinguer vie du serveur, panne PostgreSQL et dégradation des workers observés | branché | `back-rust/src/core/health.rs` | — |
| `core.runtime/supervision-restarts` | Retrouver la supervision des workers de référence, leurs reprises et les preuves de disponibilité | partiel/non branché | `back-rust/src/core/health.rs` | — |
| `core.team/all-team-management` | Retrouver les parcours complets d’administration et de délégation d’équipe | partiel/non branché | `back-rust/src/core/team/user_memberships.rs` | — |
| `core.team/human-team-administration` | Créer, modifier et ordonner les équipes et leurs responsables humains, avec projection des droits Document | branché | `back-rust/src/core/team/user_memberships.rs` | — |
| `core.team/user-memberships` | Lire et modifier les appartenances depuis les routes natives de compte | branché | `back-rust/src/core/team/user_memberships.rs` | — |
| `core.user/account-recovery-and-mfa` | Rejouer toutes les variantes de récupération, invitation et MFA de Python | partiel/non branché | `back-rust/src/core/user/mfa.rs` | — |
| `core.user/admin-and-tokens` | Administrer les comptes et les tokens depuis les routes natives | branché | `back-rust/src/core/user/accounts.rs` | — |
| `core.user/session-reads` | Lire l’utilisateur courant et le statut d’inscription depuis l’API native | branché | `back-rust/src/core/user/mod.rs` | auth (non exécutée) |
| `core.user/web-session` | Ouvrir, renouveler et révoquer une session Web dans le parcours Auth synthétique | branché | `back-rust/src/core/user/login.rs` | auth (non exécutée) |
| `core.websocket/active-llm-invalidation` | Rafraîchir l’activité LLM après commit sous droits courants et sans transmettre son contenu | branché | `back-rust/src/app/realtime/llm_call.rs` | — |
| `core.websocket/socketio-transport` | Négocier Socket.IO en polling et WebSocket, reprendre les abonnements et relire les droits à la remise | branché | `back-rust/src/core/websocket.rs` | auth (non exécutée) |
