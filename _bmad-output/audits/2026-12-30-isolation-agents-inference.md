# Isoler la gestion, l’orchestration et l’inférence

Inventaire du 30 décembre 2026 avant migration. La [décision 0365](../decisions/0365-orchestration-inference.md) fixe les modules et leurs responsabilités. Les libellés et les décomptes conservent les chemins d’origine. Les liens suivent les fichiers déplacés. Pour les fichiers scindés, ils indiquent une des destinations.

## Trois notions à distinguer

| Notion | Unité suivie | Exemple |
|---|---|---|
| Exécution agentique | Un tour dont Galaris pilote la suite | Le modèle demande un outil, Galaris en contrôle l’accès, l’exécute puis restitue le résultat au modèle. |
| Appel simple sans agent | Une opération demandée par le consommateur | Résumer un segment, transcrire un audio ou calculer des vecteurs. Le client peut aussi recevoir une proposition d’outil et décider lui-même de la suite. |
| `llm_calls` | Un appel physique journalisé | Les deux parcours peuvent produire des lignes dans le même journal. Un nouvel essai peut ajouter une ligne sans créer un nouveau tour. |

Le critère utile est **qui décide de la suite**. Le streaming, la file d’attente, la présence d’outils dans la requête et le nombre de tentatives ne suffisent pas à reconnaître un tour agentique.

### Traces avant migration (liens vers les fichiers déplacés)

- **Tour agentique.** [Work](../../back/app/work/execution.rs) et [Conversation](../../back/app/conversation/execution.rs) soumettent des commandes via `agent::execution`. Le [worker](../../back/app/inference/worker.rs) peut poursuivre le tour après une action.
- **Demande simple en file.** [La synthèse d’un segment](../../back/app/inference/document_summary.rs) passe aussi par `agent::execution::submit_owned`. Ce partage de code explique pourquoi le nom de la façade actuelle ne permet pas de classer l’opération.
- **Demande simple directe.** [L’API de vectorisation](../../back/app/inference/embedding_router.rs) ouvre un appel et [son journal](../../back/app/inference/store/journal/embedding.rs) retire le rattachement à une exécution agentique. [L’audio personnel](../../back/app/inference/personal_audio.rs) accepte aussi bien une origine directe qu’un travail.
- **Portée du journal.** Le [schéma](../../back/app/inference/models.rs) autorise des liens facultatifs vers une tentative et une exécution. [L’écriture commune](../../back/app/inference/store/journal.rs) conserve le modèle demandé, le modèle effectif, l’usage et les identifiants de contexte. Une ligne ne prouve pas qu’un agent a conduit un tour.
- **Couverture à distinguer.** [L’indexation mémoire](../../back/app/memory/indexing.rs) utilise [ConfiguredEmbedding::embed](../../back/app/inference/configured_embeddings.rs), qui lance directement le pilote sans ouvrir de ligne dans cette méthode. L’inventaire ne suppose donc pas que chaque opération est déjà tracée. Il ne propose aucun changement de facturation.

### Place de Work et du harness

`app.work` est réservé à la gestion des travaux. Conserver la fiche, l’état métier et les droits sur le travail. Extraire la conduite d’une exécution agentique. Distinguer une échéance de travail de la décision du modèle sur la prochaine action. L’emplacement du planificateur reste à décider.

`app.harness` mélange des [contrats de requête](../../back/app/inference/contracts.rs), le [traitement d’un flux modèle](../../back/app/inference/facade.rs) et des [points de reprise agentiques](../../back/app/orchestration/checkpoint.rs). Redistribuer ces rôles puis supprimer le module. Les opérations simples doivent pouvoir utiliser le pilote sans charger le contexte d’un agent.

## Ce qui doit pouvoir fonctionner séparément

- **Gestion des agents, `app.agent`**. Créer et modifier des fiches, leurs équipes, leurs droits et leurs références de configuration. Lire ces données ne doit lancer ni tour ni appel fournisseur.
- **Gestion des modèles, `app.llm`**. Administrer les fournisseurs, connexions, modèles, tarifs, capacités, profils et préférences. Une synchronisation du catalogue relève de la gestion. Un test qui envoie une question au modèle relève de l’inférence, même si le bouton se trouve dans l’administration.
- **Orchestration · `app.orchestration`**. Conduire un tour d’agent, choisir le modèle et le moteur selon la configuration, préparer les instructions et les outils autorisés, attendre les approbations, reprendre après un outil, terminer le tour. Un tour peut produire zéro, un ou plusieurs appels. Les domaines des outils gardent leurs effets et leurs autorisations.
- **Inférence · `app.inference`**. Exécuter une demande de modèle autorisée, vérifier le compte et la capacité, comptabiliser, diffuser, annuler et journaliser. Une demande logique peut comporter plusieurs appels physiques. Elle doit pouvoir s’exécuter sans agent, dialogue, planificateur ou catalogue d’outils agentiques.

### Exemple de séparation

Pour une demande de synthèse en Chat, l’orchestration prépare le tour et demande un appel au modèle. Si le modèle propose une lecture, l’inférence restitue cette proposition. L’orchestration fait vérifier et exécuter la lecture par le domaine propriétaire, reprend avec le résultat et demande la suite au modèle. Le choix de poursuivre appartient à l’orchestration. Une vectorisation demandée directement par un indexeur peut utiliser l’inférence sans créer de tour.

## Ce qui existe déjà

| Point vérifié | Conséquence pour la séparation |
|---|---|
| [Conversation](../../back/app/conversation/execution.rs) lie puis soumet un tour à [agent/execution](../../back/app/orchestration/execution/mod.rs), qui utilise [InferenceStore](../../back/app/inference/store.rs). | Migrer les appelants vers les interfaces dédiées. Une réexportation permanente par les modules de gestion conserverait leur rôle d’exécution. |
| [worker.rs](../../back/app/inference/worker.rs) utilise déjà [InferenceFacade](../../back/app/inference/facade.rs). | Réutiliser les contrats, les pilotes, la normalisation des événements et la validation de sortie de `app.harness`. Ne pas ajouter une deuxième façade de flux ou une deuxième file durable. |
| [worker/tools.rs](../../back/app/orchestration/tools.rs) poursuit le tour et vérifie l’origine Work ou Conversation. | Séparer la boucle d’outils du service qui appelle le modèle. Work et Conversation fournissent les autorisations et restent propriétaires de leur état. |
| [app.dispatch](../../back/app/dispatch/mod.rs) expose des règles de dispatch et de validation du plan. [app.harnesses](../../back/app/harnesses/mod.rs) administre les moteurs. | Les réutiliser pour leurs fonctions actuelles. Aucun des deux ne couvre seul le cycle complet d’un tour. |
| [Le serveur](../../back/main.rs#L225) lance les traitements et [monte les routes](../../back/main.rs#L458) sous plusieurs modules. | Changer le câblage interne en préservant les URL, les événements publics, les permissions et la reprise. |

La [documentation actuelle](../../docs/fr/architecture/flows/agent-execution.md#L306), les consignes sur `app.agent.execution` et la [décision 0362](../decisions/0362-llm-provider-adapters.md) décrivent encore des responsabilités à extraire. La nouvelle frontière garde la traduction des fournisseurs dans les bridges. Elle retire l’exécution des deux modules de gestion.

## Données et droits

Le fichier [models.rs](../../back/app/inference/models.rs) déclare 17 tables. La propriété logique peut évoluer indépendamment des noms physiques.

| Propriété envisagée | Tables actuelles |
|---|---|
| Configuration et profils | `llms`, `llm_providers`, `llm_profiles`, `user_llm_preferences`, `llm_chatgpt_settings` |
| Demandes, tentatives et capacité | `llm_inferences`, `llm_inference_attempts`, `llm_inference_commands`, `llm_provider_permits` |
| Appels et événements | `llm_calls`, `llm_call_events` |
| Reçus et états à répartir selon la portée du contrôle | `llm_execution_receipts`, `llm_execution_states` |
| Budget et crédits, propriétaire à décider | `llm_user_budgets`, `llm_credit_grants`, `llm_credit_requests` |
| Analyse documentaire | `llm_document_analyses` |

Les privilèges de configuration, d’appel, de lecture des traces et de budget sont déjà distincts dans [privileges.rs](../../back/app/inference/privileges.rs). Conserver leurs codes, les contrôles d’identité et la transaction qui vérifie les droits avant un appel ou un effet. La gestion conserve le tarif annoncé. Le journal conserve le coût constaté. Le propriétaire du budget définit et attribue le crédit.

## Comment vérifier l’isolement après migration

1. Créer et modifier agents, profils et connexions sans démarrer de traitement agentique ni appeler un modèle.
2. Exécuter une demande directe et un calcul de vecteurs sans agent. Vérifier les refus d’accès, l’annulation, la comptabilité et le résultat terminal.
3. Faire reprendre un tour Chat et un travail après un outil approuvé. Vérifier qu’une interruption ne répète pas son effet, que le flux garde un seul résultat final et que Work conserve son état métier.
4. Vérifier les dépendances des modules et les points d’entrée au démarrage. Aucun appelant ne devrait lancer un tour ou une inférence via une interface de gestion.

## Inventaire de app.llm

Sur les 184 fichiers hors tests, 17 relèvent principalement de la gestion, 14 mélangent les responsabilités et 153 ont une autre fonction principale. Le classement porte sur le rôle du fichier, sans présumer que toutes ses fonctions doivent déménager ensemble. Les tests et leurs supports figurent à la fin.

### Gestion · 17 fichiers

**app.llm**. Administrer les connexions, profils, modèles, tarifs publiés et ressources disponibles. Les fournisseurs traduisent leur protocole dans les bridges.

| Fichier | Responsabilité observée et séparation proposée |
|---|---|
| [`codex_accounts.rs`](../../back/app/llm/codex_accounts.rs) | Gérer le compte connecté et ses autorisations. L’échange OAuth relève du bridge. |
| [`configured_models.rs`](../../back/app/llm/configured_models.rs) | Créer, lire, modifier et retirer les modèles configurés. |
| [`discovery.rs`](../../back/app/llm/discovery.rs) | Lister profils, modèles, voix et options disponibles. |
| [`personal_preferences.rs`](../../back/app/llm/personal_preferences.rs) | Configurer les modèles et voix personnels. Distinguer les préférences générales du compte. |
| [`profile_admin.rs`](../../back/app/llm/profile_admin.rs) | Administrer les profils et leurs affectations. |
| [`profile_admin/catalogue.rs`](../../back/app/llm/profile_admin/catalogue.rs) | Exposer les sélecteurs accessibles. |
| [`profile_admin/changes.rs`](../../back/app/llm/profile_admin/changes.rs) | Appliquer les changements de profil. |
| [`provider_admin.rs`](../../back/app/llm/provider_admin.rs) | Administrer les connexions et les identifiants protégés. |
| [`provider_admin/personal.rs`](../../back/app/llm/provider_admin/personal.rs) | Réserver et retirer les connexions personnelles. |
| [`provider_catalog_index.rs`](../../back/app/llm/provider_catalog_index.rs) | Maintenir les index et la compatibilité des connexions existantes. |
| [`provider_pricing.rs`](../../back/app/llm/provider_pricing.rs) | Actualiser les tarifs publiés. |
| [`provider_seed.rs`](../../back/app/llm/provider_seed.rs) | Initialiser les modèles et profils. |
| [`provider_signed.rs`](../../back/app/llm/provider_signed.rs) | Résoudre les déclarations de fournisseurs signés. |
| [`provider_signed/public.rs`](../../back/app/llm/provider_signed/public.rs) | Filtrer les données publiables de la déclaration. |
| [`provider_specialized.rs`](../../back/app/llm/provider_specialized.rs) | Définir les contrats de découverte, les quotas et le cache des voix publiques. |
| [`setup_status.rs`](../../back/app/llm/setup_status.rs) | Vérifier la disponibilité de la configuration. |
| [`video_output_migration.rs`](../../back/app/llm/video_output_migration.rs) | Conserver la migration historique de configuration. |

### À scinder · 14 fichiers

**Plusieurs propriétaires**. Conserver uniquement la partie configuration dans app.llm. Le tableau précise les autres responsabilités.

| Fichier | Responsabilité observée et séparation proposée |
|---|---|
| [`adapters.rs`](../../back/app/inference/adapters.rs) | Séparer les fonctions de catalogue des transports, du réglage des requêtes et des coûts rapportés. |
| [`configured_embeddings.rs`](../../back/app/inference/configured_embeddings.rs) | Garder la sélection et la clé de configuration. Extraire embed, qui calcule effectivement les vecteurs. |
| [`mod.rs`](../../back/app/inference/mod.rs) | Séparer déclarations du module, exports, privilèges et modèles de données. Le SQL documentaire a son propre propriétaire. |
| [`models.rs`](../../back/app/inference/models.rs) | Répartir les 17 déclarations par propriétaire fonctionnel, sans renommer les tables. |
| [`privileges.rs`](../../back/app/inference/privileges.rs) | Distinguer les droits sur les modèles, profils et fournisseurs des droits sur les appels, budgets et API. |
| [`profile_selection.rs`](../../back/app/llm/profile_selection.rs) | Garder les affectations déclarées. Séparer la sélection par usage et le choix de repli pendant un appel. |
| [`profile_selection/locked.rs`](../../back/app/llm/profile_selection/locked.rs) | Conserver les lectures de configuration sous verrou. Isoler les décisions liées à l’exécution. |
| [`provider_capacity.rs`](../../back/app/llm/provider_capacity.rs) | Conserver le plafond configuré. Confier la réservation effective et les notifications au service d’inférence. |
| [`provider_catalog.rs`](../../back/app/llm/provider_catalog.rs) | Conserver la description des profils. Isoler les fonctions qui construisent les clients d’exécution. |
| [`provider_resources.rs`](../../back/app/llm/provider_resources.rs) | Garder la découverte et la gestion du catalogue. test_decision envoie une vraie requête de test. |
| [`provider_router.rs`](../../back/app/llm/provider_router.rs) | Garder les routes d’administration. Déléguer les tests qui déclenchent une inférence. |
| [`provider_router/personal.rs`](../../back/app/llm/provider_router/personal.rs) | Décrire les connexions personnelles. |
| [`provider_router/quota.rs`](../../back/app/llm/provider_router/quota.rs) | Lire le quota annoncé par le fournisseur. |
| [`worker.rs`](../../back/app/inference/worker.rs) | Scinder la prise en charge d’un appel et la conduite du tour agentique. |

### Inférence · 52 fichiers

**`app.inference`**. Soumettre, autoriser, exécuter et reprendre les appels au modèle. Une seule file et une seule autorité sur les tentatives. Reprendre les contrats de flux de `InferenceFacade` dans `app.inference`.

| Fichier | Responsabilité observée et séparation proposée |
|---|---|
| [`decision_execution.rs`](../../back/app/inference/decision_execution.rs) | Exécuter la demande de décision et maintenir sa tentative. |
| [`decision_router.rs`](../../back/app/inference/decision_router.rs) | Exposer les demandes de décision par profil. Isoler les cas métier. |
| [`embedding_router.rs`](../../back/app/inference/embedding_router.rs) | Exposer le calcul de vecteurs par profil. |
| [`event_retention.rs`](../../back/app/inference/event_retention.rs) | Purger les événements selon leur durée de conservation. |
| [`inference_router.rs`](../../back/app/inference/inference_router.rs) | Soumettre, consulter, arrêter ou suivre une inférence. |
| [`model_admission.rs`](../../back/app/inference/model_admission.rs) | Vérifier identité, connexion, autorisation et capacité avant l’appel physique. |
| [`model_admission/decision.rs`](../../back/app/inference/model_admission/decision.rs) | Lier une décision au modèle autorisé et réserver une place. |
| [`model_admission/direct.rs`](../../back/app/inference/model_admission/direct.rs) | Préparer un appel direct. |
| [`model_admission/embedding.rs`](../../back/app/inference/model_admission/embedding.rs) | Autoriser un calcul de vecteurs. |
| [`model_admission/personal_audio.rs`](../../back/app/inference/model_admission/personal_audio.rs) | Autoriser une transcription ou une synthèse personnelle. |
| [`model_admission/specialist.rs`](../../back/app/inference/model_admission/specialist.rs) | Autoriser un appel spécialisé et figer son identité. |
| [`model_admission/specialist/avatar.rs`](../../back/app/inference/model_admission/specialist/avatar.rs) | Séparer la sélection métier de l’avatar et l’autorisation d’appel. |
| [`model_admission/specialist/transcript.rs`](../../back/app/inference/model_admission/specialist/transcript.rs) | Extraire la synthèse de transcription du contrôle d’admission. |
| [`model_admission/work.rs`](../../back/app/inference/model_admission/work.rs) | Résoudre les modèles d’un travail sous verrou. Garder la décision du palier dans la couche agent. |
| [`store.rs`](../../back/app/inference/store.rs) | Conserver la demande, son état, sa tentative et son bail. |
| [`store/approvals.rs`](../../back/app/inference/store/approvals.rs) | Persister les décisions d’approbation et leur suite. |
| [`store/conversation_calls.rs`](../../back/app/inference/store/conversation_calls.rs) | Relier les appels aux conversations. |
| [`store/execution.rs`](../../back/app/inference/store/execution.rs) | Conserver les preuves d’admission et les médias. |
| [`store/files.rs`](../../back/app/inference/store/files.rs) | Lire et écrire les entrées et sorties persistantes. |
| [`store/files/disk.rs`](../../back/app/inference/store/files/disk.rs) | Réserver et accéder aux fichiers d’exécution. |
| [`store/files/retention.rs`](../../back/app/inference/store/files/retention.rs) | Nettoyer les fichiers orphelins. |
| [`store/files/unavailable.rs`](../../back/app/inference/store/files/unavailable.rs) | Gérer les plateformes sans stockage disponible. |
| [`store/historical.rs`](../../back/app/inference/store/historical.rs) | Relire les demandes historiques et leurs liaisons. |
| [`store/journal.rs`](../../back/app/inference/store/journal.rs) | Journaliser les appels physiques et leur comptabilité. |
| [`store/journal/codex_retry.rs`](../../back/app/inference/store/journal/codex_retry.rs) | Tracer une nouvelle tentative après refus d’authentification. |
| [`store/journal/content.rs`](../../back/app/inference/store/journal/content.rs) | Conserver les contenus et reçus. |
| [`store/journal/decision.rs`](../../back/app/inference/store/journal/decision.rs) | Tracer les décisions. |
| [`store/journal/embedding.rs`](../../back/app/inference/store/journal/embedding.rs) | Tracer les calculs de vecteurs. |
| [`store/journal/gateway.rs`](../../back/app/inference/store/journal/gateway.rs) | Tracer les passages par la passerelle. |
| [`store/journal/incident.rs`](../../back/app/inference/store/journal/incident.rs) | Enregistrer le contexte des échecs. |
| [`store/journal/late_cost.rs`](../../back/app/inference/store/journal/late_cost.rs) | Rattacher un coût reçu tardivement. |
| [`store/journal/output_retry.rs`](../../back/app/inference/store/journal/output_retry.rs) | Relier les reprises après sortie rejetée. |
| [`store/journal/personal_audio.rs`](../../back/app/inference/store/journal/personal_audio.rs) | Tracer les appels audio personnels. |
| [`store/journal/profile_fallback.rs`](../../back/app/inference/store/journal/profile_fallback.rs) | Enregistrer le passage au modèle de secours. |
| [`store/journal/responses.rs`](../../back/app/inference/store/journal/responses.rs) | Conserver les pages de réponse à rejouer. |
| [`store/journal/retry.rs`](../../back/app/inference/store/journal/retry.rs) | Relier les tentatives physiques. |
| [`store/journal/specialist.rs`](../../back/app/inference/store/journal/specialist.rs) | Tracer et réserver les appels spécialisés. |
| [`store/journal/specialist/avatar.rs`](../../back/app/inference/store/journal/specialist/avatar.rs) | Tracer la génération d’un portrait. |
| [`store/journal/tools.rs`](../../back/app/inference/store/journal/tools.rs) | Consommer les approbations des outils. |
| [`store/journal/voice.rs`](../../back/app/inference/store/journal/voice.rs) | Relier les appels vocaux logiques et physiques. |
| [`store/journal/work_recovery.rs`](../../back/app/inference/store/journal/work_recovery.rs) | Vérifier la reprise d’un appel lié à Work. |
| [`store/managed.rs`](../../back/app/inference/store/managed.rs) | Appliquer les transitions d’exécution gérées. |
| [`store/observation.rs`](../../back/app/inference/store/observation.rs) | Conserver les intentions de contrôle. |
| [`store/profile_controls.rs`](../../back/app/inference/store/profile_controls.rs) | Vérifier le propriétaire et les droits de contrôle. |
| [`store/projected_prompt.rs`](../../back/app/inference/store/projected_prompt.rs) | Enregistrer la consigne effectivement transmise. |
| [`store/result_wait.rs`](../../back/app/inference/store/result_wait.rs) | Réveiller les consommateurs du résultat. |
| [`store/stream.rs`](../../back/app/inference/store/stream.rs) | Persister et relire le flux. |
| [`store/stream/disk.rs`](../../back/app/inference/store/stream/disk.rs) | Indexer les événements sur disque. |
| [`store/supervision.rs`](../../back/app/inference/store/supervision.rs) | Arrêter et archiver les exécutions. |
| [`store/tool_journal.rs`](../../back/app/inference/store/tool_journal.rs) | Attester les effets d’outils sans double exécution. |
| [`worker/arbitration.rs`](../../back/app/inference/worker/arbitration.rs) | Distribuer les places disponibles entre demandes. |
| [`worker/compact.rs`](../../back/app/inference/worker/compact.rs) | Exécuter le compactage. |

### Transport · 16 fichiers

**Inférence et bridges**. Le service d’inférence reprend les contrats de requête et de flux actuellement dans `app.harness`. Les bridges portent les particularités des fournisseurs. Ces fichiers préparent ou décodent un appel.

| Fichier | Responsabilité observée et séparation proposée |
|---|---|
| [`audio_transport.rs`](../../back/app/inference/audio_transport.rs) | Envoyer les données à transcrire et décoder la réponse. |
| [`embedding.rs`](../../back/app/inference/embedding.rs) | Calculer et décoder des vecteurs par lots. |
| [`rig.rs`](../../back/bridge/rig/mod.rs) | Construire le pilote et convertir les requêtes vers Rig. |
| [`rig/compact_wire.rs`](../../back/bridge/rig/compact_wire.rs) | Encoder et décoder le compactage. |
| [`rig/compatible.rs`](../../back/bridge/rig/compatible.rs) | Nettoyer les éléments de protocole. |
| [`rig/generation_capacity.rs`](../../back/bridge/rig/generation_capacity.rs) | Évaluer la capacité disponible pour la génération. |
| [`rig/image.rs`](../../back/bridge/rig/image.rs) | Préparer les entrées multimédias. |
| [`rig/native_tools.rs`](../../back/bridge/rig/native_tools.rs) | Traduire les outils et propositions du modèle. |
| [`rig/partial_usage.rs`](../../back/bridge/rig/partial_usage.rs) | Décoder une consommation partielle. |
| [`rig/physical_call.rs`](../../back/bridge/rig/physical_call.rs) | Exécuter un appel physique. |
| [`rig/responses_transport.rs`](../../back/bridge/rig/responses_transport.rs) | Relayer les événements Responses. |
| [`rig/responses_transport/functions.rs`](../../back/bridge/rig/responses_transport/functions.rs) | Reconstituer les appels de fonctions. |
| [`rig/retry_history.rs`](../../back/bridge/rig/retry_history.rs) | Préparer l’historique d’une nouvelle tentative. |
| [`rig/structured_tools.rs`](../../back/bridge/rig/structured_tools.rs) | Projeter les schémas de fonctions. |
| [`rig/tool_name.rs`](../../back/bridge/rig/tool_name.rs) | Assembler les fragments de noms d’outils. |
| [`speech_transport.rs`](../../back/app/inference/speech_transport.rs) | Envoyer les requêtes de synthèse vocale. |

### API clientes · 20 fichiers

**Entrées du service d’inférence**. Conserver les URL publiques, les contrôles d’accès et les formats acceptés. Isoler la traduction des protocoles et des SDK dans les adaptateurs.

| Fichier | Responsabilité observée et séparation proposée |
|---|---|
| [`chat_proxy.rs`](../../back/app/inference/chat_proxy.rs) | Recevoir les demandes de complétion externes. |
| [`chat_proxy/anthropic.rs`](../../back/app/inference/chat_proxy/anthropic.rs) | Accepter les requêtes Messages et traduire les erreurs. |
| [`chat_proxy/anthropic/input.rs`](../../back/app/inference/chat_proxy/anthropic/input.rs) | Traduire les blocs de contenu entrants. |
| [`chat_proxy/client_tools.rs`](../../back/app/inference/chat_proxy/client_tools.rs) | Lire les définitions de fonctions du client. |
| [`chat_proxy/client_tools/history.rs`](../../back/app/inference/chat_proxy/client_tools/history.rs) | Reconstituer les échanges avec les outils du client. |
| [`chat_proxy/client_tools/responses.rs`](../../back/app/inference/chat_proxy/client_tools/responses.rs) | Lire les outils du protocole Responses. |
| [`chat_proxy/format.rs`](../../back/app/inference/chat_proxy/format.rs) | Traduire les formats de sortie et schémas. |
| [`chat_proxy/image.rs`](../../back/app/inference/chat_proxy/image.rs) | Décoder les images fournies. |
| [`chat_proxy/responses.rs`](../../back/app/inference/chat_proxy/responses.rs) | Exposer l’API Responses. |
| [`chat_proxy/responses/compact.rs`](../../back/app/inference/chat_proxy/responses/compact.rs) | Traiter une requête de compactage. |
| [`chat_proxy/responses/replay.rs`](../../back/app/inference/chat_proxy/responses/replay.rs) | Préparer le rejeu. |
| [`chat_proxy/runtime.rs`](../../back/app/inference/chat_proxy/runtime.rs) | Authentifier le client et soumettre la demande. |
| [`chat_proxy/stream.rs`](../../back/app/inference/chat_proxy/stream.rs) | Lire le flux et livrer la réponse. |
| [`chat_proxy/stream/messages.rs`](../../back/app/inference/chat_proxy/stream/messages.rs) | Encoder les événements Messages. |
| [`embedded_anthropic.rs`](../../back/app/inference/embedded_anthropic.rs) | Lier la passerelle Messages aux autorisations de l’exécution. |
| [`embedded_anthropic/gateway.rs`](../../back/app/inference/embedded_anthropic/gateway.rs) | Servir la passerelle, appeler le modèle et diffuser sa réponse. |
| [`embedded_anthropic/image.rs`](../../back/app/inference/embedded_anthropic/image.rs) | Préparer les images et vérifier leur provenance. |
| [`embedded_anthropic/translated.rs`](../../back/app/inference/embedded_anthropic/translated.rs) | Transformer un tour en requête commune. |
| [`embedded_anthropic/wire.rs`](../../back/app/inference/embedded_anthropic/wire.rs) | Construire la requête et appliquer la politique d’outils. |
| [`embedded_anthropic/wire/console.rs`](../../back/app/inference/embedded_anthropic/wire/console.rs) | Appliquer la politique console et normaliser son historique. |

### Suivi · 26 fichiers

**Journal de l’inférence**. Suivre, consulter, arrêter ou archiver les appels. Garder les autorisations de lecture et les données de coût liées à l’appel.

| Fichier | Responsabilité observée et séparation proposée |
|---|---|
| [`call_archive.sql`](../../back/app/inference/call_archive.sql) | Archiver les appels. |
| [`call_history.sql`](../../back/app/inference/call_history.sql) | Lire l’historique. |
| [`call_list.sql`](../../back/app/inference/call_list.sql) | Lister les appels. |
| [`call_read.rs`](../../back/app/inference/call_read.rs) | Contrôler la visibilité et lire les appels. |
| [`call_read/inspection.rs`](../../back/app/inference/call_read/inspection.rs) | Inspecter les preuves et le détail des appels. |
| [`call_read/queries.rs`](../../back/app/inference/call_read/queries.rs) | Appliquer les filtres de consultation et agréger les résultats. |
| [`call_read/round_scope.sql`](../../back/app/inference/call_read/round_scope.sql) | Restreindre la lecture au tour autorisé. |
| [`call_read/tools.rs`](../../back/app/inference/call_read/tools.rs) | Joindre les traces visibles des outils. |
| [`call_reconciliation.rs`](../../back/app/inference/call_reconciliation.rs) | Réconcilier les appels interrompus et libérer les places associées. |
| [`call_reconciliation/candidates.sql`](../../back/app/inference/call_reconciliation/candidates.sql) | Rechercher les appels à réconcilier. |
| [`call_reconciliation/close.sql`](../../back/app/inference/call_reconciliation/close.sql) | Clore les appels concernés. |
| [`call_retention.sql`](../../back/app/inference/call_retention.sql) | Appliquer la conservation des appels. |
| [`call_router.rs`](../../back/app/inference/call_router.rs) | Exposer la consultation des appels. |
| [`call_router/control.rs`](../../back/app/inference/call_router/control.rs) | Contrôler l’arrêt et la suppression. |
| [`call_totals.sql`](../../back/app/inference/call_totals.sql) | Agréger les appels. |
| [`call_visibility.sql`](../../back/app/inference/call_visibility.sql) | Filtrer par droit de consultation. |
| [`cost.rs`](../../back/app/inference/cost.rs) | Calculer le coût constaté à partir de la consommation et du tarif capturé. |
| [`first_output.sql`](../../back/app/inference/first_output.sql) | Identifier la première sortie de l’appel. |
| [`physical_call_projection.sql`](../../back/app/inference/physical_call_projection.sql) | Projeter les champs d’un appel physique. |
| [`run_usage.rs`](../../back/app/inference/run_usage.rs) | Exposer la consommation par exécution. |
| [`run_usage.sql`](../../back/app/inference/run_usage.sql) | Exposer la consommation par exécution. |
| [`running_calls.sql`](../../back/app/inference/running_calls.sql) | Lister les appels actifs. |
| [`trace_retention.rs`](../../back/app/inference/trace_retention.rs) | Purger les traces détaillées en protégeant les consommateurs actifs. |
| [`trace_retention/calls.sql`](../../back/app/inference/trace_retention/calls.sql) | Rechercher les appels concernés par la purge. |
| [`trace_retention/consumers.sql`](../../back/app/inference/trace_retention/consumers.sql) | Identifier les consommateurs qui retiennent les traces. |
| [`voice_turn_calls.sql`](../../back/app/inference/voice_turn_calls.sql) | Lire les appels du tour vocal. |

### Budget · 4 fichiers

**Propriété à décider**. Distinguer le prix catalogue, le coût d’un appel et les droits de dépense. L’admission vérifie les droits avant l’appel.

| Fichier | Responsabilité observée et séparation proposée |
|---|---|
| [`budget_router.rs`](../../back/app/inference/budget_router.rs) | Exposer les comptes et les limites de dépense. |
| [`budget_router/credit.rs`](../../back/app/inference/budget_router/credit.rs) | Traiter les demandes et attributions de crédit. |
| [`budget_router/page.sql`](../../back/app/inference/budget_router/page.sql) | Lister les comptes et leur consommation. |
| [`model_admission/budget.rs`](../../back/app/inference/model_admission/budget.rs) | Vérifier le budget sous verrou dans la transaction d’admission. |

### Agent et outils · 20 fichiers

**Orchestration dédiée et domaines des outils**. La boucle du tour relève de l’orchestration. Les domaines réalisent les actions. Les reçus empêchent de répéter un effet après une interruption.

| Fichier | Responsabilité observée et séparation proposée |
|---|---|
| [`context_warning.rs`](../../back/app/inference/context_warning.rs) | Évaluer le contexte d’une demande et préparer son avertissement. |
| [`embedded_limit.rs`](../../back/app/inference/embedded_limit.rs) | Compter les appels et les outils d’une exécution autorisée. |
| [`embedded_receipts.rs`](../../back/app/inference/embedded_receipts.rs) | Conserver les reçus de la passerelle. |
| [`worker/chat_journal.rs`](../../back/app/inference/chat_journal.rs) | Relayer le flux du tour dans le journal de Chat. |
| [`worker/round_memory.rs`](../../back/app/orchestration/round_memory.rs) | Préparer le contexte mémoire du tour. |
| [`worker/tools.rs`](../../back/app/orchestration/tools.rs) | Conduire la boucle d’outils et poursuivre le tour. |
| [`worker/tools/approval_checkpoint.rs`](../../back/app/orchestration/tools/approval_checkpoint.rs) | Enregistrer et retrouver la décision d’autorisation. |
| [`worker/tools/conversation_approval.rs`](../../back/app/orchestration/tools/conversation_approval.rs) | Traiter les approbations de conversation. |
| [`worker/tools/desktop.rs`](../../back/app/orchestration/tools/desktop.rs) | Déléguer les actions sur le bureau. |
| [`worker/tools/embedded.rs`](../../back/app/orchestration/tools/embedded.rs) | Exécuter les outils intégrés. |
| [`worker/tools/incident.rs`](../../back/app/orchestration/tools/incident.rs) | Rattacher les incidents à leur origine. |
| [`worker/tools/mail.rs`](../../back/app/orchestration/tools/mail.rs) | Déléguer les actions de messagerie. |
| [`worker/tools/media.rs`](../../back/app/orchestration/tools/media.rs) | Déléguer les actions multimédias. |
| [`worker/tools/memory_search.rs`](../../back/app/orchestration/tools/memory_search.rs) | Exécuter la recherche dans la mémoire. |
| [`worker/tools/nested.rs`](../../back/app/orchestration/tools/nested.rs) | Attendre une exécution imbriquée. |
| [`worker/tools/probe.rs`](../../back/app/orchestration/tools/probe.rs) | Préparer et traiter une sonde. |
| [`worker/tools/process.rs`](../../back/app/orchestration/tools/process.rs) | Déléguer les opérations de processus. |
| [`worker/tools/recovery.rs`](../../back/app/orchestration/tools/recovery.rs) | Reprendre les effets déjà engagés. |
| [`worker/tools/screenshot.rs`](../../back/app/orchestration/tools/screenshot.rs) | Déléguer la capture d’écran. |
| [`worker/tools/summary.rs`](../../back/app/orchestration/tools/summary.rs) | Préparer et contrôler les demandes de synthèse. |

### Usages métier · 15 fichiers

**Domaines consommateurs**. Ces fichiers définissent la finalité du traitement. Les domaines utilisent les contrats communs et ne choisissent pas eux-mêmes un bridge.

| Fichier | Responsabilité observée et séparation proposée |
|---|---|
| [`analysis_read.rs`](../../back/app/orchestration/analysis_read.rs) | Documents. Autoriser la lecture d’une analyse déjà payée. |
| [`analysis_read/analyze.rs`](../../back/app/orchestration/analysis_read/analyze.rs) | Préparer et traiter les lots de pages à analyser. |
| [`analysis_read/analyze/evidence.rs`](../../back/app/orchestration/analysis_read/analyze/evidence.rs) | Retrouver les preuves et résultats d’un lot. |
| [`analysis_read/analyze/preparation.rs`](../../back/app/orchestration/analysis_read/analyze/preparation.rs) | Planifier les pages et réutiliser les résultats disponibles. |
| [`analysis_read/cancel.rs`](../../back/app/orchestration/analysis_read/cancel.rs) | Annuler les analyses et vider les demandes d’annulation. |
| [`chat_dictation.rs`](../../back/app/inference/chat_dictation.rs) | Chat. Soumettre une dictée à la transcription. |
| [`chat_proxy/document.rs`](../../back/app/inference/chat_proxy/document.rs) | Rechercher des passages dans un document fourni. Séparer la recherche de la réponse HTTP. |
| [`chat_speech.rs`](../../back/app/inference/chat_speech.rs) | Chat. Lire à voix haute un message autorisé. |
| [`chat_speech/message.rs`](../../back/app/inference/chat_speech/message.rs) | Préparer le texte et les options de voix du message. |
| [`contact.rs`](../../back/app/inference/contact.rs) | Contact. Acquérir des informations à partir d’un message privé. |
| [`document_evidence_identity.sql`](../../back/app/inference/document_evidence_identity.sql) | Documents. Identifier la version de la source analysée. |
| [`document_summary.rs`](../../back/app/inference/document_summary.rs) | Documents. Soumettre un segment à résumer. |
| [`personal_audio.rs`](../../back/app/inference/personal_audio.rs) | Audio. Recevoir et exécuter les demandes personnelles. |
| [`personal_audio/editorial.rs`](../../back/app/inference/personal_audio/editorial.rs) | Préparer les fragments de texte pour la lecture. |
| [`process.rs`](../../back/app/inference/process.rs) | Process. Préparer, suivre et autoriser les décisions de processus. Lire les options via le catalogue. |

## Inventaire de app.agent

Les fichiers de `preparation/` concernent surtout les formulaires de gestion. En revanche, `execution/catalogue.rs` prépare les outils d’un tour réel. Le nom du répertoire seul ne suffit donc pas pour répartir les fichiers.

| Fichier | Classement | Responsabilité observée et séparation proposée |
|---|---|---|
| [`archive.rs`](../../back/app/agent/archive.rs) | Gestion | Archiver les fiches et actualiser les projections. |
| [`avatar.rs`](../../back/app/agent/avatar.rs) | Gestion | Gérer le portrait enregistré. |
| [`avatar/generation.rs`](../../back/app/agent/avatar/generation.rs) | À scinder | Conserver la publication autorisée du portrait. Déléguer la génération au domaine Image et à l’inférence. |
| [`creation.rs`](../../back/app/agent/creation.rs) | Gestion | Créer un agent et initialiser ses paramètres. |
| [`creation/editorial.rs`](../../back/app/agent/creation/editorial.rs) | Gestion | Valider les champs éditoriaux. |
| [`creation/preferences.rs`](../../back/app/agent/creation/preferences.rs) | Gestion | Valider les préférences et profils choisis. |
| [`dbadmin.rs`](../../back/app/agent/dbadmin.rs) | Gestion | Initialiser les titres et préserver l’identité de l’agent intégré. |
| [`defaults.rs`](../../back/app/agent/defaults.rs) | Gestion | Configurer l’agent par défaut. |
| [`dialogue.rs`](../../back/app/agent/dialogue.rs) | Gestion | Vérifier qui peut dialoguer avec l’agent. Exposer cette autorisation aux appelants. |
| [`directory.rs`](../../back/app/agent/directory.rs) | Gestion | Exposer le répertoire et les usages des données. |
| [`directory/data_usages.sql`](../../back/app/agent/directory/data_usages.sql) | Gestion | Lire les utilisations déclarées. |
| [`directory/management.rs`](../../back/app/agent/directory/management.rs) | Gestion | Appliquer les droits de gestion du répertoire. |
| [`directory/management/options.rs`](../../back/app/agent/directory/management/options.rs) | Gestion | Présenter les choix autorisés. |
| [`directory/management/portrait.rs`](../../back/app/agent/directory/management/portrait.rs) | Gestion | Vérifier les sources et la destination du portrait. |
| [`directory/management/profile_edit.rs`](../../back/app/agent/directory/management/profile_edit.rs) | Gestion | Modifier le profil autorisé. |
| [`directory/management/reference_inputs.json`](../../back/app/agent/directory/management/reference_inputs.json) | Gestion | Décrire les entrées de référence. |
| [`directory/management/references.rs`](../../back/app/agent/directory/management/references.rs) | Gestion | Résoudre les références de gestion. |
| [`directory/profile.rs`](../../back/app/agent/directory/profile.rs) | Gestion | Lire une fiche et ses ressources. |
| [`directory/resource_scope.sql`](../../back/app/agent/directory/resource_scope.sql) | Gestion | Déterminer les ressources accessibles. |
| [`edit.rs`](../../back/app/agent/edit.rs) | Gestion | Modifier la fiche. |
| [`entities.rs`](../../back/app/agent/entities.rs) | Gestion | Lire et verrouiller les agents et leurs responsables. |
| [`entities/contacts.rs`](../../back/app/agent/entities/contacts.rs) | Gestion | Lire les contacts et les délégations. |
| [`entities/profiles.rs`](../../back/app/agent/entities/profiles.rs) | Gestion | Servir la configuration des profils aux consommateurs autorisés. |
| [`execution/catalogue.rs`](../../back/app/orchestration/execution/catalogue.rs) | Orchestration | Assembler les outils autorisés du tour et le complément VNC. |
| [`execution/direct.rs`](../../back/app/inference/direct.rs) | À scinder | Séparer la préparation d’une exécution agentique de l’admission physique du modèle. |
| [`execution/media.rs`](../../back/app/inference/media.rs) | Inférence | Extraire les autorisations et reçus des appels spécialisés vers l’inférence. |
| [`execution/mod.rs`](../../back/app/orchestration/execution/mod.rs) | Orchestration | Porter la soumission et le contrôle d’une exécution agentique. |
| [`execution/owned.rs`](../../back/app/inference/submission.rs) | À scinder | Préserver le rattachement au demandeur et séparer les appels sans agent. |
| [`execution/profile.rs`](../../back/app/orchestration/execution/profile.rs) | Orchestration | Lier le tour au contexte et aux autorisations figés. |
| [`execution/wire.rs`](../../back/app/orchestration/execution/wire.rs) | Orchestration | Traduire la commande d’exécution. |
| [`execution/wire/schema.json`](../../back/app/orchestration/execution/wire/schema.json) | Orchestration | Décrire le contrat d’exécution. |
| [`execution/wire/schema.rs`](../../back/app/orchestration/execution/wire/schema.rs) | Orchestration | Décrire le contrat d’exécution. |
| [`management_read.rs`](../../back/app/agent/management_read.rs) | Gestion | Lire les fiches administrables. |
| [`management_read/options.rs`](../../back/app/agent/management_read/options.rs) | Gestion | Lister les options de gestion. |
| [`management_read/profiles.sql`](../../back/app/agent/management_read/profiles.sql) | Gestion | Lire les profils disponibles. |
| [`management_read/selection.sql`](../../back/app/agent/management_read/selection.sql) | Gestion | Sélectionner les fiches accessibles. |
| [`manager_transfer.rs`](../../back/app/agent/manager_transfer.rs) | Gestion | Transférer la responsabilité d’un agent. |
| [`memory_source.rs`](../../back/app/agent/memory_source.rs) | Gestion | Gérer le lien vers la source mémoire. |
| [`mod.rs`](../../back/app/agent/mod.rs) | À scinder | Conserver les exports de gestion et retirer les exports d’exécution après migration des appelants. |
| [`models.rs`](../../back/app/agent/models.rs) | Gestion | Déclarer les agents, équipes et titres. |
| [`openai.rs`](../../back/app/agent/openai.rs) | À scinder | Séparer le catalogue des agents de l’adaptation HTTP et du routage de dialogue. |
| [`openai/janus.rs`](../../back/app/agent/openai/janus.rs) | API clientes | Résoudre le destinataire de la conversation côté entrée cliente. |
| [`openai/response.rs`](../../back/app/agent/openai/response.rs) | API clientes | Encoder la réponse de l’API cliente. |
| [`preparation.rs`](../../back/app/agent/preparation.rs) | Gestion | Fournir les choix pour la création et la modification des agents. |
| [`preparation/catalogue.rs`](../../back/app/agent/preparation/catalogue.rs) | Gestion | Administrer le catalogue de titres. |
| [`preparation/titles.rs`](../../back/app/agent/preparation/titles.rs) | Gestion | Gérer les titres disponibles. |
| [`privileges.rs`](../../back/app/agent/privileges.rs) | À scinder | Distinguer droits de gestion, droits d’appel API et paramètres Janus. |
| [`prompts.rs`](../../back/app/orchestration/prompts.rs) | Orchestration | Composer les instructions du tour en fonction des services actifs. |
| [`service.rs`](../../back/app/agent/service.rs) | Gestion | Lire une fiche d’agent. |
| [`setup_status.rs`](../../back/app/agent/setup_status.rs) | Gestion | Vérifier la présence d’agents configurés. |
| [`share_directory.rs`](../../back/app/agent/share_directory.rs) | Gestion | Présenter les agents disponibles pour le partage. |
| [`team_membership.rs`](../../back/app/agent/team_membership.rs) | Gestion | Gérer l’appartenance aux équipes. |

## Tests et supports

Le classement indique le contrat à vérifier lors de l’extraction. Les tests qui couvrent deux responsabilités devront conserver le parcours complet. Cet inventaire statique ne constitue pas un résultat de test.

### app.llm · 86 fichiers

| Fichier | Périmètre à vérifier |
|---|---|
| [`tests/audio_transport/mod.rs`](../../back/app/inference/tests/audio_transport/mod.rs) | Transport |
| [`tests/budget_router/credit/cases.rs`](../../back/app/inference/tests/budget_router/credit/cases.rs) | Budget |
| [`tests/budget_router/mod.rs`](../../back/app/inference/tests/budget_router/mod.rs) | Budget |
| [`tests/call_read/tools/cases.rs`](../../back/app/inference/tests/call_read/tools/cases.rs) | Suivi |
| [`tests/call_reconciliation/mod.rs`](../../back/app/inference/tests/call_reconciliation/mod.rs) | Suivi |
| [`tests/call_router/mod.rs`](../../back/app/inference/tests/call_router/mod.rs) | Suivi |
| [`tests/chat_proxy/cohere.rs`](../../back/app/inference/tests/chat_proxy/cohere.rs) | API clientes |
| [`tests/chat_proxy/compact.rs`](../../back/app/inference/tests/chat_proxy/compact.rs) | API clientes |
| [`tests/chat_proxy/document/cases.rs`](../../back/app/inference/tests/chat_proxy/document/cases.rs) | Usages métier |
| [`tests/chat_proxy/fireworks.rs`](../../back/app/inference/tests/chat_proxy/fireworks.rs) | API clientes |
| [`tests/chat_proxy/messages.rs`](../../back/app/inference/tests/chat_proxy/messages.rs) | API clientes |
| [`tests/chat_proxy/mistral.rs`](../../back/app/inference/tests/chat_proxy/mistral.rs) | API clientes |
| [`tests/chat_proxy/mod.rs`](../../back/app/inference/tests/chat_proxy/mod.rs) | API clientes |
| [`tests/chat_proxy/profile.rs`](../../back/app/inference/tests/chat_proxy/profile.rs) | API clientes |
| [`tests/chat_proxy/responses.rs`](../../back/app/inference/tests/chat_proxy/responses.rs) | API clientes |
| [`tests/chat_proxy/responses_sse.rs`](../../back/app/inference/tests/chat_proxy/responses_sse.rs) | API clientes |
| [`tests/chat_proxy/responses_sse/codex.rs`](../../back/app/inference/tests/chat_proxy/responses_sse/codex.rs) | API clientes |
| [`tests/chat_proxy/together.rs`](../../back/app/inference/tests/chat_proxy/together.rs) | API clientes |
| [`tests/chat_proxy/wire_protocol.rs`](../../back/app/inference/tests/chat_proxy/wire_protocol.rs) | API clientes |
| [`tests/configured_embeddings/mod.rs`](../../back/app/inference/tests/configured_embeddings/mod.rs) | À scinder |
| [`tests/context_warning/mod.rs`](../../back/app/inference/tests/context_warning/mod.rs) | Agent et outils |
| [`tests/decision_router/mod.rs`](../../back/app/inference/tests/decision_router/mod.rs) | Inférence |
| [`tests/document_summary/mod.rs`](../../back/app/inference/tests/document_summary/mod.rs) | Usages métier |
| [`tests/embedded_anthropic/mod.rs`](../../back/app/inference/tests/embedded_anthropic/mod.rs) | API clientes |
| [`tests/embedded_anthropic/postgres_tests.rs`](../../back/app/inference/tests/embedded_anthropic/postgres_tests.rs) | API clientes |
| [`tests/embedded_receipts/mod.rs`](../../back/app/inference/tests/embedded_receipts/mod.rs) | Agent et outils |
| [`tests/embedding/mod.rs`](../../back/app/inference/tests/embedding/mod.rs) | Transport |
| [`tests/embedding_router/mod.rs`](../../back/app/inference/tests/embedding_router/mod.rs) | Inférence |
| [`tests/event_retention/mod.rs`](../../back/app/inference/tests/event_retention/mod.rs) | Inférence |
| [`tests/inference_router/mod.rs`](../../back/app/inference/tests/inference_router/mod.rs) | Inférence |
| [`tests/inference_router/ownership_tests.rs`](../../back/app/inference/tests/inference_router/ownership_tests.rs) | Inférence |
| [`tests/model_admission/decision/mod.rs`](../../back/app/inference/tests/model_admission/decision/mod.rs) | Inférence |
| [`tests/model_admission/mod.rs`](../../back/app/inference/tests/model_admission/mod.rs) | Inférence |
| [`tests/model_admission/specialist/cases.rs`](../../back/app/inference/tests/model_admission/specialist/cases.rs) | Inférence |
| [`tests/personal_audio/editorial/mod.rs`](../../back/app/inference/tests/personal_audio/editorial/mod.rs) | Usages métier |
| [`tests/personal_audio/mod.rs`](../../back/app/inference/tests/personal_audio/mod.rs) | Usages métier |
| [`tests/profile_selection/mod.rs`](../../back/app/llm/tests/profile_selection/mod.rs) | À scinder |
| [`tests/provider_catalog_index/mod.rs`](../../back/app/llm/tests/provider_catalog_index/mod.rs) | Gestion |
| [`tests/provider_pricing/mod.rs`](../../back/app/llm/tests/provider_pricing/mod.rs) | Gestion |
| [`tests/provider_resources/mod.rs`](../../back/app/llm/tests/provider_resources/mod.rs) | À scinder |
| [`tests/provider_router/mod.rs`](../../back/app/llm/tests/provider_router/mod.rs) | À scinder |
| [`tests/provider_router/oauth.rs`](../../back/app/llm/tests/provider_router/oauth.rs) | À scinder |
| [`tests/provider_router/oauth/device.rs`](../../back/app/llm/tests/provider_router/oauth/device.rs) | À scinder |
| [`tests/provider_router/signed.rs`](../../back/app/llm/tests/provider_router/signed.rs) | À scinder |
| [`tests/provider_specialized/mod.rs`](../../back/app/llm/tests/provider_specialized/mod.rs) | Gestion |
| [`tests/rig/cohere_chat.rs`](../../back/bridge/rig/tests/rig/cohere_chat.rs) | Transport |
| [`tests/rig/deepseek.rs`](../../back/bridge/rig/tests/rig/deepseek.rs) | Transport |
| [`tests/rig/fireworks_chat.rs`](../../back/bridge/rig/tests/rig/fireworks_chat.rs) | Transport |
| [`tests/rig/image.rs`](../../back/bridge/rig/tests/rig/image.rs) | Transport |
| [`tests/rig/mistral_chat.rs`](../../back/bridge/rig/tests/rig/mistral_chat.rs) | Transport |
| [`tests/rig/mod.rs`](../../back/bridge/rig/tests/rig/mod.rs) | Transport |
| [`tests/rig/nvidia.rs`](../../back/bridge/rig/tests/rig/nvidia.rs) | Transport |
| [`tests/rig/partial_failure.rs`](../../back/bridge/rig/tests/rig/partial_failure.rs) | Transport |
| [`tests/rig/perplexity_policy.rs`](../../back/bridge/rig/tests/rig/perplexity_policy.rs) | Transport |
| [`tests/rig/responses_transport/mod.rs`](../../back/bridge/rig/tests/rig/responses_transport/mod.rs) | Transport |
| [`tests/rig/together_chat.rs`](../../back/bridge/rig/tests/rig/together_chat.rs) | Transport |
| [`tests/rig/xai.rs`](../../back/bridge/rig/tests/rig/xai.rs) | Transport |
| [`tests/speech_transport/mod.rs`](../../back/app/inference/tests/speech_transport/mod.rs) | Transport |
| [`tests/store/approvals/mod.rs`](../../back/app/inference/tests/store/approvals/mod.rs) | Inférence |
| [`tests/store/disconnect.rs`](../../back/app/inference/tests/store/disconnect.rs) | Inférence |
| [`tests/store/execution/cases.rs`](../../back/app/inference/tests/store/execution/cases.rs) | Inférence |
| [`tests/store/files/disk/cases.rs`](../../back/app/inference/tests/store/files/disk/cases.rs) | Inférence |
| [`tests/store/files/mod.rs`](../../back/app/inference/tests/store/files/mod.rs) | Inférence |
| [`tests/store/historical/mod.rs`](../../back/app/inference/tests/store/historical/mod.rs) | Inférence |
| [`tests/store/historical/protocol.rs`](../../back/app/inference/tests/store/historical/protocol.rs) | Inférence |
| [`tests/store/journal/content/mod.rs`](../../back/app/inference/tests/store/journal/content/mod.rs) | Inférence |
| [`tests/store/journal/decision/mod.rs`](../../back/app/inference/tests/store/journal/decision/mod.rs) | Inférence |
| [`tests/store/journal/incident/mod.rs`](../../back/app/inference/tests/store/journal/incident/mod.rs) | Inférence |
| [`tests/store/mod.rs`](../../back/app/inference/tests/store/mod.rs) | Inférence |
| [`tests/store/result_wait/cases.rs`](../../back/app/inference/tests/store/result_wait/cases.rs) | Inférence |
| [`tests/store/stream/mod.rs`](../../back/app/inference/tests/store/stream/mod.rs) | Inférence |
| [`tests/support/embedded_anthropic/fixture.rs`](../../back/app/inference/tests/support/embedded_anthropic/fixture.rs) | API clientes |
| [`tests/support/embedded_anthropic/postgres_tests/deep_pause.rs`](../../back/app/inference/tests/support/embedded_anthropic/postgres_tests/deep_pause.rs) | API clientes |
| [`tests/support/embedded_anthropic/postgres_tests/deep_pause/ask.rs`](../../back/app/inference/tests/support/embedded_anthropic/postgres_tests/deep_pause/ask.rs) | API clientes |
| [`tests/support/fixture_catalog.rs`](../../back/app/llm/tests/support/fixture_catalog.rs) | Gestion |
| [`tests/support/rig/codex_test_endpoint.rs`](../../back/bridge/rig/tests/support/rig/codex_test_endpoint.rs) | Transport |
| [`tests/support/rig/scripted.rs`](../../back/bridge/rig/tests/support/rig/scripted.rs) | Transport |
| [`tests/trace_retention/mod.rs`](../../back/app/inference/tests/trace_retention/mod.rs) | Suivi |
| [`tests/video_output_migration/cases.rs`](../../back/app/llm/tests/video_output_migration/cases.rs) | Gestion |
| [`tests/worker/arbitration.rs`](../../back/app/inference/tests/worker/arbitration.rs) | Inférence |
| [`tests/worker/arbitration/cases.rs`](../../back/app/inference/tests/worker/arbitration/cases.rs) | Inférence |
| [`tests/worker/cases.rs`](../../back/app/inference/tests/worker/cases.rs) | À scinder |
| [`tests/worker/mod.rs`](../../back/app/inference/tests/worker/mod.rs) | À scinder |
| [`tests/worker/recall.rs`](../../back/app/inference/tests/worker/recall.rs) | À scinder |
| [`tests/worker/tools/process/mod.rs`](../../back/app/orchestration/tests/tools/process/mod.rs) | Agent et outils |
| [`tests/worker/tools/summary/cases.rs`](../../back/app/orchestration/tests/tools/summary/cases.rs) | Agent et outils |

### app.agent · 23 fichiers

| Fichier | Périmètre à vérifier |
|---|---|
| [`tests/archive/mod.rs`](../../back/app/agent/tests/archive/mod.rs) | Gestion |
| [`tests/avatar/generation_tests.rs`](../../back/app/agent/tests/avatar/generation_tests.rs) | À scinder |
| [`tests/avatar/mod.rs`](../../back/app/agent/tests/avatar/mod.rs) | Gestion |
| [`tests/creation/editorial/mod.rs`](../../back/app/agent/tests/creation/editorial/mod.rs) | Gestion |
| [`tests/creation/mod.rs`](../../back/app/agent/tests/creation/mod.rs) | Gestion |
| [`tests/defaults/mod.rs`](../../back/app/agent/tests/defaults/mod.rs) | Gestion |
| [`tests/directory/mod.rs`](../../back/app/agent/tests/directory/mod.rs) | Gestion |
| [`tests/edit/mod.rs`](../../back/app/agent/tests/edit/mod.rs) | Gestion |
| [`tests/execution/direct/mod.rs`](../../back/app/inference/tests/direct/mod.rs) | Orchestration |
| [`tests/execution/media/mod.rs`](../../back/app/inference/tests/media/mod.rs) | Inférence |
| [`tests/execution/mod.rs`](../../back/app/orchestration/tests/execution/mod.rs) | Orchestration |
| [`tests/execution/wire/examples.json`](../../back/app/orchestration/tests/execution/wire/examples.json) | Orchestration |
| [`tests/execution/wire/mod.rs`](../../back/app/orchestration/tests/execution/wire/mod.rs) | Orchestration |
| [`tests/management_read/mod.rs`](../../back/app/agent/tests/management_read/mod.rs) | Gestion |
| [`tests/manager_transfer/mod.rs`](../../back/app/agent/tests/manager_transfer/mod.rs) | Gestion |
| [`tests/openai/janus/cases.rs`](../../back/app/agent/tests/openai/janus/cases.rs) | API clientes |
| [`tests/preparation/mod.rs`](../../back/app/agent/tests/preparation/mod.rs) | Gestion |
| [`tests/service/mod.rs`](../../back/app/agent/tests/service/mod.rs) | Gestion |
| [`tests/support/execution/benchmark.rs`](../../back/app/orchestration/tests/support/execution/benchmark.rs) | Orchestration |
| [`tests/support/execution/benchmark/worker_stream.rs`](../../back/app/orchestration/tests/support/execution/benchmark/worker_stream.rs) | Orchestration |
| [`tests/support/execution/control.rs`](../../back/app/orchestration/tests/support/execution/control.rs) | Orchestration |
| [`tests/support/execution/observe.rs`](../../back/app/orchestration/tests/support/execution/observe.rs) | Orchestration |
| [`tests/team_membership/mod.rs`](../../back/app/agent/tests/team_membership/mod.rs) | Gestion |
