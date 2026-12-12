# Suivi de la migration Rust

- HEAD : `23290f6f`. Empreinte des entrées locales : `a2ae331bbbb61256c7fab3a04df42ab0644d6303de4365124d4ce9c77a1b50db`.
- Portes du relevé : `inference` **non exécutée**, `dbadmin` **non exécutée**, `work` **non exécutée**, `memory` **non exécutée**, `document` **non exécutée**, `calendar` **non exécutée**, `auth` **non exécutée**, `console-admin` **non exécutée**.
- **24 modules reçus à 100 %** dans le [registre de réception](project/plans/migration-progressive-rust.md). Ces preuves restent liées à leurs instantanés documentés.

Le registre couvre **76 modules déclarés côté Python**, dont **23 reçus à 100 %** et **53 à qualifier**. Réceptions hors liste d’activation **1**.

### Modules reçus, du plus récent au plus ancien dans le registre

`app.agent`, `app.harnesses`, `core.team`, `bridge.sunoapi`, `bridge.elevenlabs`, `bridge.calendar`, `bridge.azure_speech`, `bridge.xai`, `bridge.nvidia`, `bridge.ollama`, `bridge.deepseek`, `bridge.byteplus`, `bridge.fireworks`, `core.websocket` (hors liste), `bridge.together`, `bridge.cohere`, `bridge.mistral`, `bridge.perplexity`, `bridge.groq`, `bridge.models_dev`, `app.onboarding`, `app.webhook`, `bridge.cerebras`, `app.dashboard`.

Le relevé couvre 58 périmètres fonctionnels.
**1105 fichiers Rust / 1599 Python** hors tests, soit **40.9%** des fichiers de code dans ce périmètre.

Le serveur Rust autonome expose **192 contrats**. Le registre en classe 46 comme partiels et 3 comme absents.

## Routage de l’application

Le [relais commun à Nginx et Vite](front/coexist-routes.conf) contient **154 règles** vers Rust. Une règle peut couvrir plusieurs méthodes et chemins. Les autres appels API restent sur Python.
Ce relevé décrit la configuration du dépôt. Il ne vérifie ni le déploiement ni les réponses HTTP.

<details>
<summary>Afficher les règles de routage</summary>

```nginx
~^GET:/api/auth/(me|registration-status)([?].*)?$ rust-backend:8000;
~^GET:/api/auth/users(/[0-9]+)?([?].*)?$ rust-backend:8000;
~^POST:/api/auth/(users|register)([?].*)?$ rust-backend:8000;
~^(PUT|DELETE):/api/auth/(users/[0-9]+|me)([?].*)?$ rust-backend:8000;
~^POST:/api/auth/(login|login-json)([?].*)?$ rust-backend:8000;
~^GET:/api/auth/mfa/status([?].*)?$ rust-backend:8000;
~^POST:/api/auth/mfa/(setup|confirm|disable|recovery-codes)([?].*)?$ rust-backend:8000;
~^(GET|POST):/api/auth/me/tokens([?].*)?$ rust-backend:8000;
~^(PUT|DELETE):/api/auth/me/tokens/[0-9]+([?].*)?$ rust-backend:8000;
~^POST:/api/(auth/(refresh|logout|keep-alive)|authorize/switch-role)([?].*)?$ rust-backend:8000;
~^(POST|DELETE):/api/auth/me/avatar([?].*)?$ rust-backend:8000;
"~^GET:/api/auth/avatars/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
~^GET:/api/auth/me/help-dismissals([?].*)?$ rust-backend:8000;
"~^PUT:/api/auth/me/help-dismissals/[^/?]+([?].*)?$" rust-backend:8000;
~^POST:/api/auth/(users/[0-9]+/invitation|invitations/accept|platform-smtp/test)([?].*)?$ rust-backend:8000;
~^GET:/api/authorize/my-privileges([?].*)?$ rust-backend:8000;
~^GET:/api/authorize/(privileges|privilege-lists|role-options|roles(/[0-9]+)?|users/[0-9]+/assignments|assignments|assignment-user-options)([?].*)?$ rust-backend:8000;
~^POST:/api/authorize/(assignments|roles|privileges|privilege-lists|(roles|privilege-lists)/[0-9]+/privileges)([?].*)?$ rust-backend:8000;
~^PUT:/api/authorize/((roles|privilege-lists)/[0-9]+|assignments/[0-9]+/default)([?].*)?$ rust-backend:8000;
~^DELETE:/api/authorize/((roles|privilege-lists)/[0-9]+(/privileges)?|(privileges|assignments)/[0-9]+)([?].*)?$ rust-backend:8000;
~^GET:/api/harnesses/(pipeline-options|agents/[0-9]+/work-blockers)([?].*)?$ rust-backend:8000;
~^GET:/api/harnesses/(providers|catalog|execution-configurations|agents/[0-9]+)([?].*)?$ rust-backend:8000;
"~^GET:/api/harnesses/catalog/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
~^PUT:/api/harnesses/execution-configurations/(internal|claude_embedded|openai_messages)([?].*)?$ rust-backend:8000;
~^(PUT|DELETE):/api/harnesses/agents/[0-9]+([?].*)?$ rust-backend:8000;
"~^DELETE:/api/harnesses/catalog/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
~^POST:/api/harnesses/catalog(/probe)?([?].*)?$ rust-backend:8000;
"~^PUT:/api/harnesses/catalog/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^GET:/api/documents/folder-collections(/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}))?([?].*)?$" rust-backend:8000;
"~^(GET|PUT):/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/dataset-attachments([?].*)?$" rust-backend:8000;
"~^DELETE:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/dataset-attachments/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^(GET|PUT):/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/process-attachments([?].*)?$" rust-backend:8000;
"~^GET:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/content-revisions/[0-9]+/diff([?].*)?$" rust-backend:8000;
"~^(PUT|DELETE):/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/grants/[0-9]+([?].*)?$" rust-backend:8000;
"~^PATCH:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/attachments/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
~^POST:/api/documents/(library(/keywords)?|icons/resolve)([?].*)?$ rust-backend:8000;
"~^POST:/api/documents/tags([?].*)?$" rust-backend:8000;
"~^PUT:/api/documents/order(/sort)?([?].*)?$" rust-backend:8000;
"~^POST:/api/documents/order/batch([?].*)?$" rust-backend:8000;
"~^(PUT|DELETE):/api/documents/tags/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^PUT:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/(tags|parent)([?].*)?$" rust-backend:8000;
"~^(PUT|DELETE):/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/tags/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
~^POST:/api/documents/tag-icons([?].*)?$ rust-backend:8000;
"~^PUT:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/icon([?].*)?$" rust-backend:8000;
"~^GET:/api/documents/(keywords|folders|owner-options|tags|tag-icons|library/agents)([?].*)?$" rust-backend:8000;
"~^GET:/api/documents/tags/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/sharing([?].*)?$" rust-backend:8000;
"~^GET:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})(/(sharing|source|attachments|summary|content-revisions(/[0-9]+)?|attachments/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/info))?([?].*)?$" rust-backend:8000;
"~^POST:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/export-bundle([?].*)?$" rust-backend:8000;
"~^GET:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/app-permissions([?].*)?$" rust-backend:8000;
"~^PUT:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/app-permissions/[a-z][a-z0-9_-]{0,39}/[a-z][a-z0-9_-]{0,39}([?].*)?$" rust-backend:8000;
"~^POST:/api/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/apps/[a-z][a-z0-9_-]{0,39}/datasets/[a-z][a-z0-9_-]{0,39}([?].*)?$" rust-backend:8000;
~^GET:/api/topics(/(refs|keywords|conversation|document-library))?([?].*)?$ rust-backend:8000;
~^POST:/api/topics([?].*)?$ rust-backend:8000;
"~^(PUT|DELETE):/api/topics/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^POST:/api/topics/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/(split|merge)([?].*)?$" rust-backend:8000;
"~^GET:/api/topics/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})(/(content|memories))?([?].*)?$" rust-backend:8000;
"~^PUT:/api/topics/resources/(document|dataset)/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^PUT:/api/topics/documents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/classification([?].*)?$" rust-backend:8000;
~^POST:/api/topics/documents/classification-batch([?].*)?$ rust-backend:8000;
~^GET:/api/contacts(/(defaults|discovery))?([?].*)?$ rust-backend:8000;
~^POST:/api/contacts([?].*)?$ rust-backend:8000;
"~^(GET|PATCH|DELETE):/api/contacts/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^POST:/api/contacts/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/merge([?].*)?$" rust-backend:8000;
~^GET:/api/(dashboard|onboarding/overview|n8n/settings)([?].*)?$ rust-backend:8000;
~^GET:/api/health(/live)?([?].*)?$ rust-backend:8000;
~^GET:/api/health/ready([?].*)?$ rust-backend:8000/internal/health/coexist/ready;
~^GET:/api/memory/(filter-options|findings|temporal/defaults)([?].*)?$ rust-backend:8000;
~^GET:/api/incidents(/(recent|patterns))?([?].*)?$ rust-backend:8000;
"~^GET:/api/incidents/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^(PATCH|DELETE):/api/incidents/patterns/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
~^DELETE:/api/incidents/cleanup([?].*)?$ rust-backend:8000;
~^POST:/api/n8n/test([?].*)?$ rust-backend:8000;
~^GET:/api/teams(/(humans|human-selection|[0-9]+/humans))?([?].*)?$ rust-backend:8000;
~^POST:/api/teams([?].*)?$ rust-backend:8000;
~^PUT:/api/teams/[0-9]+(/(manager|position|humans/[0-9]+))?([?].*)?$ rust-backend:8000;
~^DELETE:/api/teams/[0-9]+([?].*)?$ rust-backend:8000;
~^PUT:/api/llm-providers/catalog/openai-codex/concurrency([?].*)?$ rust-backend:8000;
~^GET:/api/llm-providers(/[0-9]+)?([?].*)?$ rust-backend:8000;
~^POST:/api/llm-providers([?].*)?$ rust-backend:8000;
~^(PUT|DELETE):/api/llm-providers/[0-9]+([?].*)?$ rust-backend:8000;
~^PUT:/api/llm-providers/catalog/[^/?]+([?].*)?$ rust-backend:8000;
~^GET:/api/llm-providers/catalog/[^/?]+/resources([?].*)?$ rust-backend:8000;
~^POST:/api/llm-providers/fetch-pricing([?].*)?$ rust-backend:8000;
~^GET:/api/(profile|llm)/anthropic/v1/models([?].*)?$ rust-backend:8000;
~^POST:/api/(profile|llm)/anthropic/v1/messages/count_tokens([?].*)?$ rust-backend:8000;
~^GET:/api/llm-providers/[0-9]+/quota([?].*)?$ rust-backend:8000;
"~^GET:/api/llm/openai/inferences/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})(/events)?([?].*)?$" rust-backend:8000;
~^POST:/api/llm/openai/inferences([?].*)?$ rust-backend:8000;
"~^POST:/api/llm/openai/inferences/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/commands([?].*)?$" rust-backend:8000;
~^POST:/api/llm-providers/test([?].*)?$ rust-backend:8000;
~^POST:/api/llm-providers/[0-9]+/models/(pull|delete)([?].*)?$ rust-backend:8000;
~^GET:/api/llm-providers/[0-9]+/(models|resources|transcription-models)([?].*)?$ rust-backend:8000;
~^GET:/api/llm-providers/catalog([?].*)?$ rust-backend:8000;
~^GET:/api/(profile|profile/openai|llm/openai)/models([?].*)?$ rust-backend:8000;
~^POST:/api/profile/decisions([?].*)?$ rust-backend:8000;
~^POST:/api/(profile|llm)/openai/(chat/completions|responses(/compact)?)([?].*)?$ rust-backend:8000;
~^POST:/api/(profile|llm)/anthropic/v1/messages([?].*)?$ rust-backend:8000;
~^GET:/api/llm-providers/llms(/[0-9]+)?([?].*)?$ rust-backend:8000;
~^POST:/api/llm-providers/llms([?].*)?$ rust-backend:8000;
~^(PUT|DELETE):/api/llm-providers/llms/[0-9]+([?].*)?$ rust-backend:8000;
~^GET:/api/llm-profiles(/[0-9]+)?([?].*)?$ rust-backend:8000;
~^POST:/api/llm-profiles([?].*)?$ rust-backend:8000;
~^POST:/api/llm-profiles/[0-9]+/use([?].*)?$ rust-backend:8000;
~^DELETE:/api/llm-profiles/[0-9]+([?].*)?$ rust-backend:8000;
~^DELETE:/api/llm-providers/[0-9]+/oauth([?].*)?$ rust-backend:8000;
~^POST:/api/llm-providers/[0-9]+/oauth/device(/poll)?([?].*)?$ rust-backend:8000;
~^PUT:/api/llm-profiles/([0-9]+|default-fallback)([?].*)?$ rust-backend:8000;
~^(GET|PUT):/api/llm/me/chatgpt([?].*)?$ rust-backend:8000;
~^(GET|PUT):/api/llm/(me|users/[0-9]+)/preferences([?].*)?$ rust-backend:8000;
~^GET:/api/llm/me/(options|native-voices)([?].*)?$ rust-backend:8000;
~^POST:/api/llm/me/(speech|transcription)([?].*)?$ rust-backend:8000;
~^POST:/api/profile/openai/embeddings([?].*)?$ rust-backend:8000;
~^GET:/api/llm-calls(/(running|history|retention/preview))?([?].*)?$ rust-backend:8000;
"~^(GET|DELETE):/api/llm-calls/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^POST:/api/llm-calls/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/stop([?].*)?$" rust-backend:8000;
~^DELETE:/api/llm-calls/cleanup([?].*)?$ rust-backend:8000;
~^GET:/api/llm-budget/(me|managed)([?].*)?$ rust-backend:8000;
~^PUT:/api/llm-budget/policies/[0-9]+([?].*)?$ rust-backend:8000;
~^POST:/api/llm-budget/(requests|grants/[0-9]+)([?].*)?$ rust-backend:8000;
"~^POST:/api/llm-budget/requests/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/review([?].*)?$" rust-backend:8000;
~^GET:/api/evaluation/(config|candidates|work)([?].*)?$ rust-backend:8000;
~^POST:/api/evaluation/work([?].*)?$ rust-backend:8000;
"~^DELETE:/api/evaluation/work/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^GET:/api/evaluation/work/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/diagnoses([?].*)?$" rust-backend:8000;
"~^GET:/api/llm/openai/runs/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/usage([?].*)?$" rust-backend:8000;
~^GET:/api/evaluation/(planner|memory_extraction)/prompt-default([?].*)?$ rust-backend:8000;
~^GET:/api/chat/(identities|viewer-agents|emojis/frequent|agents/[0-9]+/(avatar|profile))([?].*)?$ rust-backend:8000;
~^POST:/api/chat/emojis/usage([?].*)?$ rust-backend:8000;
~^GET:/api/params([?].*)?$ rust-backend:8000;
~^GET:/api/evaluation/(mechanisms|executor-prompts/defaults)([?].*)?$ rust-backend:8000;
~^(GET|POST):/api/evaluation/(dispatcher|work_analysis|planner|topic_classification|memory_extraction|outcome_reflection|goal_tracking|work_executor|conversation_executor|voice_executor)/datasets([?].*)?$ rust-backend:8000;
"~^(PATCH|DELETE):/api/evaluation/(dispatcher|work_analysis|planner|topic_classification|memory_extraction|outcome_reflection|goal_tracking|work_executor|conversation_executor|voice_executor)/datasets/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^PATCH:/api/evaluation/(planner|memory_extraction|topic-classification)/datasets/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/configuration([?].*)?$" rust-backend:8000;
"~^(GET|POST):/api/evaluation/(dispatcher|work_analysis|planner|topic_classification|memory_extraction|outcome_reflection|goal_tracking|work_executor|conversation_executor|voice_executor)/datasets/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/cases([?].*)?$" rust-backend:8000;
"~^POST:/api/evaluation/(dispatcher|work_analysis|planner|topic_classification|memory_extraction|outcome_reflection|goal_tracking|work_executor|conversation_executor|voice_executor)/cases/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/duplicate([?].*)?$" rust-backend:8000;
"~^DELETE:/api/evaluation/(dispatcher|work_analysis|planner|topic_classification|memory_extraction|outcome_reflection|goal_tracking|work_executor|conversation_executor|voice_executor)/cases/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^GET:/api/evaluation/(dispatcher|work_analysis|planner|topic_classification|memory_extraction|outcome_reflection|goal_tracking|work_executor|conversation_executor|voice_executor)/datasets/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/runs([?].*)?$" rust-backend:8000;
"~^(GET|DELETE):/api/evaluation/(dispatcher|work_analysis|planner|topic_classification|memory_extraction|outcome_reflection|goal_tracking|work_executor|conversation_executor|voice_executor)/runs/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})([?].*)?$" rust-backend:8000;
"~^GET:/api/evaluation/(dispatcher|work_analysis|planner|topic_classification|memory_extraction|outcome_reflection|goal_tracking|work_executor|conversation_executor|voice_executor)/runs/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/(judge-repeatability|human-review)([?].*)?$" rust-backend:8000;
"~^POST:/api/evaluation/(dispatcher|work_analysis|planner|topic_classification|memory_extraction|outcome_reflection|goal_tracking|work_executor|conversation_executor|voice_executor)/runs/([0-9a-fA-F]{32}|[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})/(human-review|cancel)([?].*)?$" rust-backend:8000;
~^GET:/api/(agent|janus)/openai/models([?].*)?$ rust-backend:8000;
~^GET:/api/agents([?].*)?$ rust-backend:8000;
~^GET:/api/agents/(drivers|selection|teams/agents|avatar-generation|[0-9]+(/avatar)?)([?].*)?$ rust-backend:8000;
~^PUT:/api/agents/teams/[0-9]+/members/[0-9]+([?].*)?$ rust-backend:8000;
~^(POST|DELETE):/api/agents/[0-9]+/avatar([?].*)?$ rust-backend:8000;
~^POST:/api/agents/[0-9]+/avatar/generate([?].*)?$ rust-backend:8000;
~^GET:/api/agents/(managers|titles|groups)([?].*)?$ rust-backend:8000;
~^POST:/api/agents([?].*)?$ rust-backend:8000;
~^(PUT|DELETE):/api/agents/[0-9]+([?].*)?$ rust-backend:8000;
~^POST:/api/agents/(titles|groups)([?].*)?$ rust-backend:8000;
~^(GET|PUT|DELETE):/api/agents/(titles|groups)/[0-9]+([?].*)?$ rust-backend:8000;
~^(GET|POST):/api/agents/[0-9]+/mcp-tokens([?].*)?$ rust-backend:8000;
~^(PUT|DELETE):/api/agents/[0-9]+/mcp-tokens/[0-9]+([?].*)?$ rust-backend:8000;
~^POST:/api/project/[a-z_]+([?].*)?$ rust-backend:8000;
```

</details>

## Inventaire par module

Branché et vérifié portent sur les contrats recensés. « N/D » signifie que le périmètre fonctionnel n’est pas encore recensé.
La réception consignée et les vérifications rejouées sur l’empreinte du relevé sont indépendantes.
Les déclarations Rust sont incluses dans les fichiers Rust. Les tests intégrés à un fichier de production ne sont pas des fichiers séparés.
Les scénarios et utilitaires du banc Rust sont comptés dans Tests Rust, même s’ils sont écrits en shell ou en Python.

| Module | Déclaré Python | Fichiers Rust/Py | Part Rust | Décl. Rust | Tests Rust/Py | SQL Rust | Branché | Vérifié au relevé | Réception consignée |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `app.agent` | oui | 31/75 | 29.2% | 3 | 11/45 | 2 | 10/10 (100.0%) | 0/10 (0.0%) | 100 % |
| `app.audio` | oui | 4/10 | 28.6% | 2 | 1/3 | 0 | 0/1 (0.0%) | 0/1 (0.0%) | — |
| `app.browser` | oui | 2/11 | 15.4% | 2 | 0/5 | 0 | N/D | N/D | — |
| `app.calendar` | oui | 19/25 | 43.2% | 3 | 1/13 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.chat` | oui | 33/20 | 62.3% | 3 | 31/14 | 5 | 6/8 (75.0%) | 0/8 (0.0%) | — |
| `app.code` | oui | 6/11 | 35.3% | 3 | 1/1 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.connection` | oui | 17/23 | 42.5% | 3 | 3/9 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.console` | oui | 17/21 | 44.7% | 3 | 6/8 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.contact` | oui | 27/17 | 61.4% | 3 | 7/9 | 1 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.conversation` | oui | 45/42 | 51.7% | 3 | 32/23 | 1 | 2/4 (50.0%) | 0/4 (0.0%) | — |
| `app.dashboard` | oui | 5/5 | 50.0% | 2 | 1/2 | 1 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `app.dataset` | oui | 7/30 | 18.9% | 2 | 0/10 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.dispatch` | — | 3/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `app.document` | oui | 68/128 | 34.7% | 3 | 26/40 | 26 | 25/27 (92.6%) | 0/27 (0.0%) | — |
| `app.documentation` | oui | 8/8 | 50.0% | 2 | 3/1 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.dream` | oui | 4/45 | 8.2% | 3 | 0/16 | 1 | N/D | N/D | — |
| `app.file_share` | oui | 20/57 | 26.0% | 3 | 2/26 | 7 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.goal` | oui | 20/29 | 40.8% | 3 | 8/17 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.harness` | oui | 11/30 | 26.8% | 2 | 2/24 | 0 | 4/5 (80.0%) | 0/5 (0.0%) | — |
| `app.harnesses` | oui | 12/17 | 41.4% | 3 | 1/10 | 1 | 3/3 (100.0%) | 0/3 (0.0%) | 100 % |
| `app.image` | oui | 7/9 | 43.8% | 1 | 3/3 | 0 | 0/1 (0.0%) | 0/1 (0.0%) | — |
| `app.incident` | oui | 11/11 | 50.0% | 3 | 4/5 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.lab` | oui | 20/60 | 25.0% | 3 | 2/19 | 3 | 5/6 (83.3%) | 0/6 (0.0%) | — |
| `app.llm` | oui | 111/115 | 49.1% | 3 | 43/30 | 12 | 13/14 (92.9%) | 0/14 (0.0%) | — |
| `app.mcp` | oui | 24/10 | 70.6% | 3 | 21/2 | 0 | 5/6 (83.3%) | 0/6 (0.0%) | — |
| `app.memory` | oui | 36/81 | 30.8% | 3 | 27/60 | 30 | 16/19 (84.2%) | 0/19 (0.0%) | — |
| `app.messenger` | oui | 26/44 | 37.1% | 3 | 4/25 | 4 | 1/3 (33.3%) | 0/3 (0.0%) | — |
| `app.multimedia` | oui | 13/15 | 46.4% | 3 | 1/4 | 0 | 1/3 (33.3%) | 0/3 (0.0%) | — |
| `app.onboarding` | oui | 3/5 | 37.5% | 1 | 1/2 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `app.plugin` | oui | 10/12 | 45.5% | 3 | 2/2 | 0 | 1/3 (33.3%) | 0/3 (0.0%) | — |
| `app.process` | oui | 39/84 | 31.7% | 3 | 5/72 | 2 | 9/11 (81.8%) | 0/11 (0.0%) | — |
| `app.project` | oui | 11/6 | 64.7% | 3 | 1/1 | 5 | N/D | N/D | — |
| `app.realtime` | — | 2/0 | 100.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `app.services` | oui | 67/81 | 45.3% | 3 | 16/38 | 8 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `app.share` | oui | 3/8 | 27.3% | 2 | 0/5 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `app.skill` | oui | 22/22 | 50.0% | 3 | 2/12 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.topic` | oui | 10/17 | 37.0% | 3 | 2/8 | 3 | 4/6 (66.7%) | 0/6 (0.0%) | — |
| `app.util` | — | 0/2 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `app.voice` | oui | 13/28 | 31.7% | 3 | 6/12 | 5 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `app.webhook` | oui | 1/7 | 12.5% | 1 | 0/2 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `app.work` | oui | 72/50 | 59.0% | 3 | 25/32 | 5 | 7/9 (77.8%) | 0/9 (0.0%) | — |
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
| `bridge.mail` | oui | 9/23 | 28.1% | 3 | 3/15 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `bridge.mammouth` | oui | 1/6 | 14.3% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.matrix` | oui | 1/9 | 10.0% | 1 | 0/4 | 0 | N/D | N/D | — |
| `bridge.mistral` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.models_dev` | oui | 2/2 | 50.0% | 1 | 0/0 | 0 | 2/2 (100.0%) | 0/2 (0.0%) | 100 % |
| `bridge.n8n` | oui | 4/8 | 33.3% | 1 | 1/3 | 0 | 2/3 (66.7%) | 0/3 (0.0%) | — |
| `bridge.nextcloud` | oui | 2/10 | 16.7% | 1 | 0/8 | 0 | N/D | N/D | — |
| `bridge.nvidia` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.ollama` | oui | 1/2 | 33.3% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.one_bot` | oui | 1/4 | 20.0% | 1 | 0/5 | 0 | N/D | N/D | — |
| `bridge.openai_messages` | — | 4/0 | 100.0% | 1 | 0/0 | 0 | N/D | N/D | — |
| `bridge.openai` | oui | 7/14 | 33.3% | 2 | 1/7 | 0 | N/D | N/D | — |
| `bridge.openrouter` | oui | 4/8 | 33.3% | 1 | 1/0 | 0 | N/D | N/D | — |
| `bridge.perplexity` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.samba` | oui | 1/4 | 20.0% | 1 | 0/2 | 0 | N/D | N/D | — |
| `bridge.sunoapi` | oui | 2/3 | 40.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.telegram` | oui | 7/6 | 53.8% | 1 | 2/2 | 0 | N/D | N/D | — |
| `bridge.together` | oui | 1/1 | 50.0% | 1 | 0/0 | 0 | N/D | N/D | 100 % |
| `bridge.whatsapp` | oui | 2/6 | 25.0% | 1 | 0/4 | 0 | N/D | N/D | — |
| `bridge.xai` | oui | 1/3 | 25.0% | 1 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |
| `bridge.youtube` | — | 0/2 | 0.0% | 0 | 0/2 | 0 | N/D | N/D | — |
| `core.api` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.authorize` | oui | 7/27 | 20.6% | 3 | 2/19 | 0 | 3/4 (75.0%) | 0/4 (0.0%) | — |
| `core.backup` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.database` | — | 1/9 | 10.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.dbadmin` | oui | 91/7 | 92.9% | 5 | 91/4 | 27 | 7/9 (77.8%) | 0/9 (0.0%) | — |
| `core.document` | — | 0/13 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.editorial` | — | 8/0 | 100.0% | 1 | 1/0 | 0 | N/D | N/D | — |
| `core.failure_journal` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.health` | — | 3/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `core.http` | — | 3/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `core.i18n` | — | 0/3 | 0.0% | 0 | 0/2 | 0 | N/D | N/D | — |
| `core.logging` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.observability` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.outbound_https` | — | 1/0 | 100.0% | 0 | 1/0 | 0 | N/D | N/D | — |
| `core.params` | oui | 7/17 | 29.2% | 3 | 2/6 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `core.preview` | — | 0/8 | 0.0% | 0 | 0/6 | 0 | N/D | N/D | — |
| `core.rate_limit` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.runtime` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | 1/2 (50.0%) | 0/2 (0.0%) | — |
| `core.scheduling` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.secrets` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.server_mode` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.settings` | — | 1/1 | 50.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.storage` | oui | 8/13 | 38.1% | 2 | 3/5 | 0 | N/D | N/D | — |
| `core.team` | oui | 5/6 | 45.5% | 3 | 1/1 | 0 | 3/3 (100.0%) | 0/3 (0.0%) | 100 % |
| `core.tests` | — | 0/0 | — | 0 | 0/19 | 0 | N/D | N/D | — |
| `core.update_diagnostics` | — | 0/1 | 0.0% | 0 | 0/0 | 0 | N/D | N/D | — |
| `core.user` | oui | 15/23 | 39.5% | 3 | 11/13 | 0 | 8/9 (88.9%) | 0/9 (0.0%) | — |
| `core.util` | — | 0/25 | 0.0% | 0 | 0/9 | 0 | N/D | N/D | — |
| `core.websocket` | — | 1/1 | 50.0% | 0 | 2/0 | 0 | 2/2 (100.0%) | 0/2 (0.0%) | 100 % |

## Contrats et preuves

| Périmètre | Contrat observable | État | Indice dans le candidat | Porte |
|---|---|---|---|---|
| `app.agent/administration` | Administrer les profils et consulter les pilotes selon les droits et les capacités déclarées | branché | `back-rust/src/app/agent/preparation.rs` | auth (non exécutée) |
| `app.agent/atomic-creation` | Créer l’agent et ses dépendances propriétaires dans une seule transaction après contrôle des droits | branché | `back-rust/src/app/agent/creation.rs` | auth (non exécutée) |
| `app.agent/directory-tools` | Lire l’annuaire natif depuis les outils branchés du candidat | branché | `back-rust/src/app/agent/directory.rs` | — |
| `app.agent/dispatch-and-plan` | Qualifier les décisions de routage et les plans sur tous les parcours de la référence Python | branché | `back-rust/src/app/dispatch.rs` | — |
| `app.agent/editing-and-archive` | Modifier et archiver un agent avec droits actuels, protections de code et projections atomiques Document/Skills | branché | `back-rust/src/app/agent/edit.rs` | auth (non exécutée) |
| `app.agent/generated-avatar` | Générer le portrait sous autorisation, journaliser le coût et préserver les modifications concurrentes | branché | `back-rust/src/app/agent/avatar/generation.rs` | auth (non exécutée) |
| `app.agent/management-reads` | Lister et consulter les agents et leurs avatars depuis les routes d’administration natives | branché | `back-rust/src/app/agent/management_read.rs` | auth (non exécutée) |
| `app.agent/manual-avatar` | Déposer, relire et retirer l’avatar d’un agent avec droits revérifiés et conservation de sa révision | branché | `back-rust/src/app/agent/avatar.rs` | auth (non exécutée) |
| `app.agent/shared-catalogues` | Modifier fonctions et groupes sous droits globaux, conserver audit et profils des anciens membres | branché | `back-rust/src/app/agent/preparation/catalogue.rs` | auth (non exécutée) |
| `app.agent/team-memberships` | Lister les agents et gérer leur appartenance aux équipes avec droits courants, audit et projection Document | branché | `back-rust/src/app/agent/team_membership.rs` | auth (non exécutée) |
| `app.audio/file-transcription` | Matérialiser une ressource autorisée, la normaliser, transcrire et livrer verbatim et synthèse via MCP | partiel/non branché | `back-rust/src/app/audio/transcription.rs` | — |
| `app.calendar/agent-and-provider-parity` | Retrouver MCP, projections Memory, délégations et intégrations distantes de référence | partiel/non branché | `back-rust/src/app/calendar/provider_codec.rs` | — |
| `app.calendar/events-and-feeds` | Lire et modifier les événements et calendriers depuis les routes natives | branché | `back-rust/src/app/calendar/router.rs` | — |
| `app.calendar/scheduled-process` | Admettre une seule fois le processus d’un rappel et refuser le démarrage après révocation | branché | `back-rust/src/app/calendar/dispatch.rs` | calendar (non exécutée) |
| `app.calendar/sync-concurrency` | Synchroniser sans écraser les révisions en attente et refuser les baux périmés | branché | `back-rust/src/app/calendar/sync.rs` | calendar (non exécutée) |
| `app.chat/deep-controls` | Accéder au mode @deep et à ses commandes natives dans une salle | branché | `back-rust/src/app/chat/deep_router.rs` | — |
| `app.chat/drafts-and-other-media` | Conserver brouillons, autres médias, voix et pièces jointes au-delà du pilote | partiel/non branché | `back-rust/src/app/chat/message_router.rs` | — |
| `app.chat/external-deep` | Attendre la fin du flux externe et recontrôler le salon avant de remettre une seule réponse | branché | `back-rust/src/app/chat/message_router.rs` | — |
| `app.chat/images` | Envoyer un PNG/JPEG publié et vérifier contenu, usage et refus d’accès du corpus | branché | `back-rust/src/app/chat/message_router.rs` | inference (non exécutée) |
| `app.chat/profile-and-emojis` | Consulter les agents et leurs profils autorisés, les identités liées et les émojis fréquents du compte | branché | `back-rust/src/app/chat/recipients_router.rs` | — |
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
| `app.contact/directory-reads` | Lire la liste, une fiche, les valeurs par défaut et la découverte du carnet privé par le relais commun à Nginx et Vite | branché | `back-rust/src/app/contact/router.rs` | — |
| `app.contact/managed-contacts` | Créer, consulter et fusionner des contacts privés puis retirer les données gérées et les fichiers associés | branché | `back-rust/src/app/contact/router.rs` | — |
| `app.contact/native-forget-with-storage-recovery` | Oublier un contact sous droits actifs dans le serveur natif équipé des deux volumes, reprendre les nettoyages et actualiser les vues Mémoire autorisées | branché | `back-rust/src/app/contact/forget_http.rs` | — |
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
| `app.document/editor-sharing-and-attachment-reads` | Consulter les droits et les pièces jointes Texte et Données à partir des droits vivants du document ou du dossier | branché | `back-rust/src/app/document/mod.rs` | document (non exécutée) |
| `app.document/format-data-migration` | Appliquer la migration des formats enregistrée dans le candidat | branché | `back-rust/src/app/document/format_migration.rs` | — |
| `app.document/formats-mcp-and-effects` | Conserver import, conversions, pièces jointes, automatismes, applications et outils MCP | partiel/non branché | `back-rust/src/app/document/mod.rs` | — |
| `app.document/global-access` | Enregistrer le niveau d’accès global versionné, propager et révoquer les droits sans écraser les droits directs ni le contenu | branché | `back-rust/src/app/document/sharing_level.rs` | document (non exécutée) |
| `app.document/library-agent-facets` | Lire les mots-clés et dossiers logiques visibles par un agent autorisé | branché | `back-rust/src/app/document/library_facets.rs` | document (non exécutée) |
| `app.document/library-keywords-batch` | Remplacer ou supprimer en lot les mots-clés sous les droits vivants, avec rollback et sans modifier les sources | branché | `back-rust/src/app/document/library_keywords.rs` | document (non exécutée) |
| `app.document/logical-folder-relocation` | Déplacer un document dans un dossier logique en vérifiant droits et versions, sans changer le contenu ni son classement privé | branché | `back-rust/src/app/document/logical_folder.rs` | document (non exécutée) |
| `app.document/managed-agent-collaborator-grant` | Ajouter ou modifier le droit direct d’un agent géré dans l’éditeur sans toucher aux autres destinataires ni au contenu | branché | `back-rust/src/app/document/sharing_level.rs` | document (non exécutée) |
| `app.document/managed-agent-collaborator-revocation` | Retirer le droit direct d’un agent géré sous contrôle de version, préserver l’héritage et accepter un retrait répété sans modifier le document | branché | `back-rust/src/app/document/sharing_level.rs` | document (non exécutée) |
| `app.document/manual-editorial-summary` | Enregistrer et rouvrir le résumé manuel, vérifier le profil, les droits et la version sans réviser la source | branché | `back-rust/src/app/document/summary_http/manual.rs` | document (non exécutée) |
| `app.document/native-data-autosave` | Sauvegarder un Document Données par le routeur commun avec contrôle de version et publier sa révision | branché | `back-rust/src/app/document/data_lifecycle.rs` | — |
| `app.document/native-data-restore` | Restaurer une révision scellée d’un Document Données sans écraser historique, métadonnées et droits | branché | `back-rust/src/app/document/data_lifecycle.rs` | — |
| `app.document/native-library-metadata` | Parcourir les branches Agent et la bibliothèque paginée en projetant les métadonnées et les droits en vigueur | branché | `back-rust/src/app/document/mod.rs` | — |
| `app.document/ownership-batch-transfer` | Transférer jusqu’à 5000 documents sans écriture partielle, contrôler toutes les versions et projeter les droits depuis l’état final du lot | branché | `back-rust/src/app/document/ownership/batch.rs` | document (non exécutée) |
| `app.document/ownership-transfer` | Transférer un document à un utilisateur ou un agent autorisé, préserver le droit de l’éditeur et recalculer les droits hérités sans déplacer sa source | branché | `back-rust/src/app/document/ownership.rs` | document (non exécutée) |
| `app.document/personal-library-alphabetical-sort` | Trier les enfants directs en conservant les dossiers en tête, la normalisation Unicode et l’isolation des classements personnels | branché | `back-rust/src/app/document/classification/sort_order.rs` | document (non exécutée) |
| `app.document/personal-library-batch-order` | Déplacer et trier un lot dans la bibliothèque personnelle en conservant l’ordre de sélection, avec validation atomique et réconciliation des droits hérités | branché | `back-rust/src/app/document/classification/batch_order.rs` | document (non exécutée) |
| `app.document/personal-library-manual-order` | Glisser un dossier ou un document autour d’une ancre sans casser l’ordre des éléments filtrés, le classement privé ou l’héritage des droits | branché | `back-rust/src/app/document/classification/order.rs` | document (non exécutée) |
| `app.document/personal-library-organization` | Gérer les dossiers, les sous-documents, les affectations et les icônes de la bibliothèque privée sans perdre le contenu | branché | `back-rust/src/app/document/classification/folders.rs` | document (non exécutée) |
| `app.document/personal-library-placement` | Lire les dossiers personnels, classer à la racine ou en dossier et recalculer les droits hérités sans modifier le contenu | branché | `back-rust/src/app/document/classification.rs` | document (non exécutée) |
| `app.document/read-existing-source` | Lire un document existant, ses révisions scellées et la source avec droits directs, hérités et révocation | branché | `back-rust/src/app/document/source.rs` | document (non exécutée) |
| `app.document/sharing-level-replacement` | Remplacer le partage direct sous contrôle de version, réconcilier les droits hérités et appliquer les révocations sans modifier le contenu | branché | `back-rust/src/app/document/sharing_level.rs` | document (non exécutée) |
| `app.document/sharing-personal-folder` | Partager un dossier personnel sous contrôle de version et propager ou révoquer ses droits sans republier les documents reçus | branché | `back-rust/src/app/document/classification/folder_sharing.rs` | document (non exécutée) |
| `app.document/sharing-single-grant` | Modifier ou retirer le droit direct d’un utilisateur, d’un agent ou d’une équipe sans changer les autres droits ni le niveau de partage | branché | `back-rust/src/app/document/sharing_level.rs` | document (non exécutée) |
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
| `app.harness/durable-resume` | Relancer les tours en cours avec checkpoints compatibles, reçus et autorisations préservés | branché | `back-rust/src/app/harness/checkpoint.rs` | — |
| `app.harness/embedded-claude` | Exécuter un tour natif borné avec le CLI Claude embarqué | branché | `back-rust/src/bridge/claude_agent/execution.rs` | — |
| `app.harness/external-text` | Recevoir la réponse externe de Work et de Chat Deep via le flux commun, sans facturation locale fictive | branché | `back-rust/src/bridge/openai_messages/mod.rs` | work (non exécutée) |
| `app.harness/inference-contract` | Exposer le contrat d’appel, de streaming et de résultat aux consommateurs natifs | branché | `back-rust/src/app/harness/inference.rs` | inference (non exécutée) |
| `app.harness/tool-and-approval-parity` | Exécuter tous les outils montés avec accord, annulation et refus sans effet double | partiel/non branché | `back-rust/src/bridge/claude_agent/mod.rs` | — |
| `app.harnesses/configuration-parity` | Retrouver les parcours de sélection des harnais externes et de réglage d’exécution | branché | `back-rust/src/app/harnesses/configuration.rs` | — |
| `app.harnesses/execution-configuration` | Lire les options et enregistrer les configurations d’exécution natives | branché | `back-rust/src/app/harnesses/router.rs` | — |
| `app.harnesses/external-endpoints` | Découvrir les modèles, enregistrer une cible externe et contrôler les changements d’affectation des agents | branché | `back-rust/src/app/harnesses/router/endpoints.rs` | — |
| `app.image/pdf-page-managed-conversion` | Convertir une page PDF autorisée en PNG durable avec reçu, cote et reprise, puis rendre accessible via le service d’agent | partiel/non branché | `back-rust/src/app/image/pdf.rs` | — |
| `app.incident/automatic-capture` | Capturer et classer les erreurs sous quotas sans modifier le résultat métier | partiel/non branché | `back-rust/src/app/incident/mod.rs` | — |
| `app.incident/deep-terminal-capture` | Journaliser un échec Deep terminal une seule fois sans exposer de secrets ni changer le résultat | branché | `back-rust/src/app/conversation/execution.rs` | — |
| `app.incident/journal-and-review` | Lire, annoter et purger le journal en séparant les droits de consultation et d’effacement | branché | `back-rust/src/app/incident/router.rs` | — |
| `app.lab/evaluation-datasets` | Consulter les configurations et les cas, dupliquer un cas, archiver sans perdre les exécutions et limiter chaque opération au mécanisme autorisé | branché | `back-rust/src/app/lab/datasets.rs` | auth (non exécutée) |
| `app.lab/experiment-lifecycle` | Retrouver configuration, exécution, comparaison et révision des expériences | partiel/non branché | `back-rust/src/app/lab/repeatability.rs` | — |
| `app.lab/human-review` | Enregistrer la note humaine avant révélation du juge et calculer la calibration sur les seuls avis du lecteur | branché | `back-rust/src/app/lab/datasets/reviews.rs` | auth (non exécutée) |
| `app.lab/repeatability-read` | Lire les preuves historiques de répétabilité avec autorisation courante | branché | `back-rust/src/app/lab/routes.rs` | — |
| `app.lab/run-history` | Consulter les résultats et les campagnes, demander une annulation sans modifier les états terminaux et archiver les exécutions terminées | branché | `back-rust/src/app/lab/datasets/runs.rs` | — |
| `app.lab/work-selection` | Inscrire une référence au travail et consulter ses diagnostics sous les droits actuels sans copier son contenu | branché | `back-rust/src/app/lab/work.rs` | auth (non exécutée) |
| `app.llm/account-budgets` | Consulter les dépenses, configurer les plafonds et accorder les crédits une seule fois sous contrôle du responsable actuel | branché | `back-rust/src/app/llm/budget_router.rs` | auth (non exécutée) |
| `app.llm/call-supervision` | Consulter les traces autorisées et les coûts, demander l’arrêt et archiver les traces terminées en mode natif | branché | `back-rust/src/app/llm/call_router/control.rs` | auth (non exécutée) |
| `app.llm/chatgpt-capacity` | Préserver les connexions personnelles et appliquer un plafond global aux appels ChatGPT | branché | `back-rust/src/app/llm/provider_capacity.rs` | auth (non exécutée) |
| `app.llm/decision-profile` | Appeler un profil décisionnel, contrôler le journal et vérifier le repli du corpus | branché | `back-rust/src/app/llm/decision_router.rs` | inference (non exécutée) |
| `app.llm/durable-control` | Exercer commandes, événements et annulation via le journal et le worker natifs | branché | `back-rust/src/app/llm/worker.rs` | — |
| `app.llm/embedding-profile` | Appeler les profils d’embedding OpenAI-compatible et Ollama du corpus | branché | `back-rust/src/app/llm/embedding_router.rs` | inference (non exécutée) |
| `app.llm/external-chat-provider-selection` | Emprunter le transport Chat des comptes à clé du proxy historique et conserver le routage Codex dédié | branché | `back-rust/src/app/llm/chat_proxy.rs` | — |
| `app.llm/external-chat-text` | Servir le texte OpenAI-compatible et son usage, y compris le budget et la terminaison par limite de tokens | branché | `back-rust/src/app/llm/chat_proxy.rs` | — |
| `app.llm/personal-options` | Choisir le profil et les voix depuis le compte ou sous privilège de gestion | branché | `back-rust/src/app/llm/personal_preferences.rs` | — |
| `app.llm/provider-full-surface` | Couvrir tout le catalogue dev, notamment permissions, budgets, coûts et usages des consommateurs hors pilote | partiel/non branché | `back-rust/src/app/llm/profile_selection.rs` | — |
| `app.llm/run-usage` | Contrôler le périmètre du jeton sur tous les appels d’une exécution, y compris les archives | branché | `back-rust/src/app/llm/run_usage.rs` | auth (non exécutée) |
| `app.llm/running-call-journal` | Lire les appels en cours du journal pour l’activité en direct sous droits et périmètre actuels | branché | `back-rust/src/app/llm/call_router.rs` | — |
| `app.llm/structured-stream` | Valider, corriger ou rejeter une sortie structurée en respectant le plafond d’appels du corpus | branché | `back-rust/src/app/llm/inference_router.rs` | inference (non exécutée) |
| `app.llm/text-stream` | Streamer une inférence texte jusqu’au résultat avec les fournisseurs synthétiques du corpus | branché | `back-rust/src/app/llm/rig.rs` | inference (non exécutée) |
| `app.mcp/browser-credentials` | Créer, masquer et révoquer les jetons des agents administrés depuis une session web en excluant les jetons internes | branché | `back-rust/src/app/mcp/tokens.rs` | auth (non exécutée) |
| `app.mcp/documentation-file-read` | Lire la source d’un résultat documentaire par son URI sous les permis vivants de Catalogue et File Share | branché | `back-rust/src/app/mcp/transport.rs` | — |
| `app.mcp/local-documentation-lexical` | Découvrir et lire le catalogue et les résultats lexicaux du corpus local avec les politiques du même compte actif | branché | `back-rust/src/app/mcp/transport.rs` | — |
| `app.mcp/native-scoped-team-read` | Découvrir et appeler team_list avec un jeton de l’agent et les droits courants du service | branché | `back-rust/src/app/mcp/transport.rs` | — |
| `app.mcp/reference-tools-and-approvals` | Rétablir les outils natifs, ressources, sessions et accords différés autorisés derrière le transport de référence | partiel/non branché | `back-rust/src/app/mcp/principal.rs` | — |
| `app.mcp/scoped-contacts-read` | Consulter les contacts sous la politique Service et le périmètre actuel du carnet, sans réutiliser un droit révoqué | branché | `back-rust/src/app/mcp/tools.rs` | — |
| `app.memory/exact-owned-reference` | Lire une référence locale exacte par l’API native, sous les droits actuels de l’agent | branché | `back-rust/src/app/memory/router.rs` | — |
| `app.memory/index-and-projections` | Maintenir index, classement, projections et données existantes | partiel/non branché | `back-rust/src/app/memory/models.rs` | — |
| `app.memory/library-and-tools` | Servir la bibliothèque, le graphe, l’agenda et les outils MCP de Memory | absent | — | — |
| `app.memory/library-calendar-window` | Sélectionner la première occurrence locale dans une plage avant le comptage et la pagination de la bibliothèque | branché | `back-rust/src/app/memory/browse/calendar_match.rs` | memory (non exécutée) |
| `app.memory/library-chat-document-evidence` | Vérifier la délégation Document, la version de l’analyse LLM et la pièce jointe au message Chat d’origine | branché | `back-rust/src/app/dream/source_admission.sql` | memory (non exécutée) |
| `app.memory/library-chat-media-sources` | Vérifier la pièce jointe Chat publiée et la liaison des alias de fichiers sous les droits actuels de l’agent | branché | `back-rust/src/app/messenger/agent_chat_attachment.sql` | memory (non exécutée) |
| `app.memory/library-chronology` | Retrouver les souvenirs datés dans une période explicite ou relative en contrôlant les sources avant pagination | branché | `back-rust/src/app/memory/browse/chronology.rs` | memory (non exécutée) |
| `app.memory/library-console-catalogue` | Vérifier la liaison Console et les métadonnées des fichiers indexés avant de restituer les résultats de la bibliothèque | branché | `back-rust/src/app/file_share/catalogue_probe.rs` | memory (non exécutée) |
| `app.memory/library-conversation-evidence` | Admettre les preuves écrites et transcrites avec le message, la pièce jointe et les droits actuels de l’agent | branché | `back-rust/src/app/dream/source_admission.rs` | memory (non exécutée) |
| `app.memory/library-filter-options` | Lister les filtres Sujet et Contact avec les droits documentaires vivants de l’agent sélectionné | branché | `back-rust/src/app/memory/library_state/filter_options.sql` | memory (non exécutée) |
| `app.memory/library-findings-and-defaults` | Lire les constats et les paramètres calendaires sous les droits actuels | branché | `back-rust/src/app/memory/library_state.rs` | memory (non exécutée) |
| `app.memory/library-hybrid` | Classer les souvenirs personnels par recherche hybride globale, revérifier les droits après le calcul vectoriel et signaler le repli lexical | branché | `back-rust/src/app/memory/browse/hybrid.rs` | memory (non exécutée) |
| `app.memory/library-lexical` | Retrouver des souvenirs par mots, identifiant ou référence sous les droits courants et restituer un extrait centré sur les termes | branché | `back-rust/src/app/memory/browse/lexical.rs` | memory (non exécutée) |
| `app.memory/library-media-analysis-sources` | Vérifier les sources natives couvertes et les empreintes Console avant de restituer une analyse média | branché | `back-rust/src/app/file_share/media_admission.rs` | memory (non exécutée) |
| `app.memory/library-point-browse` | Paginer la bibliothèque sans texte avec l’union calendaire ponctuelle et les droits des sources natives | branché | `back-rust/src/app/memory/browse.rs` | memory (non exécutée) |
| `app.memory/mutations-and-revisions` | Créer, modifier et relire les souvenirs et leurs révisions persistées sous les droits courants | branché | `back-rust/src/app/memory/item_router.rs` | — |
| `app.memory/note-deduplication` | Décider du rattachement à une note personnelle existante avec revalidation avant appel et avant écriture | branché | `back-rust/src/app/memory/deduplication.rs` | memory (non exécutée) |
| `app.memory/owned-recall` | Exercer le rappel classé général avec isolation par agent et droits vivants sur les sources | partiel/non branché | `back-rust/src/app/memory/recall.rs` | — |
| `app.memory/semantic-indexing` | Indexer dans le serveur autonome les notes personnelles et les projections admises de Sujets, Contacts et Documents avec contrôle des versions | branché | `back-rust/src/app/memory/indexing.rs` | memory (non exécutée) |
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
| `bridge.azure_speech/regional-and-public-speech` | Découvrir les voix régionales et publiques et produire le flux audio avec les réglages SSML de la voix personnelle | branché | `back-rust/src/bridge/azure_speech/mod.rs` | — |
| `bridge.byteplus/seedance-video` | Lister les modèles vidéo, contrôler les images et interroger la génération authentifiée avec son identifiant opaque | branché | `back-rust/src/bridge/byteplus/generation.rs` | — |
| `bridge.calendar/remote-events` | Synchroniser les événements iCalendar, CalDAV, Google et Microsoft et contrôler les révisions après écriture | branché | `back-rust/src/bridge/calendar/mod.rs` | calendar (non exécutée) |
| `bridge.cerebras/native-chat-policy` | Résoudre le profil Cerebras et conserver ses règles de requête et de streaming sur Rig Core | branché | `back-rust/src/bridge/cerebras/mod.rs` | — |
| `bridge.deepseek/chat-responses-and-balance` | Découvrir les modèles, lire les soldes et respecter les règles de raisonnement et d’outils sur les deux protocoles | branché | `back-rust/src/bridge/deepseek/mod.rs` | — |
| `bridge.elevenlabs/audio-and-realtime` | Découvrir les voix et transporter transcription, synthèse, composition et flux audio | branché | `back-rust/src/bridge/elevenlabs/mod.rs` | — |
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
| `bridge.nvidia/chat-and-responses` | Appliquer les options de raisonnement, de génération et de reprise d’outil aux deux protocoles | branché | `back-rust/src/bridge/nvidia/mod.rs` | — |
| `bridge.ollama/local-models-and-inference` | Administrer les modèles et servir Chat et les embeddings avec une clé facultative | branché | `back-rust/src/bridge/ollama/mod.rs` | — |
| `bridge.perplexity/provider-discovery-and-protocol-policy` | Préserver le profil, le chemin, les options Chat et Responses et les conditions du repli journalisé | branché | `back-rust/src/bridge/perplexity/mod.rs` | — |
| `bridge.sunoapi/music-sounds-and-credits` | Lister les modèles, consulter les crédits et suivre la génération sans renouveler la soumission | branché | `back-rust/src/bridge/sunoapi/generation.rs` | — |
| `bridge.xai/chat-responses-and-compaction` | Adapter les paramètres à la famille Grok et préserver le raisonnement chiffré pendant la reprise et le compactage | branché | `back-rust/src/bridge/xai/mod.rs` | — |
| `core.authorize/all-authority-boundaries` | Rejouer les refus, révocations et garanties RBAC de tous les consommateurs de référence | partiel/non branché | `back-rust/src/core/authorize/catalogue_admin.rs` | — |
| `core.authorize/current-grants` | Restituer les privilèges du rôle actif tant que son affectation reste valide | branché | `back-rust/src/core/authorize/mod.rs` | auth (non exécutée) |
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
| `core.team/all-team-management` | Retrouver les parcours complets d’administration et de délégation d’équipe | branché | `back-rust/src/core/team/user_memberships.rs` | auth (non exécutée) |
| `core.team/human-team-administration` | Créer, modifier et ordonner les équipes et leurs responsables humains, avec projection des droits Document | branché | `back-rust/src/core/team/user_memberships.rs` | auth (non exécutée) |
| `core.team/user-memberships` | Lire et modifier les appartenances depuis les routes natives de compte | branché | `back-rust/src/core/team/user_memberships.rs` | auth (non exécutée) |
| `core.user/account-recovery-and-mfa` | Rejouer toutes les variantes de récupération, invitation et MFA de Python | partiel/non branché | `back-rust/src/core/user/mfa.rs` | — |
| `core.user/admin-and-tokens` | Administrer les comptes et les tokens depuis les routes natives | branché | `back-rust/src/core/user/accounts.rs` | — |
| `core.user/directory` | Filtrer et paginer les comptes, limiter les affectations et les équipes aux lecteurs habilités | branché | `back-rust/src/core/user/accounts.rs` | auth (non exécutée) |
| `core.user/help-dismissals` | Mémoriser les aides masquées par compte, sans doublons, uniquement depuis une session web | branché | `back-rust/src/core/user/accounts.rs` | auth (non exécutée) |
| `core.user/mfa-lifecycle` | Activer et désactiver la double authentification, renouveler les codes de secours et révoquer les sessions concurrentes | branché | `back-rust/src/core/user/mfa.rs` | auth (non exécutée) |
| `core.user/personal-api-tokens` | Créer, masquer et révoquer ses jetons API depuis une session web avec vérification du propriétaire | branché | `back-rust/src/core/user/tokens.rs` | auth (non exécutée) |
| `core.user/profile-avatar` | Remplacer et supprimer son avatar en session web et invalider les anciennes URL publiques | branché | `back-rust/src/core/user/avatars.rs` | auth (non exécutée) |
| `core.user/session-reads` | Lire l’utilisateur courant et le statut d’inscription depuis l’API native | branché | `back-rust/src/core/user/mod.rs` | auth (non exécutée) |
| `core.user/web-session` | Ouvrir, renouveler et révoquer une session Web dans le parcours Auth synthétique | branché | `back-rust/src/core/user/login.rs` | auth (non exécutée) |
| `core.websocket/active-llm-invalidation` | Rafraîchir l’activité LLM après commit sous droits courants et sans transmettre son contenu | branché | `back-rust/src/app/realtime/llm_call.rs` | — |
| `core.websocket/socketio-transport` | Négocier Socket.IO en polling et WebSocket, reprendre les abonnements et relire les droits à la remise | branché | `back-rust/src/core/websocket.rs` | auth (non exécutée) |
