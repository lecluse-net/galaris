# Migration Rust · relevé historique du 13 décembre 2026

Le générateur comparatif a été retiré. Consulter le [point de reprise](rust-migration-todo.md)
pour les travaux en cours et les limites de ce relevé.

- HEAD : `7d9bea80`. Empreinte des entrées locales : `41f78ee60474992ad762c5168a7e47d8d0d0617be423cfc6f67e5a48352cdeff`.
- Portes du relevé : `inference` **non exécutée**, `dbadmin` **non exécutée**, `work` **non exécutée**, `memory` **non exécutée**, `document` **non exécutée**, `calendar` **non exécutée**, `auth` **non exécutée**, `console-admin` **non exécutée**.
- **24 modules reçus à 100 %** dans le [registre de réception](project/plans/migration-progressive-rust.md). Ces preuves restent liées à leurs instantanés documentés.

Le registre couvre **76 modules déclarés côté Python**, dont **23 reçus à 100 %** et **53 à qualifier**. Réceptions hors liste d’activation **1**.

### Modules reçus, du plus récent au plus ancien dans le registre

`app.agent`, `app.harnesses`, `core.team`, `bridge.sunoapi`, `bridge.elevenlabs`, `bridge.calendar`, `bridge.azure_speech`, `bridge.xai`, `bridge.nvidia`, `bridge.ollama`, `bridge.deepseek`, `bridge.byteplus`, `bridge.fireworks`, `core.websocket` (hors liste), `bridge.together`, `bridge.cohere`, `bridge.mistral`, `bridge.perplexity`, `bridge.groq`, `bridge.models_dev`, `app.onboarding`, `app.webhook`, `bridge.cerebras`, `app.dashboard`.

Le relevé couvre 59 périmètres fonctionnels.
**1775 fichiers Rust / 1603 Python** hors tests, soit **52.5%** des fichiers de code dans ce périmètre.

Le serveur Rust autonome expose **215 contrats**. Le registre en classe 44 comme partiels et 2 comme absents.

## Routage de l’application

Nginx et Vite transmettent toutes les requêtes HTTP et WebSocket à Rust.
Par défaut, avec `make start` et `make update`, la [configuration autonome](compose.rust-only.yaml) retire le service Python. Rust reçoit aussi les appels destinés à l’alias `backend`.
Ce relevé décrit la configuration du dépôt. Il ne vérifie ni le déploiement ni les réponses HTTP.

## Inventaire par module

Branché et vérifié portent sur les contrats recensés. « N/D » signifie que le périmètre fonctionnel n’est pas encore recensé.
La réception consignée et les vérifications rejouées sur l’empreinte du relevé sont indépendantes.
Les déclarations Rust sont incluses dans les fichiers Rust. Les tests intégrés à un fichier de production ne sont pas des fichiers séparés.
Les scénarios et utilitaires du banc Rust sont comptés dans Tests Rust, même s’ils sont écrits en shell ou en Python.

| Module | Déclaré Python | Fichiers Rust/Py | Part Rust | Décl. Rust | Tests Rust/Py | SQL Rust | Branché | Vérifié au relevé | Réception consignée |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `app.agent` | oui | 31/75 | 29.2% | 3 | 11/45 | 2 | 10/10 (100.0%) | 0/10 (0.0%) | 100 % |
| `app.audio` | oui | 4/10 | 28.6% | 2 | 1/3 | 0 | 0/1 (0.0%) | 0/1 (0.0%) | — |
| `app.browser` | oui | 7/11 | 38.9% | 2 | 1/5 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | — |
| `app.calendar` | oui | 25/25 | 50.0% | 3 | 3/13 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.chat` | oui | 60/20 | 75.0% | 3 | 55/14 | 4 | 8/9 (88.9%) | 0/9 (0.0%) | — |
| `app.code` | oui | 16/11 | 59.3% | 3 | 5/1 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.connection` | oui | 23/23 | 50.0% | 3 | 3/9 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.console` | oui | 23/21 | 52.3% | 3 | 7/8 | 0 | 1/4 (25.0%) | 0/4 (0.0%) | — |
| `app.contact` | oui | 29/17 | 63.0% | 3 | 9/9 | 1 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.conversation` | oui | 61/42 | 59.2% | 3 | 37/23 | 6 | 2/4 (50.0%) | 0/4 (0.0%) | — |
| `app.dashboard` | oui | 5/5 | 50.0% | 2 | 1/2 | 1 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `app.dataset` | oui | 10/30 | 25.0% | 2 | 1/10 | 3 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.dispatch` | — | 3/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `app.document` | oui | 95/128 | 42.6% | 3 | 36/40 | 28 | 25/27 (92.6%) | 0/27 (0.0%) | — |
| `app.documentation` | oui | 8/8 | 50.0% | 2 | 3/1 | 0 | 4/4 (100.0%) | 0/4 (0.0%) | — |
| `app.dream` | oui | 24/46 | 34.3% | 3 | 7/16 | 20 | N/D | N/D | — |
| `app.file_share` | oui | 65/57 | 53.3% | 3 | 17/26 | 19 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.goal` | oui | 33/29 | 53.2% | 3 | 13/17 | 2 | 8/8 (100.0%) | 0/8 (0.0%) | — |
| `app.harness` | oui | 12/30 | 28.6% | 2 | 2/24 | 0 | 4/5 (80.0%) | 0/5 (0.0%) | — |
| `app.harnesses` | oui | 12/17 | 41.4% | 3 | 1/10 | 1 | 3/3 (100.0%) | 0/3 (0.0%) | 100 % |
| `app.image` | oui | 10/9 | 52.6% | 1 | 3/3 | 0 | 0/1 (0.0%) | 0/1 (0.0%) | — |
| `app.incident` | oui | 11/11 | 50.0% | 3 | 4/5 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.lab` | oui | 101/60 | 62.7% | 4 | 34/19 | 18 | 7/8 (87.5%) | 0/8 (0.0%) | — |
| `app.llm` | oui | 137/115 | 54.4% | 3 | 48/30 | 17 | 13/14 (92.9%) | 0/14 (0.0%) | — |
| `app.mcp` | oui | 40/10 | 80.0% | 3 | 36/2 | 0 | 5/6 (83.3%) | 0/6 (0.0%) | — |
| `app.memory` | oui | 82/81 | 50.3% | 4 | 47/60 | 49 | 19/21 (90.5%) | 0/21 (0.0%) | — |
| `app.messenger` | oui | 58/45 | 56.3% | 3 | 14/25 | 15 | 2/5 (40.0%) | 0/5 (0.0%) | — |
| `app.multimedia` | oui | 21/15 | 58.3% | 3 | 3/4 | 0 | 1/3 (33.3%) | 0/3 (0.0%) | — |
| `app.onboarding` | oui | 3/5 | 37.5% | 1 | 1/2 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `app.plugin` | oui | 16/13 | 55.2% | 3 | 3/3 | 0 | 1/3 (33.3%) | 0/3 (0.0%) | — |
| `app.process` | oui | 159/84 | 65.4% | 3 | 48/72 | 6 | 9/11 (81.8%) | 0/11 (0.0%) | — |
| `app.progress_metrics` | — | 1/0 | 100.0% | 0 | 1/0 | 4 | N/D | N/D | — |
| `app.project` | oui | 14/6 | 70.0% | 3 | 1/1 | 5 | N/D | N/D | — |
| `app.realtime` | — | 2/0 | 100.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `app.services` | oui | 107/81 | 56.9% | 5 | 24/39 | 9 | 4/5 (80.0%) | 0/5 (0.0%) | — |
| `app.share` | oui | 4/8 | 33.3% | 2 | 0/5 | 3 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.skill` | oui | 28/22 | 56.0% | 3 | 6/12 | 0 | 3/3 (100.0%) | 0/3 (0.0%) | — |
| `app.topic` | oui | 12/17 | 41.4% | 3 | 2/8 | 3 | 4/6 (66.7%) | 0/6 (0.0%) | — |
| `app.util` | — | 0/2 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `app.voice` | oui | 24/28 | 46.2% | 3 | 13/12 | 5 | 5/6 (83.3%) | 0/6 (0.0%) | — |
| `app.webhook` | oui | 1/7 | 12.5% | 1 | 0/2 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `app.work` | oui | 96/50 | 65.8% | 3 | 47/32 | 16 | 10/11 (90.9%) | 0/11 (0.0%) | — |
| `bootstrap` | — | 3/7 | 30.0% | 0 | 3/0 | 0 | N/D | N/D | — |
| `bridge.affine` | — | 1/2 | 33.3% | 0 | 0/0 | 0 | N/D | N/D | — |
| `bridge.anthropic` | oui | 1/3 | 25.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.azure_speech` | oui | 1/3 | 25.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.byteplus` | oui | 2/2 | 50.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.calendar` | oui | 8/6 | 57.1% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.cerebras` | oui | 1/1 | 50.0% | 1 | 1/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.claude_agent` | — | 7/0 | 100.0% | 1 | 5/0 | 0 | N/D | N/D | — |
| `bridge.code_server` | oui | 1/4 | 20.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.cohere` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | N/D | N/D | 100 % |
| `bridge.deepseek` | oui | 1/3 | 25.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.elevenlabs` | oui | 4/6 | 40.0% | 1 | 1/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.file_locator` | — | 1/0 | 100.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `bridge.fireworks` | oui | 2/2 | 50.0% | 1 | 0/0 | 0 | N/D | N/D | 100 % |
| `bridge.google` | oui | 2/5 | 28.6% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.groq` | oui | 1/2 | 33.3% | 1 | 0/0 | 0 | 2/2 (100.0%) | 0/2 (0.0%) | 100 % |
| `bridge.huggingface` | oui | 4/3 | 57.1% | 1 | 0/1 | 0 | N/D | N/D | — |
| `bridge.mail` | oui | 30/23 | 56.6% | 3 | 4/15 | 1 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `bridge.mammouth` | oui | 1/6 | 14.3% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.matrix` | oui | 7/9 | 43.8% | 1 | 1/4 | 0 | N/D | N/D | — |
| `bridge.mistral` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.models_dev` | oui | 2/2 | 50.0% | 1 | 0/0 | 0 | 2/2 (100.0%) | 0/2 (0.0%) | 100 % |
| `bridge.n8n` | oui | 4/8 | 33.3% | 1 | 1/3 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `bridge.nextcloud` | oui | 7/10 | 41.2% | 1 | 0/8 | 0 | N/D | N/D | — |
| `bridge.nvidia` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.ollama` | oui | 1/2 | 33.3% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.one_bot` | oui | 5/5 | 50.0% | 1 | 1/6 | 0 | N/D | N/D | — |
| `bridge.openai_messages` | — | 4/0 | 100.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.openai` | oui | 7/14 | 33.3% | 2 | 1/7 | 0 | N/D | N/D | — |
| `bridge.openrouter` | oui | 4/8 | 33.3% | 1 | 1/0 | 0 | N/D | N/D | — |
| `bridge.perplexity` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.samba` | oui | 3/4 | 42.9% | 1 | 0/2 | 0 | N/D | N/D | — |
| `bridge.sunoapi` | oui | 2/3 | 40.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.telegram` | oui | 7/6 | 53.8% | 1 | 2/2 | 0 | N/D | N/D | — |
| `bridge.together` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | N/D | N/D | 100 % |
| `bridge.whatsapp` | oui | 6/6 | 50.0% | 1 | 2/4 | 0 | N/D | N/D | — |
| `bridge.xai` | oui | 1/3 | 25.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.youtube` | — | 0/2 | 0.0% | 0 | 0/2 | 0 | N/D | N/D | — |
| `core.api` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.authorize` | oui | 8/27 | 22.9% | 3 | 2/19 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `core.backup_validation` | — | 1/0 | 100.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.backup` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.database` | — | 1/9 | 10.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.dbadmin` | oui | 98/7 | 93.3% | 5 | 93/4 | 27 | 7/9 (77.8%) | 0/9 (0.0%) | — |
| `core.document` | — | 0/13 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.editorial` | — | 8/0 | 100.0% | 1 | 1/0 | 0 | N/D | N/D | — |
| `core.failure_journal` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.health` | — | 2/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `core.http` | — | 4/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `core.i18n` | — | 0/3 | 0.0% | 0 | 0/2 | 0 | N/D | N/D | — |
| `core.logging` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.observability` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.outbound_https` | — | 1/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `core.params` | oui | 7/17 | 29.2% | 3 | 2/6 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `core.preview` | — | 0/8 | 0.0% | 0 | 0/6 | 0 | N/D | N/D | — |
| `core.rate_limit` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.release` | — | 2/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `core.runtime` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `core.scheduling` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.secrets` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.server_mode` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.settings` | — | 1/1 | 50.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.storage` | oui | 12/13 | 48.0% | 2 | 3/5 | 0 | N/D | N/D | — |
| `core.team` | oui | 5/6 | 45.5% | 3 | 1/1 | 0 | 3/3 (100.0%) | 0/3 (0.0%) | 100 % |
| `core.tests` | — | 0/0 | — | 0 | 0/19 | 0 | N/D | N/D | — |
| `core.update_diagnostics` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.user` | oui | 15/23 | 39.5% | 3 | 11/13 | 0 | 8/9 (88.9%) | 0/9 (0.0%) | — |
| `core.util` | — | 0/25 | 0.0% | 0 | 0/9 | 0 | N/D | N/D | — |
| `core.websocket` | — | 1/1 | 50.0% | 0 | 2/0 | 0 | 2/2 (100.0%) | 0/2 (0.0%) | 100 % |

## Contrats et preuves

| Périmètre | Contrat observable | État | Indice dans le candidat | Porte |
|---|---|---|---|---|
| `app.agent/administration` | Administrer les profils et consulter les pilotes selon les droits et les capacités déclarées | branché | `back/app/agent/preparation.rs` | auth (non exécutée) |
| `app.agent/atomic-creation` | Créer l’agent et ses dépendances propriétaires dans une seule transaction après contrôle des droits | branché | `back/app/agent/creation.rs` | auth (non exécutée) |
| `app.agent/directory-tools` | Lire l’annuaire natif depuis les outils branchés du candidat | branché | `back/app/agent/directory.rs` | — |
| `app.agent/dispatch-and-plan` | Qualifier les décisions de routage et les plans sur tous les parcours de la référence Python | branché | `back/app/dispatch.rs` | — |
| `app.agent/editing-and-archive` | Modifier et archiver un agent avec droits actuels, protections de code et projections atomiques Document/Skills | branché | `back/app/agent/edit.rs` | auth (non exécutée) |
| `app.agent/generated-avatar` | Générer le portrait sous autorisation, journaliser le coût et préserver les modifications concurrentes | branché | `back/app/agent/avatar/generation.rs` | auth (non exécutée) |
| `app.agent/management-reads` | Lister et consulter les agents et leurs avatars depuis les routes d’administration natives | branché | `back/app/agent/management_read.rs` | auth (non exécutée) |
| `app.agent/manual-avatar` | Déposer, relire et retirer l’avatar d’un agent avec droits revérifiés et conservation de sa révision | branché | `back/app/agent/avatar.rs` | auth (non exécutée) |
| `app.agent/shared-catalogues` | Modifier fonctions et groupes sous droits globaux, conserver audit et profils des anciens membres | branché | `back/app/agent/preparation/catalogue.rs` | auth (non exécutée) |
| `app.agent/team-memberships` | Lister les agents et gérer leur appartenance aux équipes avec droits courants, audit et projection Document | branché | `back/app/agent/team_membership.rs` | auth (non exécutée) |
| `app.audio/file-transcription` | Matérialiser une ressource autorisée, la normaliser, transcrire et livrer verbatim et synthèse via MCP | partiel/non branché | `back/app/audio/transcription.rs` | — |
| `app.browser/agent-browser-session` | Open, navigate, read, capture, interact with and close a browser session from agent tools | branché | `back/app/browser/session.rs` | work (non exécutée) |
| `app.calendar/agent-and-provider-parity` | Retrouver MCP, projections Memory, délégations et intégrations distantes de référence | partiel/non branché | `back/app/calendar/provider_codec.rs` | — |
| `app.calendar/events-and-feeds` | Lire et modifier les événements et calendriers depuis les routes natives | branché | `back/app/calendar/router.rs` | — |
| `app.calendar/scheduled-process` | Admettre une seule fois le processus d’un rappel et refuser le démarrage après révocation | branché | `back/app/calendar/dispatch.rs` | calendar (non exécutée) |
| `app.calendar/sync-concurrency` | Synchroniser sans écraser les révisions en attente et refuser les baux périmés | branché | `back/app/calendar/sync.rs` | calendar (non exécutée) |
| `app.chat/deep-controls` | Accéder au mode @deep et à ses commandes natives dans une salle | branché | `back/app/chat/deep_router.rs` | — |
| `app.chat/desktop-screen-consent` | Bind a single screenshot to the consenting desktop and current request | branché | `back/app/chat/desktop_screen.rs` | — |
| `app.chat/drafts-and-other-media` | Conserver brouillons, autres médias, voix et pièces jointes au-delà du pilote | partiel/non branché | `back/app/chat/message_router.rs` | — |
| `app.chat/external-deep` | Attendre la fin du flux externe et recontrôler le salon avant de remettre une seule réponse | branché | `back/app/chat/message_router.rs` | — |
| `app.chat/images` | Envoyer un PNG/JPEG publié et vérifier contenu, usage et refus d’accès du corpus | branché | `back/app/chat/message_router.rs` | inference (non exécutée) |
| `app.chat/profile-and-emojis` | Consulter les agents et leurs profils autorisés, les identités liées et les émojis fréquents du compte | branché | `back/app/chat/recipients_router.rs` | — |
| `app.chat/rooms-and-history` | Ouvrir les salles natives et relire leur historique sous autorisation | branché | `back/app/chat/history_router.rs` | — |
| `app.chat/streamed-reply` | Envoyer un message privé et observer une réponse streamée persistée, y compris le repli 429 du corpus | branché | `back/app/chat/message_router.rs` | inference (non exécutée) |
| `app.chat/web-push-delivery` | Préserver les abonnements et remettre les avis Web Push après commit avec droits actuels et déduplication | branché | `back/app/chat/push_delivery.rs` | — |
| `app.code/checkout-and-editor-parity` | Retrouver les parcours complets de checkout et d’éditeur, y compris interruption et droits | partiel/non branché | `back/app/code/checkout.rs` | — |
| `app.code/read-repositories` | Lire les dépôts accessibles depuis les routes natives | branché | `back/app/code/repositories.rs` | — |
| `app.connection/agent-lookup-by-parameter` | Retrouver les agents visibles par la valeur effective d’un paramètre public de connexion | branché | `back/app/connection/management_read.rs` | — |
| `app.connection/calendar-oauth` | Autoriser un compte Agenda via les routes OAuth natives | branché | `back/app/connection/calendar_oauth.rs` | — |
| `app.connection/manage-and-policy` | Configurer des connexions et contrôler les héritages de fonctions dans le scénario Services/Connexions | branché | `back/app/connection/policy_router.rs` | calendar (non exécutée) |
| `app.connection/other-oauth-and-mcp` | Ouvrir des connexions OAuth hors Agenda et les diagnostiquer depuis MCP | partiel/non branché | `back/app/connection/mcp_oauth.rs` | — |
| `app.console/admin-transport` | Administrer et vérifier une connexion Console dans le scénario OpenSSH jetable | branché | `back/app/console/router.rs` | console-admin (non exécutée) |
| `app.console/agent-command-execution` | Expose console_exec and console_start to authorized agents | absent | — | — |
| `app.console/agent-session-controls` | Expose console_poll, console_write and console_stop for the requesting agent's running command | absent | — | — |
| `app.console/terminal-and-lifecycle-parity` | Rejouer le cycle de vie, les droits et tous les parcours de console de référence | partiel/non branché | `back/app/console/manager.rs` | — |
| `app.contact/directory-reads` | Lire la liste, une fiche, les valeurs par défaut et la découverte du carnet privé par le relais commun à Nginx et Vite | branché | `back/app/contact/router.rs` | — |
| `app.contact/managed-contacts` | Créer, consulter et fusionner des contacts privés puis retirer les données gérées et les fichiers associés | branché | `back/app/contact/router.rs` | — |
| `app.contact/native-forget-with-storage-recovery` | Oublier un contact sous droits actifs dans le serveur natif équipé des deux volumes, reprendre les nettoyages et actualiser les vues Mémoire autorisées | branché | `back/app/contact/forget_http.rs` | — |
| `app.contact/private-address-book` | Créer, lire, mettre à jour, scinder, fusionner et oublier dans le carnet privé avec références vivantes | partiel/non branché | `back/app/contact/router.rs` | — |
| `app.conversation/all-entry-points` | Préserver les origines, types de session, droits et contrôles métier de dev | partiel/non branché | `back/app/conversation/deep_control.rs` | — |
| `app.conversation/deep-claude-worker` | Traiter les sessions Claude @deep depuis la racine du serveur candidat | branché | `back/app/conversation/execution.rs` | — |
| `app.conversation/resume-and-approval` | Rejouer les reprises, attentes d’accord et notifications de la référence sans doubler les effets | partiel/non branché | `back/app/conversation/approval_wait.rs` | — |
| `app.conversation/standard-admission` | Admettre un tour de texte natif depuis Chat | branché | `back/app/conversation/text_admission.rs` | — |
| `app.dashboard/monthly-overview` | Lire les compteurs Work et les usages physiques du mois local avec la portée de l’appelant | branché | `back/app/dashboard/router.rs` | — |
| `app.dataset/classification-sharing-and-tools` | Retrouver classements, délégations, utilisations, pièces jointes et outils Données de référence | partiel/non branché | `back/app/document/data_lifecycle.rs` | — |
| `app.dataset/legacy-http-document-lifecycle` | Lister, créer, modifier, sceller et restaurer le Document Données unique derrière data:// avec les droits courants | branché | `back/app/dataset/router.rs` | — |
| `app.dataset/organization-tags-and-facets` | Gérer tags, dossiers, classement et facettes dans l’organisation personnelle autorisée | branché | `back/app/dataset/router.rs` | — |
| `app.dataset/sharing-and-owner-reads` | Lire les partages et propriétaires visibles sans exposer de candidats de gestion aux simples lecteurs | branché | `back/app/dataset/router.rs` | — |
| `app.document/create-blank` | Créer puis rouvrir Texte, Données et Carte mentale vierges, avec droits et rollback vérifiés | branché | `back/app/document/create.rs` | document (non exécutée) |
| `app.document/edit-and-library` | Éditer et restaurer le Texte riche et qualifier les autres opérations de bibliothèque et de partage | partiel/non branché | `back/app/document/mod.rs` | — |
| `app.document/editor-sharing-and-attachment-reads` | Consulter les droits et les pièces jointes Texte et Données à partir des droits vivants du document ou du dossier | branché | `back/app/document/mod.rs` | document (non exécutée) |
| `app.document/format-data-migration` | Appliquer la migration des formats enregistrée dans le candidat | branché | `back/app/document/format_migration.rs` | — |
| `app.document/formats-mcp-and-effects` | Conserver import, conversions, pièces jointes, automatismes, applications et outils MCP | partiel/non branché | `back/app/document/mod.rs` | — |
| `app.document/global-access` | Enregistrer le niveau d’accès global versionné, propager et révoquer les droits sans écraser les droits directs ni le contenu | branché | `back/app/document/sharing_level.rs` | document (non exécutée) |
| `app.document/library-agent-facets` | Lire les mots-clés et dossiers logiques visibles par un agent autorisé | branché | `back/app/document/library_facets.rs` | document (non exécutée) |
| `app.document/library-keywords-batch` | Remplacer ou supprimer en lot les mots-clés sous les droits vivants, avec rollback et sans modifier les sources | branché | `back/app/document/library_keywords.rs` | document (non exécutée) |
| `app.document/logical-folder-relocation` | Déplacer un document dans un dossier logique en vérifiant droits et versions, sans changer le contenu ni son classement privé | branché | `back/app/document/logical_folder.rs` | document (non exécutée) |
| `app.document/managed-agent-collaborator-grant` | Ajouter ou modifier le droit direct d’un agent géré dans l’éditeur sans toucher aux autres destinataires ni au contenu | branché | `back/app/document/sharing_level.rs` | document (non exécutée) |
| `app.document/managed-agent-collaborator-revocation` | Retirer le droit direct d’un agent géré sous contrôle de version, préserver l’héritage et accepter un retrait répété sans modifier le document | branché | `back/app/document/sharing_level.rs` | document (non exécutée) |
| `app.document/manual-editorial-summary` | Enregistrer et rouvrir le résumé manuel, vérifier le profil, les droits et la version sans réviser la source | branché | `back/app/document/summary_http/manual.rs` | document (non exécutée) |
| `app.document/native-data-autosave` | Sauvegarder un Document Données par le routeur commun avec contrôle de version et publier sa révision | branché | `back/app/document/data_lifecycle.rs` | — |
| `app.document/native-data-restore` | Restaurer une révision scellée d’un Document Données sans écraser historique, métadonnées et droits | branché | `back/app/document/data_lifecycle.rs` | — |
| `app.document/native-library-metadata` | Parcourir les branches Agent et la bibliothèque paginée en projetant les métadonnées et les droits en vigueur | branché | `back/app/document/mod.rs` | — |
| `app.document/ownership-batch-transfer` | Transférer jusqu’à 5000 documents sans écriture partielle, contrôler toutes les versions et projeter les droits depuis l’état final du lot | branché | `back/app/document/ownership/batch.rs` | document (non exécutée) |
| `app.document/ownership-transfer` | Transférer un document à un utilisateur ou un agent autorisé, préserver le droit de l’éditeur et recalculer les droits hérités sans déplacer sa source | branché | `back/app/document/ownership.rs` | document (non exécutée) |
| `app.document/personal-library-alphabetical-sort` | Trier les enfants directs en conservant les dossiers en tête, la normalisation Unicode et l’isolation des classements personnels | branché | `back/app/document/classification/sort_order.rs` | document (non exécutée) |
| `app.document/personal-library-batch-order` | Déplacer et trier un lot dans la bibliothèque personnelle en conservant l’ordre de sélection, avec validation atomique et réconciliation des droits hérités | branché | `back/app/document/classification/batch_order.rs` | document (non exécutée) |
| `app.document/personal-library-manual-order` | Glisser un dossier ou un document autour d’une ancre sans casser l’ordre des éléments filtrés, le classement privé ou l’héritage des droits | branché | `back/app/document/classification/order.rs` | document (non exécutée) |
| `app.document/personal-library-organization` | Gérer les dossiers, les sous-documents, les affectations et les icônes de la bibliothèque privée sans perdre le contenu | branché | `back/app/document/classification/folders.rs` | document (non exécutée) |
| `app.document/personal-library-placement` | Lire les dossiers personnels, classer à la racine ou en dossier et recalculer les droits hérités sans modifier le contenu | branché | `back/app/document/classification.rs` | document (non exécutée) |
| `app.document/read-existing-source` | Lire un document existant, ses révisions scellées et la source avec droits directs, hérités et révocation | branché | `back/app/document/source.rs` | document (non exécutée) |
| `app.document/sharing-level-replacement` | Remplacer le partage direct sous contrôle de version, réconcilier les droits hérités et appliquer les révocations sans modifier le contenu | branché | `back/app/document/sharing_level.rs` | document (non exécutée) |
| `app.document/sharing-personal-folder` | Partager un dossier personnel sous contrôle de version et propager ou révoquer ses droits sans republier les documents reçus | branché | `back/app/document/classification/folder_sharing.rs` | document (non exécutée) |
| `app.document/sharing-single-grant` | Modifier ou retirer le droit direct d’un utilisateur, d’un agent ou d’une équipe sans changer les autres droits ni le niveau de partage | branché | `back/app/document/sharing_level.rs` | document (non exécutée) |
| `app.document/structured-summary` | Régénérer et lire le résumé structuré sans écraser la source ni accepter un droit révoqué | branché | `back/app/document/summary_http.rs` | — |
| `app.documentation/native-hybrid-retrieval` | Rechercher lexicalement et par vecteurs, puis revérifier l’accès avant de livrer des extraits | branché | `back/app/documentation/search.rs` | — |
| `app.documentation/packaged-corpus` | Contrôler et rafraîchir le corpus empaqueté avec une preuve de révision et sans dépendre d’un modèle | branché | `back/app/documentation/readiness.rs` | — |
| `app.documentation/retrieval-tools` | Rechercher et relire le corpus avec les outils de référence et le classement lexical ou vectoriel configuré | branché | `back/app/documentation/search.rs` | — |
| `app.documentation/supervised-vector-indexing` | Indexer par lots bornés sous verrou et reprendre après panne sans bloquer la recherche | branché | `back/app/documentation/indexing.rs` | — |
| `app.file_share/console-browser` | Naviguer les fichiers Console à partir des routes natives | branché | `back/app/file_share/console_browser.rs` | — |
| `app.file_share/managed-owner-download` | Télécharger un fichier indépendant avec streaming, plage d’octets, contrôle courant de l’agent et révocation | branché | `back/app/file_share/downloads.rs` | — |
| `app.file_share/read-write-api-mcp` | Retrouver tous les protocoles, quotas et opérations HTTP et MCP File Share | partiel/non branché | `back/app/file_share/managed.rs` | — |
| `app.goal/categories-and-cycle-history` | Administrer les catégories et lire l’historique des cycles sous droits | branché | `back/app/goal/router.rs` | — |
| `app.goal/chat-referrer-reply` | Resume the waiting cycle once after a Chat reply to the question or its reminder | branché | `back/app/goal/mcp/question/wait.rs` | — |
| `app.goal/creation-and-manual-intent` | Créer l’objectif et son suivi privé, puis enregistrer une demande explicite sans fabriquer un cycle tant que Work n’est pas admis | branché | `back/app/goal/router.rs` | — |
| `app.goal/external-referrer-admission` | Select a linked human in an enabled direct room and check the requester again at launch | branché | `back/app/goal/referrers.rs` | — |
| `app.goal/goal-runner-and-mcp` | Relier l’admission durable à la planification, l’exécution, la reprise des cycles et les outils Goal | branché | `back/app/work/scheduled_admission.rs` | — |
| `app.goal/matrix-referrer-reply` | Deliver a Matrix question and consume the explicit reply without starting another conversation | branché | `back/app/goal/mcp/question/external.rs` | — |
| `app.goal/other-external-referrer-replies` | Deliver and resolve Goal questions through the remaining supported external Messenger channels | branché | `back/app/goal/mcp/question/external.rs` | — |
| `app.goal/recurring-agenda-admission` | Projeter la cadence Goal et matérialiser son passage Agenda et son Work sans doublon sous droits actuels | branché | `back/app/goal/calendar.rs` | — |
| `app.harness/durable-resume` | Relancer les tours en cours avec checkpoints compatibles, reçus et autorisations préservés | branché | `back/app/harness/checkpoint.rs` | — |
| `app.harness/embedded-claude` | Exécuter un tour natif borné avec le CLI Claude embarqué | branché | `back/bridge/claude_agent/execution.rs` | — |
| `app.harness/external-text` | Recevoir la réponse externe de Work et de Chat Deep via le flux commun, sans facturation locale fictive | branché | `back/bridge/openai_messages/mod.rs` | work (non exécutée) |
| `app.harness/inference-contract` | Exposer le contrat d’appel, de streaming et de résultat aux consommateurs natifs | branché | `back/app/harness/inference.rs` | inference (non exécutée) |
| `app.harness/tool-and-approval-parity` | Exécuter tous les outils montés avec accord, annulation et refus sans effet double | partiel/non branché | `back/bridge/claude_agent/mod.rs` | — |
| `app.harnesses/configuration-parity` | Retrouver les parcours de sélection des harnais externes et de réglage d’exécution | branché | `back/app/harnesses/configuration.rs` | — |
| `app.harnesses/execution-configuration` | Lire les options et enregistrer les configurations d’exécution natives | branché | `back/app/harnesses/router.rs` | — |
| `app.harnesses/external-endpoints` | Découvrir les modèles, enregistrer une cible externe et contrôler les changements d’affectation des agents | branché | `back/app/harnesses/router/endpoints.rs` | — |
| `app.image/pdf-page-managed-conversion` | Convertir une page PDF autorisée en PNG durable avec reçu, cote et reprise, puis rendre accessible via le service d’agent | partiel/non branché | `back/app/image/pdf.rs` | — |
| `app.incident/automatic-capture` | Capturer et classer les erreurs sous quotas sans modifier le résultat métier | partiel/non branché | `back/app/incident/mod.rs` | — |
| `app.incident/deep-terminal-capture` | Journaliser un échec Deep terminal une seule fois sans exposer de secrets ni changer le résultat | branché | `back/app/conversation/execution.rs` | — |
| `app.incident/journal-and-review` | Lire, annoter et purger le journal en séparant les droits de consultation et d’effacement | branché | `back/app/incident/router.rs` | — |
| `app.lab/campaign-start-tool` | Start a process benchmark with lab_process_campaign_start under approval | branché | `back/app/lab/process_campaign/start/delegated.rs` | — |
| `app.lab/evaluation-datasets` | Consulter les configurations et les cas, dupliquer un cas, archiver sans perdre les exécutions et limiter chaque opération au mécanisme autorisé | branché | `back/app/lab/datasets.rs` | auth (non exécutée) |
| `app.lab/experiment-lifecycle` | Retrouver configuration, exécution, comparaison et révision des expériences | partiel/non branché | `back/app/lab/repeatability.rs` | — |
| `app.lab/human-review` | Enregistrer la note humaine avant révélation du juge et calculer la calibration sur les seuls avis du lecteur | branché | `back/app/lab/datasets/reviews.rs` | auth (non exécutée) |
| `app.lab/repeatability-read` | Lire les preuves historiques de répétabilité avec autorisation courante | branché | `back/app/lab/routes.rs` | — |
| `app.lab/run-history` | Consulter les résultats et les campagnes, demander une annulation sans modifier les états terminaux et archiver les exécutions terminées | branché | `back/app/lab/datasets/runs.rs` | — |
| `app.lab/synthetic-dataset-tool` | Generate synthetic process inputs with lab_process_dataset_generate | branché | `back/app/lab/mcp/change/generation.rs` | — |
| `app.lab/work-selection` | Inscrire une référence au travail et consulter ses diagnostics sous les droits actuels sans copier son contenu | branché | `back/app/lab/work.rs` | auth (non exécutée) |
| `app.llm/account-budgets` | Consulter les dépenses, configurer les plafonds et accorder les crédits une seule fois sous contrôle du responsable actuel | branché | `back/app/llm/budget_router.rs` | auth (non exécutée) |
| `app.llm/call-supervision` | Consulter les traces autorisées et les coûts, demander l’arrêt et archiver les traces terminées en mode natif | branché | `back/app/llm/call_router/control.rs` | auth (non exécutée) |
| `app.llm/chatgpt-capacity` | Préserver les connexions personnelles et appliquer un plafond global aux appels ChatGPT | branché | `back/app/llm/provider_capacity.rs` | auth (non exécutée) |
| `app.llm/decision-profile` | Appeler un profil décisionnel, contrôler le journal et vérifier le repli du corpus | branché | `back/app/llm/decision_router.rs` | inference (non exécutée) |
| `app.llm/durable-control` | Exercer commandes, événements et annulation via le journal et le worker natifs | branché | `back/app/llm/worker.rs` | — |
| `app.llm/embedding-profile` | Appeler les profils d’embedding OpenAI-compatible et Ollama du corpus | branché | `back/app/llm/embedding_router.rs` | inference (non exécutée) |
| `app.llm/external-chat-provider-selection` | Emprunter le transport Chat des comptes à clé du proxy historique et conserver le routage Codex dédié | branché | `back/app/llm/chat_proxy.rs` | — |
| `app.llm/external-chat-text` | Servir le texte OpenAI-compatible et son usage, y compris le budget et la terminaison par limite de tokens | branché | `back/app/llm/chat_proxy.rs` | — |
| `app.llm/personal-options` | Choisir le profil et les voix depuis le compte ou sous privilège de gestion | branché | `back/app/llm/personal_preferences.rs` | — |
| `app.llm/provider-full-surface` | Couvrir tout le catalogue dev, notamment permissions, budgets, coûts et usages des consommateurs hors pilote | partiel/non branché | `back/app/llm/profile_selection.rs` | — |
| `app.llm/run-usage` | Contrôler le périmètre du jeton sur tous les appels d’une exécution, y compris les archives | branché | `back/app/llm/run_usage.rs` | auth (non exécutée) |
| `app.llm/running-call-journal` | Lire les appels en cours du journal pour l’activité en direct sous droits et périmètre actuels | branché | `back/app/llm/call_router.rs` | — |
| `app.llm/structured-stream` | Valider, corriger ou rejeter une sortie structurée en respectant le plafond d’appels du corpus | branché | `back/app/llm/inference_router.rs` | inference (non exécutée) |
| `app.llm/text-stream` | Streamer une inférence texte jusqu’au résultat avec les fournisseurs synthétiques du corpus | branché | `back/app/llm/rig.rs` | inference (non exécutée) |
| `app.mcp/browser-credentials` | Créer, masquer et révoquer les jetons des agents administrés depuis une session web en excluant les jetons internes | branché | `back/app/mcp/tokens.rs` | auth (non exécutée) |
| `app.mcp/documentation-file-read` | Lire la source d’un résultat documentaire par son URI sous les permis vivants de Catalogue et File Share | branché | `back/app/mcp/transport.rs` | — |
| `app.mcp/local-documentation-lexical` | Découvrir et lire le catalogue et les résultats lexicaux du corpus local avec les politiques du même compte actif | branché | `back/app/mcp/transport.rs` | — |
| `app.mcp/native-scoped-team-read` | Découvrir et appeler team_list avec un jeton de l’agent et les droits courants du service | branché | `back/app/mcp/transport.rs` | — |
| `app.mcp/reference-tools-and-approvals` | Rétablir les outils natifs, ressources, sessions et accords différés autorisés derrière le transport de référence | partiel/non branché | `back/app/mcp/principal.rs` | — |
| `app.mcp/scoped-contacts-read` | Consulter les contacts sous la politique Service et le périmètre actuel du carnet, sans réutiliser un droit révoqué | branché | `back/app/mcp/tools.rs` | — |
| `app.memory/contextual-recall` | Apply contact isolation and topic ranking before returning private memory hits | branché | `back/app/memory/file_search.rs` | — |
| `app.memory/exact-owned-reference` | Lire une référence locale exacte par l’API native, sous les droits actuels de l’agent | branché | `back/app/memory/router.rs` | — |
| `app.memory/index-and-projections` | Maintenir index, classement, projections et données existantes | partiel/non branché | `back/app/memory/models.rs` | — |
| `app.memory/library-and-tools` | Servir la bibliothèque, le graphe, l’agenda et les outils MCP de Memory | partiel/non branché | `back/app/memory/mod.rs` | — |
| `app.memory/library-calendar-window` | Sélectionner la première occurrence locale dans une plage avant le comptage et la pagination de la bibliothèque | branché | `back/app/memory/browse/calendar_match.rs` | memory (non exécutée) |
| `app.memory/library-chat-document-evidence` | Vérifier la délégation Document, la version de l’analyse LLM et la pièce jointe au message Chat d’origine | branché | `back/app/dream/source_admission.sql` | memory (non exécutée) |
| `app.memory/library-chat-media-sources` | Vérifier la pièce jointe Chat publiée et la liaison des alias de fichiers sous les droits actuels de l’agent | branché | `back/app/messenger/agent_chat_attachment.sql` | memory (non exécutée) |
| `app.memory/library-chronology` | Retrouver les souvenirs datés dans une période explicite ou relative en contrôlant les sources avant pagination | branché | `back/app/memory/browse/chronology.rs` | memory (non exécutée) |
| `app.memory/library-console-catalogue` | Vérifier la liaison Console et les métadonnées des fichiers indexés avant de restituer les résultats de la bibliothèque | branché | `back/app/file_share/catalogue_probe.rs` | memory (non exécutée) |
| `app.memory/library-conversation-evidence` | Admettre les preuves écrites et transcrites avec le message, la pièce jointe et les droits actuels de l’agent | branché | `back/app/dream/source_admission.rs` | memory (non exécutée) |
| `app.memory/library-filter-options` | Lister les filtres Sujet et Contact avec les droits documentaires vivants de l’agent sélectionné | branché | `back/app/memory/library_state/filter_options.sql` | memory (non exécutée) |
| `app.memory/library-findings-and-defaults` | Lire les constats et les paramètres calendaires sous les droits actuels | branché | `back/app/memory/library_state.rs` | memory (non exécutée) |
| `app.memory/library-hybrid` | Classer les souvenirs personnels par recherche hybride globale, revérifier les droits après le calcul vectoriel et signaler le repli lexical | branché | `back/app/memory/browse/hybrid.rs` | memory (non exécutée) |
| `app.memory/library-lexical` | Retrouver des souvenirs par mots, identifiant ou référence sous les droits courants et restituer un extrait centré sur les termes | branché | `back/app/memory/browse/lexical.rs` | memory (non exécutée) |
| `app.memory/library-media-analysis-sources` | Vérifier les sources natives couvertes et les empreintes Console avant de restituer une analyse média | branché | `back/app/file_share/media_admission.rs` | memory (non exécutée) |
| `app.memory/library-point-browse` | Paginer la bibliothèque sans texte avec l’union calendaire ponctuelle et les droits des sources natives | branché | `back/app/memory/browse.rs` | memory (non exécutée) |
| `app.memory/mutations-and-revisions` | Créer, modifier et relire les souvenirs et leurs révisions persistées sous les droits courants | branché | `back/app/memory/item_router.rs` | — |
| `app.memory/note-deduplication` | Décider du rattachement à une note personnelle existante avec revalidation avant appel et avant écriture | branché | `back/app/memory/deduplication.rs` | memory (non exécutée) |
| `app.memory/owned-recall` | Exercer le rappel classé général avec isolation par agent et droits vivants sur les sources | branché | `back/app/memory/router.rs` | — |
| `app.memory/private-file-recall` | Search and read authorized private memories by URI from Work and Conversation | branché | `back/app/mcp/native/memory_search.rs` | — |
| `app.memory/semantic-indexing` | Indexer dans le serveur autonome les notes personnelles et les projections admises de Sujets, Contacts et Documents avec contrôle des versions | branché | `back/app/memory/indexing.rs` | memory (non exécutée) |
| `app.messenger/audio-message-tool` | Send a voice message with messenger_send_audio_message | partiel/non branché | `back/app/mcp/native/audio_message.rs` | — |
| `app.messenger/canonical-inbound-and-dispatch` | Recevoir, dédupliquer et router le journal entrant du modèle canonique pour les bridges | partiel/non branché | `back/app/messenger/external_ingress.rs` | — |
| `app.messenger/chat-native-persistence` | Conserver les messages et réponses natifs du parcours Chat | branché | `back/app/messenger/native_reply.rs` | — |
| `app.messenger/deferred-media-and-policy` | Conserver ressources, autorité et effets différés pour tous les canaux | partiel/non branché | `back/app/messenger/native_resources.rs` | — |
| `app.messenger/room-tools` | List accessible Chat rooms, read their history and message an authorized participant | branché | `back/app/mcp/native.rs` | — |
| `app.multimedia/callback-and-delivery` | Vérifier le callback du fournisseur et suivre les livraisons par les routes natives | branché | `back/app/multimedia/router.rs` | — |
| `app.multimedia/full-provider-and-effects-parity` | Retrouver les capacités fournisseurs, l’autorité différée et la livraison sans effet double | partiel/non branché | `back/app/multimedia/provider.rs` | — |
| `app.multimedia/native-generation-admission` | Relier l’admission native d’une génération autorisée au planificateur et au suivi durable | partiel/non branché | `back/app/multimedia/admission.rs` | — |
| `app.onboarding/overview-visibility` | Lire les six états de configuration qui s’appliquent au compte connecté et à son périmètre actuel | branché | `back/app/onboarding/router.rs` | — |
| `app.plugin/installation-lifecycle` | Installer, activer et retirer un plugin via le parcours administrateur | partiel/non branché | `back/app/plugin/mod.rs` | — |
| `app.plugin/signed-catalogue` | Vérifier signature, expiration et révocations du catalogue avant son exposition au client | partiel/non branché | `back/app/plugin/catalogue.rs` | — |
| `app.plugin/signed-provider-v3-lifecycle` | Installer, activer, remplacer et retirer un fournisseur Chat déclaratif signé sous autorité du registre | branché | `back/app/plugin/registry.rs` | — |
| `app.process/calendar-local-run` | Exécuter le profil BPMN local planifié et exposer son résultat au consommateur Agenda | branché | `back/app/process/scheduled_worker.rs` | calendar (non exécutée) |
| `app.process/committed-run-invalidation` | Rafraîchir le run Process après commit via Socket.IO sous les droits actuels sans exposer son contenu | branché | `back/app/process/realtime.rs` | — |
| `app.process/document-format-transfer` | Exécuter l’action de transfert de format déclarée au DbAdmin Rust | branché | `back/app/process/document_format_migration.rs` | — |
| `app.process/external-run-callback` | Déclencher un processus externe et traiter les callbacks de façon idempotente | partiel/non branché | `back/app/process/external_callback.rs` | — |
| `app.process/external-run-read` | Lire le détail et le résultat d’un run externe déjà enregistré sous droits courants | branché | `back/app/process/run_router.rs` | — |
| `app.process/native-definition-runtime` | Éditer, exécuter et reprendre les définitions BPMN générales avec leur historique et leurs droits | partiel/non branché | `back/app/process/bpmn_linear_compiler.rs` | — |
| `app.process/native-definition-sharing` | Lire et modifier les partages d’une définition native depuis les routes de Process | branché | `back/app/process/sharing_router.rs` | — |
| `app.process/native-local-run-cancel` | Annuler un run Agenda local dans la même transaction que son reçu et respecter droits, rejeu et résultats acquis | branché | `back/app/process/run_router.rs` | — |
| `app.process/native-run-breakpoints` | Arrêter le run avant une occurrence d’un point d’arrêt du plan figé et franchir ce seul point à la reprise | branché | `back/app/process/run_router.rs` | — |
| `app.process/native-run-pause-resume` | Mettre en pause ou reprendre un run du profil BPMN local, avec révision, droits et reçu rejouable | branché | `back/app/process/run_router.rs` | — |
| `app.process/native-run-step` | Exécuter exactement une occurrence d’un run local suspendu puis conserver la pause et le prochain point d’arrêt | branché | `back/app/process/run_router.rs` | — |
| `app.services/agent-authorization-read` | Lire les autorisations de l’agent via le routeur natif | branché | `back/app/services/authorization_read_router.rs` | — |
| `app.services/catalog-admin` | Administrer services et réglages avec maintien de l’autorité dans le scénario Services/Connexions | branché | `back/app/services/administration.rs` | calendar (non exécutée) |
| `app.services/catalog-refresh-tool` | Refresh the selected service catalogue for authorized agents with service_catalog_refresh | branché | `back/app/services/service_change/catalogue.rs` | — |
| `app.services/data-migrations` | Exécuter les migrations de noms et politiques enregistrées dans DbAdmin Rust | branché | `back/app/services/naming_migration.rs` | — |
| `app.services/remote-mcp-and-catalog-parity` | Retrouver tout le catalogue administrable, les imports et le diagnostic ou la découverte MCP externe | partiel/non branché | `back/app/services/catalog_validation.rs` | — |
| `app.share/document-folder-and-migration` | Conserver héritage, projections, droits et migration des partages Document, dossier et Données | partiel/non branché | `back/app/share/policy.rs` | — |
| `app.share/process-definition-policy` | Administrer le partage d’une définition Process sans repartage indu ni résurrection d’un droit révoqué | branché | `back/app/share/policy.rs` | — |
| `app.skill/archive-mutations-and-runtime` | Importer et modifier les compétences sans changer leur périmètre de droits et les charger dans le moteur natif | branché | `back/app/skill/mod.rs` | — |
| `app.skill/native-archive-management` | Créer, importer, éditer et réviser des paquets locaux dans la portée autorisée | branché | `back/app/skill/router.rs` | — |
| `app.skill/native-catalogue` | Lister, lire et télécharger les compétences autorisées et leurs archives | branché | `back/app/skill/router.rs` | — |
| `app.topic/catalogue-and-effects` | Administrer les sujets, maintenir les projections Memory et conserver les relations documentaires | partiel/non branché | `back/app/topic/mod.rs` | — |
| `app.topic/mcp-and-dream` | Exercer la lecture et les écritures MCP gouvernées, les reclassements agentiques et la détection séquentielle du Dream au Lab | partiel/non branché | `back/app/topic/tools.rs` | — |
| `app.topic/monthly-catalogue` | Afficher les usages attribués une seule fois par appel LLM sur le mois local, selon la portée de l’appelant | branché | `back/app/topic/catalogue.rs` | — |
| `app.topic/references-and-detail` | Lire les références, sujets et dossiers avec les droits du consommateur natif | branché | `back/app/topic/router.rs` | — |
| `app.topic/resource-classification` | Classer un Document ou un Jeu de données par version et reclasser un lot de documents atomiquement | branché | `back/app/topic/router/assignment.rs` | — |
| `app.topic/topic-write-commands` | Créer, éditer, scinder, fusionner et supprimer un sujet avec les droits globaux et la projection Memory native | branché | `back/app/topic/edit.rs` | — |
| `app.voice/call-list-and-stop` | List authorized live calls and end the selected call from Work or Chat | branché | `back/app/mcp/native.rs` | — |
| `app.voice/conversation-history-read` | Lire la liste des appels, les transcriptions et le résultat d’un tour sous droits courants | branché | `back/app/voice/history.rs` | — |
| `app.voice/conversation-turn-topic` | Affecter ou retirer le sujet d’un tour vocal sans modifier sa transcription ni son résultat | branché | `back/app/voice/history.rs` | — |
| `app.voice/history-mutations-and-live-audio` | Exporter et purger l’historique, raccrocher un appel et rendre disponibles les opérations audio en direct | partiel/non branché | `back/app/voice/mod.rs` | — |
| `app.voice/outbound-matrix-call` | Start a Matrix call through voice_call_start in a verified unencrypted direct room and bind audio to the answering device | branché | `back/bridge/matrix/voice/outgoing.rs` | — |
| `app.voice/outbound-talk-call` | Queue and claim a Nextcloud Talk call for an existing direct room and revalidate the destination | branché | `back/app/voice/listeners/outgoing.rs` | — |
| `app.webhook/generic-webhook-retirement` | Refuser le webhook partagé historique sans créer de Work ni exposer de jeton | branché | `back/tests/webhook-retired.sh` | dbadmin (non exécutée) |
| `app.work/archive-and-edit` | Modifier, supprimer logiquement et restaurer des travaux depuis /api/work | branché | `back/app/work/native_router.rs` | — |
| `app.work/extended-commands-and-mcp` | Exposer recover-call et les outils MCP Work au-delà des commandes HTTP déjà branchées | branché | `back/app/work/native_router.rs` | — |
| `app.work/force-terminate` | Révoquer un bail par l’API native et rejeter une réponse fournisseur tardive sans effacer les reçus de la tentative | branché | `back/app/work/native_router.rs` | work (non exécutée) |
| `app.work/legacy-checkpoint-assessment` | Classify historical execution checkpoints before deciding whether work can resume | branché | `back/app/harness/checkpoint/pydantic.rs` | — |
| `app.work/legacy-dispatch-recovery` | Recover signed pre-admission work and preserve uncertain effects without replay | branché | `back/app/work/legacy_recovery.rs` | — |
| `app.work/lifecycle-and-effects` | Reprendre les appels et effets engagés avec checkpoint Python, pause et réponses tardives | partiel/non branché | `back/app/work/native_control.rs` | — |
| `app.work/management-reads` | Relire travaux, enfants et tentatives existantes en respectant le périmètre agent | branché | `back/app/work/native_read.rs` | work (non exécutée) |
| `app.work/native-text-execution` | Exécuter un travail texte via /api/work et le worker natif du corpus | branché | `back/app/work/native_text.rs` | work (non exécutée) |
| `app.work/plan-execution` | Exécuter un plan natif borné et restituer ses feuilles et sa synthèse | branché | `back/app/work/native_plan.rs` | work (non exécutée) |
| `app.work/retry-settled-native-text` | Réserver une relance d’un Work texte natif avec reçu terminal exact sans écraser historique ni lancer deux tentatives | branché | `back/app/work/native_text/retry.rs` | — |
| `app.work/work-db` | Migrer le scénario historique Task → Work en préservant identités, tentatives, droits et rejeu | branché | `back/app/work/dbadmin.rs` | dbadmin (non exécutée) |
| `bridge.azure_speech/regional-and-public-speech` | Découvrir les voix régionales et publiques et produire le flux audio avec les réglages SSML de la voix personnelle | branché | `back/bridge/azure_speech/mod.rs` | — |
| `bridge.byteplus/seedance-video` | Lister les modèles vidéo, contrôler les images et interroger la génération authentifiée avec son identifiant opaque | branché | `back/bridge/byteplus/generation.rs` | — |
| `bridge.calendar/remote-events` | Synchroniser les événements iCalendar, CalDAV, Google et Microsoft et contrôler les révisions après écriture | branché | `back/bridge/calendar/mod.rs` | calendar (non exécutée) |
| `bridge.cerebras/native-chat-policy` | Résoudre le profil Cerebras et conserver ses règles de requête et de streaming sur Rig Core | branché | `back/bridge/cerebras/mod.rs` | — |
| `bridge.deepseek/chat-responses-and-balance` | Découvrir les modèles, lire les soldes et respecter les règles de raisonnement et d’outils sur les deux protocoles | branché | `back/bridge/deepseek/mod.rs` | — |
| `bridge.elevenlabs/audio-and-realtime` | Découvrir les voix et transporter transcription, synthèse, composition et flux audio | branché | `back/bridge/elevenlabs/mod.rs` | — |
| `bridge.groq/irrelevant-reasoning-option` | Ignorer le réglage de raisonnement inapplicable comme Python, sans admettre un effort invalide sur un modèle qui le prend en charge | branché | `back/bridge/groq/mod.rs` | — |
| `bridge.groq/native-chat-responses-and-audio` | Préserver les règles de requête Groq, la vision, la reprise d’outil et le transport Whisper natif | branché | `back/bridge/groq/mod.rs` | — |
| `bridge.mail/canonical-inbound-and-send` | Recevoir et traiter les messages avec journal, reçus, droits renouvelés et reprise sans doublon | partiel/non branché | `back/bridge/mail/mod.rs` | — |
| `bridge.mail/managed-imap-mailboxes` | Lire les dossiers d’une connexion Mail administrable avec TLS, sans divulguer ni retenir une autorisation révoquée | branché | `back/bridge/mail/administration.rs` | — |
| `bridge.mail/status-and-inbound-journal` | Afficher la disponibilité Mail et relire le seul journal entrant autorisé, sans accès aux secrets ni renvoi de messages | branché | `back/bridge/mail/journal.rs` | — |
| `bridge.mistral/native-chat-vision-and-embedding` | Conserver la politique Chat Mistral, la vision Pixtral et l’usage des embeddings à travers les transports natifs | branché | `back/bridge/mistral/mod.rs` | — |
| `bridge.models_dev/live-catalogue-and-metadata` | Compléter le catalogue actif sans écraser ses métadonnées ni rendre un modèle absent disponible | branché | `back/bridge/models_dev/catalog.rs` | — |
| `bridge.models_dev/nightly-pricing-and-cache` | Rafraîchir seulement les prix portant le même identifiant et invalider le cache sans accepter de prix périmé | branché | `back/bridge/models_dev/catalog.rs` | — |
| `bridge.n8n/external-catalogue` | Découvrir les workflows depuis l’administration Process sans créer de définition ou de run | branché | `back/bridge/n8n/configuration.rs` | — |
| `bridge.n8n/setup-read-only` | Consulter les réglages publics et diagnostiquer la connexion autorisée sans exposer de secrets | branché | `back/bridge/n8n/configuration.rs` | — |
| `bridge.n8n/webhook-start-poll-stop` | Relier l’adaptateur externe à l’autorisation, au traitement durable et aux callbacks du propriétaire Process | partiel/non branché | `back/bridge/n8n/engine.rs` | — |
| `bridge.nvidia/chat-and-responses` | Appliquer les options de raisonnement, de génération et de reprise d’outil aux deux protocoles | branché | `back/bridge/nvidia/mod.rs` | — |
| `bridge.ollama/local-models-and-inference` | Administrer les modèles et servir Chat et les embeddings avec une clé facultative | branché | `back/bridge/ollama/mod.rs` | — |
| `bridge.perplexity/provider-discovery-and-protocol-policy` | Préserver le profil, le chemin, les options Chat et Responses et les conditions du repli journalisé | branché | `back/bridge/perplexity/mod.rs` | — |
| `bridge.sunoapi/music-sounds-and-credits` | Lister les modèles, consulter les crédits et suivre la génération sans renouveler la soumission | branché | `back/bridge/sunoapi/generation.rs` | — |
| `bridge.xai/chat-responses-and-compaction` | Adapter les paramètres à la famille Grok et préserver le raisonnement chiffré pendant la reprise et le compactage | branché | `back/bridge/xai/mod.rs` | — |
| `core.authorize/all-authority-boundaries` | Rejouer les refus, révocations et garanties RBAC de tous les consommateurs de référence | partiel/non branché | `back/core/authorize/catalogue_admin.rs` | — |
| `core.authorize/current-grants` | Restituer les privilèges du rôle actif tant que son affectation reste valide | branché | `back/core/authorize/mod.rs` | auth (non exécutée) |
| `core.authorize/manage-roles` | Administrer les rôles et les affectations depuis les routes natives | branché | `back/core/authorize/account_assignments.rs` | — |
| `core.authorize/read-roles` | Lire les privilèges et les rôles depuis l’API native | branché | `back/core/authorize/mod.rs` | — |
| `core.dbadmin/cutover-and-restore` | Qualifier la bascule assemblée et la restauration avec fichiers, proxy et données historiques représentatives | partiel/non branché | `back/core/dbadmin/mod.rs` | — |
| `core.dbadmin/data-transfer` | Transférer et restaurer des données en passant par les commandes Rust | branché | `back/core/dbadmin/table.rs` | dbadmin (non exécutée) |
| `core.dbadmin/datasets` | Appliquer les datasets déclarés et conserver leur historique | branché | `back/core/dbadmin/dataset.rs` | dbadmin (non exécutée) |
| `core.dbadmin/ddl-plan` | Comparer et appliquer des objets PostgreSQL avec blocages explicites et préservation | branché | `back/core/dbadmin/ddl/mod.rs` | dbadmin (non exécutée) |
| `core.dbadmin/deployed-upgrade` | Converger avant la disponibilité avec make update, bloquer sur verrou et rejouer sur une base Python historique synthétique | branché | `back/core/dbadmin/mod.rs` | — |
| `core.dbadmin/fresh-schema` | Converger le schéma natif sur un PostgreSQL jetable sans Atlas et rejouer la convergence | branché | `back/core/dbadmin/mod.rs` | dbadmin (non exécutée) |
| `core.dbadmin/module-actions` | Exécuter des actions modulaires journalisées et rejouables | branché | `back/core/dbadmin/module_actions.rs` | dbadmin (non exécutée) |
| `core.dbadmin/named-dataset-dependencies` | Ordonner les datasets nommés, isoler un échec facultatif et annuler une convergence si un dataset obligatoire échoue | branché | `back/core/dbadmin/dataset_schedule.rs` | dbadmin (non exécutée) |
| `core.dbadmin/python-schema-parity` | Retrouver toutes les déclarations, actions, datasets et reconcilers encore requis par dev | partiel/non branché | `back/modules.rs` | — |
| `core.params/legacy-encryption` | Relire et conserver les secrets historiques après une vraie montée de version | partiel/non branché | `back/core/params/crypto.rs` | — |
| `core.params/read-write` | Lire et modifier les paramètres depuis l’API native | branché | `back/core/params/routes.rs` | — |
| `core.runtime/readiness-observed-components` | Distinguer vie du serveur, panne PostgreSQL et dégradation des workers observés | branché | `back/core/health.rs` | — |
| `core.runtime/supervision-restarts` | Retrouver la supervision des workers de référence, leurs reprises et les preuves de disponibilité | partiel/non branché | `back/core/health.rs` | — |
| `core.team/all-team-management` | Retrouver les parcours complets d’administration et de délégation d’équipe | branché | `back/core/team/user_memberships.rs` | auth (non exécutée) |
| `core.team/human-team-administration` | Créer, modifier et ordonner les équipes et leurs responsables humains, avec projection des droits Document | branché | `back/core/team/user_memberships.rs` | auth (non exécutée) |
| `core.team/user-memberships` | Lire et modifier les appartenances depuis les routes natives de compte | branché | `back/core/team/user_memberships.rs` | auth (non exécutée) |
| `core.user/account-recovery-and-mfa` | Rejouer toutes les variantes de récupération, invitation et MFA de Python | partiel/non branché | `back/core/user/mfa.rs` | — |
| `core.user/admin-and-tokens` | Administrer les comptes et les tokens depuis les routes natives | branché | `back/core/user/accounts.rs` | — |
| `core.user/directory` | Filtrer et paginer les comptes, limiter les affectations et les équipes aux lecteurs habilités | branché | `back/core/user/accounts.rs` | auth (non exécutée) |
| `core.user/help-dismissals` | Mémoriser les aides masquées par compte, sans doublons, uniquement depuis une session web | branché | `back/core/user/accounts.rs` | auth (non exécutée) |
| `core.user/mfa-lifecycle` | Activer et désactiver la double authentification, renouveler les codes de secours et révoquer les sessions concurrentes | branché | `back/core/user/mfa.rs` | auth (non exécutée) |
| `core.user/personal-api-tokens` | Créer, masquer et révoquer ses jetons API depuis une session web avec vérification du propriétaire | branché | `back/core/user/tokens.rs` | auth (non exécutée) |
| `core.user/profile-avatar` | Remplacer et supprimer son avatar en session web et invalider les anciennes URL publiques | branché | `back/core/user/avatars.rs` | auth (non exécutée) |
| `core.user/session-reads` | Lire l’utilisateur courant et le statut d’inscription depuis l’API native | branché | `back/core/user/mod.rs` | auth (non exécutée) |
| `core.user/web-session` | Ouvrir, renouveler et révoquer une session Web dans le parcours Auth synthétique | branché | `back/core/user/login.rs` | auth (non exécutée) |
| `core.websocket/active-llm-invalidation` | Rafraîchir l’activité LLM après commit sous droits courants et sans transmettre son contenu | branché | `back/app/realtime/llm_call.rs` | — |
| `core.websocket/socketio-transport` | Négocier Socket.IO en polling et WebSocket, reprendre les abonnements et relire les droits à la remise | branché | `back/core/websocket.rs` | auth (non exécutée) |
