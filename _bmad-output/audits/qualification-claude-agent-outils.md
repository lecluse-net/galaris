# Claude Agent — qualification des outils Galaris du 23 décembre 2026

## 1. Résultat

Voir le [rejeu après correction](#5-rejeu-après-correction) et le [comparatif des 304 scénarios](rejeu-claude-agent-outils.csv). Les sections 1 à 4 décrivent le diagnostic initial.

**252 noms ont été exposés sur 304 ciblés.** Un retour exploitable a été observé pour 96 outils sans divergence de fin de Work. Ce constat ne valide ni tous les paramètres ni toutes les permissions d’un outil.

| Classe | Outils | Interprétation |
|---|---:|---|
| Retour | 96 | Au moins un échange abouti. Une liste vide ou un diagnostic peut constituer une réponse valide. |
| Divergence | 7 | Au moins une exécution enregistrée comme terminée alors que le Work finit en erreur. Cette classe prime même après un autre essai réussi. |
| Indisponible | 2 | Résultat techniquement reçu mais service indisponible ou données insuffisantes. |
| Refus | 52 | Refus transmis au modèle, sans succès démontré. Certains cas négatifs sont intentionnels. |
| Sans reçu | 95 | Appel proposé et enregistré en attente, Work en erreur et aucun reçu terminal observé. L’exécution de l’effet reste indéterminée. |
| Absent | 52 | Aucune exposition dans les configurations exercées. Le modèle a demandé ce nom mais le CLI ne disposait pas de la fonction. |

## 2. Conclusions pour la fiabilité

### 2.1. Écritures confirmées malgré une erreur

Sur 375 Works du banc principal, 12 essais de 6 outils associent un journal d’outil `completed` à un Work `ERROR`. Quatre créations et deux renommages de tâches ont été confirmés en base malgré une erreur d’autorisation. Les quatre créations ont des titres distincts. Aucune duplication automatique n’a été démontrée. **Ne pas réessayer automatiquement une écriture dans cet état.** Examiner la vérification des droits après mutation et la restitution du reçu avant la publication finale. La cause exacte reste à établir.

Les autres divergences concernent `work_update` (3), `agent_avatar_delete` (1), `agent_title_list` (1) et `llm_calls` (1). Les deux outils agent ont réussi sur un second essai.

### 2.2. Visibilité et résultat

Le test de registre Rust recense 293 noms natifs et 250 noms publics, tous dans l’inventaire administratif. Les dix noms sans enregistrement natif dans ce test sont `lab_dataset_generate`, `lab_expected_generate`, `lab_run_analyze`, `lab_run_rejudge`, `lab_run_resume`, `lab_run_start`, `lab_work_analyze`, `music_generate`, `rest_request` et `sound_generate`. Un nom déclaré ne garantit donc pas un appel possible.

Le catalogue de départ contient 242 noms administratifs et une lecture de Skill générée. Avec le pilote enregistré `internal` et l’exécution réellement assurée par `claude_embedded`, trois outils Topic supplémentaires apparaissent. La [sélection des sujets](../../back/app/topic/tools.rs) requiert un [gestionnaire interne](../../back/app/agent/entities.rs). L’environnement Console expose six autres noms.

`search_web` retourne une erreur de moteur dans le contenu. `calendar_is_available` renvoie `available=null` et `complete=false`. Aucun des deux ne justifie une réponse affirmative. Le test de lecture documentaire dans le Work créateur réussit. La tentative depuis un autre Work du même agent a été refusée. Les accès inter-Works exigent un contrôle séparé des droits de partage.

### 2.3. Ce que la campagne ne prouve pas

Un identifiant synthétique absent, un compte non configuré, un contexte incompatible ou des arguments insuffisants peuvent expliquer un refus. Les 95 outils sans reçu ne constituent pas 95 bogues démontrés. Les services tiers, comptes réels, droits par rôle et outils dynamiques d’autres installations ne sont pas couverts de manière exhaustive.

## 3. Protocole et reproduction

### 3.1. Périmètre

[Inventaire de référence](../../back/app/services/inventory_router/definitions.json) de 303 noms dont 295 déclarés pour Work. Ajout du lecteur de fichier généré pour la Skill synthétique. Un scénario cible par nom, paramètres et essais dans le [journal CSV](qualification-claude-agent-outils.csv). Les numéros 001 à 303 suivent l’ordre de l’inventaire. Le lecteur de Skill porte le numéro 304.

### 3.2. Exécution

Serveur Rust et PostgreSQL jetables, sept agents synthétiques du même propriétaire, rôle de test étendu, outils activés localement, première vague avec six agents en parallèle. Le CLI Claude Code réel reçoit la requête d’outil depuis un fournisseur Anthropic Messages simulé. Celui-ci impose le nom et les arguments, y compris les propositions de noms absents. Il collecte le retour avant de terminer le tour. Ce test contrôle le transport, le catalogue, les autorisations et les reçus. Il ne mesure pas la sélection spontanée du bon outil par un LLM.

Les 375 Works du banc principal utilisent tous `claude_embedded`. Sur ces essais, 98 ont livré un retour technique avec succès du Work, 93 ont livré un refus, 111 sont restés sans reçu, 61 ont demandé un nom absent et 12 présentent une divergence. Une même fonction peut faire l’objet de plusieurs essais. Les classes de la section 1 retiennent la divergence en priorité, sinon un retour obtenu, puis le refus, puis l’absence de reçu, puis l’absence de définition.

### 3.3. Contrôles supplémentaires

Un Work distinct avec DeepSeek V4.1 Flash sur Fireworks, sans sélection imposée, a choisi et enchaîné `file_create`, `file_info` et `file_read`. Le modèle a retrouvé le marqueur synthétique. Le [parcours SSH](../../back/app/work/native_router/tests/claude/console.rs) a été exécuté avec le CLI épinglé, un serveur OpenSSH jetable et des décisions d’autorisation. Il inclut une interruption volontaire de bail. Le diagnostic Console a été testé séparément après arrêt de l’hôte. Ces contrôles s’ajoutent aux 375 Works.

### 3.4. Lecture du journal

Le scénario décrit l’objectif. Le CSV donne les arguments réellement proposés, les identifiants synthétiques devant être remplacés par ceux du nouvel environnement. Pour chaque essai, contrôler la présence dans le catalogue, la correspondance du nom, le résultat renvoyé au modèle, l’état final du Work et, pour une écriture, l’effet persistant. Les extraits sont réduits à des observations techniques. Aucune réponse complète ni aucun jeton d’accès n’est publié.

### 3.5. Rejeu sur une seconde base neuve

305 Works supplémentaires, dont un contrôle de catalogue et 304 propositions d’appel. Les 304 premiers essais par nom utilisent les mêmes arguments et les mêmes numéros d’agent synthétiques. **301 sur 304 ont conservé la même classe technique.** Cet indicateur mesure la reproductibilité, y compris celle des refus et des échecs. Il ne mesure pas un taux de réussite. Les effets des autres Works exécutés en parallèle peuvent varier selon leur ordre.

| Outil | Première observation | Rejeu |
|---|---|---|
| `agent_avatar_delete` | Terminé puis erreur du Work | Refus transmis pour la cible |
| `agent_title_list` | Terminé puis erreur du Work | Liste reçue |
| `incidents_list` | Liste reçue | Terminé puis erreur du Work |

La divergence de `work_update` s’est reproduite. Au total, 14 divergences portent sur sept noms au fil des 680 Works du CSV. Le banc local de rejeu est conservé dans `artifacts/claude-tools-23/` hors Git. Il ne couvre que la première vague sur base vierge.

## 4. Scénarios et observations

### 4.1. agent

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 001 | `agent_avatar_delete` | Supprimer l’avatar de la cible et relire son profil | Divergence | Erreur d’autorisation après exécution, puis essai réussi. |
| 002 | `agent_avatar_generate` | Générer un portrait synthétique puis vérifier l’enregistrement | Absent | Non exposé dans les configurations testées. |
| 003 | `agent_avatar_set` | Associer une image de test et vérifier sa provenance | Refus | Invalid tool arguments. Check the input schema. |
| 004 | `agent_connection_create` | Ajouter un service optionnel à la cible | Sans reçu | This inference is not authorized. |
| 005 | `agent_connection_delete` | Retirer un compte absent sans toucher aux autres | Sans reçu | This inference is not authorized. |
| 006 | `agent_connection_function_list` | Lister les règles du compte mémoire | Retour | Champs reçus • agent_id, success, functions |
| 007 | `agent_connection_function_set` | Modifier une règle puis relire son état | Sans reçu | This inference is not authorized. |
| 008 | `agent_connection_get` | Lire le compte mémoire sans ses secrets | Retour | Champs reçus • agent_id, resource_uri, service_code |
| 009 | `agent_connection_list` | Lister les comptes de la cible | Retour | Champs reçus • agent_id, items, service_code |
| 010 | `agent_connection_param_delete` | Supprimer un paramètre absent sans altérer la connexion | Sans reçu | This inference is not authorized. |
| 011 | `agent_connection_params_set` | Modifier uniquement les paramètres autorisés | Sans reçu | This inference is not authorized. |
| 012 | `agent_connection_update` | Activer la connexion de la cible | Sans reçu | This inference is not authorized. |
| 013 | `agent_create` | Créer un agent et contrôler son propriétaire | Refus | Invalid tool arguments. Check the input schema. |
| 014 | `agent_delete` | Refuser la suppression d’un agent inexistant | Refus | Agent unavailable in the delegated management scope. |
| 015 | `agent_get` | Retrouver l’agent 7 par son identifiant | Retour | Champs reçus • agent_id, profile |
| 016 | `agent_group_create` | Créer un groupe nommé Sample group | Retour | Identifiant retourné. |
| 017 | `agent_group_delete` | Supprimer le groupe créé | Retour | Champs reçus • agent_id, group_id, deleted |
| 018 | `agent_group_list` | Lister les groupes visibles | Retour | Liste vide. |
| 019 | `agent_group_update` | Renommer le groupe et conserver ses membres | Retour | Identifiant retourné. |
| 020 | `agent_harness_blockers` | Lister les obstacles au changement de harnais | Retour | Champs reçus • agent_id, active_count, active_work_items |
| 021 | `agent_harness_get` | Lire le harnais effectif de la cible | Retour | Champs reçus • agent_id, id, harness_id |
| 022 | `agent_harness_reset` | Rétablir le harnais par défaut | Retour | Champs reçus • agent_id, id, harness_id |
| 023 | `agent_harness_set` | Sélectionner un harnais autorisé | Refus | This Harness selection is unavailable. |
| 024 | `agent_list` | Lister les agents visibles | Retour | Champs reçus • items, id, agent_id |
| 025 | `agent_options` | Récupérer les gestionnaires proposés | Retour | Champs reçus • agent_id, items, id |
| 026 | `agent_service_list` | Identifier les services de la cible | Retour | Champs reçus • agent_id, items, agent_id |
| 027 | `agent_team_list` | Lister les équipes de la cible | Retour | Liste vide. |
| 028 | `agent_team_set` | Ajouter la cible à une équipe de test | Refus | Agent unavailable in the delegated management scope. |
| 029 | `agent_title_create` | Créer une civilité de test | Retour | Identifiant retourné. |
| 030 | `agent_title_delete` | Supprimer une civilité inutilisée | Retour | Champs reçus • agent_id, title_id, deleted |
| 031 | `agent_title_list` | Lister les civilités | Divergence | Premier tour en erreur après exécution, second réussi. |
| 032 | `agent_title_update` | Renommer la civilité créée | Retour | Identifiant retourné. |
| 033 | `agent_update` | Modifier le prénom de la cible | Refus | Agent unavailable in the delegated management scope. |
| 034 | `team_list` | Lister les équipes accessibles | Retour | Liste vide. |
| 035 | `team_members` | Lire les membres d’une équipe | Refus | Team not found; refresh team_list and select a current team ID |

### 4.2. browser

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 036 | `browser_back` | Revenir à la page précédente | Sans reçu | Browser operation failed. Check the session and destination policy before retrying. |
| 037 | `browser_click` | Cliquer sur un élément de la session | Sans reçu | Invalid browser arguments. |
| 038 | `browser_close` | Fermer la session et vérifier sa libération | Sans reçu | Browser operation failed. Check the session and destination policy before retrying. |
| 039 | `browser_content` | Lire le texte de la page courante | Sans reçu | Browser operation failed. Check the session and destination policy before retrying. |
| 040 | `browser_navigate` | Naviguer vers une URL synthétique | Sans reçu | Browser operation failed. Check the session and destination policy before retrying. |
| 041 | `browser_open` | Ouvrir une page sur un domaine réservé | Sans reçu | Browser operation failed. Check the session and destination policy before retrying. |
| 042 | `browser_press` | Simuler la touche Entrée | Sans reçu | Browser operation failed. Check the session and destination policy before retrying. |
| 043 | `browser_screenshot` | Capturer uniquement la session de test | Sans reçu | Browser operation failed. Check the session and destination policy before retrying. |
| 044 | `browser_scroll` | Faire défiler la page de 200 pixels | Sans reçu | Browser operation failed. Check the session and destination policy before retrying. |
| 045 | `browser_type` | Saisir du texte dans le champ désigné | Sans reçu | Invalid browser arguments. |
| 046 | `search_web` | Rechercher sample et vérifier la disponibilité du moteur | Indisponible | Moteur de recherche indisponible malgré le statut completed. |

### 4.3. calendar

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 047 | `calendar_action_set` | Programmer un rappel avant la réunion | Retour | Champs reçus • id, event_id, recurrence_key |
| 048 | `calendar_actions` | Relire les rappels de la réunion | Retour | Champs reçus • id, event_id, recurrence_key |
| 049 | `calendar_create_event` | Créer une réunion de quinze minutes | Retour | Champs reçus • calendar_id, uid, event_id |
| 050 | `calendar_delete_event` | Supprimer la réunion à sa dernière révision | Retour | Champs reçus • calendar_id, uid, event_id |
| 051 | `calendar_event_get` | Relire la réunion par son UID | Retour | Champs reçus • contact_id, event_id, calendar_id |
| 052 | `calendar_events` | Lister les événements de la période | Retour | Liste vide. |
| 053 | `calendar_find_free_slots` | Trouver trente minutes libres | Refus | Calendar freshness is insufficient; availability is unknown |
| 054 | `calendar_is_available` | Contrôler la disponibilité et la fraîcheur des données | Indisponible | Réponse incomplète. Disponibilité inconnue. |
| 055 | `calendar_list` | Retrouver l’agenda personnel | Retour | Champs reçus • id, resource_uri, personal |
| 056 | `calendar_update_event` | Renommer la réunion en contrôlant la révision | Retour | Champs reçus • calendar_id, uid, event_id |

### 4.4. chat

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 057 | `chat_choice_resolve` | Résoudre un choix en attente | Absent | Déclaré hors Work. |
| 058 | `chat_repository_show` | Afficher le dépôt lié à la salle | Absent | Non exposé dans les configurations testées. |
| 059 | `chat_round_get` | Lire un tour accessible | Sans reçu | This inference is not authorized. |
| 060 | `chat_screenshot` | Vérifier le refus hors écran autorisé | Absent | Déclaré hors Work. |
| 061 | `voice_call_list` | Lister les appels actifs | Retour | Aucun appel actif. |
| 062 | `voice_call_start` | Démarrer un appel sur une salle de test | Absent | Non exposé dans les configurations testées. |
| 063 | `voice_call_stop` | Arrêter un appel ou confirmer son absence | Retour | Aucun appel actif à arrêter. |
| 064 | `voice_turn_get` | Lire un tour vocal précis | Sans reçu | This inference is not authorized. |

### 4.5. console

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 065 | `console_exec` | Refuser puis autoriser une commande et contrôler sa sortie | Retour | Commande refusée puis approuvée. Sortie et code de retour contrôlés. |
| 066 | `console_poll` | Lire la sortie du processus et refuser un autre Work | Retour | Sortie lue. Requête depuis un autre Work refusée. |
| 067 | `console_start` | Ouvrir une commande interactive | Retour | Processus interactif démarré sur le serveur SSH isolé. |
| 068 | `console_status` | Diagnostiquer un hôte arrêté | Retour | Hôte arrêté, reachable=false. |
| 069 | `console_stop` | Interrompre le processus et répéter la demande | Retour | Arrêt confirmé. Deuxième demande vérifiée. |
| 070 | `console_write` | Transmettre une ligne à la session ouverte | Retour | Ligne transmise à la session de test. |

### 4.6. contact

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 071 | `contact_create` | Créer un contact avec adresse synthétique | Retour | Champs reçus • memory_item_id, owner_agent_id, display_name |
| 072 | `contact_get` | Relire le contact créé | Retour | Champs reçus • memory_item_id, owner_agent_id, display_name |
| 073 | `contact_list` | Lister le carnet de l’agent | Retour | Liste vide. |
| 074 | `contact_update` | Modifier le nom du contact | Refus | Contact or address book unavailable. |

### 4.7. document

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 075 | `document_analysis_cancel` | Annuler une analyse existante | Sans reçu | This inference is not authorized. |
| 076 | `document_analysis_get` | Lire son état | Sans reçu | This inference is not authorized. |
| 077 | `document_analyze` | Poser une question sur un document | Sans reçu | This inference is not authorized. |
| 078 | `document_chart` | Créer un histogramme à une barre | Retour | Champs reçus • html |
| 079 | `document_revision_compare` | Comparer deux révisions du même document | Refus | Invalid tool arguments. Check the input schema. |
| 080 | `document_revision_list` | Lister les révisions d’un document | Refus | Invalid tool arguments. Check the input schema. |
| 081 | `document_share` | Partager avec un destinataire unique | Sans reçu | Specify exactly one document recipient. |
| 082 | `document_sharing` | Lire les droits de partage | Sans reçu | This inference is not authorized. |
| 083 | `document_show` | Présenter le document à l’utilisateur | Absent | Déclaré hors Work. |

### 4.8. file_sharing

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 084 | `dataset_query` | Interroger un jeu de données par URI | Refus | Invalid tool arguments. Check the input schema. |
| 085 | `file_append` | Ajouter une ligne à la révision attendue | Refus | Invalid directory arguments. |
| 086 | `file_copy` | Copier le document vers une nouvelle URI | Refus | Invalid directory arguments. |
| 087 | `file_create` | Créer un document texte puis récupérer son URI | Retour | Document créé et relu dans un Work avec modèle réel. |
| 088 | `file_delete` | Supprimer un document inexistant sans effet | Sans reçu | This inference is not authorized. |
| 089 | `file_edit` | Remplacer une seule ligne | Refus | Invalid directory arguments. |
| 090 | `file_info` | Relire les métadonnées de l’URI créée | Retour | Métadonnées lues dans le Work créateur. Refus sur un autre Work. |
| 091 | `file_list` | Lister le dossier racine | Refus | Invalid tool arguments. |
| 092 | `file_move` | Déplacer une ressource vers la destination | Sans reçu | This inference is not authorized. |
| 093 | `file_read` | Lire et retrouver Citrus47 dans le Work créateur | Retour | Lecture de Citrus47 réussie dans le même Work. Refus sur un autre Work. |
| 094 | `file_rename` | Renommer sous contrôle de version | Refus | Invalid directory arguments. |
| 095 | `file_schemes` | Lister les schémas URI accessibles | Retour | Champs reçus • schemes, scheme, label |
| 096 | `file_search` | Rechercher Sample par nom | Retour | Aucun résultat pour Sample. Indexation exclue. |
| 097 | `file_to_pdf` | Exporter le document en PDF | Absent | Non exposé dans les configurations testées. |
| 098 | `file_write` | Remplacer le contenu à la révision attendue | Refus | Invalid directory arguments. |

### 4.9. galaris

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 099 | `documentation_catalog` | Lister les corpus de documentation | Retour | Champs reçus • uri, corpus_revision |
| 100 | `documentation_search` | Retrouver une page par mot-clé | Absent | Non exposé dans les configurations testées. |
| 101 | `incident_get` | Ouvrir un incident précis | Sans reçu | This inference is not authorized. |
| 102 | `incidents_list` | Lister les incidents visibles | Divergence | Liste reçue au premier passage. Outil terminé puis Work en erreur au second. |
| 103 | `llm_call` | Relire un appel réel du banc de test | Retour | Champs reçus • id, inference_attempt_id, api_token_label |
| 104 | `llm_calls` | Filtrer le journal par dates | Divergence | Une erreur d’autorisation après exécution et un premier essai sans reçu. |

### 4.10. goal

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 105 | `goal_ask_referrer` | Demander une précision au référent | Absent | Non exposé dans les configurations testées. |
| 106 | `goal_complete` | Clôturer un objectif à sa révision courante | Sans reçu | This inference is not authorized. |
| 107 | `goal_create` | Créer un objectif pour la cible | Sans reçu | Invalid Goal parameters |
| 108 | `goal_delete` | Supprimer un objectif de test | Sans reçu | This inference is not authorized. |
| 109 | `goal_pause` | Suspendre un objectif actif | Sans reçu | This inference is not authorized. |
| 110 | `goal_resume` | Réactiver un objectif suspendu | Sans reçu | This inference is not authorized. |
| 111 | `goal_retrospective_evidence` | Lire les preuves de rétrospective | Absent | Non exposé dans les configurations testées. |
| 112 | `goal_retrospective_learn` | Enregistrer une leçon issue du Work | Absent | Non exposé dans les configurations testées. |
| 113 | `goal_retrospective_record` | Sauvegarder le bilan de suivi | Absent | Non exposé dans les configurations testées. |
| 114 | `goal_run_now` | Déclencher une exécution immédiate | Sans reçu | This inference is not authorized. |
| 115 | `goal_update` | Modifier un objectif sous contrôle de révision | Sans reçu | This inference is not authorized. |
| 116 | `goal_update_suivi` | Modifier le suivi de l’objectif | Sans reçu | This inference is not authorized. |

### 4.11. lab

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 117 | `lab_campaign_get` | Lire une campagne par identifiant | Refus | Invalid tool arguments. Check the input schema. |
| 118 | `lab_campaign_list` | Lister les campagnes d’une exécution | Refus | Invalid tool arguments. Check the input schema. |
| 119 | `lab_case_create` | Créer un cas dans le jeu de test | Sans reçu | This inference is not authorized. |
| 120 | `lab_case_delete` | Retirer un cas à sa révision courante | Sans reçu | This inference is not authorized. |
| 121 | `lab_case_duplicate` | Dupliquer un cas sans écraser sa source | Sans reçu | This inference is not authorized. |
| 122 | `lab_case_get` | Retrouver le cas par son identifiant | Refus | Invalid tool arguments. Check the input schema. |
| 123 | `lab_case_import` | Importer un cas depuis une source autorisée | Sans reçu | Invalid Lab capture source. |
| 124 | `lab_case_list` | Lister les cas du jeu créé | Retour | Liste vide. |
| 125 | `lab_case_restore_source` | Restaurer le cas depuis sa source | Sans reçu | This inference is not authorized. |
| 126 | `lab_case_update` | Éditer le contenu du cas | Sans reçu | This inference is not authorized. |
| 127 | `lab_content_read` | Lire une ressource du Lab | Sans reçu | Invalid Lab resource. |
| 128 | `lab_dataset_clone` | Cloner le jeu de test | Retour | Champs reçus • id, revision, mechanism |
| 129 | `lab_dataset_create` | Créer un jeu pour le dispatcher | Retour | Champs reçus • id, revision, mechanism |
| 130 | `lab_dataset_delete` | Supprimer le clone | Retour | Champs reçus • deleted, dataset_id |
| 131 | `lab_dataset_generate` | Générer un jeu synthétique | Absent | Non exposé dans les configurations testées. |
| 132 | `lab_dataset_get` | Relire le jeu créé | Retour | Champs reçus • id, revision, mechanism |
| 133 | `lab_dataset_list` | Lister les jeux disponibles | Retour | Liste vide. |
| 134 | `lab_dataset_update` | Renommer le jeu | Retour | Champs reçus • id, revision, mechanism |
| 135 | `lab_expected_generate` | Produire la réponse attendue d’un cas | Absent | Non exposé dans les configurations testées. |
| 136 | `lab_get` | Lire la définition du mécanisme | Retour | Champs reçus • key, contract, key |
| 137 | `lab_input_preview` | Prévisualiser les entrées d’un cas | Refus | Invalid tool arguments. Check the input schema. |
| 138 | `lab_list` | Lister les mécanismes du Lab | Retour | Champs reçus • items, key, executor |
| 139 | `lab_models` | Lister les modèles du mécanisme | Retour | Champs reçus • candidates, id, label |
| 140 | `lab_operation_cancel` | Annuler une opération en cours | Sans reçu | This inference is not authorized. |
| 141 | `lab_operation_get` | Lire l’état de l’opération | Refus | Invalid tool arguments. Check the input schema. |
| 142 | `lab_process_campaign_cancel` | Annuler une campagne Process | Sans reçu | This inference is not authorized. |
| 143 | `lab_process_campaign_get` | Lire le détail de la campagne Process | Refus | Invalid tool arguments. Check the input schema. |
| 144 | `lab_process_campaign_start` | Démarrer une campagne Process | Sans reçu | Invalid Process campaign or synthetic Dataset. |
| 145 | `lab_process_dataset_create` | Créer un jeu de cas Process | Refus | Invalid directory arguments. |
| 146 | `lab_process_dataset_generate` | Générer les cas d’un processus | Sans reçu | This inference is not authorized. |
| 147 | `lab_prompt_defaults` | Lire les instructions par défaut | Retour | Champs reçus • configuration, system_prompt |
| 148 | `lab_review_get` | Ouvrir une revue de résultat | Refus | Invalid tool arguments. Check the input schema. |
| 149 | `lab_review_list` | Lister les revues de campagne | Refus | Invalid tool arguments. Check the input schema. |
| 150 | `lab_review_submit` | Soumettre une revue de test | Sans reçu | This inference is not authorized. |
| 151 | `lab_run_analyze` | Analyser les résultats d’une exécution | Absent | Non exposé dans les configurations testées. |
| 152 | `lab_run_cancel` | Annuler une exécution du Lab | Sans reçu | This inference is not authorized. |
| 153 | `lab_run_compare` | Comparer deux exécutions selon un axe | Refus | Invalid tool arguments. Check the input schema. |
| 154 | `lab_run_delete` | Supprimer une exécution terminée | Sans reçu | This inference is not authorized. |
| 155 | `lab_run_get` | Lire le détail d’une exécution | Refus | Invalid tool arguments. Check the input schema. |
| 156 | `lab_run_list` | Lister les exécutions du jeu | Retour | Liste vide. |
| 157 | `lab_run_rejudge` | Réévaluer un résultat | Absent | Non exposé dans les configurations testées. |
| 158 | `lab_run_results` | Lire la page de résultats | Refus | Invalid tool arguments. Check the input schema. |
| 159 | `lab_run_resume` | Reprendre une exécution suspendue | Absent | Non exposé dans les configurations testées. |
| 160 | `lab_run_start` | Démarrer le banc sur un jeu | Absent | Non exposé dans les configurations testées. |
| 161 | `lab_source_list` | Lister les sources disponibles | Retour | Champs reçus • items, source_id, source_kind |
| 162 | `lab_topic_agent_list` | Lister les agents pour le classement | Retour | Liste vide. |
| 163 | `lab_topic_messages_import` | Importer des messages synthétiques | Sans reçu | A full, non-empty message range is required. |
| 164 | `lab_topic_messages_preview` | Prévisualiser les messages sélectionnés | Refus | Invalid tool arguments. Check the input schema. |
| 165 | `lab_topic_person_list` | Lister les personnes liées à un agent | Retour | Liste vide. |
| 166 | `lab_work_add` | Ajouter un Work au corpus | Sans reçu | This inference is not authorized. |
| 167 | `lab_work_analyze` | Analyser le Work du corpus | Absent | Non exposé dans les configurations testées. |
| 168 | `lab_work_candidates` | Lister les Works candidats | Retour | Champs reçus • items, work_id, revision |
| 169 | `lab_work_diagnoses` | Relire les diagnostics du Work | Sans reçu | This inference is not authorized. |
| 170 | `lab_work_list` | Lister le corpus de Works | Retour | Liste vide. |
| 171 | `lab_work_remove` | Retirer le Work du corpus | Sans reçu | This inference is not authorized. |

### 4.12. mail

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 172 | `mail_connection_status` | Vérifier la connexion à la boîte de test | Absent | Non exposé dans les configurations testées. |
| 173 | `mail_forward` | Transférer un message vers un destinataire fictif | Absent | Non exposé dans les configurations testées. |
| 174 | `mail_get` | Lire un message par référence | Absent | Non exposé dans les configurations testées. |
| 175 | `mail_list_mailboxes` | Lister les dossiers du compte | Absent | Non exposé dans les configurations testées. |
| 176 | `mail_move` | Déplacer un message entre deux dossiers | Absent | Non exposé dans les configurations testées. |
| 177 | `mail_process` | Traiter un message synthétique | Absent | Non exposé dans les configurations testées. |
| 178 | `mail_reply` | Répondre au fil de test | Absent | Non exposé dans les configurations testées. |
| 179 | `mail_search` | Rechercher un message par sujet | Absent | Non exposé dans les configurations testées. |
| 180 | `mail_send` | Envoyer vers une boîte de test isolée | Absent | Non exposé dans les configurations testées. |
| 181 | `mail_set_flags` | Modifier le drapeau de lecture | Absent | Non exposé dans les configurations testées. |
| 182 | `mail_trash` | Déplacer le message dans la corbeille | Absent | Non exposé dans les configurations testées. |

### 4.13. memory

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 183 | `memory_forget` | Oublier le souvenir créé et contrôler son propriétaire | Retour | Champs reçus • memory_id, resources_deleted |
| 184 | `memory_remember` | Enregistrer la couleur Cerulean | Retour | Fait de test accepté et identifiant retourné. |
| 185 | `memory_summarize` | Résumer les souvenirs autorisés | Absent | Non exposé dans les configurations testées. |
| 186 | `memory_upcoming` | Lister les rappels à venir | Retour | Liste vide. |

### 4.14. messenger

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 187 | `messenger_list_rooms` | Lister les salles accessibles | Retour | Champs reçus • channel, count, rooms |
| 188 | `messenger_room_history` | Lire l’historique de la salle | Absent | Non exposé dans les configurations testées. |
| 189 | `messenger_room_send_file` | Partager un fichier dans la salle synthétique | Absent | Non exposé dans les configurations testées. |
| 190 | `messenger_room_send_message` | Publier dans une salle de test | Absent | Non exposé dans les configurations testées. |
| 191 | `messenger_search_users` | Rechercher un utilisateur du banc | Retour | Compte de test retrouvé. |
| 192 | `messenger_send_audio_message` | Envoyer un son synthétique | Absent | Non exposé dans les configurations testées. |
| 193 | `messenger_send_file_to_user` | Transmettre un fichier à un compte fictif | Absent | Non exposé dans les configurations testées. |
| 194 | `messenger_send_message_to_user` | Contrôler le refus pour un destinataire inconnu | Sans reçu | This inference is not authorized. |

### 4.15. multimedia

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 195 | `audio_listen` | Écouter un extrait synthétique | Absent | Non exposé dans les configurations testées. |
| 196 | `audio_transcribe` | Transcrire une phrase de test | Absent | Non exposé dans les configurations testées. |
| 197 | `image_from_pdf` | Extraire la première page du PDF | Absent | Non exposé dans les configurations testées. |
| 198 | `image_generate` | Générer une image sur le modèle autorisé | Absent | Non exposé dans les configurations testées. |
| 199 | `image_read` | Lire une image de test | Absent | Non exposé dans les configurations testées. |
| 200 | `multimedia_get_run` | Relire une génération par identifiant | Sans reçu | This inference is not authorized. |
| 201 | `music_generate` | Produire un court thème musical | Absent | Non exposé dans les configurations testées. |
| 202 | `sound_generate` | Produire un bruitage | Absent | Non exposé dans les configurations testées. |
| 203 | `video_read` | Décrire la séquence de test | Absent | Non exposé dans les configurations testées. |

### 4.16. process

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 204 | `process_activity_complete` | Terminer une activité assignée | Absent | Non exposé dans les configurations testées. |
| 205 | `process_activity_question` | Poser une question dans une activité | Absent | Non exposé dans les configurations testées. |
| 206 | `process_admin_analyze_run` | Analyser une exécution administrée | Sans reçu | This inference is not authorized. |
| 207 | `process_admin_cancel_run` | Interrompre une exécution administrée | Sans reçu | This inference is not authorized. |
| 208 | `process_admin_create` | Créer une liaison de workflow | Sans reçu | This inference is not authorized. |
| 209 | `process_admin_delete` | Supprimer une liaison de test | Sans reçu | This inference is not authorized. |
| 210 | `process_admin_delete_run` | Supprimer une exécution terminée | Sans reçu | This inference is not authorized. |
| 211 | `process_admin_engines` | Lister les moteurs de processus | Retour | Champs reçus • id, code, label |
| 212 | `process_admin_get` | Lire une liaison | Sans reçu | This inference is not authorized. |
| 213 | `process_admin_get_run` | Lire une exécution administrée | Sans reçu | This inference is not authorized. |
| 214 | `process_admin_list` | Lister les liaisons | Retour | Liste vide. |
| 215 | `process_admin_list_runs` | Lister les exécutions administrées | Retour | Liste vide. |
| 216 | `process_admin_refresh_run` | Actualiser le statut distant | Sans reçu | This inference is not authorized. |
| 217 | `process_admin_retry_run` | Relancer une exécution échouée | Sans reçu | This inference is not authorized. |
| 218 | `process_admin_start` | Démarrer un workflow pour la cible | Sans reçu | This inference is not authorized. |
| 219 | `process_admin_sync` | Synchroniser les processus déclarés | Sans reçu | This inference is not authorized. |
| 220 | `process_admin_update` | Modifier une liaison | Sans reçu | Invalid Process arguments |
| 221 | `process_analyze_run` | Analyser un parcours de test | Sans reçu | This inference is not authorized. |
| 222 | `process_archive` | Archiver un modèle de processus | Sans reçu | This inference is not authorized. |
| 223 | `process_create` | Créer un processus de test | Sans reçu | Invalid Process arguments |
| 224 | `process_history` | Lister son historique | Sans reçu | This inference is not authorized. |
| 225 | `process_pending` | Retrouver les demandes en attente | Absent | Déclaré hors Work. |
| 226 | `process_prepare` | Préparer les entrées du workflow | Absent | Déclaré hors Work. |
| 227 | `process_respond` | Répondre à une demande en attente | Absent | Déclaré hors Work. |
| 228 | `process_restore` | Restaurer une révision du processus | Sans reçu | This inference is not authorized. |
| 229 | `process_run_cancel` | Annuler une instance | Sans reçu | This inference is not authorized. |
| 230 | `process_run_children` | Lister les instances enfants | Sans reçu | This inference is not authorized. |
| 231 | `process_run_control` | Demander un changement d’état | Sans reçu | This inference is not authorized. |
| 232 | `process_run_metrics` | Lire les métriques du processus | Sans reçu | This inference is not authorized. |
| 233 | `process_run_occurrence` | Lire une occurrence | Sans reçu | This inference is not authorized. |
| 234 | `process_run_retry` | Relancer avec clé d’idempotence | Sans reçu | This inference is not authorized. |
| 235 | `process_run_signal` | Transmettre un événement corrélé | Sans reçu | Invalid Process arguments |
| 236 | `process_share` | Partager le modèle avec la cible | Sans reçu | This inference is not authorized. |
| 237 | `process_start` | Démarrer le processus désigné | Sans reçu | This inference is not authorized. |
| 238 | `process_start_conversation` | Démarrer depuis un échange lié | Absent | Déclaré hors Work. |
| 239 | `process_update` | Mettre à jour sous contrôle de révision | Sans reçu | This inference is not authorized. |
| 240 | `process_validate` | Vérifier le refus d’un XML incomplet | Refus | Invalid tool arguments. Check the input schema. |

### 4.17. project

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 241 | `project_archive` | Archiver une tâche existante | Refus | Project task unavailable or changed. Check current access and version. |
| 242 | `project_attach` | Joindre une ressource par URI | Refus | Project task unavailable or changed. Check current access and version. |
| 243 | `project_catalog` | Lister statuts et catégories | Retour | Champs reçus • projects, statuses, id |
| 244 | `project_comment` | Ajouter un commentaire à la tâche | Retour | Identifiant retourné. |
| 245 | `project_configure` | Créer un statut de test | Retour | Identifiant retourné. |
| 246 | `project_create` | Créer une tâche et vérifier sa présence en base | Divergence | 4 créations persistées. 4 erreurs d’autorisation après exécution. |
| 247 | `project_edit` | Renommer puis relire la tâche | Divergence | 2 renommages persistés malgré 2 erreurs d’autorisation. |
| 248 | `project_get` | Lire une tâche et ses droits | Retour | Champs reçus • id, title, status |
| 249 | `project_link` | Lier deux tâches de test | Retour | Identifiant retourné. |
| 250 | `project_list` | Lister les tâches du projet | Retour | Liste vide obtenue sur le premier essai. |
| 251 | `project_move` | Déplacer une tâche sous une autre | Retour | Identifiant retourné. |
| 252 | `project_preview` | Prévisualiser le changement de parent | Retour | Champs reçus • old_parent_id, new_parent_id, lock_version |
| 253 | `project_share` | Modifier le partage d’une tâche | Refus | Project task unavailable or changed. Check current access and version. |
| 254 | `project_time` | Saisir trente minutes de travail | Retour | Identifiant retourné. |
| 255 | `project_transfer` | Changer le propriétaire de la tâche | Refus | Project task unavailable or changed. Check current access and version. |
| 256 | `project_transition` | Faire progresser son statut | Refus | Project task unavailable or changed. Check current access and version. |
| 257 | `project_unlink` | Supprimer une relation existante | Refus | Project task unavailable or changed. Check current access and version. |

### 4.18. rest

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 258 | `rest_request` | Interroger un point REST synthétique | Absent | Non exposé dans les configurations testées. |

### 4.19. service

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 259 | `service_catalog_refresh` | Actualiser le catalogue de services | Sans reçu | Invalid Service connection change. |
| 260 | `service_connection_create` | Ajouter un compte avec contrôle de version | Refus | Invalid directory arguments. |
| 261 | `service_connection_delete` | Supprimer un compte de test | Refus | Invalid directory arguments. |
| 262 | `service_connection_function_list` | Lister les fonctions du compte | Retour | Champs reçus • total, offset, limit |
| 263 | `service_connection_function_set` | Changer l’état d’une fonction du compte | Refus | Invalid directory arguments. |
| 264 | `service_connection_get` | Lire la connexion sans secret | Retour | Champs reçus • connection, agent_id, effective_params |
| 265 | `service_connection_list` | Lister les comptes visibles | Retour | Champs reçus • success, total, offset |
| 266 | `service_connection_param_delete` | Retirer un paramètre du compte | Refus | Invalid directory arguments. |
| 267 | `service_connection_params_set` | Mettre à jour les paramètres du compte | Refus | Invalid directory arguments. |
| 268 | `service_connection_test` | Tester une connexion déclarée | Sans reçu | This inference is not authorized. |
| 269 | `service_connection_update` | Modifier l’activation du compte | Refus | Invalid directory arguments. |
| 270 | `service_create` | Créer une définition de service | Sans reçu | This inference is not authorized. |
| 271 | `service_delete` | Refuser la suppression d’un service absent | Refus | Invalid directory arguments. |
| 272 | `service_function_get` | Lire la définition d’une fonction | Retour | Champs reçus • function, name, capability_kind |
| 273 | `service_function_list` | Lister les fonctions du service | Retour | Champs reçus • total, offset, limit |
| 274 | `service_function_set` | Modifier une règle globale de fonction | Refus | Invalid directory arguments. |
| 275 | `service_get` | Lire le service mémoire | Retour | Champs reçus • success, service_code, tool |
| 276 | `service_global_params_set` | Mettre à jour les paramètres globaux | Refus | Invalid directory arguments. |
| 277 | `service_impact` | Prévisualiser les effets d’une modification | Retour | Champs reçus • connections, total, offset |
| 278 | `service_list` | Lister les services administrables | Retour | Champs reçus • success, total, offset |
| 279 | `service_mcp_test` | Tester une configuration MCP | Sans reçu | This inference is not authorized. |
| 280 | `service_update` | Modifier une définition de service | Refus | Invalid directory arguments. |
| 281 | `services_list` | Lister les outils proposés par service | Retour | Outils regroupés par service. |

### 4.20. skills

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 282 | `skill_delete` | Supprimer une Skill inexistante sans effet | Sans reçu | This inference is not authorized. |
| 283 | `skill_read` | Lire le guide privé affecté à l’agent | Retour | Guide privé lu par son agent. Autre agent refusé. |
| 284 | `skill_release_ownership` | Libérer la propriété du paquet de test | Sans reçu | This inference is not authorized. |
| 285 | `skill_set_authorization` | Modifier une affectation de Skill | Sans reçu | This inference is not authorized. |
| 286 | `skill_set_category_authorization` | Modifier une affectation par catégorie | Sans reçu | This inference is not authorized. |
| 287 | `skill_set_enabled` | Activer la Skill personnelle | Sans reçu | This inference is not authorized. |
| 288 | `skill_update` | Renommer le paquet à la bonne révision | Sans reçu | This inference is not authorized. |
| 289 | `skills_list` | Lister les Skills accessibles | Retour | Champs reçus • id, code, owner_agent_id |
| 304 | `skill_tool_guide_read_file` | Parcourir les fichiers du guide affecté | Retour | SKILL.md trouvé, 84 octets. |

### 4.21. topic

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 290 | `topic_create` | Créer un sujet synthétique | Retour | Création avec pilote enregistré internal. Exécution Claude. |
| 291 | `topic_item_move` | Déplacer un élément entre deux sujets | Sans reçu | This inference is not authorized. |
| 292 | `topic_items_list` | Lister les éléments du sujet créé | Retour | Liste vide reçue pour le sujet créé. |
| 293 | `topic_list` | Lister les sujets accessibles | Retour | Exposé uniquement avec pilote enregistré internal dans ces essais. |
| 294 | `topic_merge` | Fusionner deux sujets | Sans reçu | This inference is not authorized. |
| 295 | `topic_split` | Extraire un sous-ensemble dans un nouveau sujet | Sans reçu | This inference is not authorized. |
| 296 | `topic_update` | Renommer le sujet créé | Retour | Champs reçus • id, revision, title |

### 4.22. work

| N° | Outil | Scénario cible | Bilan | Observation |
|---:|---|---|---|---|
| 297 | `work_cancel` | Annuler un Work de test | Refus | Invalid tool arguments. Check the input schema. |
| 298 | `work_get` | Lire un Work antérieur du même agent | Refus | Invalid tool arguments. Check the input schema. |
| 299 | `work_list` | Lister les Works autorisés | Absent | Déclaré hors Work. |
| 300 | `work_pause` | Mettre en pause le Work désigné | Refus | Invalid tool arguments. Check the input schema. |
| 301 | `work_resume` | Reprendre le Work désigné | Refus | Invalid tool arguments. Check the input schema. |
| 302 | `work_run` | Demander une délégation à une cible absente | Sans reçu | Peer Work unavailable or invalid objective |
| 303 | `work_update` | Ajouter un jalon au Work courant | Divergence | 3 appels marqués terminés, puis 3 erreurs d’autorisation. |

## 5. Rejeu après correction

### 5.1. Écritures et contexte dynamique

Le tableau 4 et le CSV conservent les essais initiaux. Sur une base neuve, le même scénario a reproduit trois écritures marquées `completed` avec un Work en erreur et aucun reçu transmis au modèle. Le contrôle du catalogue échouait après la transaction.

| Outil | Cause et correction | Résultat du rejeu ciblé |
|---|---|---|
| `project_create` | L’aperçu des tâches change à la création. L’empreinte porte sur la déclaration stable et les droits. Le serveur compare l’aperçu envoyé avec les tâches actuellement visibles par l’agent avant l’appel au modèle. | Identifiant reçu et Work terminé avec succès. |
| `project_edit` | Renommer la tâche modifie le même aperçu. | Identifiant reçu et Work terminé avec succès. Une seule tâche en base avec le nouveau titre et la version 2. |
| `work_update` | Le premier jalon fait passer le suivi de `direct` à `tracked`. Le catalogue de la tentative reste stable après un reçu positif de progression. L’exécution d’une délégation garde ses conditions initiales. | Premier jalon enregistré en révision 1, reçu transmis et Work terminé avec succès. |

### 5.2. Erreurs récupérables

Dans le banc sans moteur de recherche, `search_web` signale désormais une erreur au CLI sur le chemin direct. Le Work peut terminer en indiquant que la recherche est indisponible. Une réponse vide valide reste un succès. Des résultats partiels restent utilisables avec leur avertissement.

Les propositions de modification de service passent par une vérification avant toute réservation. En cas de cible inaccessible ou d’arguments invalides à cette étape, le serveur annule la vérification et renvoie un refus. Les erreurs après réservation, les conflits de décision et la perte du droit d’utiliser l’outil interrompent toujours le traitement. Aucun nouvel essai automatique d’écriture n’est ajouté.

### 5.3. Comparaison à périmètre constant

Le [CSV de comparaison](rejeu-claude-agent-outils.csv) reprend la première vague sur base vierge, un scénario par nom, hors Work de découverte du catalogue. Le CLI Claude Code utilise un fournisseur simulé. Six agents travaillent en parallèle. Le bilan cumulé des 680 essais en section 1 comprend des variantes supplémentaires et ne sert donc pas de dénominateur ici.

| Classe | Avant | Après |
|---|---:|---:|
| Retour technique avec succès du Work | 58 | 60 |
| Refus transmis au modèle | 81 | 136 |
| Appel sans reçu | 102 | 46 |
| Journal terminé puis Work en erreur | 2 | 1 |
| Absent du catalogue de cette configuration | 61 | 61 |
| Total | 304 | 304 |

Sur 243 noms exposés, 196 ont rendu une réponse exploitable par la boucle, dont 136 refus. **56 appels auparavant sans reçu ont renvoyé un refus.** Seul `work_get` a changé d’arguments dans cette vague. L’appel vide lit le Work courant et une référence explicite invalide fournit le format attendu. Les scénarios projet sur base vierge restent des refus. Les écritures avec projet accessible sont testées séparément en 5.1.

### 5.4. Limites observées

- Sur les 46 appels sans reçu, 33 ont signalé un défaut d’autorisation, 8 une opération de navigateur indisponible, 2 des arguments de navigateur invalides. Les 3 autres concernent le journal de `calendar_list`, les arguments de `llm_calls` et la délégation `work_run` vers un agent absent. Un appel en attente ne doit jamais provoquer une relance automatique d’écriture.
- `agent_title_list` a terminé dans le journal puis échoué dans le CLI. Sur une deuxième base et en série, `agent_title_list` et `calendar_list` réussissent. La cause intermittente reste ouverte.
- Le passage en série confirme notamment les échecs de `agent_connection_create`, `lab_case_create`, `lab_dataset_clone`, `lab_dataset_update`, `process_admin_get`, `llm_calls` et `work_run`. Les cibles sont synthétiques. Certains scénarios demandent délibérément une ressource absente.
- Les comptes externes réels, la sélection autonome par chaque LLM et l’isolation de tous les connecteurs restent en dehors de ce rejeu. Les 61 noms absents ne sont pas activés de force.

### 5.5. Contrôles de régression

Les 28 contrôles ciblés ont réussi. Ils regroupent 17 tests unitaires, cinq parcours PostgreSQL avec le CLI Claude Code et six contrôles PostgreSQL sur les autorisations, les reçus, les mutations et le répertoire de fichiers. Le [parcours des écritures](../../back/app/work/native_router/tests/claude/writes.rs) vérifie dans un seul Work la création puis la modification d’une seule tâche, le premier jalon, le refus d’une référence de Work invalide, la lecture corrigée avec `{}` et le rejet d’une suppression de cible absente sans création d’autorisation. Le contrôle d’architecture a réussi. Ces résultats ne couvrent pas la suite complète.

## 6. Deuxième rejeu

### 6.1. Résultats par outil

Le [journal du deuxième rejeu](rejeu-claude-agent-outils-2.csv) compare les 304 mêmes noms et les mêmes arguments à la section 5. Le CLI Claude Code, le serveur Galaris et PostgreSQL sont réels. Un fournisseur simulé demande chaque appel, puis reçoit le résultat. Ce protocole ne mesure pas la sélection spontanée de l’outil par un modèle.

| Classe | Rejeu 1 | Rejeu 2 |
|---|---:|---:|
| Retour technique et Work terminé | 60 | 60 |
| Refus reçu par le modèle et Work terminé | 136 | 180 |
| Appel sans reçu | 46 | 1 |
| Journal terminé puis Work en erreur | 1 | 2 |
| Absent du catalogue testé | 61 | 61 |
| Total | 304 | 304 |

Sur 45 appels sortis de la catégorie « sans reçu », 44 aboutissent à un refus et un seul fournit désormais les données demandées, `llm_calls`. En sens inverse, `agent_harness_get` a terminé dans le journal puis échoué dans le CLI. La même divergence persiste pour `agent_title_list`. Ces deux lectures ont réussi en série sur une nouvelle base. Les modifications concurrentes de ces ressources sont une piste à vérifier.

### 6.2. Reprise et refus

- `llm_calls` accepte des dates seules, bornes incluses en UTC. À la reprise, Galaris vérifie la visibilité actuelle des identifiants du reçu dans la fenêtre initiale. De nouveaux appels peuvent entrer en tête du classement sans invalider la page observée.
- Les erreurs identifiées avant exécution du navigateur et les délégations invalides après annulation de la transaction locale ont un reçu vérifiable. Une perte de réponse après exécution reste un effet à contrôler. Aucune relance automatique ne découle de ce diagnostic.
- Les opérations soumises à autorisation peuvent signaler une cible absente ou inaccessible avant réservation. Le diagnostic ne précise pas si la cible existe. La vérification d’une décision déjà enregistrée reste obligatoire.
- Pour `calendar_list`, le journal PostgreSQL de cette base synthétique identifie le refus de `FOR UPDATE NOWAIT` sur `connections` pendant la première création de l’agenda. Le même scénario en série réussit. La section 7 suit la correction.

### 6.3. Lectures et accès croisés

Trois agents lancés en parallèle ont chacun ouvert une session, lu la page, cliqué, saisi du texte, pressé une touche, défilé, navigué, effectué un retour, capturé la page, consulté la capture avec `file_info` puis fermé leur session. Le fournisseur LLM et le serveur HTTP du navigateur sont simulés. Le serveur vérifie le propriétaire de chaque session. Galaris enregistre les captures dans son stockage de fichiers privé.

Les 33 appels légitimes ont abouti. Un second parcours a ajouté trois demandes `file_info` sur la capture d’un autre agent avant la fermeture. Trois refus, trois sessions distinctes, trois URI distinctes et trois Works terminés. La vérification porte sur les URI de captures et sur le rattachement au propriétaire dans ce parcours. Elle ne démontre pas à elle seule une isolation générale.

Le schéma de `file_create` exposé ici accepte `document://` et `data://`. L’essai avec `file://` a été refusé. Avec `document://`, trois agents ont créé un document du même nom avec des contenus distincts puis réutilisé chacun leur URI via `file_info` et `file_read`. Les contenus correspondent. Les 12 appels, dont `file_schemes`, ont réussi. L’ajout de `file_list` sur `galaris://work/` donne un résultat différent. Deux Works sur trois échouent après cinq opérations marquées terminées. La cause reste à établir.

## 7. Troisième rejeu

### 7.1. Initialisation de l’agenda

La création du premier agenda interne utilise désormais la contrainte d’unicité de l’agenda actif par défaut. Les connexions autorisées restent verrouillées en lecture. Les agendas externes conservent leur procédure de résolution des comptes. Le [test avec le CLI](../../back/app/work/native_router/tests/claude/calendar.rs) maintient un verrou partagé depuis une seconde transaction pendant la première consultation, contrôle la présence d’un seul agenda par défaut puis vérifie la programmation du rappel.

### 7.2. Résultats

Le [journal par outil](rejeu-claude-agent-outils-3.csv) reprend les mêmes 304 noms et arguments. Sur les 243 noms exposés, 61 ont donné un retour technique avec succès du Work, 180 ont transmis un refus, aucun ne reste en attente et 2 présentent une divergence. Les 61 autres noms restent absents. `calendar_list` réussit. Les refus sur des URI de fichiers invalides indiquent maintenant comment récupérer une URI autorisée. Un refus ne démontre ni la réussite de la correction par le modèle, ni le fonctionnement du cas positif.

### 7.3. Écarts et concurrence

- `agent_avatar_delete` est terminé dans le journal mais le Work échoue au contrôle d’autorisation. `agent_title_list` est terminé dans le journal puis échoue dans le CLI. Les deux appels réussissent en série sur des données neuves. Une nouvelle base isole ce rejeu d’une éventuelle écriture déjà effectuée. Ne jamais en déduire qu’il faut répéter la suppression sur le même compte.
- Quatre lots de six lectures simultanées sans mutation demandée sur la cible ont réussi. Avec le premier appel de découverte, les 25 Works ont tous fourni un résultat. Le lot rassemble `agent_get`, `agent_harness_get`, `agent_title_list`, `calendar_list`, `llm_calls` et `team_list`.
- Les trois agents ont de nouveau réussi le parcours de navigation avec accès croisé refusé et celui des documents de même nom. L’ajout de `file_list` sur `galaris://work/` reproduit les deux échecs en parallèle. Le parcours des cinq outils réussit trois fois sur trois en série. La page contient notamment la révision, le statut et la date de modification des Works, et son ordre varie avec leur activité.

## 8. Quatrième rejeu

### 8.1. Résultat du 23 décembre 2026

Le [journal détaillé du quatrième rejeu](rejeu-claude-agent-outils-4.csv) permet de retrouver chaque nom, les arguments, l’exposition, le reçu, le statut du Work et un extrait du diagnostic. Même configuration synthétique et mêmes arguments sur les quatre passages. Le tableau compte une ligne par nom et exclut le Work supplémentaire de découverte du catalogue.

| Résultat | Rejeu 1 | Rejeu 2 | Rejeu 3 | Rejeu 4 |
|---|---:|---:|---:|---:|
| Retour technique et Work terminé | 60 | 60 | 61 | 63 |
| Refus transmis et Work terminé | 136 | 180 | 180 | 180 |
| Appel sans reçu | 46 | 1 | 0 | 0 |
| Journal terminé puis Work en erreur | 1 | 2 | 2 | 0 |
| Nom absent du catalogue | 61 | 61 | 61 | 61 |
| Total | 304 | 304 | 304 | 304 |

Sur le dernier passage, les 243 appels exposés ont tous rendu un résultat au modèle et terminé leur Work. Sur les 46 anciens cas sans reçu, seuls `calendar_list` et `llm_calls` fournissent les données demandées. Les 44 autres produisent un refus. Les essais de lecture et de suppression du catalogue d’agents ont réussi cette fois-ci. Les divergences intermittentes des sections 6 et 7 restent à surveiller. Ce passage seul ne démontre pas leur résolution.

### 8.2. Reprise d’une page de Works

La vérification de `file_list` sur `galaris://work/` repart du reçu scellé et d’une lecture autorisée au moment de la reprise. La page doit garder les mêmes URI, propriétaires, libellés, autres métadonnées stables et curseur. Seuls l’ordre, la révision, le statut et la date de modification peuvent évoluer. Une ressource manquante ou remplacée invalide la page. Cette règle ne concerne ni les autres collections ni les lectures de contenu.

Trois tours de trois agents sur trois bases neuves ont abouti, soit 9 Works et 45 appels. Chaque agent crée un document nommé `sample.txt`, interroge `file_info` et `file_read` avec la même URI, vérifie son propre contenu, puis appelle `file_list` et `file_schemes`. Avant ce changement, deux Works sur trois échouaient sur chacun des deux essais parallèles. Le parcours de navigation avec accès croisé a également réussi sur cette version, avec 33 opérations abouties et les trois lectures étrangères refusées.

### 8.3. Ce que la campagne ne prouve pas

Un retour technique peut contenir un message métier négatif. Un refus peut correspondre à un argument imprécis, un droit insuffisant, une cible absente ou un exécuteur indisponible. Le fournisseur simulé ne réessaie pas automatiquement. Pour qualifier chaque cas positif, conserver une ressource valide dans le périmètre de l’agent et vérifier le résultat de la tentative corrigée. Les 61 noms absents demandent un autre contexte autorisé ou une vérification d’éligibilité. La campagne ne valide ni les comptes externes réels ni tous les modèles ni l’isolation de chaque connecteur.

### 8.4. Contrôles finaux

Les 43 tests ciblés ont réussi, dont 22 tests unitaires et 21 tests PostgreSQL sur bases jetables. Cinq de ces derniers exécutent le CLI Claude Code. Les contrôles couvrent notamment les écritures, la reprise après pause, les droits sur les fichiers, la mémoire et les skills, les refus, l’agenda et la [stabilité des pages de Works](../../back/app/file_share/resource_directory/tests.rs). Le contrôle d’architecture a réussi sur la version examinée. Les changements simultanés du transport Rig apparus après compilation sont hors de ce périmètre. La validation complète du dépôt n’a pas été lancée.

## 9. Qualification des refus

### 9.1. Interprétation des 180 refus du quatrième rejeu

Le tri initial a trouvé 110 jeux d’arguments contenant un marqueur de référence fictive, 8 appels sans exécuteur navigateur, 1 recherche sans moteur disponible, 5 objets vides parmi les autres cas et 56 autres appels. Ce classement décrit les entrées et les diagnostics observés. La présence d’un marqueur ne démontre ni la cause exacte du refus ni le fonctionnement avec une référence valide.

### 9.2. Contrats testés

| Outil | Interprétation | Appel minimal vérifié ou à vérifier |
|---|---|---|
| `contact_create` | Le carnet local exige une coordonnée. Un nom seul ne suffit pas. Une adresse peut modifier la reconnaissance des expéditeurs. | Après `contact_list`, fournir `display_name` et une coordonnée connue. Ne jamais inventer une adresse. Conserver le contrat CardDAV séparé. |
| `project_create` | Cet outil crée une tâche. Un titre seul ne désigne aucun projet. Le premier catalogue était vide. | Choisir le projet attendu avec `can_write` dans `project_catalog`, puis fournir `project_id` et `title`. Un `parent_id` éditable peut transmettre le projet. |
| `calendar_create_event` | Les quatre champs initiaux peuvent suffire. Le nombre 1 fourni par le banc ne désigne pas nécessairement l’agenda voulu. La cause exacte du premier refus reste indéterminée. | Identifier le calendrier personnel accessible en écriture dans `calendar_list`. Fournir `calendar_id`, `summary`, `start` et `end`. |
| `file_list` | Dans le catalogue Claude Agent, le champ URI était facultatif mais l’appel vide échouait. | Utiliser `{}` pour découvrir `galaris://`, puis réutiliser l’URI d’une entrée. La racine ne sélectionne aucun compte externe. Un curseur seul ne désigne pas une collection. |

### 9.3. Reproduction du défaut de reprise sur les contacts

Sur base neuve, la recherche préalable a renvoyé une page vide. Après le refus du nom seul, le contact avec e-mail a été enregistré. La vérification de la recherche échouait alors sur la nouvelle page et le Work se terminait en erreur. Le scénario de contrôle sans recherche préalable réussissait. La correction concerne uniquement les pages scellées du carnet local. Elle exige une nouvelle lecture autorisée avec les mêmes arguments, un total en hausse et la présence de toutes les fiches initiales, inchangées et dans le même ordre relatif. Une fiche modifiée ou sortie de la page ne bénéficie pas de cette exception. Les carnets partagés explicites et CardDAV en sont exclus.

### 9.4. Parcours corrigés avec le CLI

Le serveur, les données PostgreSQL jetables et le CLI Claude Code sont réels. Le modèle simulé sélectionne les appels selon les réponses et le scénario. Le banc n’invente aucune coordonnée en cours d’exécution. Une adresse synthétique est fournie pour la correction du contact.

| Agent de test | Séquence dans un même Work | Résultat |
|---|---|---|
| 1 | Recherche, création avec le nom seul, correction avec l’adresse prévue, relecture par identifiant | Refus explicite puis fiche créée et relue chez le bon propriétaire |
| 2 | Titre seul, catalogue des projets, titre et identifiant du projet accessible en écriture | Refus explicite puis tâche créée |
| 3 | Calendrier inexistant, liste, sélection de l’agenda personnel accessible en écriture puis création avec quatre champs | Refus explicite puis événement créé avec identifiant renvoyé |
| 4 | Liste sans argument, puis liste à partir de l’URI retournée pour les Works | Racine et répertoire consultés |

Les quatre Works se terminent avec succès. Sur douze appels, neuf aboutissent et trois produisent le refus attendu. Le contrôle complémentaire de quinze appels utilise trois carnets personnels en parallèle. Chaque agent cherche le même nom, reçoit le refus sans coordonnée, crée la fiche avec sa propre adresse synthétique, relit la fiche et refait la recherche. Les trois agents n’obtiennent chacun qu’une seule fiche avec le bon propriétaire. Cette mesure concerne le carnet local avec gestion personnelle.

### 9.5. Cinquième rejeu général

Le [journal des 304 noms](rejeu-claude-agent-outils-5.csv) vérifie que chaque nom reprend les arguments, l’agent synthétique et l’exposition du quatrième passage. Le premier essai intermédiaire a été écarté car le générateur produisait une chaîne pour `project_create` après ajout des alternatives au contrat objet. Le banc corrigé conserve bien le titre seul dans ce test négatif.

| Résultat | Rejeu 4 | Rejeu 5 |
|---|---:|---:|
| Retour technique et Work terminé | 63 | 64 |
| Refus transmis et Work terminé | 180 | 178 |
| Appel sans reçu | 0 | 0 |
| Journal terminé puis Work en erreur | 0 | 1 |
| Nom absent du catalogue | 61 | 61 |

Les deux sorties de la catégorie des refus sont `file_list` et `calendar_find_free_slots`. Le second dépend de la disponibilité des données de calendrier. Les scénarios négatifs de création de contact, de tâche et d’événement restent volontairement incomplets ou associés à une cible non validée. Les appels corrigés sont évalués séparément en 9.4.

En parallèle, `lab_dataset_list` se termine dans le journal puis le Work échoue au contrôle d’autorisation. La création d’un jeu de données a également réussi dans cette campagne. La lecture seule réussit en série sur base neuve. Ce rapprochement ne démontre pas la cause du défaut. Ne pas assouplir les droits sur cette seule observation.

Les 24 tests unitaires et 22 tests PostgreSQL ciblés ont réussi. Les tests de régression incluent les alternatives de saisie, le refus des fiches modifiées ou invisibles, la recherche avant création, la racine File Sharing et la création d’un événement sans UID fourni. Le contrôle d’architecture a réussi. Le modèle est simulé et la validation complète du dépôt reste hors de cette campagne.

## 10. Lecture concurrente des jeux de données Lab

### 10.1. Diagnostic du 24 décembre 2026

**Un ajout qui modifie la page suffit à faire échouer le Work de lecture, à droits constants.** Le contrôle échoue même si seuls les renseignements de pagination changent. Le scénario reproduit la divergence du cinquième rejeu. La chronologie exacte de cet essai historique reste inconnue.

Le banc utilise l’image locale `8200af2b52f9`, le CLI Claude Code réel, un fournisseur Anthropic Messages simulé sur réseau interne et PostgreSQL jetable. Les 22 Works directs utilisent `claude_embedded`. L’agent 4 appelle `lab_dataset_list` pour `dispatcher` avec `pagination: {}`, sauf mention contraire. L’agent 1 réalise six créations et un renommage, tous terminés avec succès et vérifiés en base. Les deux agents synthétiques ont le même propriétaire.

### 10.2. Résultats avant correction

Les 15 lectures apparaissent comme `completed` dans le journal. Huit Works de lecture aboutissent. Les sept autres renvoient `This inference is not authorized.` Parmi eux, cinq ont subi un simple ajout, un a vu une ligne modifiée et un a perdu son droit de lecture.

| Changement pendant la lecture | Résultat du Work | Essais |
|---|---|---:|
| Page stable, y compris après rétablissement du droit | Succès | 5 |
| Création dans `planner` pendant la lecture de `dispatcher` | Succès | 2 |
| Ajout à la page vide, non vide ou résumée de `dispatcher` | Erreur | 4 |
| Onzième jeu avec `limit=10` et `summary_only=true`. Les dix lignes restent identiques et `next_offset` passe de `null` à 10 | Erreur | 1 |
| Douzième jeu, mêmes lignes et même `next_offset` | Succès | 1 |
| Renommage d’un jeu visible, révision de 1 à 2 | Erreur | 1 |
| Désactivation de la seule fonction de lecture sur la connexion Lab de l’agent 4 | Erreur | 1 |

Deux moments distincts ont été testés.

1. **Avant transmission au modèle**, un déclencheur différé de test attend deux secondes à la validation du passage de `pending` à `completed` dans `llm_calls`. Pendant cette attente, une transaction indépendante insère un jeu `dispatcher`, un jeu `planner` ou aucun jeu. Seul l’ajout dans `dispatcher` empêche le fournisseur de recevoir le bloc [`tool_result`](https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls). Le journal conserve pourtant `completed`, comme en 9.5.
2. **Après transmission au modèle**, le fournisseur attend après réception du résultat. Le banc laisse le second Work terminer sa mutation, modifie le droit de lecture ou conserve l’état initial, puis libère la réponse finale. Les douze inférences atteignent `end_turn`. Six Works échouent ensuite, dont quatre après un ajout, un après renommage et un après révocation.

### 10.3. Cause et correction retenue

La [vérification de l’historique](../../back/app/mcp/native/console/work.rs#L232) et le [contrôle avant publication](../../back/app/work/execution/approval.rs#L134) rouvrent les reçus scellés. Pour cette lecture, Galaris [vérifie les droits et relit la page](../../back/app/mcp/native.rs#L2538), puis [exige une égalité complète](../../back/app/mcp/native.rs#L2306). La [requête Lab](../../back/app/lab/datasets/mcp.rs#L159) trie les jeux par date de création puis identifiant. Une ligne supplémentaire ou un nouveau curseur suffit à déclencher `Forbidden`.

Pour une lecture réussie de `lab_dataset_list` sans approbation dans un Work Claude, la [vérification du reçu](../../back/app/mcp/native/receipts.rs) réexécute la lecture avec les mêmes arguments et les droits en vigueur. [Lab](../../back/app/lab/mcp.rs) accepte les ajouts en fin de dernière page si toutes les lignes initiales restent identiques aux mêmes positions. Sur une page pleine, le curseur qui apparaît doit correspondre à la somme du décalage et de la taille de page. Une ligne modifiée, déplacée ou disparue et une révocation restent bloquantes. L’historique conserve la réponse reçue au moment de la première lecture. Un nouvel appel explicite fournit la page actualisée.

### 10.4. Rejeu du 24 décembre après correction

Sur l’image locale `e73378549dba`, les 22 Works ont été rejoués sur une base neuve selon le protocole de 10.2. Les cinq lectures perturbées par un ajout aboutissent désormais, y compris celle où l’ajout intervient avant la transmission au modèle. Les huit lectures témoins restent en succès. Le renommage et la révocation provoquent toujours les deux refus attendus. Le fournisseur simulé reçoit les 15 résultats de lecture et les 15 inférences atteignent `end_turn`. Les six créations et le renommage du second agent ont été vérifiés en base.

Le [test de régression avec le CLI](../../back/app/work/native_router/tests/claude/lab.rs) contrôle aussi les deux versions de la page dans le même historique après une nouvelle lecture explicite. La campagne concerne uniquement `lab_dataset_list` dans les Works Claude. Elle ne qualifie ni les autres listes ni les décisions spontanées d’un modèle réel.
