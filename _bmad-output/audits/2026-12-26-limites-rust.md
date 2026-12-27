# Limites du serveur Rust par module

Audit des 26 et 27 décembre 2026. La règle commune figure dans [AGENTS.md](../../AGENTS.md#best-effort-and-limits-across-all-modules). Aucun paramètre ajouté.

## À retenir

| Cas rencontré | Résultat |
|---|---|
| Un corps JSON franchit 2 Mio | Axum ne le refuse plus sur ce seul motif. Les quotas de contenu explicitement configurés restent appliqués. |
| Un modèle tarde à répondre | L’appel physique respecte `LLM_CALL_TIMEOUT_MINUTES`. Aucun délai supplémentaire ne s’applique à l’ensemble de l’inférence. Les baux et l’annulation restent actifs. |
| Plus de 100 travaux attendent un Process | Un bail expiré reste visible pour la reprise, même après les 100 premières lignes. |
| Une personne justifie une livraison | Un texte non vide suffit. Le serveur vérifie toujours la personne, la tentative, la décision et l’absence de second effet. |
| Un utilisateur perd son droit d’accès | Un lien ou un ancien reçu ne suffit pas pour lire la ressource ou relancer une action. |

## Demande et critères

- Comparer chaque module Rust à l’ancien serveur Python. Signaler séparément ce qui a été ajouté et ce qui est devenu plus restrictif.
- Laisser un traitement légitime aller aussi loin que possible. Retirer les erreurs évitables, les coupures silencieuses et les délais de convenance, même si le seuil était courant ou existait déjà en Python.
- Conserver en dur seulement une contrainte prouvée du protocole, de l’outil ou du stockage, ou la protection effective contre un plantage ou un blocage incontrôlé. Une valeur obligatoire pour une colonne `NOT NULL` justifie une erreur claire. Un plafond par défaut de 2 Mio ne suffit pas à justifier un rejet.
- Respecter les réglages existants. Seul l’utilisateur peut approuver un nouveau paramètre ou une nouvelle limite, y compris pour le coût en jetons ou la durée d’un traitement.
- L’utilisateur a rappelé de conserver les tests nécessaires, puis demandé d’accélérer la fin de l’audit en déléguant au besoin. Les revues ont été réparties par domaine et les exécutions ont été centralisées.

## Résultat

Pour trier les constats et consulter les sources, ouvrir localement `artifacts/audits/2026-12-26-controles-rust/limites/index.html`. Le même dossier contient les décisions dans `limites.csv`, les 1 573 comparaisons dans `correspondance.csv` et les correspondances de tests dans `tests-rust.csv`. Le tableau ci-dessous conserve les conclusions dans le dépôt, y compris sans ces fichiers locaux.

Le tableau indique, pour chaque module, les contrôles ajoutés ou renforcés en Rust. Les lignes qui regroupent des constats donnent leurs numéros dans la colonne des repères.

L’état Rust de référence est celui du 26 décembre à 18 h 42 UTC, avec les modifications locales sur `bffa457375e67817ecf84aa8e0007b7b18875a6e`. La comparaison Python s’appuie sur `back-python/` à `b17f16862755b409c28ad3b3537491bb97a95cad`. Les fichiers et numéros de ligne comparatifs désignent ces états antérieurs à la correction.

L’inventaire initial couvre 76 modules déclarés et 12 composants transversaux. Il comporte **646 ajouts** et **689 durcissements**, soit 1 335 écarts. Les 238 autres entrées se répartissent entre 191 mécanismes distincts, 29 retraits de fonctions, 12 écarts incertains et 6 cas écartés. Chaque entrée est reliée une seule fois à une décision ou à une note de contexte.

Une décision regroupe les contrôles d’un parcours qui ont la même justification. Plusieurs seuils peuvent donc relever d’une même décision. Les compléments sont issus de la recherche dans les appelants et dans les couches suivantes. Certains concernent des seuils hérités de Python.

| Décision | Groupes | Dont compléments | Repères initiaux | Dont ajouts | Dont durcissements |
|---|---:|---:|---:|---:|---:|
| 1. Contrainte démontrée | 122 | 74 | 60 | 15 | 24 |
| 2. Réglage existant | 60 | 50 | 15 | 1 | 10 |
| 3. Blocage retiré | 649 | 155 | 1 151 | 530 | 490 |
| Notes hors limites | 147 | 15 | 347 | 100 | 165 |

## Points qui changent l’interprétation du tableau

- Les droits, les approbations humaines, la propriété, la révision exigée, l’annulation et les protections contre un double effet restent actifs. Ils ne constituent pas une quatrième catégorie de quotas.
- Un lot de travail, une page ou une trame peut rester de taille fixe quand la lecture continue jusqu’au bout. Les seuils de transport sont appliqués à la bonne unité, par exemple les caractères d’une colonne et les octets d’une trame.
- Le serveur peut toujours refuser un format qu’il ne sait pas traiter. Les pages illustrées de certains imports, les anciens convertisseurs Python et certaines copies vers des comptes externes ne disposent pas du même moteur en Rust. Les lignes concernées précisent ce qui reste utilisable. La recherche de données indique son repli lexical en l’absence de moteur vectoriel.
- Les limites physiques des exécutables externes s’appliquent à leur frontière. Un exécutable distant déjà installé garde son ancien comportement jusqu’à sa mise à jour. Le comparatif porte sur le serveur Rust. Les anciens programmes Python séparés, comme `code-executor/runtime.py`, gardent leurs propres contraintes. La conversion bureautique locale utilise LibreOffice avec isolation [Landlock](https://docs.kernel.org/userspace-api/landlock.html) sous Linux. Sur un noyau sans les fonctions requises, cette conversion ne démarre pas.
- Le champ de durée d’une invitation [Matrix](https://spec.matrix.org/latest/client-server-api/#mcallinvite) est obligatoire. La valeur de sonnerie existante de 60 s est restée en place en l’absence de choix d’une autre valeur. Elle n’est pas imposée par Matrix. Elle ne sert plus de délai global à la préparation ou à la connexion.
- Les essais de transport avec des fournisseurs simulés vérifient les données réellement envoyées. Ils ne garantissent pas qu’un compte distant acceptera toutes les valeurs. En particulier, [Together](https://docs.together.ai/reference/chat-completions) décrit une plage de température et l’adaptateur ne remplace plus silencieusement les valeurs supérieures à 2 par 2.

## Vérifications

- Le rapprochement des tests Rust dans `back/` retrouve les 1 590 tests initiaux, dont 60 sous un nouveau nom. Aucun de ces tests n’a disparu ni été désactivé. Les 148 tests ajoutés portent le total à 1 738. Les anciennes attentes de rejet arbitraire sont remplacées par une vérification du résultat complet. Les refus obligatoires restent testés.
- Exemple dans Chat. Le test exigeait un rejet HTTP 422 dès 513 caractères de curseur. Il vérifie désormais le contenu renvoyé pour le membre, le refus HTTP 403 avec le même curseur hors du salon, les pages invalides, la visibilité du 51ᵉ participant et le refus après retrait des droits. Le test d’aperçu HTML a été exécuté avec le navigateur isolé requis.
- Au fil des corrections, **1 438 tests Rust distincts ont réussi**, dont 148 tests ajoutés. Parmi eux, 334 ont réussi avec le dernier code du serveur. Pour 300 tests, aucune exécution n’est consignée dans cet audit. Le texte de ces tests est resté identique. Ce rapprochement ne garantit pas que le code appelé est resté identique. Les relances ciblées ne constituent pas une validation complète. `make validate` reste réservé à l’utilisateur.
- Le serveur et ses cibles de test ont été compilés sous Docker. Les essais utilisent des bases PostgreSQL jetables, des données synthétiques et des fournisseurs simulés. Une migration sur base peuplée a préservé les droits, la configuration, les identifiants chiffrés et l’essai de travail en attente. La sonde de disponibilité a réagi à la perte de la base et à son retour, sans changement de serveur.
- Les essais vérifient notamment des corps HTTP dépassant 2 Mio, un transfert de 5 001 documents, le retour arrière intégral en cas de conflit, un lien après huit autres, la reprise d’un bail derrière 101 attentes, l’arrêt explicite et l’absence de second effet après reprise. Le parcours de résolution au clavier dans Chromium a enregistré un justificatif court et un autre de plus de 2 000 caractères sans réémettre le message.
- Les autres vérifications réussies au cours des corrections comprennent 24 tests du navigateur, 66 tests du client Chat, les deux parcours Chromium des invitations, les quatre tests du relais Desktop, la capture, les dix tests actifs de l’exécutable distant et les sept scénarios SSH/SFTP. Les vérifications ont aussi couvert les modes SMTP, y compris Kerberos et TLS, ainsi que l’exécution Python isolée de Process. Les cartes du projet et la documentation ont été contrôlées. Aucun déploiement en production.

## Les 88 périmètres

Les trois colonnes centrales dénombrent les groupes de décisions. Les deux premières colonnes chiffrées dénombrent les constats du comparatif initial. Une colonne à zéro signifie qu’aucun cas de cette catégorie n’a été identifié dans le périmètre examiné.

| Périmètre | Ajouts | Durcissements | 1. Contraintes | 2. Réglages | 3. Retraits | Notes |
|---|---:|---:|---:|---:|---:|---:|
| [app.agent](#app-agent) | 3 | 3 | 2 | 1 | 10 | 3 |
| [app.audio](#app-audio) | 2 | 6 | 0 | 1 | 4 | 0 |
| [app.browser](#app-browser) | 4 | 1 | 1 | 1 | 5 | 1 |
| [app.calendar](#app-calendar) | 6 | 6 | 4 | 1 | 7 | 2 |
| [app.chat](#app-chat) | 28 | 17 | 5 | 2 | 23 | 3 |
| [app.code](#app-code) | 5 | 8 | 1 | 0 | 10 | 5 |
| [app.connection](#app-connection) | 8 | 14 | 2 | 1 | 9 | 1 |
| [app.console](#app-console) | 25 | 18 | 6 | 2 | 19 | 3 |
| [app.contact](#app-contact) | 3 | 4 | 2 | 1 | 8 | 3 |
| [app.conversation](#app-conversation) | 19 | 25 | 1 | 1 | 29 | 5 |
| [app.dashboard](#app-dashboard) | 0 | 0 | 0 | 0 | 0 | 0 |
| [app.dataset](#app-dataset) | 4 | 0 | 1 | 1 | 5 | 0 |
| [app.dispatch](#app-dispatch) | 0 | 0 | 0 | 1 | 3 | 0 |
| [app.document](#app-document) | 26 | 37 | 2 | 1 | 33 | 5 |
| [app.documentation](#app-documentation) | 2 | 1 | 2 | 0 | 3 | 1 |
| [app.dream](#app-dream) | 6 | 4 | 1 | 1 | 13 | 3 |
| [app.file_share](#app-file-share) | 16 | 45 | 4 | 2 | 31 | 9 |
| [app.goal](#app-goal) | 8 | 12 | 1 | 1 | 12 | 1 |
| [app.harness](#app-harness) | 7 | 3 | 1 | 1 | 8 | 2 |
| [app.harnesses](#app-harnesses) | 4 | 3 | 1 | 1 | 2 | 1 |
| [app.image](#app-image) | 8 | 12 | 2 | 0 | 8 | 1 |
| [app.incident](#app-incident) | 2 | 9 | 1 | 1 | 9 | 1 |
| [app.lab](#app-lab) | 14 | 6 | 4 | 2 | 13 | 4 |
| [app.llm](#app-llm) | 109 | 31 | 3 | 6 | 40 | 10 |
| [app.mcp](#app-mcp) | 8 | 30 | 1 | 0 | 5 | 1 |
| [app.memory](#app-memory) | 10 | 30 | 2 | 4 | 20 | 2 |
| [app.messenger](#app-messenger) | 18 | 24 | 1 | 2 | 13 | 4 |
| [app.multimedia](#app-multimedia) | 7 | 8 | 2 | 0 | 10 | 3 |
| [app.onboarding](#app-onboarding) | 0 | 0 | 0 | 0 | 0 | 0 |
| [app.plugin](#app-plugin) | 1 | 5 | 3 | 1 | 8 | 4 |
| [app.process](#app-process) | 87 | 48 | 6 | 4 | 63 | 3 |
| [app.project](#app-project) | 1 | 3 | 1 | 1 | 3 | 2 |
| [app.services](#app-services) | 33 | 38 | 5 | 1 | 20 | 5 |
| [app.share](#app-share) | 0 | 0 | 0 | 0 | 0 | 0 |
| [app.signals](#app-signals) | 0 | 0 | 0 | 0 | 1 | 1 |
| [app.skill](#app-skill) | 8 | 14 | 3 | 1 | 10 | 1 |
| [app.topic](#app-topic) | 2 | 4 | 1 | 0 | 3 | 3 |
| [app.voice](#app-voice) | 19 | 14 | 1 | 1 | 11 | 4 |
| [app.webhook](#app-webhook) | 0 | 0 | 0 | 0 | 0 | 0 |
| [app.work](#app-work) | 33 | 47 | 3 | 1 | 32 | 7 |
| [bridge.affine](#bridge-affine) | 2 | 5 | 1 | 0 | 5 | 1 |
| [bridge.anthropic](#bridge-anthropic) | 0 | 0 | 0 | 0 | 0 | 0 |
| [bridge.azure_speech](#bridge-azure-speech) | 0 | 1 | 0 | 0 | 2 | 0 |
| [bridge.calendar](#bridge-calendar) | 2 | 8 | 3 | 0 | 7 | 1 |
| [bridge.cerebras](#bridge-cerebras) | 0 | 0 | 0 | 0 | 0 | 0 |
| [bridge.claude_agent](#bridge-claude-agent) | 7 | 10 | 0 | 1 | 12 | 2 |
| [bridge.code_server](#bridge-code-server) | 0 | 0 | 0 | 0 | 0 | 0 |
| [bridge.cohere](#bridge-cohere) | 0 | 0 | 0 | 0 | 0 | 0 |
| [bridge.deepseek](#bridge-deepseek) | 0 | 0 | 2 | 0 | 1 | 0 |
| [bridge.elevenlabs](#bridge-elevenlabs) | 5 | 3 | 1 | 0 | 4 | 1 |
| [bridge.fireworks](#bridge-fireworks) | 0 | 0 | 1 | 0 | 0 | 0 |
| [bridge.google](#bridge-google) | 0 | 1 | 0 | 0 | 1 | 0 |
| [bridge.groq](#bridge-groq) | 0 | 1 | 1 | 0 | 1 | 0 |
| [bridge.huggingface](#bridge-huggingface) | 1 | 3 | 1 | 0 | 4 | 0 |
| [bridge.mail](#bridge-mail) | 14 | 16 | 2 | 2 | 17 | 10 |
| [bridge.mammouth](#bridge-mammouth) | 0 | 0 | 0 | 0 | 1 | 0 |
| [bridge.matrix](#bridge-matrix) | 7 | 9 | 3 | 1 | 7 | 2 |
| [bridge.mistral](#bridge-mistral) | 0 | 0 | 0 | 0 | 0 | 0 |
| [bridge.models_dev](#bridge-models-dev) | 3 | 0 | 0 | 0 | 1 | 1 |
| [bridge.n8n](#bridge-n8n) | 17 | 10 | 4 | 1 | 7 | 6 |
| [bridge.nextcloud](#bridge-nextcloud) | 10 | 13 | 1 | 1 | 12 | 3 |
| [bridge.nvidia](#bridge-nvidia) | 0 | 0 | 1 | 0 | 1 | 0 |
| [bridge.ollama](#bridge-ollama) | 1 | 0 | 1 | 0 | 1 | 0 |
| [bridge.one_bot](#bridge-one-bot) | 3 | 8 | 3 | 1 | 4 | 1 |
| [bridge.openai](#bridge-openai) | 8 | 13 | 3 | 0 | 4 | 2 |
| [bridge.openai_messages](#bridge-openai-messages) | 6 | 17 | 1 | 2 | 3 | 1 |
| [bridge.openrouter](#bridge-openrouter) | 1 | 2 | 0 | 0 | 3 | 0 |
| [bridge.perplexity](#bridge-perplexity) | 0 | 0 | 0 | 0 | 0 | 0 |
| [bridge.samba](#bridge-samba) | 3 | 9 | 2 | 0 | 6 | 1 |
| [bridge.sunoapi](#bridge-sunoapi) | 0 | 3 | 1 | 0 | 2 | 1 |
| [bridge.systemone](#bridge-systemone) | 0 | 0 | 0 | 0 | 2 | 0 |
| [bridge.telegram](#bridge-telegram) | 4 | 12 | 3 | 1 | 3 | 2 |
| [bridge.together](#bridge-together) | 0 | 0 | 1 | 0 | 1 | 0 |
| [bridge.whatsapp](#bridge-whatsapp) | 3 | 8 | 1 | 1 | 8 | 1 |
| [bridge.xai](#bridge-xai) | 0 | 0 | 1 | 0 | 1 | 0 |
| [core.authorize](#core-authorize) | 2 | 0 | 0 | 0 | 1 | 1 |
| [core.backup_validation](#core-backup-validation) | 0 | 0 | 0 | 0 | 1 | 1 |
| [core.dbadmin](#core-dbadmin) | 3 | 1 | 1 | 1 | 3 | 1 |
| [core.editorial](#core-editorial) | 0 | 0 | 0 | 0 | 2 | 0 |
| [core.health](#core-health) | 0 | 0 | 1 | 0 | 3 | 1 |
| [core.http](#core-http) | 1 | 1 | 0 | 1 | 4 | 0 |
| [core.outbound_https](#core-outbound-https) | 1 | 1 | 0 | 0 | 2 | 0 |
| [core.params](#core-params) | 3 | 0 | 1 | 1 | 1 | 0 |
| [core.settings](#core-settings) | 0 | 0 | 1 | 1 | 0 | 0 |
| [core.storage](#core-storage) | 0 | 1 | 1 | 0 | 1 | 0 |
| [core.team](#core-team) | 1 | 0 | 0 | 0 | 1 | 1 |
| [core.user](#core-user) | 1 | 2 | 1 | 0 | 5 | 1 |
| [core.websocket](#core-websocket) | 1 | 1 | 2 | 0 | 1 | 1 |

## Détail par module

Le numéro d’un repère est relatif à son module. Ainsi, le repère 01 de `app.agent` s’appelle `app.agent-01` dans le relevé comparatif. Le signe + indique une observation complémentaire. Les repères de code et de test facilitent la relecture. Le suivi des exécutions figure dans le relevé séparé des tests.

<a id="app-agent"></a>

### `app.agent` · Agents, profils et exécution directe

Déclaré · 29 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Cycle sans progression | Une référence récursive sur la même instance peut entraîner une boucle de validation. Les récursions à travers une propriété ou un élément fini restent admises. | 15 |
| 1. Contrainte démontrée | Enveloppes v1 | Le schéma de protocole partagé et figé impose version, UUID, trames et entiers exacts pour le client JavaScript. Un prompt courant, des identifiants distincts et des propositions antérieures sont nécessaires pour associer les réponses sans ambiguïté. | 10, 11, 12, 14 |
| 2. Réglage existant | Limites explicites de la cible et de l’appel | Conservation des délais et des octets de résultat demandés. Une durée positive inférieure à la milliseconde est représentée à la précision disponible. Les budgets de contexte et coût non exécutables ne sont pas ignorés. Certains modes de repli nécessitent un autre pilote. | 18, 20 |
| 3. Blocage retiré | Appel direct et flux | Suppression des refus de politiques inférieures aux valeurs par défaut pour les flux du pont. Un budget positif d’outils ou de parallélisme n’interdit plus un appel sans outils. Le pilote direct ne peut toujours pas exécuter des outils ou compétences. | 17, 19 |
| 3. Blocage retiré | Date d’expiration | Acceptation du décalage explicite d’une date RFC 3339 puis conversion en UTC. L’instant d’expiration fourni reste le même. | 13 |
| 3. Blocage retiré | Décodage des portraits | Allocation réelle du décodeur et du canevas RGBA, sans seuils à 160 Mio, 64 Mo, 16 millions de pixels ou 8 192 par axe. Une image illisible reste refusée. | 08, 09<br>`normalizes_real_images_and_preserves_canvas_without_upscaling` |
| 3. Blocage retiré | Options d’échantillonnage non transmises | L’API de sélection d’un agent et Janus utilisent le profil de l’agent. Elles ne bloquent plus un appel sur des valeurs de temperature, top_p, fréquence ou présence ignorées par ce trajet. Les protocoles effectivement appelés restent contrôlés par les adaptateurs. | +<br>`app/work/native_router/tests/openai.rs` |
| 3. Blocage retiré | Pilote à la création | Un choix explicite de claude_embedded est pris en compte. La valeur par défaut reste internal. Normalisation de la casse et des espaces. Le pilote externe nécessite toujours l’affectation du point d’accès autorisé. | 04, 05<br>`postgres_agent_creation_http_is_scoped_and_atomic` |
| 3. Blocage retiré | Profil accessible | Retrait de la condition SQL sur 8 000 000 octets et des troncatures de personnalité, fiche de poste et intitulé. Conservation des droits d’accès. | 29 |
| 3. Blocage retiré | Schémas locaux | Fin de la profondeur fixe de 32, des 4 096 nœuds et de l’interdiction générale des références locales dynamiques. Chaque nœud partagé est parcouru une fois. Le validateur ne charge aucune ressource distante. | 01, 02, 03<br>`validates_local_schema_graphs_without_expanding_or_limiting_their_size` |
| 3. Blocage retiré | Session Janus | Suppression de l’éviction à 4 096 conversations et de l’expiration au bout d’une heure. Une réinitialisation explicite reste disponible. | 06 |
| 3. Blocage retiré | Successeurs | Suppression du maximum de 256. Seules une boucle réelle et une révision non représentable interrompent le parcours. | 27<br>`postgres_direct_control_and_reconnect_preserve_one_billable_generation` |
| 3. Blocage retiré | Téléversement et génération de portrait | Fin du maximum de 15 Mio, des contrôles sur le type annoncé et de la coupe des instructions et du profil à 4 000 caractères. La révision de la cible reste vérifiée. | + |
| Notes hors limites | Autorité et cohérence des exécutions | Conservation du modèle autorisé, de la corrélation des événements avec la demande approuvée, des effets distincts et des transitions permises à l’utilisateur. | 24, 25, 26, 28 |
| Notes hors limites | Capacités de l’adaptateur direct | Cible, contenu, format et capacités demandées doivent avoir une traduction réelle dans l’appel direct. Le moteur ne doit ni prétendre avoir exécuté un outil absent ni diffuser des fragments structurés non validés. | 16, 21, 22, 23 |
| Notes hors limites | Identité Janus | Le code seul ne donne pas les messages du compte précédent à un nouvel agent. L’identité et l’accès en cours restent déterminants. | 07 |

</details>

<a id="app-audio"></a>

### `app.audio` · Transcription audio

Déclaré · 8 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 2. Réglage existant | minutes | La durée fournie par l’appelant est respectée. Sans durée explicite la source entière est traitée. | +<br>`whole_recording_and_requested_prefix_cross_former_two_segment_limit` |
| 3. Blocage retiré | Fichier source et destination omise | Ouverture des fichiers et pièces de Chat, Document et Process avec leurs droits propres. La destination omise ou vide utilise le stockage personnel. Les droits de publication hors de ce stockage restent distincts. | 05, 06 |
| 3. Blocage retiré | Langue et transcription | Plus de code limité à 32 caractères ASCII. Admission des protocoles de transcription présents, y compris openai-api et Hugging Face. | 07, 08 |
| 3. Blocage retiré | Synthèse et utilitaire de normalisation | Suppression des maxima de 42 000 caractères et 2 500 jetons. L’utilitaire de normalisation utilisé par les tests n’exige plus 512 Mio ou 120 s. Les erreurs et l’annulation du traitement restent visibles. | + |
| 3. Blocage retiré | Transcription et Work | Décodage par segments successifs jusqu’à la fin, sans refus à 32 Mo, 10 ou 20 minutes. Le contrôle de relecture d’un Work porte sur l’intégralité du fichier livré. La synthèse séparée conserve son autorisation autonome. | 01, 02, 03, 04<br>`whole_recording_and_requested_prefix_cross_former_two_segment_limit` |

</details>

<a id="app-browser"></a>

### `app.browser` · Navigateur piloté

Déclaré · 6 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Clé de permission réseau | La colonne permission_decisions.permission_key est varchar(512). Appliquer les 512 caractères uniquement à l’écriture d’une nouvelle demande, sans bloquer une décision déjà accordée. | 06<br>`network.rs` · `app/messenger/models.rs` |
| 2. Réglage existant | Réglages Browser existants | Conserver BROWSER_EXECUTOR_TIMEOUT_SECONDS, BROWSER_NAVIGATION_TIMEOUT_SECONDS, BROWSER_MAX_SESSIONS, BROWSER_SESSION_TTL_SECONDS, BROWSER_CONTENT_MAX_CHARS, BROWSER_HTML_MAX_BYTES, BROWSER_SCREENSHOT_TILE_HEIGHT, BROWSER_SCREENSHOT_MAX_TILES, BROWSER_SCREENSHOT_MAX_TOTAL_BYTES et les préférences BROWSER_VIEWPORT_WIDTH et BROWSER_VIEWPORT_HEIGHT. | +<br>`render.rs` · `browser-executor/settings.mjs` · `server.integration.test.mjs` |
| 3. Blocage retiré | Délai de l’exécuteur | Supprimer les 40 s globales. La session applique le réglage de connexion et d’attente entre lectures, y compris les valeurs fractionnaires. Les rendus isolés PDF, SVG et 3D n’héritent pas de ce délai. | 01<br>`render.rs` · `postgres_browser_settings_keep_approval_values_local_until_commit` |
| 3. Blocage retiré | Filtrage réseau et envoi de fichiers | Supprimer les seuils de 64 adresses, 128 règles, 16 384 caractères et 32 diagnostics. Vérifier toutes les adresses et toutes les règles. Transmettre en flux après autorisation sans accumuler ni bloquer le corps à 50 Mio. Retirer les chronomètres fixes de la chaîne de navigation et du proxy. | +<br>`network/destination.rs` · `browser-executor/network-proxy.test.mjs` |
| 3. Blocage retiré | Inspection, contenu et captures | Supprimer les enveloppes de 160 000 et 2 000 000 octets ainsi que le calcul approximatif sur le JSON et le base64. Vérifier la cible complète au-delà de 16 000 caractères, l’identité de session et les quotas de capture sur les octets décodés. | 02, 03, 04<br>`session.rs` · `full_browser_observation_binds_the_target_beyond_old_envelope_limits` |
| 3. Blocage retiré | Navigation, saisie et lecture | Retirer les 4 096 caractères des URL, les 20 000 de saisie ou de défilement, le filtre arbitraire de touches, les bornes de la fenêtre explicitement demandée et les coupures de métadonnées. Respecter les petites pages, la pagination Unicode et la configuration active. Confier la validation des touches à Playwright. | +<br>`app/services/native_capabilities/browser.rs` · `browser-executor/lib.mjs` · `server.mjs` |
| 3. Blocage retiré | Suivi des sessions | Retirer les 2 048 places de suivi locales. Le suivi groupe les onglets par propriétaire et libère chaque session indépendamment. Une session en nettoyage ne bloque plus un autre pool. | 05<br>`session/owners.rs` · `releasing_one_tab_and_closing_a_pool_retire_only_their_own_slots` |
| Notes hors limites | Identité et permission de l’action | Vérifier propriétaire, exécution, compte, action, cible approuvée, jeton du service, transport et filtres réseau. Un refus explicite et une autorisation inaccessible continuent de bloquer la transmission. | +<br>`network.rs` · `session.rs` · `postgres_work_http_browser_session_is_private_and_released` |

</details>

<a id="app-calendar"></a>

### `app.calendar` · Agenda

Déclaré · 12 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Capacité effective des fournisseurs | Google autorise 1 024 caractères par valeur étendue, 300 propriétés et 32 Kio de clés et valeurs au total, 5 rappels et un délai de 0 à 40 320 minutes. Graph représente un seul délai de rappel. Refuser les pertes impossibles à représenter. | + |
| 1. Contrainte démontrée | Dates, projection et allocations | Les dépassements du domaine des dates, les multiplications impossibles, les échecs réels d’allocation et une récurrence qui ne peut plus avancer sont signalés. L’interface de pagination u16 du moteur ne limite pas le total. | + |
| 1. Contrainte démontrée | Événement stocké et intégrité des lignes | Conservation des tailles des colonnes, dont 255 caractères pour l’UID, 100 pour la clé de récurrence et 500 pour l’ETag. Les délimiteurs de ligne doivent être échappés ou exclus dans les champs structurés. | + |
| 1. Contrainte démontrée | Texte iCalendar et nature des dates | NUL est exclu des valeurs iCalendar et du texte PostgreSQL. DTEND doit avoir le même type DATE ou DATE-TIME que DTSTART selon RFC 5545 §3.8.2.2. | 04, 05 |
| 2. Réglage existant | Synchronisation et exécution | Intervalle de synchronisation soumis au CHECK de 1 à 8 760 heures, actions activées ou non, retard maximal explicite par action, heures de travail, durée et pas du créneau conservés. | + |
| 3. Blocage retiré | Extensions Google et Microsoft | Suppression des seuils locaux de 256 Kio avant compression, 20 fragments et 20 000 ou 30 000 caractères. Réutilisation des champs standard quand ils reconstituent exactement la donnée, lecture de tous les fragments et effacement des seules anciennes clés. | 11, 12<br>`Enveloppes de plus de 300 000 caractères et de plus de 20 fragments` |
| 3. Blocage retiré | Fuseaux personnalisés fournis dans le calendrier | Les VTIMEZONE valides résolvent les identifiants absents de la table locale, changements d’heure compris. L’absence de toute définition utilisable ne permet pas de déduire un instant fiable. | 06<br>`Série locale au passage à l’heure d’été avec décalage d’une demi-heure` |
| 3. Blocage retiré | Lecture et conservation de l’intégralité d’un calendrier | Fin des plafonds à 12 niveaux, 4 096 ou 325 000 composants, 5 ou 64 Mio et 100 000 ressources. Lecture, copie, écriture et destruction des arbres sans empiler les appels. | 01, 02, 03<br>`Flux de plus de 5 Mio, 10 000 niveaux et export réutilisable` |
| 3. Blocage retiré | Longueur des récurrences | Suppression des 8 192 octets par ligne Google et des 2 000 caractères par règle. Une ligne ne peut toujours pas injecter une autre propriété. | 10 |
| 3. Blocage retiré | Séries, alarmes et rattrapage | Plus de 1 000 occurrences ou rappels maximum, ni plafond d’un an sur l’avance de l’alarme. Les fenêtres tiennent compte du décalage. Plus d’expiration automatique à 60 minutes pour un déclenchement déjà programmé sans politique de retard. | +<br>`65 538 occurrences distinctes, déclenchement décalé de deux ans et rattrapage` |
| 3. Blocage retiré | Taille des recherches et suggestions de créneaux | Plus de plafonds de 31 ou 32 jours, 50 résultats, 100 calendriers, 10 000 occurrences, 500 lignes de journal ni limite de 200 caractères pour la recherche. Créneaux au-delà d’une journée gérés. | +<br>`Créneaux décalés et projection par lots` |
| 3. Blocage retiré | UID facultatif vide | Une saisie uniquement composée d’espaces suit le même chemin que l’absence d’UID. La génération donne une identité stable à l’événement. | 07 |
| Notes hors limites | Actions et occurrences | Une action a besoin d’un agent et d’une occurrence existante quand elle en cible une. Un identifiant ne confère aucun droit. | 08, 09 |
| Notes hors limites | Historique et fidélité des séries | Les événements importés après leur fin ne provoquent pas de lancement rétroactif spontané. Les modifications distantes d’une série qui en écraseraient les exceptions restent distinctes du traitement local. La décision 0285 et le backend Python limitaient déjà ces opérations. | + |

</details>

<a id="app-chat"></a>

### `app.chat` · Chat, brouillons et appels

Déclaré · 50 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Caractère NUL | Le texte des messages et le JSONB ne peuvent pas représenter un caractère NUL PostgreSQL. | 25 |
| 1. Contrainte démontrée | Emoji enregistré | La colonne chat_emoji_usages.emoji contient 64 caractères. Le refus au-delà de 64 porte sur le nombre de caractères. | +<br>`models.rs` · `preference_router/emojis.rs` |
| 1. Contrainte démontrée | En-tête WAV | La longueur RIFF est un entier non signé de 32 bits qui inclut 36 octets d’en-tête en plus des échantillons. Le flux peut poursuivre dans un nouveau segment. | + |
| 1. Contrainte démontrée | Encodage Web Push | Les RFC 8291 et 8188 imposent un seul enregistrement et un champ rs non signé sur quatre octets. | + |
| 1. Contrainte démontrée | Révision écrite en base | La colonne entière signée sur 32 bits doit pouvoir recevoir la révision suivante. Refus propre à l’épuisement du compteur. | 18 |
| 2. Réglage existant | Taille des pièces Chat | Les capacités explicites GALARIS_INTERNAL_MESSENGER_MAX_BYTES et MESSENGER_CONTENT_MAX_MB restent appliquées aux transferts qu’elles régissent. | + |
| 2. Réglage existant | WEBRTC_TURN_TTL_SECONDS | Durée positive demandée par l’exploitant. Les anciennes bornes de 60 à 86 400 s ne la remplacent plus. | + |
| 3. Blocage retiré | Aperçu | Suppression de la fenêtre de 1 octet à 64 Mio et de la longueur d’URI. L’accès courant reste vérifié. | 33<br>`postgres_chat_image_preview_checks_publication_and_live_read_access` |
| 3. Blocage retiré | Champs inconnus du compositeur | Un champ supplémentaire ne fait plus échouer toute la requête. Seul un champ reconnu peut demander une action. | + |
| 3. Blocage retiré | Champs multipart | Suppression des 1 200 000 octets de métadonnées, des 24 champs et des 64 octets par nom. Le dernier scalaire est retenu et les listes de pièces sont réunies. | 26, 27, 28 |
| 3. Blocage retiré | Charge Web Push | Les 4 096 octets constituent un minimum pris en charge selon la RFC 8030. La taille du bloc suit le contenu. Seul un refus 413 réel déclenche une notification compacte qui conserve le lien. | 38<br>`push_wire` |
| 3. Blocage retiré | Contexte d’édition et de projet | Le document, sa sélection, le contexte Process, le dépôt affiché et la tâche peuvent accompagner le même message. Le texte est transmis comme donnée de l’utilisateur, sans ouvrir de droit d’écriture ou d’accès. Une empreinte distingue un rejeu du changement de sélection. | 01, 02, 03, 04, 05, 24<br>`postgres_chat_text_post_reserves_one_inference_and_journals_its_reply` |
| 3. Blocage retiré | Description de session et candidats ICE | Plus de plafond de 1 000 000 sur le SDP, de 50 candidats, d’index à 1 024, d’identifiant à 128 ou de ligne à 16 384. Le type d’index du transport et la séparation des lignes demeurent. | 42<br>`calls/input` |
| 3. Blocage retiré | Dictée | Suppression du plafond HTTP global de 2 millions d’octets et des restrictions de forme des champs. Prise en charge des formats du transport et du nom du fichier. | 31, 32<br>`postgres_chat_dictation_uses_room_agent_and_preserves_transient_audio_privacy` |
| 3. Blocage retiré | Directive ambiguë ou texte inutilisable pour créer un Work | Le message peut rester un texte Chat sans déclencher un nouvel effet. Des caractères réservés dans la source sont échappés pour la transcription HTML. | 11, 12 |
| 3. Blocage retiré | Document HTML commençant par du SVG | Les documents HTML et XHTML contenant un schéma en tête passent comme en Python. L’exclusion historique des exécutables et des contenus actifs déguisés en images est conservée. | 30<br>`accepts_inline_svg_as_html_but_not_as_a_raster_image` |
| 3. Blocage retiré | File de lecture et transcriptions | Retrait des seuils de 4 000 trames, 32 éléments, 4 096 transcriptions et 65 536 octets. Les canaux attendent la place disponible pour envoyer les commandes. Une interruption indique au fournisseur ce que le correspondant a réellement entendu. | 43, 44, 45, 46<br>`calls/audio/tests` · `4 200 trames et 34 éléments` |
| 3. Blocage retiré | Image sans stockage spécialisé | L’image reste jointe et accessible par sa référence si l’injection native ne peut être assurée. Le fichier et ses droits sont conservés. | 10 |
| 3. Blocage retiré | Interaction en attente | Une demande distincte ne répond plus à la question en attente. L’adresse explicite d’une question et la remise d’un fichier Process demandé restent vérifiées. | 09 |
| 3. Blocage retiré | Listes, recherche et flux Chat | Les listes dépassent 500 résultats, les recherches acceptent plus de 200 caractères et la période peut dépasser 365 jours. Un curseur HTTP de 513 caractères laisse accéder à l’historique autorisé. Les limites de filtrage MCP sont retirées. Le suivi Deep reste ouvert au-delà de 30 secondes. | +<br>`history_router/messages.rs` · `postgres_chat_participants_respect_identity_and_management_scope` |
| 3. Blocage retiré | Négociation WebRTC | Retrait des délais de collecte de 10 s, de connexion de 30 s et de clôture de 3 s. L’arrêt, l’échec réel et la révocation mettent toujours fin au transport. | 40, 41 |
| 3. Blocage retiré | Objet et texte de contexte | Plus de 512 ou 200 000 octets en entrée. Le message garde une empreinte et le modèle reçoit le texte entier. L’URI du contexte ponctuel ne passe pas par la colonne bornée des préférences. | 22, 23 |
| 3. Blocage retiré | Observation d’écran autorisée | Suppression des 16 onglets, des seuils de 500 000 et 1 500 000 octets, de la largeur maximale de 1 920 pixels et des échéances locales de la demande. L’autorisation vise toujours l’onglet et la session explicites, jusqu’à révocation ou expiration de la session. | 34, 35<br>`message_router/tests/desktop_http.rs` |
| 3. Blocage retiré | Publication, enregistrement et sélection des pièces | Suppression des 20 pièces et des 30 s de vérification. Les URI et clés identiques sont dédoublonnées. Le serveur rattache chaque clé autorisée à la pièce enregistrée, y compris si son libellé a changé. | 13, 14, 15, 16, 20, 21<br>`postgres_chat_draft_keeps_historical_snapshots_private_and_serializes_saves` |
| 3. Blocage retiré | Synthèse des messages | Retrait de la barrière de 10 000 caractères dans Chat et LLM, de la longueur 10 sur la langue et des plages de vitesse et de hauteur appliquées à tous les moteurs. | +<br>`speech_status/playback/tests` · `10 001 caractères` |
| 3. Blocage retiré | Tours vocaux et décodage | Plus de coupure à 45 s sur une phrase, de rejet du cinquième tour, de délai de 10 s ni de limite de 60 s au décodage FFmpeg. | 48, 49, 50<br>`calls/audio/pipeline` · `46 s de parole continue` |
| 3. Blocage retiré | Type de fichier déclaré | Une valeur inexploitable ou incompatible avec files.media_type en varchar(255) reçoit un type de substitution. Le fichier est conservé. | 29 |
| 3. Blocage retiré | Web Push et réseau | Suppression des 2 s de chargement, des 5 et 15 s réseau et des plafonds de longueur des abonnements. La destination doit être une URL HTTPS valide sans ambiguïté. Les tentatives récupérables continuent tant que l’envoi reste pertinent. | 36, 37, 39 |
| 3. Blocage retiré | Work depuis Deep | La demande explicite emprunte le chemin Work même si le mode Deep reste actif. La commande est affichée quand la chaîne Work est disponible. | 08 |
| 3. Blocage retiré | Work en réponse ou avec une ressource | La préparation reçoit la citation et les références publiées. Les contrôles de provenance de la réponse, d’accès aux fichiers et d’identité du demandeur demeurent actifs. | 06, 07<br>`postgres_chat_http_explicit_work_accepts_literal_and_hidden_controls_once` |
| Notes hors limites | Détection de la parole | La durée de silence et la détection acoustique servent à distinguer les tours de parole. Ce ne sont pas des plafonds de durée de discussion. | 47 |
| Notes hors limites | Envoi rejoué | Un identifiant déjà utilisé restitue le même reçu. Un changement de contenu ou le réemploi du brouillon envoyé ne peut déclencher une écriture concurrente. | 17, 19 |
| Notes hors limites | Présentation des émojis fréquents | La liste personnelle des 25 raccourcis les plus utilisés laisse les autres émojis utilisables et enregistrés. Cette vue existait déjà en Python. | +<br>`preferences.rs` · `EMOJI_LIMIT` |

</details>

<a id="app-code"></a>

### `app.code` · Dépôts et éditeur

Déclaré · 13 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Stockage et mémoire de l’éditeur | Les colonnes limitent le chemin enregistré dans Chat à 1 024 caractères, le nom à 200 et la branche à 300. La trame doit pouvoir être allouée par Tungstenite. | +<br>`models.rs` · `editor/gateway/socket.rs` |
| 3. Blocage retiré | Cookie et chemin du proxy | Les exemplaires identiques du cookie sont acceptés et le caractère DEL est encodé. Les identités discordantes et les sorties du préfixe de session restent refusées avant et après décodage. | 08, 09<br>`editor/gateway.rs` · `editor/gateway/tests.rs` |
| 3. Blocage retiré | Éditeur natif galaris-exec | Retrait des plafonds à 64 profils, 8 processus et 1 024 octets de navigation, ainsi que de la coupure de lancement à 40 s. Le verrou de session, l’isolation, l’arrêt demandé, la perte du superviseur et le bail restent contrôlés. La navigation directe échappe aussi au seuil de la colonne Chat. | +<br>`editor/controls.rs` · `galaris-exec/src/editor_runtime.rs` · `galaris-exec/tests/authorization.rs` |
| 3. Blocage retiré | Fichier facultatif | Un nom vide équivaut à une absence de fichier. Les caractères Unicode compatibles avec l’éditeur passent. Les chemins absolus, les remontées, les barres inverses et les caractères de code inférieur à 32 restent exclus. | 04<br>`presentation.rs` · `editor/tests.rs` |
| 3. Blocage retiré | Nombre de sessions et de dépôts | Le quota de huit sessions par utilisateur, la coupure de l’historique à 50 dépôts et celle de la recherche à 501 résultats disparaissent. Le moteur distant décide de sa capacité effective. | +<br>`editor/reservations.rs` · `repositories/tests.rs` · `resources.rs` |
| 3. Blocage retiré | Origines équivalentes | La comparaison des origines canoniques accepte les majuscules du domaine et le port HTTPS par défaut explicite. L’hôte et chaque origine restent contrôlés. Identifiants, chemin et origine étrangère restent refusés. | 07<br>`editor.rs` · `editor/tests.rs` |
| 3. Blocage retiré | Première présentation depuis Console | L’outil accepte de nouveau console:// et peut être proposé avant l’inscription du premier dépôt. Le demandeur doit détenir CODE_ACCESS et posséder la Console active. L’inscription reprend les contrôles de la route humaine et ne rétablit aucun droit révoqué. | 01, 02<br>`presentation.rs` · `repositories.rs` · `repositories/tests/room.rs` |
| 3. Blocage retiré | Présentation du ticket avant SSH | La date de présentation du ticket est vérifiée sous verrou. Le temps de découverte SSH n’invalide plus à lui seul un ticket présenté à temps. Le ticket exact, sa consommation unique et la session active sont toujours contrôlés après découverte. | 11<br>`editor/sessions.rs` · `editor/tests.rs` |
| 3. Blocage retiré | Réconciliation des sessions | Suppression des échéances de 90 s pour le passage et de 5 s pour la fermeture distante. Les lots de 128 tournent sur la file restante et ne tronquent aucun résultat. | +<br>`editor/lifecycle.rs` · `editor/sessions.rs` |
| 3. Blocage retiré | URI, page de démarrage et messages WebSocket | Suppression des seuils de 4 096 caractères pour les URI, 2 Mio pour le HTML, 16 Mio pour les messages et 128 éléments pour la mutualisation des relectures de droits. | +<br>`repositories.rs` · `editor/gateway/http.rs` · `editor/gateway/socket.rs` |
| 3. Blocage retiré | Vérification des droits et ouverture du WebSocket | Suppression des coupures de 10 s sur la relecture des droits et les deux ouvertures WebSocket, ainsi que des 20 s de connexion du proxy. Une révocation ou un arrêt demandé interrompt encore les échanges. | 10, 13<br>`editor/gateway.rs` · `editor/gateway/socket.rs` |
| Notes hors limites | Accès au dépôt et notification | Les droits de l’agent et du demandeur sur le dépôt précis, le compte actif, la salle et le destinataire de la notification empêchent une divulgation au mauvais compte. | 03, 06<br>`displays.rs` · `presentation.rs` |
| Notes hors limites | Durée des autorisations | La validité du ticket à usage unique de 60 s, le bail inactif de 10 min et le cookie de 24 h, déjà présents en Python, régissent le droit d’accès à l’éditeur et la récupération. | +<br>`editor/sessions.rs` · `editor/reservations.rs` · `editor.rs` |
| Notes hors limites | Fin d’un accès révoqué | Après révocation, fermeture ou abandon d’une connexion, l’envoi de la trame finale du WebSocket cesse après une seconde si le pair ne lit plus. Ce délai concerne exclusivement le nettoyage du canal déjà fermé. | +<br>`editor/gateway/socket.rs` · `editor_frames_are_bidirectional_and_revocation_closes_the_socket` |
| Notes hors limites | Identité du dépôt distant | La vérification des chemins, de la génération et du compte détermine quels fichiers sont autorisés dans l’éditeur. | 12<br>`editor/sessions.rs` · `app/console/bound/repository.rs` |
| Notes hors limites | Rejeu de la présentation | Le lien, la demande et le résultat antérieur doivent concorder. Un rejeu ne recrée aucun droit et ne publie pas une seconde présentation. | 05<br>`presentation.rs` · `repositories/tests/room.rs` |

</details>

<a id="app-connection"></a>

### `app.connection` · Connexions et autorisations OAuth

Déclaré · 29 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Intervalle du calendrier | La table des abonnements impose une valeur en heures de 1 à 8 760 par la contrainte ck_calendar_feed_sync_interval. L’écriture vérifie cette plage avant le stockage. | +<br>`app/calendar/models.rs` |
| 1. Contrainte démontrée | Localisateur de ressource | La contrainte SQL ck_connection_resource_locator refuse au-delà de 1 800 octets. Elle s’applique aussi au remappage. | 26, 29 |
| 2. Réglage existant | Intervalles des connexions | Les valeurs de synchronisation Agenda et Mail restent réglables. La plage du calendrier reflète aussi ck_calendar_feed_sync_interval. | + |
| 3. Blocage retiré | Adresses et paramètres numériques | Fin du plafond local à 254 octets. Les chiffres décimaux Unicode sont normalisés pour les adaptateurs, sans contourner les bornes du paramètre. | 08, 10<br>`local_batches_reject_bad_inputs_before_persistence_and_redact_legacy_secrets` |
| 3. Blocage retiré | Ajout de compte | Un agent peut ajouter plusieurs comptes de messagerie. Les services qui n’acceptent qu’une connexion selon le schéma restent soumis à cette contrainte. | 01 |
| 3. Blocage retiré | Aperçu et diagnostic | Suppression des coupes dans les colonnes, descriptions, énumérations et listes de fonctions, ainsi que du délai local de diagnostic. | + |
| 3. Blocage retiré | Authentification distante | Retrait des plafonds de 8 192 octets sur l’adresse, 128 Kio sur les réponses et 65 536 octets sur les jetons OAuth. | 17, 20, 21, 22 |
| 3. Blocage retiré | Échanges OAuth | Suppression des attentes maximales locales de 3 et 8 s. La validité du code et les erreurs réelles du fournisseur continuent de s’appliquer. | 18, 19 |
| 3. Blocage retiré | Intervalle de relève du courrier | L’enregistrement ne rejette plus une valeur entière dépassant 1 440 minutes. Cette borne existait déjà en Python. Le serveur Rust ne s’en sert pas pour la relève autonome. | +<br>`account_params.rs` |
| 3. Blocage retiré | Inventaire des comptes | Fin de l’exclusion au-delà de 1 024 règles, de la liste de pilotes fermée et du rejet d’un inventaire entier après un changement. Les droits de chaque compte restent évalués. | 11, 12, 13 |
| 3. Blocage retiré | Modification concurrente | La demande attend le verrou du service et du compte. Une occupation temporaire ne fait plus passer le compte pour absent. | 03, 04 |
| 3. Blocage retiré | Réponse après changement de compte | La mutation est relue par son identifiant et son propriétaire. Changer le nom de sélection ne transforme plus le succès en refus. | 07 |
| Notes hors limites | Compte, autorité et délégation | L’action autorisée reste liée au compte, au propriétaire, aux capacités du fournisseur et à l’origine du secret. Les partages actifs et le refus d’exécuter un programme arbitraire sur le serveur sont préservés. | 02, 05, 06, 09, 14, 15, 16, 23, 24, 25, 27, 28 |

</details>

<a id="app-console"></a>

### `app.console` · Console SSH et exécuteur

Déclaré · 43 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Arguments et curseur | Un octet nul est impossible dans un argument Unix. Le curseur des deux sorties assemble deux positions sur 32 bits. Les délais fournis doivent être des durées positives représentables. | +<br>`bound/command.rs` · `galaris-exec/src/console.rs` |
| 1. Contrainte démontrée | Écritures FIFO et lecture paginée | Chaque écriture reste atomique selon PIPE_BUF, car le programme historique ignore les écritures partielles sur sa FIFO non bloquante. Les deux programmes distants paginent les sorties par 32 Kio avec curseur de reprise. | +<br>`ssh-executor/galaris-exec` · `galaris-exec/src/console.rs` · `bound/receipts.rs` |
| 1. Contrainte démontrée | Entrée d’une commande inactive | Les deux exécutables exigent un processus vivant pour ouvrir la FIFO de cette session. Un arrêt reste possible dès la préparation. | 18<br>`bound/command.rs` · `galaris-exec/src/console.rs` · `ssh-executor/galaris-exec` |
| 1. Contrainte démontrée | Identifiant HTTP | Le courtier compare les chaînes ASCII et l’en-tête HTTP doit être valide. Le provisionneur intégré exige au moins 32 octets. | +<br>`bound/editor.rs` · `code-executor/provision-credential.py` |
| 1. Contrainte démontrée | Jeton de désinstallation | Le programme historique lit une ligne d’au plus 1 024 octets puis compare en ASCII. Les séparateurs de ligne n’y sont pas transmissibles. | +<br>`legacy.rs` · `code-executor/editor_native.py` |
| 1. Contrainte démontrée | Protocole du gestionnaire | La ligne de requête doit tenir dans les 64 Kio hors saut de ligne acceptés par le lecteur asyncio de la socket Unix. | +<br>`manager.rs` · `ssh-executor/executord.py` |
| 2. Réglage existant | Paramètres SSH et commande | Les réglages connect_timeout_s et command_timeout_s du compte, et timeout_s fourni pour une exécution, restent appliqués. | +<br>`bound.rs` · `transport.rs` |
| 2. Réglage existant | Transfert et pagination | Les tailles de transfert et la taille de page fournies par les appelants restent appliquées, avec curseur lié au dossier. | +<br>`files.rs` · `official_ssh_files_preserve_boundaries_pages_and_published_bytes` |
| 3. Blocage retiré | Adresse SSH | Suppression des 253 octets. La résolution et la négociation restent déléguées au transport. | 03<br>`sftp.rs` · `valid_host` |
| 3. Blocage retiré | Arguments des commandes | Retrait des plafonds de 32 Kio de commande, 4 096 octets de répertoire, 1 à 86 400 s et 36 octets d’UUID. Répertoire vide ramené au dossier personnel, séparateurs convertis, curseur négatif ramené à zéro. Schémas d’outils alignés. | 08, 09, 10, 13, 14<br>`bound/command.rs` · `definitions.json` · `command_arguments_follow_the_request_without_arbitrary_cutoffs` |
| 3. Blocage retiré | Clés SSH et fichier known_hosts | Suppression du plafond de 32 000 octets et de la liste de cinq algorithmes. Lecture des motifs, exclusions, hôtes hachés et révocations. Négociation selon les algorithmes réellement disponibles. | 05, 06, 07<br>`sftp.rs` · `configured_pin_does_not_inherit_other_endpoints_or_ignore_revocations` |
| 3. Blocage retiré | Commande signée | Suppression du seuil de 70 Kio et de la limite de 128 Kio du jeton sur stdin dans l’exécutable livré. Une commande de 80 000 octets dépasse cet ancien seuil après les deux encodages. Signature, défi, validité et destinataire restent vérifiés. | 20<br>`native.rs` · `galaris-exec/src/main.rs et authentication.rs` · `large_console_commands_are_verified_over_the_entire_signed_request` |
| 3. Blocage retiré | Connexion et détection SSH | Retrait des 8 sessions simultanées, des 2 s par E/S et des 8 s de découverte. L’annulation ferme la socket y compris pendant une négociation bloquée. | 01, 02, 04<br>`sftp.rs` · `cancelling_a_stalled_host_preview_closes_its_handshake_socket` |
| 3. Blocage retiré | Déploiement natif | Suppression des 64 Mio du binaire, du budget de 1 200 s et des délais locaux d’installation. L’archive est extraite en flux sans plafonds de 512 Mio compressés, 1 536 Mio décompressés et 50 000 entrées. Empreinte, chemins, permissions et publication atomique conservés. | 40, 41<br>`deployment.rs` · `galaris-exec/src/editor_bundle.rs` · `official_ssh_native_release_can_resume_and_accepts_only_its_signing_key` |
| 3. Blocage retiré | Désinstallation historique | Retrait des plafonds locaux de 1 022 octets pour le jeton, 1 Mio pour le ZIP et 16 Kio de sortie. L’autorisation et la vérification du format restent exigées. | 42, 43<br>`legacy.rs` |
| 3. Blocage retiré | Échanges d’exécution | Suppression du délai global majoré de 12 s et des 8 s par échange. Conservation de l’arrêt sur annulation, de la récupération de reçu et de l’interdiction de rejouer une commande incertaine. | 11, 19<br>`bound/command.rs` · `embedded_ssh_console_preserves_command_identity` |
| 3. Blocage retiré | Entrée standard | Suppression du quota global de 4 096 octets et du refus des octets nuls ou d’une chaîne vide. Transmission des données par écritures successives sans rejeu. Le lecteur du programme intégré peut attendre le premier octet. La saisie de 10 000 octets, dont des NUL, est couverte par le test de session interactive. | 15<br>`bound/command.rs` · `embedded_ssh_console_preserves_command_identity` |
| 3. Blocage retiré | Gestionnaire local | Retrait des 60 Kio d’envoi, du Mio de réponse et du délai local. Le cadrage par ligne et la corrélation des réponses sont conservés. | 32, 33<br>`manager.rs` |
| 3. Blocage retiré | Identifiant du courtier | Les espaces internes ne sont plus rejetés. Le jeton reste transmis sur le canal privé du compte résolu. | 37<br>`bound/editor.rs` · `bound/editor/endpoint.rs` |
| 3. Blocage retiré | Lecture au stade prepared | Renvoi du statut en cours sans invoquer poll à distance. Les deux exécutables peuvent démarrer une commande préparée lors de cet appel, ce qu’une lecture ne doit jamais provoquer. | 17<br>`bound/command.rs` · `galaris-exec/src/console.rs` · `ssh-executor/galaris-exec` |
| 3. Blocage retiré | Notes et sondes SSH | Suppression des plafonds de sortie, de taille de note et de concurrence des sondes. La note reste liée au dépôt et au compte d’origine. | +<br>`bound.rs` · `transport.rs` · `router.rs` |
| 3. Blocage retiré | Opérations SFTP | Suppression de la profondeur de 64 niveaux, du plafond de 10 000 entrées pour la suppression récursive et du plafond local de paquet de renommage. Conservation de la vérification préalable de tous les chemins et du refus des substitutions. | +<br>`files.rs` · `files/rename.rs` |
| 3. Blocage retiré | Preuves et résultats | Lecture complète des métadonnées et réponses au-delà de 256 Kio, 512 Kio et 96 Kio par flux. Répertoire absolu accepté dans le dossier du compte. Un code absent ne détruit plus le résultat et un code d’échec conserve ses sorties. | 21, 22, 23<br>`bound/receipts.rs` · `bound/command.rs` · `receipts_preserve_output_and_enforce_identity_and_directory` |
| 3. Blocage retiré | Recherche de dépôts Git | Suppression des bornes locales de chemin, durée, profondeur, nombre de visites et de dépôts. Les dossiers cachés et dépendances sont parcourus. Le contrôle de la racine réelle et de l’identité Git reste en place. | 29, 30<br>`bound/repository.rs` · `official_ssh_reads_the_registered_checkout_but_refuses_a_replacement_at_the_same_path` |
| 3. Blocage retiré | Sortie SSH standard | Lecture des deux flux jusqu’à leur terme, sans troncature à 32 Kio. Le test exige la restitution des 2 Mio de stderr, de stdout et du véritable code de sortie. | 12<br>`bound/command/standard.rs` · `official_ssh_standard_console_drains_both_streams_and_refuses_sessions` |
| 3. Blocage retiré | Transferts, listes et sommes de contrôle | Suppression des 60 s globales, 4 096 octets de chemin, 8 192 octets de curseur, 1 000 chemins et 1 000 Mio cumulés. Chaque fichier reste lié au dossier autorisé et sa stabilité est vérifiée. | 24, 25, 26, 27, 28<br>`files.rs` · `official_ssh_files_preserve_boundaries_pages_and_published_bytes` |
| 3. Blocage retiré | Transport de l’éditeur | Retrait des plafonds de 128 flux et 4 négociations, des attentes imposées localement et des 16 Kio de réponse. Le démarrage dépend du superviseur distant et de son état réel. | 34, 35, 36, 38, 39<br>`bound/editor.rs` · `bound/editor/endpoint.rs` · `official_ssh_gateway_keeps_binary_frames_intact_under_backpressure` |
| Notes hors limites | Appartenance de la session | Le reçu et l’identifiant d’opération doivent appartenir au Work autorisé et à l’installation ciblée avant une lecture ou une intervention. | 16<br>`bound/receipts.rs` · `official_ssh_reads_only_terminal_receipts_for_the_original_work` |
| Notes hors limites | Gestionnaire local | Conservation de la vérification du propriétaire privilégié de la socket d’administration. | 31<br>`manager.rs` |
| Notes hors limites | Identité du serveur | La clé présentée doit toujours correspondre à une clé autorisée non révoquée pour cet hôte et ce port. Une autorité de certificats seule ne constitue pas une clé brute de serveur. | +<br>`sftp.rs` · `official_ssh_console_reads_one_exact_file_with_pinned_authentication` |

</details>

<a id="app-contact"></a>

### `app.contact` · Contacts et carnets

Déclaré · 18 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Fiche partagée et identités | Le carnet SQL stocke 500 caractères pour le nom et 320 pour le courriel après normalisation. Une identité privée a 512 caractères par clé. Le nom complet d’une fiche privée reste dans les métadonnées et le titre dérivé tient dans sa colonne. | 10<br>`models.rs et app/memory/models.rs` |
| 1. Contrainte démontrée | Une fiche par ressource CardDAV | La RFC 6352 §5.1 impose un seul composant. Le serveur fixe éventuellement sa propre taille maximale (§6.2.3). | +<br>`carddav.rs, test des délimiteurs repliés` |
| 2. Réglage existant | Découverte de contacts | CONTACT_CAPTURE_ENABLED et le budget du demandeur continuent à déterminer si un travail de découverte est autorisé. | +<br>`discovery.rs, app/llm/contact.rs` |
| 3. Blocage retiré | Bail et reprise de la découverte | Fin du délai de 120 s et de l’abandon à cinq tentatives. Le bail est renouvelé sans dépendre de la sortie du modèle. Après une panne, la reprise réutilise la proposition déjà enregistrée. Les erreurs définitives restent visibles. | +<br>`acquisition/queue.rs, router/tests/acquisition.rs` |
| 3. Blocage retiré | Collection et identifiant CardDAV | Racine sans barre finale normalisée, requête de l’URL préservée et limite de 1 024 octets supprimée. Le segment reste dans la collection et l’origine autorisées. | 13, 14<br>`carddav.rs` |
| 3. Blocage retiré | Détection et choix du contact | Fin des 50 messages, des découpes de 500, 4 000, 8 000 et 32 000 caractères, des 40 fiches et des 6 citations. Les adresses multilignes et les pseudonymes ne sont plus coupés arbitrairement. Une modification sans rapport dans l’annuaire ne relance plus une création valide. | +<br>`acquisition.rs, acquisition/decision.rs, acquisition/detection.rs` |
| 3. Blocage retiré | Listes HTTP, outils et recherche par fichier | Retrait des plafonds à 500 et 501 résultats et à 500 caractères ou 2 000 octets par recherche. Taille de page demandée positive et décalage valide. Le service exact et ses droits restent exigés. | 09, 15, 18<br>`books.rs, router.rs, mcp.rs, resources.rs, carddav.rs` |
| 3. Blocage retiré | Lot de coordonnées détectées | Un extrait sans correspondance littérale est écarté individuellement. Les autres observations valides restent traitées et dédupliquées. | 03<br>`acquisition/queue.rs, router/tests/acquisition.rs` |
| 3. Blocage retiré | Nom et coordonnées privées | Fin du refus général des caractères de contrôle et des seuils de 3 à 1 000 caractères. Seul l’octet nul est incompatible avec les champs texte et JSONB. Un numéro doit rester renseigné. | 01, 02<br>`coordinates.rs, edits.rs` |
| 3. Blocage retiré | Quantité de données du carnet | Fin des 50 téléphones ou adresses, des 500 identités, des mots-clés coupés à 100 caractères et limités à 50. La fusion conserve les entrées distinctes. Les formulaires de courriel de plus de 2 048 caractères et les adresses de plus de 254 octets tiennent si leur destination le permet. | +<br>`edits.rs, edits/projection.rs, coordinates.rs, mail_key.rs` |
| 3. Blocage retiré | Taille et lecture des fiches CardDAV | Suppression de 1 Mio sur l’envoi et les lectures. Un marqueur dans une note ou une casse différente ne cause plus de faux refus. | 16<br>`carddav.rs, bridge/calendar/carddav.rs` |
| Notes hors limites | Identification d’un contact local | Le nom et au moins un courriel, téléphone ou adresse postale font partie du contrat explicite de création déjà présent en Python. Une vCard distante suit son propre format. | +<br>`Décision 0254 et back-python/app/contact/schemas.py` |
| Notes hors limites | Légitimité de l’acquisition | La source, le bail, le demandeur, l’identité et les droits sur les fiches transmises au modèle restent vérifiés avant divulgation. Une citation imprécise supplémentaire ne supprime plus les preuves valides. | 04, 05, 06<br>`acquisition/source.rs` |
| Notes hors limites | Périmètre du carnet et version visée | Les droits sur le propriétaire, le compte et le carnet et la révision ou l’ETag empêchent les accès hors périmètre et les écrasements concurrents. Un numéro de version sans objet en création reste incohérent. | 07, 08, 11, 12, 17<br>`books.rs, carddav.rs, mcp.rs` |

</details>

<a id="app-conversation"></a>

### `app.conversation` · Conversation et Deep

Déclaré · 58 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Champ et séquences en base | Seul le titre enregistré dans work.label tient dans varchar(400). L’objectif reste entier. Les positions des événements Deep sont des entiers PostgreSQL int4. | + |
| 2. Réglage existant | Budget de reprise | La reprise utilise le budget de requêtes déjà approuvé pour le tour. Le calcul du statut accepte aussi les budgets de plus de trois chiffres. | 15, 16 |
| 3. Blocage retiré | Activité et fragments | Lecture jusqu’au dernier fragment, y compris au-delà de 512 fragments, 1 Mio, 32 blocs ou 8 000 caractères. Les instantanés plus récents remplacent les précédents. Les reçus publics ne sont plus coupés à 100 ou 1 000 outils. | 50, 51<br>`runtime_replays_late_snapshots_and_all_delta_blocks` |
| 3. Blocage retiré | Annulation Deep antérieure à Rust | L’arrêt autorisé d’un envoi en file ou en cours ne dépend plus du marqueur du pilote Rust. Une réponse déjà publiée reste acquise. | 28<br>`postgres_chat_deep_controls_replay_and_stop_with_current_room_authority` |
| 3. Blocage retiré | Aperçu Deep, volume et lenteur | Fin des coupures à 4 Mio, 65 536 deltas, 64 segments et 2 s. La file bornée attend le lecteur et traite tout par lots. Le bail se renouvelle pendant la vidange. Une image reste soumise au droit de lecture actif avant chaque publication. | 01, 02, 03, 04, 25, 26, 27<br>`deep_preview_backpressure_preserves_every_delta_and_large_utf8_block` |
| 3. Blocage retiré | Budget figé à une requête | Le traitement externe et la préparation Work reprennent le quota existant à l’admission. L’ancien quota figé reste lisible pour un tour déjà lancé. | 46 |
| 3. Blocage retiré | Chat pendant un traitement Deep | Les sessions Deep et les tours ordinaires ont des réservations distinctes. Un Deep actif ne bloque plus à lui seul un message standard. | 18 |
| 3. Blocage retiré | Concurrence Deep | Fin du plafond de quatre tâches externes et de seize tâches Claude. Les tâches actives sont repérées individuellement pour éviter les doubles départs. | 36 |
| 3. Blocage retiré | Contexte des messages et préparation Process | Plus de fenêtre de 16 000 caractères ni de marge de 2 000 lors d’une reprise. Fin des 40 000 caractères par entrée et des 2 000 000 octets pour les préparations réunies. | + |
| 3. Blocage retiré | Deep externe | Le sujet, le dépôt affiché, une pièce et un tour Chat ordinaire ne bloquent plus l’admission. Le moteur texte reçoit les références et le contexte figé, sans montage du dépôt ni envoi implicite des octets. L’accès à la session, à la réponse citée et au compte est revérifié. | 32, 33, 34, 35<br>`postgres_chat_external_deep_rechecks_history_and_rejects_late_answers` |
| 3. Blocage retiré | Disponibilité du modèle | Le modèle de décision absent ne bloque plus la voie haute directe. Un plan explicite requiert encore un planificateur disponible. Les droits d’utiliser chaque profil restent vérifiés avant une dépense. | 20 |
| 3. Blocage retiré | Documents cités dans les messages | Le neuvième lien est maintenant examiné au même titre que les huit premiers. Seuls les documents que l’utilisateur peut encore consulter sont restitués. | +<br>`activity/room_documents.sql` · `postgres_chat_recipient_search_uses_contact_scope_and_current_channel_status` |
| 3. Blocage retiré | Groupes et pièces dans un tour externe | La voie texte admet les groupes Matrix et Telegram autorisés en plus de OneBot. Elle conserve le texte même avec une pièce. L’absence de contenu binaire accessible est explicite. Compte, contact, configuration et nature privée du salon restent contrôlés. | 41, 45<br>`postgres_matrix_delivery_rechecks_account_and_room_and_journals_effects` |
| 3. Blocage retiré | Historique Deep par salon | La lecture du salon parcourt tout l’historique dans l’ordre chronologique. Les 50 dernières soumissions ne masquent plus les précédentes. Les échecs restent expurgés et l’accès aux événements est contrôlé à la lecture. | +<br>`deep_control.rs` · `postgres_chat_deep_controls_replay_and_stop_with_current_room_authority` |
| 3. Blocage retiré | Identifiants des outils | Un identifiant non vide peut dépasser 200 octets et utiliser d’autres caractères. L’identité reste comparée intégralement. | 38 |
| 3. Blocage retiré | Inspection d’un tour et ressource | Fin du refus d’accès artificiel à 1 000 000 octets, y compris pour les appels vocaux. Le choix des champs publics et le masquage restent en vigueur. | 10, 49 |
| 3. Blocage retiré | Justification de livraison | Une preuve non vide suffit, y compris « OK » ou un texte dépassant 2 000 caractères. Le formulaire et le contrat HTTP sont alignés. Seul un acteur habilité peut résoudre l’essai visé. Une décision différente sur un essai déjà résolu reste en conflit. | +<br>`rounds/delivery.rs` · `e2e/specs/reliability.spec.mjs` |
| 3. Blocage retiré | Notifications Work et Process | Suppression des délais de 2 s et 15 s et du délai local SQL de 5 s. L’annulation et les vérifications de délivrance restent actives. | 54, 57, 58 |
| 3. Blocage retiré | Pause, reprise et complément avec image | Un tour avec image peut être suspendu et repris sous le rôle autorisé. Une image peut rejoindre une suite de messages. Si l’unique emplacement natif est occupé, les autres pièces restent des références visibles. | 13, 17<br>`postgres_chat_published_image_transmits_only_after_a_current_authorized_claim` |
| 3. Blocage retiré | Préparation Work | Les marqueurs restants et les suggestions de cible ne rejettent plus un objectif exploitable. Aucune suggestion du modèle ne confère de droit. Un @approve isolé ne vaut pas accord sur une opération future. Les champs descriptifs acceptent davantage de texte. | 21, 22, 24<br>`a_closed_text_preparation_cannot_manufacture_write_targets` |
| 3. Blocage retiré | Préparation Work | La préparation dispose de sa propre réservation en base et accepte la pause et la reprise avec le même budget et le même demandeur. Elle ne bloque plus le tour standard de la salle et réciproquement. | 14, 19<br>`postgres_chat_http_explicit_work_accepts_literal_and_hidden_controls_once` |
| 3. Blocage retiré | Réception externe | Fin des plafonds à 100 messages et 65 536 octets. La relecture inclut toutes les entrées dans leur ordre, sans en perdre après la 101ᵉ. | 42, 44 |
| 3. Blocage retiré | Redémarrage après annulation | Le redémarrage explicite d’un tour Chat annulé et sans effet crée une seule suite à partir de la requête figée. Deux appels concurrents retrouvent le même identifiant. | 12<br>`postgres_chat_stop_suppresses_live_and_durable_unpublished_replies` |
| 3. Blocage retiré | Redirection avec ou sans tour actif | Une réponse citée peut orienter un tour Claude. Sans tour interruptible, la consigne devient une entrée Deep ordinaire. Hors Deep, la balise inapplicable reste du texte. | 30, 31 |
| 3. Blocage retiré | Remise aux messageries | Le délai de 110 s disparaît. L’émetteur renouvelle son bail pendant l’envoi et conserve la preuve de remise. Un accusé incertain n’autorise pas une réémission automatique. | 48 |
| 3. Blocage retiré | Répertoire des tours texte et voix | La lecture ne s’arrête plus à 501 en donnant l’impression que le répertoire est épuisé. Les tests parcourent 502 tours, vérifient la dernière ligne et le filtrage des autres salons. | +<br>`resources.rs` · `postgres_conversation_directory_locks_current_scope_and_separates_media` |
| 3. Blocage retiré | Répondre maintenant | Avant tout effet, la demande peut interrompre ou reprendre le tour et produire une réponse sans nouvel outil. Un arrêt concurrent et les autorisations restent prioritaires. | 11<br>`postgres_chat_stop_suppresses_live_and_durable_unpublished_replies` |
| 3. Blocage retiré | Reprise de l’historique Deep | Plus de 50 tours, 100 000 octets ou 12 Mio chiffrés ne font plus perdre l’historique. Même correction sur la redirection et le journal canonique. Les anciennes preuves se relisent au format d’origine. | 05, 06, 07, 37, 55 |
| 3. Blocage retiré | Réservation des Work Chat | La lecture d’une page de candidats ne déclenche plus de délai global de 2 s pour réserver les éléments disponibles. | 56 |
| 3. Blocage retiré | Sauvegardes et autorisations | Suppression des refus de 1, 4, 9 et 18 Mio et du plafond de 8 192 octets. L’état reste lié à la soumission et à son propriétaire. Les preuves incomplètes ou illisibles ne valent pas autorisation. | 08, 09, 40, 53 |
| 3. Blocage retiré | Supervision, recherche et travaux en cours | Retrait des plafonds à 500 messages par page, 100 caractères pour le canal, 200 pour le texte et de la plage de dates 1 à 9999. Une date illisible ou hors de portée du stockage donne une erreur explicite. Tous les nœuds actifs sont visibles au-delà de 100. L’objectif et la question ne sont plus coupés à 250 et 2 000 caractères. | +<br>`monitoring.rs` · `rounds/active.sql` · `postgres_conversation_history_http_filters_inputs_and_rechecks_scope` |
| Notes hors limites | Citation et code | Une commande citée ou échappée reste du texte. Il n’y a pas de refus ni d’autorisation déduite d’un exemple. | 23 |
| Notes hors limites | Index de documents | Le seuil de 100 détermine seulement si un index est conservé dans la ligne. Le lecteur parcourt les autres tours par curseur et reconstitue la liste complète. | 52 |
| Notes hors limites | Portée du dialogue externe | Le compte externe n’acquiert pas l’accès au répertoire privé ou au journal interne. Ce périmètre est indépendant du volume de texte. | 47 |
| Notes hors limites | Propriétaire et preuves d’exécution | Un état illisible ne permet pas de reprendre une autre opération. Les justificatifs d’outils, le destinataire et le demandeur restent liés au même compte. | 29, 39, 43 |
| Notes hors limites | Relance après erreur réelle | La relance automatique ne répète pas indéfiniment une opération déjà en échec. La borne existante de deux échecs concerne les tentatives en erreur ou interrompues, sans couper une exécution en cours ni invalider son résultat. | +<br>`execution/recovery.rs` · `MAX_ROUND_FAILURES` |

</details>

<a id="app-dashboard"></a>

### `app.dashboard` · Tableau de bord

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. Accès DASHBOARD_ACCESS, portée des agents et mois calendaire contrôlés des deux côtés. Les limites d’année découlent aussi des calculs de dates mensuelles et du mois précédent en Python.

<a id="app-dataset"></a>

### `app.dataset` · Données JSON

Déclaré · 4 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Colonnes PostgreSQL | Conserver 500 caractères pour documents.title, 100 pour dataset_tags.name, 512 pour le nom de pièce, 255 pour le type et 64 pour le SHA-256. Les colonnes texte et jsonb ne peuvent stocker le caractère nul littéral. | +<br>`app/document/models.rs` · `app/document/data_lifecycle/upload.rs` |
| 2. Réglage existant | Taille de la ressource et génération des résumés | Conserver MEMORY_RESOURCE_MAX_BYTES sur la source décodée et les seuils DREAM_RESOURCE_SUMMARY_MIN_CHARS et DREAM_RESOURCE_SUMMARY_MIN_CHANGED_CHARS pour la synthèse. Si seule l’indentation ferait dépasser le quota, enregistrer le JSON compact. | +<br>`app/document/data_lifecycle.rs` · `data_lifecycle/codec.rs` |
| 3. Blocage retiré | Catalogue, résumés et classement | Retirer les plafonds de 500 dossiers ou résultats, 100 affectations ou mots-clés, 200 caractères par mot-clé, 500 par recherche, 8 000 par résumé et 2 000 par URI. Dédupliquer les affectations et vérifier chaque propriétaire. Un intervalle vide rend une liste vide. | +<br>`app/document/data_lifecycle/organization.rs` · `library.rs` · `router/postgres/organization.rs` |
| 3. Blocage retiré | Classement et icônes | Retirer les enveloppes de 16 Kio et de 32 Mio en base64 plus 1 Mio. Les dossiers restent personnels, les contrôles de propriété et de cycles restent actifs. | 03, 04<br>`router/organization.rs` · `postgres_dataset_personal_tree_preserves_other_classification_and_canonical_data` |
| 3. Blocage retiré | Corps des créations, sauvegardes et métadonnées | Retirer le plafond de six fois la ressource plus 512 Kio et celui de 512 Kio sur les métadonnées. Le quota porte sur les octets du contenu décodé. | 01, 02<br>`router.rs` · `postgres_dataset_legacy_http_mutates_the_document_and_seals_only_quiet_revisions` |
| 3. Blocage retiré | Débit et taille des écritures | Supprimer le refus après 30 écritures ou 4 000 000 octets en une minute, y compris via Document. Les compteurs restent informatifs. Retirer aussi le plafond de 2 000 000 octets des applications et la coupure du texte indexé. | +<br>`app/document/data_lifecycle.rs` · `data_lifecycle/applications.rs` · `postgres_dataset_legacy_http_mutates_the_document_and_seals_only_quiet_revisions` |
| 3. Blocage retiré | Données JSON | Traiter les tableaux et objets sans récursion, sans plafond de 32 niveaux, 20 000 éléments ou 4 300 chiffres. Conserver les nombres JSON valides hors de la plage de f64, les clés privées ordinaires et le refus des clés dupliquées et des échappements invalides. | +<br>`app/document/data_lifecycle/codec.rs` · `accepts_free_roots_and_exact_numbers_without_interpreting_private_keys` |

</details>

<a id="app-dispatch"></a>

### `app.dispatch` · Orientation et collections de travaux

Transversal · 0 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 2. Réglage existant | Filtre de contribution des agents | Conserver le réglage messenger.ai-contribution-gate, la sélection du modèle et le refus de transformer un expéditeur agent en demandeur humain. | +<br>`conversation/routing.rs` · `messenger/inbound_work.rs` |
| 3. Blocage retiré | Arrêt automatique entre agents | Retirer les coupures après 5 messages successifs, un écart de 600 s et 20 messages en 60 s. Une décision reste liée à un message admis. Cette route ne génère pas d’envoi récursif, et l’admission du Chat humain exige toujours un expéditeur humain vérifié. | +<br>`dispatch.rs` · `conversation/routing.rs` · `chat/message_router/tests/gate.rs` |
| 3. Blocage retiré | Nombre prévu d’éléments | Accepter zéro ou une estimation différente du volume final. L’exécution repose sur l’inventaire effectivement lu. Le type du nombre et les droits sur les outils restent contrôlés. | +<br>`plan.rs` · `app/work/native_plan/validate.rs` |
| 3. Blocage retiré | Schéma de l’estimation d’une collection | Accepter zéro dans le schéma présenté au modèle et les estimations dépassant 2³² − 1 dans le plan. Les anciens schémas restent reconnus à la reprise. La taille réelle dépend des éléments de l’inventaire. | +<br>`plan.rs` · `app/work/native_plan/plan_schema.json` · `app/work/native_plan/validate.rs` |

</details>

<a id="app-document"></a>

### `app.document` · Documents et jeux de données

Déclaré · 71 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Format binaire d’extension | Le registre Rust n’accepte que le codec PNG. Le contenu doit être décodable selon ce codec et rester cohérent avec la version déclarée. | 35<br>`plugin/presets.rs` · `plugin_content.rs` |
| 1. Contrainte démontrée | Stockage et allocations | Titres et noms de fichier sur 500 caractères et noms de classement sur 100 selon varchar. Décodage borné par la capacité mémoire effective du processus. Les dates doivent exister et les chaînes PostgreSQL excluent NUL. | +<br>`models.rs` · `summary_http/manual.rs` · `core/mod.rs` |
| 2. Réglage existant | Quota des ressources | MEMORY_RESOURCE_MAX_BYTES reste appliqué sur la ressource réelle, avec DREAM_RESOURCE_SUMMARY_MIN_CHARS pour le déclenchement de la synthèse. | +<br>`import.rs` · `text_edit.rs` · `data_lifecycle.rs` |
| 3. Blocage retiré | Bibliothèque, références et mots-clés | Retrait des plafonds de pagination, de longueur de recherche, de 50 mots-clés ou pièces jointes, de 100 caractères par mot-clé, des limites d’export et de lecture des comparaisons. Les tests exercent les cas au-delà des seuils et les conflits réels. | +<br>`library/tests.rs` · `keywords_retain_long_values_and_large_collections` · `source/diff.rs` |
| 3. Blocage retiré | Champs du PATCH Document | Nom du fichier, métadonnées, dates, ancrage, visibilité et lecture seule sont reconnus. Une transaction unique conserve les manifestes, la provenance, la maîtrise du partage et les conflits de version. | 28, 29, 30, 31, 32<br>`data_lifecycle/native_edit/properties.rs` · `data_lifecycle/native_edit/tests.rs` |
| 3. Blocage retiré | Comparaison de révisions | Acceptation d’un rectangle en pixels et comparaison des dessins PNG compatibles, y compris les couleurs invisibles. L’empreinte reste vérifiée même quand la comparaison visuelle n’est pas possible. Fin du seuil des huit millions. | 63, 64<br>`mcp_reads.rs` · `compares_clipped_regions_and_ignores_hidden_colours` |
| 3. Blocage retiré | Corps des requêtes d’édition | Retrait du calcul six fois le quota plus 512 Kio avant lecture JSON sur les routes Document et Synthèse. Le quota porte sur la ressource décodée. | 37<br>`data_lifecycle/native_edit.rs` · `summary_http/manual.rs` |
| 3. Blocage retiré | Création de fichiers par Work | Carte mentale native et HTML encodé en base64 admis. Le format, l’encodage réel, les droits et la preuve de création restent vérifiés. | 40, 41<br>`work_files/data.rs` · `mcp/native.rs` |
| 3. Blocage retiré | Destination de copie | La copie d’une source native vers file:// réutilise la création de fichier privé, le droit FILE_EDIT, la preuve de propriété et l’empreinte de destination. Les copies vers un compte externe ou une pièce jointe ne sont pas implémentées sur cette voie. | 52<br>`file_change.rs` · `file_share/managed.rs` |
| 3. Blocage retiré | Détection PDF | La signature PDF est reconnue malgré un nom ou un type MIME trompeur. Le lecteur PDF vérifie le document. | 10<br>`import/convert.rs` |
| 3. Blocage retiré | DOC, RTF, Excel et PowerPoint | Le convertisseur Office isolé existant fournit un PDF dont le texte peut être importé. Si la conversion échoue, l’original reste disponible. La mise en page du classeur n’est pas reproduite. | 04, 05, 06<br>`import/convert.rs` · `file_share/pdf.rs` |
| 3. Blocage retiré | Édition d’un document protégé contre la suppression | La protection contre la suppression n’interdit plus à elle seule une modification de contenu déjà autorisée. Le seuil de 8 000 000 d’octets est retiré. La suppression, le changement de titre, la lecture seule et les contrôles de révision conservent leurs propres règles. | 50, 51<br>`file_change.rs` · `text_edit.rs` |
| 3. Blocage retiré | Édition des documents d’extension | Une modification des métadonnées n’exige plus la version de verrou si elle est absente. Titre, mots-clés et contenu peuvent changer ensemble. Toute version fournie est vérifiée. | 33, 34<br>`data_lifecycle/native_edit.rs` · `plugin_content.rs` |
| 3. Blocage retiré | Expansion ZIP par URI | Les ressources lisibles sont ouvertes par File Sharing, avec les droits du demandeur et de l’agent. Fin des plafonds de 2 000 entrées, 32 niveaux et 4 096 caractères sur l’URI. | 03<br>`import/archive.rs` · `archive_keeps_deep_entries_and_large_file_counts` |
| 3. Blocage retiré | Grandes cartes mentales | Import et export par parcours itératif. Suppression des 2 000 nœuds, 48 niveaux, 1 000 liens et 16 Mio en XMind. La cohérence de l’arbre et les règles de sécurité du HTML restent obligatoires. | +<br>`mindmap_summary.rs` · `mindmap_summary/export.rs` · `import/maps.rs` |
| 3. Blocage retiré | Icônes de classement | Retrait de 32 Mio, 32 millions de pixels, 100 000 nœuds et de l’échéance de 8 secondes. Utilisation des décodeurs d’images locaux disponibles, sans autoriser les ressources externes. Les sept variantes Netpbm conservent leurs couleurs. Le décodeur PAM est sélectionné explicitement pour les en-têtes courts. | 23, 24, 25, 26<br>`data_lifecycle/organization/icons.rs` · `netpbm_icons_preserve_pixels_and_reject_truncated_input` |
| 3. Blocage retiré | Import multipart | Retrait des 64 Kio sur data. Les champs supplémentaires sont ignorés et la dernière partie nommée est retenue. Le fichier reste soumis au quota explicite. | 01, 02<br>`import.rs` · `postgres_document_import_keeps_original_revision_and_enforces_scope` |
| 3. Blocage retiré | Indexation Document dans Memory | Retrait des plafonds de deux millions sur le corps et la synthèse. Traitement des textes anciens, des synthèses textuelles et des cartes mentales. Vérification des empreintes, de la taille déclarée et de la révision avant publication. | 68, 69, 70<br>`memory_projection.sql` · `memory/indexing/claim.sql` · `memory/indexing/chunks.rs` |
| 3. Blocage retiré | Information et lecture de fichiers | Ouverture des cartes mentales et dessins natifs, pages binaires en base64. Les textes et les données de plus de huit millions d’octets sont accessibles sous contrôle des droits et empreintes. | 44, 45, 46<br>`work_files.rs` · `work_files/content.rs` · `binary_offsets_count_input_bytes_and_preserve_every_byte` |
| 3. Blocage retiré | Lecture du contenu natif par Fichiers | Fin de la condition SQL qui remplaçait un texte de plus de 512 Mio par une absence de contenu. Seule la lecture du document demandé charge son corps, après contrôle des droits. Le parcours de lecture et les droits sont testés, sans créer un document de 512 Mio. | +<br>`file_browser/resources.sql` · `postgres_document_browser_rechecks_domain_and_agent_rights` |
| 3. Blocage retiré | Métadonnées des textes anciens | Les champs indépendants du contenu restent éditables sans convertir une ancienne révision. La modification du corps par l’éditeur HTML exige encore le profil qu’il sait produire. | 36<br>`text_edit.rs` · `Snapshot::verify` |
| 3. Blocage retiré | Option overwrite à la création | Une copie dans une collection vide accepte le booléen et un nom. L’URI créée est unique. Cela ne remplace jamais silencieusement une autre ressource. | 53<br>`file_change.rs` · `copy_input` |
| 3. Blocage retiré | Pagination et recherche Document | Retrait des budgets de 36 000 et 40 000 octets, des 256 caractères et du plafond de 100 résultats. La pagination du demandeur et les droits s’appliquent toujours. | 54, 55, 56, 57<br>`work_files.rs` · `file_search.rs` |
| 3. Blocage retiré | Pièces jointes | Le formulaire accepte les parties supplémentaires. Les listes de pièces de jeux de données vont au-delà de 500 entrées avec les mêmes droits par fichier. | 21, 22<br>`attachment_metadata.rs` · `attachment_metadata/upload.rs` |
| 3. Blocage retiré | Propriétaire et provenance des mutations | Un document ou jeu de données extérieur au Work peut être modifié si l’humain et l’agent disposent des droits effectifs requis. L’objet modifié ne devient pas un produit du Work. Les approbations restent liées au propriétaire et au partage. | 47, 48, 49<br>`file_change.rs` · `services/team_directory/approval.rs` |
| 3. Blocage retiré | Recherche sémantique Document | En l’absence de moteur vectoriel sur cette voie, la recherche lexicale passe et indique explicitement le mode dégradé. | 58<br>`file_search.rs` · `file_search.sql` |
| 3. Blocage retiré | Références Process et pièces internes | Plus de maximum cumulé de 50 processus ni de rejet d’une URI opaque au-delà de 4 096 caractères. Les références restent résolues avec les droits et la version courants. Le test vérifie qu’un utilisateur peut voir le 51ᵉ lien autorisé sans en apprendre les 50 titres privés. | +<br>`references/process.rs` · `references/internal_attachments.rs` · `postgres_document_library_http_pages_metadata_and_rechecks_live_grants` |
| 3. Blocage retiré | Requêtes et recherche Data | Retrait des plafonds individuels et cumulés de huit millions d’octets ainsi que des coupures de 40 000 et 64 000 octets par page. Les nombres de plus de 5 000 chiffres ou de grand exposant restent comparables. Les filtres, curseurs et permissions continuent de s’appliquer. | 60, 61, 62, 67<br>`file_search/data.rs` · `data_query.rs` · `byte_pages_and_decimal_rounding` |
| 3. Blocage retiré | Révisions et aperçu Chat | Lecture de la révision scellée et aperçu sans plafond à huit millions d’octets. Les empreintes et autorisations restent obligatoires. | 65, 66<br>`work_files.rs` · `chat.rs` |
| 3. Blocage retiré | Sélecteurs de cartes mentales | Lecture des branches, remplacement d’une branche ou de son corps et commandes ordonnées. Portée Document, droits, révision, rattachement de la racine et absence de cycle restent vérifiés. | 42, 43<br>`mindmap_summary/selections.rs` · `large_maps_keep_order_and_selectors_reject_cycles_and_root_removal` |
| 3. Blocage retiré | Sources des synthèses | Une source textuelle lisible peut être traitée sans être enregistrée dans la liste des trois formats natifs. Le moteur de synthèse textuel ne décode pas les dessins PNG. | 38<br>`summary_http.rs` · `project_source` |
| 3. Blocage retiré | Taille de la synthèse | La projection ne s’arrête plus à deux millions de caractères. La génération prend en charge les fragments successifs. | 39<br>`summary_http.rs` · `summary.rs` |
| 3. Blocage retiré | Transfert et classement par lot | Suppression des 16 Mio du corps et des 5 000 documents. Les versions, les propriétaires, les doublons et les droits sur chaque document restent contrôlés. | 27<br>`ownership/batch.rs` · `classification/batch_order.rs` |
| 3. Blocage retiré | Validation des images | TIFF via le décodeur installé et BMP par le lecteur natif. Plus de plafond forfaitaire de 160 millions d’octets ou de dimensions. Les données corrompues restent rejetées. | 19, 20<br>`attachment_metadata/upload.rs` · `tiff_requires_a_decodable_frame` · `wide_rasters_still_require_valid_image_data` |
| 3. Blocage retiré | Vignettes | Suppression de la file maximale de 32, de l’échéance de 130 secondes, des seuils de poids et des troncatures de texte, de profondeur et de nombre de nœuds. Préservation de la première page ou feuille et du partage du même calcul. | 14, 15, 16, 17, 18<br>`thumbnail/attachment.rs` · `office_preview_keeps_long_first_sheet_and_nested_text` |
| 3. Blocage retiré | XML Office et tables ZIP | Retrait des plafonds de 16 Mio et 10 000 entrées. Taille décompressée, cohérence des en-têtes et absence d’ambiguïté des chemins restent contrôlées. | 12, 13<br>`import/convert.rs` · `import/maps.rs` |
| Notes hors limites | Convertisseur d’extension | Le registre Rust déclare le codec PNG et son éditeur. Il n’expose pas le convertisseur personnalisé Python. Un fichier importé génériquement reste disponible. | 11<br>`import/convert.rs` · `plugin/presets.rs` |
| Notes hors limites | Illustrations et pages des imports | L’original reste disponible. Les extracteurs Rust de texte ne reconstituent pas les images de chaque page comme Python. L’absence de ce rendu est une différence fonctionnelle. | 07, 08, 09<br>`import/convert.rs` · `import.rs` |
| Notes hors limites | Intégrité et contrôle d’accès | Conservation des droits, refus de falsification des pièces jointes, prévention de la traversée de répertoires et détection des collisions ZIP et CRC invalides. | +<br>`import/archive.rs` · `archive_rejects_collisions_traversal_bad_crc_and_oversized_expansion` |
| Notes hors limites | Recherche sémantique Data | Le chemin Data indique déjà le repli lexical. Il ne dispose pas d’un adaptateur de recherche vectorielle utilisable ici. | 59<br>`file_search/data.rs` |
| Notes hors limites | Sources sous justificatifs | Les documents exigeant une autre preuve d’accès restent exclus de la projection générique qui ne revalide pas cette preuve. Ignorer le marqueur exposerait le contenu sans autorisation. | 71<br>`memory_projection.sql` · `memory/indexing/eligible_document.sql` |

</details>

<a id="app-documentation"></a>

### `app.documentation` · Documentation embarquée

Déclaré · 3 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Clé du modèle | La colonne documentation_passages.model_key est varchar(64). Un dépassement empêcherait l’écriture. La clé identifie le modèle de chaque vecteur. | 03 |
| 1. Contrainte démontrée | Dimensions des vecteurs | Les passages sont écrits dans une colonne vector de pgvector dont la dimension maximale est 16 000. | + |
| 3. Blocage retiré | Actualisation de l’index | La transaction reprend après contention sans abandon à 120 s. L’annulation et le contrôle de cohérence d’une publication restent effectifs. | +<br>`postgres_documentation_refresh_retries_real_contention_and_rolls_back_changed_sources` |
| 3. Blocage retiré | Chargement, lecture et recherche | Fin des rejets à 4 Mio par source, 64 Mio au total, 20 000 passages, 100 000 caractères par lecture, 500 entrées et 1 000 caractères par requête. Le classement couvre tous les résultats et respecte la quantité demandée. | +<br>`large_documentation_remains_readable_past_file_and_page_limits` |
| 3. Blocage retiré | Taille de lot de vectorisation | Un lot positif peut dépasser 200. La requête SQL utilise la taille demandée. | 02<br>`postgres_documentation` |
| Notes hors limites | Conservation du corpus en mémoire | Le budget de cache sert à évincer un instantané. Le corpus entier reste chargeable, consultable et indexable, y compris sans cache. La taille des textes compte désormais dans l’occupation réelle. | 01 |

</details>

<a id="app-dream"></a>

### `app.dream` · Dream et maintenance de la mémoire

Déclaré · 22 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Colonne des clés et unicité | La colonne des livraisons accepte 80 caractères. Un nom doit désigner sa règle sans ambiguïté et un effet dupliqué aurait la même identité persistée. | +<br>`models.rs` · `core/events.rs` |
| 2. Réglage existant | Réglages Dream existants | DREAM_ENABLED, DREAM_LEASE_SECONDS, DREAM_CLAIM_TIMEOUT_SECONDS, DREAM_MAX_ATTEMPTS et DREAM_POLL_SECONDS restent indépendants. Une prise en charge configurée à 300 s reste possible avec un bail de 60 s. | +<br>`scheduler/tests.rs` |
| 3. Blocage retiré | Classement différé d’un message en direct | Le message déjà admis n’expire plus au bout de dix minutes. Le traitement parcourt les groupes de huit candidats et attend la fin de l’inférence propriétaire avant de traiter la suite du salon. L’activation ultérieure d’un modèle ne doit jamais provoquer une facturation rétroactive. | +<br>`live/scheduler.rs` · `app/chat/message_router/tests/live_topic.rs` |
| 3. Blocage retiré | Corps des actions et images intermédiaires | Fin des rejets locaux à 2, 5, 12, 16 ou 32 Mio et de la borne de 8 192 pixels. Le décodeur doit pouvoir lire l’image. Les fichiers sources restent soumis aux droits et à la version demandée. | 03<br>`manual.rs` · `thumbnail/render.rs` |
| 3. Blocage retiré | Description et lecture documentaires manuelles | Les actions proposées pour les fichiers et les pièces jointes lancent désormais les modèles déjà configurés et mettent à jour la mémoire. Les droits, la version de la source et l’exclusion des traitements simultanés restent contrôlés. | 01, 02<br>`manual.rs` · `media.rs` · `media/tests.rs` |
| 3. Blocage retiré | État du planificateur et compteurs | Un instantané ancien reste consultable avec sa date et un état de disponibilité explicite. Les compteurs précédents restent visibles pendant le rafraîchissement. Un éditeur remplacé ne peut plus les modifier. Fin des coupures locales de lecture et de calcul. | 07, 08<br>`overview.sql` · `scheduler/publisher/tests.rs` |
| 3. Blocage retiré | Filtres et pages de diagnostic | Filtres indépendants, trace sans prédicat et pages au-delà de 500. Seuls subsistent les types valides, une page positive et un décalage représentable en SQL. | 19, 20<br>`receipts/tests/event_rules.rs` |
| 3. Blocage retiré | Nombre de règles, actions et alphabet des clés | Suppression des maxima de 128 règles et 16 actions ainsi que du filtre ASCII et du calcul en octets. Les clés Unicode valides passent jusqu’à la capacité physique en caractères. | 12, 13, 14<br>`core/events.rs` |
| 3. Blocage retiré | Ordonnanceur, reprise et bail | Retrait des délais SQL locaux et de la marge de 60 s imposée au traitement. Le bail se renouvelle pendant la préparation. Un jeton périmé ou remplacé ne peut plus être utilisé pour acquérir le verrou. | 21, 22<br>`scheduler/tests.rs` |
| 3. Blocage retiré | Priorités du courrier | Les trois priorités différées fonctionnent sur la connexion choisie. Le traitement ne se déclenche pas pour un autre compte. | 16<br>`receipts/tests/mail.rs` |
| 3. Blocage retiré | Publication du registre | La confirmation ne dépend plus des fenêtres de 1 et 2 s. Un état en cours est renvoyé quand la propagation continue. Le renouvellement utilise la durée complète de l’inscription du serveur. | 18<br>`events/propagation.rs` |
| 3. Blocage retiré | Raccourcis Internet | Les lignes longues, les commentaires et les octets étrangers à l’URL ne font plus perdre une cible HTTPS valide. Une cible avec des identifiants incorporés reste exclue de la capture. | 04<br>`thumbnail/render.rs` |
| 3. Blocage retiré | Réadmission des preuves de conversation en mémoire | Les limites Python de 8 000 caractères de texte, 8 192 pour l’URI et 200 pour la référence et le repère du JSON sont retirées. Les types, la référence non vide, les empreintes, les liens aux pièces jointes et les droits restent vérifiés. La colonne distincte source_ref reste en varchar(1024). | +<br>`source_admission.sql` · `postgres_memory_browse_checks_live_dream_evidence_before_counts` |
| 3. Blocage retiré | Sources des sujets et contexte de classement | Les seuils de 100 reçus, 200 sources et 500 caractères et les fragments de contexte tronqués ont été retirés. Parcours des sources avec déduplication. Les compteurs de fichiers ne s’arrêtent plus aux 500 premiers éléments. | +<br>`topic.rs` · `live.rs` · `scheduler/publisher/files/counts.sql` |
| 3. Blocage retiré | Vignettes en parallèle et délai de rendu | Retrait des deux créneaux réservés, des 130 s supplémentaires et du budget déduit artificiellement de la durée du bail. | 05, 06<br>`manual.rs` · `thumbnail.rs` |
| Notes hors limites | Action prise en charge, source et destinataire | Une action doit avoir un exécuteur pour le type d’événement et sa phase. Pour un fichier, les droits de son utilisateur et une ressource lisible sont indispensables. Aucun droit n’est déduit de l’événement. | 15, 17<br>`events/api.rs` · `events/queue.rs` |
| Notes hors limites | Couverture historique du planificateur | Le moteur Rust exécute les mécanismes enregistrés, dont les répertoires, les projections Process, les réparations de structure, les livraisons et le classement en direct. Les travaux Python sans moteur Rust ne se rétablissent pas en supprimant un seuil. Les actions manuelles rétablies sont détaillées séparément. | 09<br>`scheduler.rs` · `live/scheduler.rs` |
| Notes hors limites | Droits et révision du registre | La personne qui publie doit avoir les droits requis et s’appuyer sur la révision courante pour préserver les modifications concurrentes. | 10, 11<br>`events/api.rs` |

</details>

<a id="app-file-share"></a>

### `app.file_share` · Partage, navigation et conversion de fichiers

Déclaré · 75 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Noms et types stockés | Les colonnes de fichiers autorisent 512 caractères pour le nom et 255 pour le type. Le nom d’un fichier n’est pas un chemin. | + |
| 1. Contrainte démontrée | Offsets du PDF écrit localement | La table xref classique réserve dix chiffres décimaux par position. Au-delà, la valeur écraserait le champ voisin. | + |
| 1. Contrainte démontrée | Preuve par accès au descripteur Linux | Le chemin de lecture existant exige les descripteurs du stockage Linux, dont O_TMPFILE. En l’absence de ce moteur, aucune preuve d’accès ne peut être émise. | 58 |
| 1. Contrainte démontrée | Représentation de la page SQL | Les compteurs et décalages du navigateur utilisent la plage entière du type PostgreSQL. Une demande plus grande obtient la totalité représentable. Le calcul du témoin de page suivante ne déborde plus à la plus grande valeur entière. | +<br>`console_browser/documents.rs` · `console_browser/native.rs` · `document_pages_keep_the_lookahead_and_accept_large_numeric_cursors` |
| 2. Réglage existant | Nombre d’entrées et profondeur de l’index | Les valeurs max_entries et max_depth sont déjà transmises par l’appelant et bornées par la contrainte ck_file_index_run_budget. Valeurs et défauts conservés. | + |
| 2. Réglage existant | Quota de stockage | Les quotas de ressources configurés en base restent appliqués au dépôt et à la publication. | + |
| 3. Blocage retiré | Adaptateurs de lecture et catalogue | Retrait des seconds plafonds sur avatars (1 Mio), HTML (64 Mio), documents (512 Mio), URI (4 096), intitulés des courriels (180), requêtes et pages de ressources (500). Les recherches gardent un curseur. Sans limite demandée le catalogue rend tous les emplacements accessibles. | +<br>`catalogue_resources/tests.rs` |
| 3. Blocage retiré | Analyses concurrentes | Conserver le premier résultat publié sans transformer l’autre analyse en échec. Un renommage du fichier ne supprime pas le résultat. Droits, contenu, type et dépendances restent contrôlés. | 52, 60 |
| 3. Blocage retiré | Aperçu bureautique du catalogue | Conversion sur demande, avec nouvelle vérification des droits après le calcul. En cas d’échec, remise des octets d’origine. | 70<br>`app::file_share::catalogue_resources` |
| 3. Blocage retiré | Aperçu et vignettes du catalogue | Attente des places disponibles. Fin des échecs au bout de 20, 60, 120, 130 et 150 s et des seuils locaux de 5, 12, 16, 32, 50 et 512 Mo. Matérialisation progressive sur un descripteur privé. | 65, 66, 68, 69 |
| 3. Blocage retiré | Arborescence connectée | Liste récursive rétablie. Retrait des plafonds de requête, d’entrées, de taille de page, de curseur, de chemin, de 64 niveaux et de 120 s. Un cycle de répertoires ne peut pas monopoliser le parcours. | 24, 26, 27, 28, 29, 30<br>`postgres_file_tools_rebind_exact_account` |
| 3. Blocage retiré | Copie et écriture entre comptes | La copie peut cibler un fichier ou un dossier sur un autre compte autorisé. La preuve couvre les deux connexions. Un écrasement explicite utilise la version de destination. Les copies binaires ne sont plus limitées à 1 Mio. | 38, 39, 40, 41<br>`postgres_file_tools_rebind_exact_account` |
| 3. Blocage retiré | Création de fichier privé | Texte vide, blanc, binaire base64 et plus de 2 millions d’octets sont admis. Le nom est normalisé avant stockage, le format documentaire ne bloque plus un fichier privé. La preuve repose sur le contenu et l’identité du fichier, un renommage ultérieur ne l’annule pas. | 11, 12, 13, 14, 15<br>`private_file_payloads_accept_binary_empty_and_long_content` |
| 3. Blocage retiré | Description groupée des pièces internes | Retrait de la seconde coupure à 20 s dans la résolution des références de Document, Data et Fichiers. Les lots de 500 références sont parcourus jusqu’au bout. Les références interdites restent indisponibles. | +<br>`console_browser/documents.rs` · `app/document/references/internal_attachments.rs` |
| 3. Blocage retiré | Dossiers de messagerie | Plus de rejet à 64 niveaux, 512 caractères, 4 096 octets de chemin, 20 000 nœuds ou 8 192 octets de curseur. | 53, 54, 55, 56 |
| 3. Blocage retiré | Files d’indexation et historique | Fin de l’abandon au 4 097ᵉ dossier en attente et du refus des pages d’historique de plus de 500 résultats. Les URI déjà en attente sont dédupliquées. | + |
| 3. Blocage retiré | Formats pour la conversion PDF | Rétablissement des documents bureautiques, présentations et feuilles, texte et données structurées, SVG, images dont GIF animé, BMP et TIFF. Un PDF existant conserve ses pages et ses octets. | 04, 05, 06, 07<br>`app::file_share::pdf` |
| 3. Blocage retiré | Formulaire de téléversement | Les champs annexes avant ou après le fichier sont ignorés. Deux champs upload concurrents restent ambigus pour cet appel qui publie un seul fichier. | 19 |
| 3. Blocage retiré | Images animées, résolution et conversions simultanées | Un rendu occupé est mis en attente. Les pages sont produites trame par trame pour les animations PNG, WebP et GIF. Les maxima de 16 mégapixels, 28 000 pixels par côté et 64 Mo disparaissent. Les allocations sont vérifiées par rapport à la mémoire physique et du conteneur. | 08, 09, 10<br>`export_preserves_every_frame_and_long_image_dimensions` |
| 3. Blocage retiré | Import et pièce jointe | Suppression des attentes maximales de 20 et 60 secondes sur la description et le chargement. La limite réellement fournie à l’import est maintenue. | 44 |
| 3. Blocage retiré | Indexation et résumé de PDF | Suppression de la coupure à 64 Mo et des exclusions après 16 384 termes ou 4 096 phrases. La sélection examine les phrases entières, sans exclusion sur la longueur du mot. Les six mots-clés et trois extraits produits restent le format du résumé. | 62, 63, 64<br>`pdf_analysis_ranks_the_whole_document` |
| 3. Blocage retiré | Lecture de médias et plages | Plus de suppression de l’URL au-delà de 4 096 octets ni de coupe à 20 chiffres pour une position valide. Les valeurs sont ramenées à la taille effective du fichier. Le contrôle de session et le traitement des plages incorrectes sont conservés. | 45, 46 |
| 3. Blocage retiré | Lecture Mail depuis le navigateur de fichiers | Retrait du délai global de 120 s et du refus HTTP 503 à la troisième réponse encore ouverte. Les durées configurées sur le compte, les droits et la nouvelle vérification du compte après lecture restent en vigueur. | +<br>`console_browser/mail.rs` · `postgres_web_editor_discovers_mailboxes_for_exact_managed_account_only` |
| 3. Blocage retiré | Position de reprise | Une position valide peut se situer entre deux multiples de 500. L’empreinte reste vérifiée pour ne pas sauter des entrées après un changement de dossier. | 48<br>`event_launch_cursor_cannot_skip_children_after_a_directory_change` |
| 3. Blocage retiré | Racines, réparation, actualisation et purge | Fin des coupes à 2 048 caractères, 4 096 et 8 192 octets. Les traitements de maintenance peuvent dépasser 60 ou 90 secondes. L’arrêt du serveur reste pris en compte. | 49, 50, 75<br>`traversal_roots_are_canonical_and_do_not_escape_the_provider` |
| 3. Blocage retiré | Recherche de contenu dans un partage | La recherche par texte parcourt les fichiers accessibles à file_read et signale les fichiers illisibles. Les droits de recherche seuls ne donnent pas accès au texte. Les montages gardent leur portée et leur curseur. | 25<br>`postgres_file_tools_rebind_exact_account` |
| 3. Blocage retiré | Recherche de fichiers de compétences | Parcourt les paquets visibles sans couper après 50 paquets, 2 000 fichiers ou 4 Mio. Le texte au-delà d’un Mio reste consultable et la page suit max_results au-delà de 100. Le curseur et la portée de lecture sont conservés. | 51 |
| 3. Blocage retiré | Recherche et pagination privées | Plus de 100 résultats imposés, de 40 000 octets par page, ni de coupe à 2 millions d’octets pour rechercher du texte. Les tailles de pages demandées sont respectées. | 20, 21, 22 |
| 3. Blocage retiré | Recherche multi-domaines et documents | Le curseur peut passer d’une collection à la suivante. Suppression des coupes à 36 000 et 40 000 octets, des pages limitées à 100 ou 500 et des tailles locales de requête et de curseur. | + |
| 3. Blocage retiré | Résultats liés à une source | Plus de délai global de 20 s qui éliminait les résultats d’une source lente. Les preuves sont collectées par lots. | 57<br>`index_search.rs` |
| 3. Blocage retiré | Rôles multiples du même média | Un même fichier peut être à la fois source et dépendance. La vérification est partagée quand l’empreinte et le type correspondent. Les deux rôles restent dans la clé de calcul. | 61 |
| 3. Blocage retiré | Source de file_to_pdf | Lecture des fichiers gérés et des pièces jointes de Document, Chat et Process avec une autorisation rattachée à chaque URI. Les partages connectés demandent un adaptateur distinct. | 01 |
| 3. Blocage retiré | Taille des lectures et créations | Retrait des plafonds de 100 millions d’octets gérés, de 512 Mio en transfert, de 16 Mio pour le texte, de 1 Mio en binaire et de 50 000 caractères par lecture. La pagination, les flux et les vérifications d’intégrité restent en place. | +<br>`attachment_pages_preserve_character_offsets_and_whole_binary_files` |
| 3. Blocage retiré | Téléchargement depuis Console | Plus de délai global de 60 s lorsque le lecteur consomme lentement. Le transfert attend que le client libère de la place ou se déconnecte. | 59 |
| 3. Blocage retiré | Transport de fichiers d’extension | Fin du délai HTTP local de 10 secondes. | 73 |
| 3. Blocage retiré | Type de contenu | Un type de média inutilisable peut être déduit du nom ou remplacé par le type générique. Il ne fait plus perdre le fichier. | 16, 18 |
| 3. Blocage retiré | Version à l’écriture | Les variantes de codage d’un même chemin sont reconnues. Le fournisseur fournit la version quand elle n’est pas imposée par l’appelant. Une version explicite divergente interdit l’écrasement. Les écritures restent conditionnelles. | 31, 32, 33, 34, 35, 36<br>`postgres_file_tools_rebind_exact_account` |
| Notes hors limites | Accès aux fichiers d’une extension | Le jeton, l’origine autorisée et la déclaration signée délimitent les fichiers lisibles. | 71, 72, 74 |
| Notes hors limites | Cache des vecteurs | Au-delà du budget de cache, les résultats sont remis normalement. Seule leur conservation en mémoire ou en base varie. Le plafond de 100 000 octets sur la sélection sémantique a été retiré. | 23 |
| Notes hors limites | Conditions explicites | Une version ou révision nulle est admise. Une condition explicite ne peut pas être ignorée en écrivant sur une autre version. | 37 |
| Notes hors limites | Contrat de conversion | La source et la destination étaient déjà demandées en Python. Une conversion ne peut pas inventer le fichier et le lieu de publication. | 03 |
| Notes hors limites | Indexation récursive et autorisation | Le démarrage consulte le catalogue de capacités du service et l’adaptateur actif. Nextcloud et Samba y déclarent la récursion. Affine ne fournit pas de parcours et les extensions signées ne déclarent aucun mode d’indexation. Pas d’ouverture implicite à ces sources. | 47<br>`indexing/tests.rs` |
| Notes hors limites | Intégrité de la ressource liée | Un fichier incomplet, une empreinte erronée ou un compte révoqué ne prouvent pas la disponibilité de la ressource. La taille contrôlée est celle du fichier demandé. | 67 |
| Notes hors limites | Pièce jointe dans Chat | La référence doit désigner la ressource autorisée. Un dossier peut être listé mais ne fournit pas nécessairement un contenu à joindre. | 42, 43 |
| Notes hors limites | Propriété de la ressource | La création privée doit être autorisée pour un agent et un gestionnaire actifs. | 17 |
| Notes hors limites | Publication privée du PDF | Contrat de création et de déduplication sur le stockage personnel. Écrire sous un autre compte exigerait son autorisation de création. | 02 |

</details>

<a id="app-goal"></a>

### `app.goal` · Objectifs, cycles et référents

Déclaré · 22 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Colonnes et calendrier | Le titre est stocké en varchar(400). Une date invalide, une addition non représentable ou un intervalle sans progression n’ont pas d’occurrence calculable. Les requêtes de calendrier avancent par lots avec poursuite. | +<br>`models.rs` · `calendar.rs` |
| 2. Réglage existant | Réglages d’exécution et rappels | Conserver goal.runtime.settings, max_lateness_minutes, referrer_max_reminders et LLM_CALL_TIMEOUT_MINUTES. Aucun nouveau paramètre. | + |
| 3. Blocage retiré | Agenda, listes et bilans | Retirer les 32 jours, les plafonds de résultats et de recherche de référents et les coupures à 12 sources ou 8 000 caractères du bilan. | +<br>`agenda.rs` · `read.rs` · `mcp/review/evidence.rs` |
| 3. Blocage retiré | Cadence et plages d’ouverture | Supprimer les plafonds de récurrence, les 50 plages, les 7 éléments de liste et le rejet d’une heure sans zéro initial. Calculer jusqu’aux bornes des dates représentables et traverser un jour absent du fuseau. | +<br>`cadence.rs` · `windows.rs` |
| 3. Blocage retiré | Classement et horaires d’un objectif en attente | Autoriser ces modifications, y compris le retrait d’une catégorie. Conserver l’identité de l’ordre, l’opérateur et ses droits si les consignes, le suivi, l’agent et les destinataires ne changent pas. Une modification de l’exécution exige toujours une nouvelle autorisation. | 01<br>`manual_run/tests.rs` · `router/tests.rs` |
| 3. Blocage retiré | Décision du cycle | Supprimer les 120 s et l’expiration locale de la décision. Suivre la demande persistée, la pause, la révocation et les erreurs réelles sans refacturer une décision. | 06<br>`judgement/tests.rs` |
| 3. Blocage retiré | Description et références | Conserver la consigne au-delà de 100 000 caractères et les références textuelles sans accorder de droit sur les ressources. | 20, 21<br>`commands.rs` · `core/editorial` |
| 3. Blocage retiré | Modification via les outils | Retirer l’exclusion générale des sous-objectifs et des rétrospectives. Conserver les permissions réelles sur le propriétaire, le Process et le suivi. | 03<br>`mcp/update.rs` |
| 3. Blocage retiré | Ordonnancement et livraisons | Enlever les coupures de 5, 8, 60, 75 et 110 s. Conserver l’arrêt demandé et les reprises sur panne ou occupation. | 13, 14, 15, 16, 17, 18, 19<br>`manual_run.rs` · `retrospective/maintenance.rs` · `mcp/question/external` |
| 3. Blocage retiré | Question et reprise du référent | Conserver le titre au-delà de 175 caractères et la question et sa réponse au-delà de 8 000. Masquer les secrets dans le texte transmis et comparer cette même version au reçu, sans perdre la liaison au message ni au compte. | 08, 09, 10<br>`terminal/tests/referrer.rs` |
| 3. Blocage retiré | Rappels et réponses OneBot | Parcourir les rappels dus au-delà de 12 et les réponses corrélées au-delà de 16. Une erreur de livraison reste locale. | 11, 12<br>`mcp/question/wait.rs` · `mcp/question/external` |
| 3. Blocage retiré | Retour de mutation | Renvoyer le détail au-delà de 900 000 octets, sans annuler la modification réussie. | 04<br>`mcp.rs` |
| 3. Blocage retiré | Titre et consignes contenant un secret | Masquer la valeur détectée et garder le reste, y compris quand une balise sépare les mots. Ne pas enregistrer de clé privée brute. | 02, 22<br>`router/tests.rs` |
| 3. Blocage retiré | Vérification d’une décision déjà payée | Vérifier le modèle à l’admission. Une modification ultérieure du profil ou du verrou de métadonnées ne périme plus la décision. Conserver les révisions de contenu, l’identité et les droits en vigueur. | 07<br>`judgement/tests.rs` |
| Notes hors limites | Autorité pour apprendre au nom de l’agent | Permettre les changements de statut et les valeurs inchangées. Ne pas détourner une rétrospective vers un autre agent, un Process ou un destinataire. C’est une autorisation spécifique. | 05<br>`commands/shared.rs` · `retrospective/tests.rs` |

</details>

<a id="app-harness"></a>

### `app.harness` · Exécution des appels au modèle

Déclaré · 12 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Motif de l’appel | llm_calls.purpose est un varchar(120). La vérification porte sur les caractères du champ effectivement écrit. | 03 |
| 2. Réglage existant | max_output_tokens | Le budget demandé reste appliqué. Un budget explicite de zéro n’autorise pas de dépense. | 07 |
| 3. Blocage retiré | Chaînes de reprise et questions | Fin du refus au-delà de 32 instantanés ou de 255 critères. L’ordre, le parent, le pilote et le run sont encore contrôlés. | + |
| 3. Blocage retiré | Choix et confiance | Plus de maximum de deux candidats. Les poids absents, incomplets, arrondis ou invalides n’invalident plus un choix valable. Seules les métadonnées exploitables sont conservées. | + |
| 3. Blocage retiré | Durée implicite et horizon d’un an | Une inférence sans échéance reste ouverte. Une durée explicite représentable peut dépasser un an. | +<br>`inference_keeps_an_absent_or_distant_deadline` |
| 3. Blocage retiré | Fin de flux après une réponse | La fermeture tardive du pilote libère le flux avec un avertissement et conserve la réponse reçue. Les erreurs, doubles résultats et annulations sont traités. | 10<br>`stalled_close_releases_the_driver_and_keeps_a_completed_answer` |
| 3. Blocage retiré | Guide injecté | L’accès au guide assigné ne dépend plus du seuil de 12 000 caractères. | 12 |
| 3. Blocage retiré | Liens locaux longs | La réécriture ne s’arrête plus à 16 Kio d’URL ou 4 096 octets de localisateur. L’origine et la validité de l’URI restent vérifiées. | 01 |
| 3. Blocage retiré | Messages et paramètres | Une image peut suffire sans texte. Fin des plages locales de température et de top_p et de la limite de 64 octets du nom. Les nombres doivent être représentables et le nom exploitable. | 04, 05, 06, 08<br>`provider_decides_sampling_and_can_receive_a_media_only_turn` |
| 3. Blocage retiré | Nouveaux contrats de sortie sans plafonds implicites | Les versions 2 de résumé, d’attribution de contact et d’extraction Process enlèvent les plafonds de faits, citations, recherches, questions et descriptions. Les versions 1 restent lisibles à l’identique pour les opérations déjà enregistrées. | +<br>`structured_output/schemas.json, structured_output/tests.rs` |
| Notes hors limites | Identité de l’exécution et catalogue | La demande identifie le modèle et le run. Les guides doivent être assignés et accessibles. | 02, 11 |
| Notes hors limites | Schéma de réponse demandé | Le validateur compile le contrat fourni. Une référence irrésolue ne permet pas de le valider. | 09 |

</details>

<a id="app-harnesses"></a>

### `app.harnesses` · Moteurs externes et sélection

Déclaré · 7 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Colonnes et protocole | À l’enregistrement uniquement, limites SQL des colonnes name (200), base_url (2 000) et model (500). L’adresse doit désigner un hôte HTTP sans ambiguïté. La valeur du jeton doit pouvoir tenir dans un en-tête valide. | + |
| 2. Réglage existant | Politique des pilotes | Les réglages existants max_parallel_work_items, stream_close_timeout_seconds, execution_timeout_seconds, idle_timeout_seconds, max_message_bytes, max_result_bytes et max_stream_bytes restent disponibles. | + |
| 3. Blocage retiré | Chemin et jeton | Une barre oblique inversée dans le chemin est encodée. Suppression du maximum de 20 000 caractères du jeton et validation de l’en-tête HTTP réel. | 06, 07 |
| 3. Blocage retiré | Découverte des modèles | Fin du délai global de 30 secondes et des 4 Mio. Un identifiant de plus de 500 caractères reste visible à la découverte. Une entrée contenant le jeton est exclue seule. Un modèle choisi explicitement ne dépend plus de la présence facultative de /models. | 01, 02, 03, 04<br>`postgres_harness_discovery_keeps_saved_credentials_on_their_endpoint` |
| Notes hors limites | Transfert de secret | Le secret enregistré ne peut pas être transmis à une autre adresse sans nouvelle saisie. Les contrôles avant et après l’appel restent actifs. | 05 |

</details>

<a id="app-image"></a>

### `app.image` · Génération d’images et pages PDF

Déclaré · 20 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Allocations du décodeur et identifiant amont | Pixels non nuls, allocation possible sur la machine. L’identifiant facultatif doit tenir dans llm_calls.upstream_request_id, varchar(300). Son absence ne bloque pas le fichier. | + |
| 1. Contrainte démontrée | Échelle du rendu et numéro de page | Poppler utilise un numéro physique positif et des dimensions signées. L’échelle de 144 dpi est réduite seulement si le raster RVB ne tiendrait pas dans la mémoire adressable ou si une dimension ne tient pas dans un entier signé du moteur. | + |
| 3. Blocage retiré | Consigne de lecture | Fin de la coupe à 10 000 caractères dans la requête et dans son transport. | 16<br>`compatible_vision_sends_full_instructions_and_omits_absent_key` |
| 3. Blocage retiré | Consignes et références de génération | Accepte les listes JSON directes ou encodées. Fin des seuils de 16 références, 64 Mo cumulés et 64 000 octets de consigne. Les références dupliquées restent ordonnées. | 03, 04, 05, 06<br>`references_keep_order_duplicates_and_json_encoded_lists` |
| 3. Blocage retiré | Délai HTTP de génération | Suppression de l’arrêt global à 900 s. Aucun renvoi automatique si l’issue du premier appel est incertaine. | 12 |
| 3. Blocage retiré | Formats et identification | Le binaire identifie le format quand possible. Un type déclaré incohérent ne suffit plus à écarter une image. Pour une référence, le fournisseur peut comprendre des formats que le décodeur local ne publie pas. Les octets de sortie corrompus restent une erreur. | 07, 10, 19<br>`fireworks_diffusion_checks_content_despite_wrong_header_without_replay` |
| 3. Blocage retiré | Lecture et conversion d’un PDF | Fin des coupes à 64 Mo en entrée, 256 ko de métadonnées, 4 096 pages, 8 Mo de texte, 32 Mo en sortie, 60 s au total et 30 s de calcul. Le rendu peut dépasser 3 000 pixels et conserve l’annulation du processus enfant. | 15<br>`pdf_page_renders_only_the_requested_page_at_the_requested_resolution` |
| 3. Blocage retiré | Sélection et authentification du fournisseur | Les serveurs compatibles peuvent recevoir l’image sans clé configurée. Une clé présente doit être lisible dans le périmètre autorisé. L’en-tête vide est omis. | 18, 20<br>`compatible_vision_sends_full_instructions_and_omits_absent_key` |
| 3. Blocage retiré | Sources des opérations d’image | Ouverture autorisée par File Share des pièces publiques dans leur contexte de Chat, de Document ou de Process, en plus des fichiers gérés. Contrôle du contenu et des droits lors de la publication. | 02, 13, 17 |
| 3. Blocage retiré | Taille et dimensions | Fin des plafonds à 32 Mo, 8 192 pixels par axe, 33 554 432 pixels et 192 Mo pour le décodeur, y compris dans le choix d’une résolution proposée. | 08, 09, 11<br>`long_images_and_references_use_actual_format_and_configured_provider` |
| Notes hors limites | Compte et destination privés | La génération produit un fichier personnel avec une autorisation de création, un propriétaire et une preuve de livraison. Les adaptateurs de publication actuels ne donnent pas de droit implicite sur une destination distante. | 01, 14 |

</details>

<a id="app-incident"></a>

### `app.incident` · Incidents et diagnostics

Déclaré · 11 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Colonnes bornées et mémoire du journal | La clé d’idempotence et le type d’erreur disposent de 300 caractères, le titre de 500, la référence de correction de 200 et le test de 500. La taille enregistrée doit tenir dans un entier SQL. | + |
| 2. Réglage existant | Conservation et délais de la session | INCIDENT_TRACE_RETENTION_DAYS et les délais de la session PostgreSQL restent déterminants. Aucun réglage supplémentaire. | + |
| 3. Blocage retiré | Arbres de traces et JSON imbriqué | Plus de coupure à 64 niveaux ni de remplacement au-delà de 8 Mio. Encodage et masquage itératifs avant l’empreinte, restitution du JSON stocké sans reconstruire toute la pile. | 02<br>`Trace de 10 000 niveaux et de plus de 8 Mio, secrets à plusieurs profondeurs` |
| 3. Blocage retiré | Délais SQL de 250 et 900 ms | Aucune réécriture des délais PostgreSQL. Un conflit de verrou réel sur le registre ou une ligne de récupération laisse la transition principale aboutir. Une erreur de diagnostic reste isolée par un point de sauvegarde. | 10, 11<br>`Écritures concurrentes sur conversation, Work et appel LLM` |
| 3. Blocage retiré | Détails LLM dans un incident | Conservation des messages et appels de plus de 1 000 000 octets et des textes au-delà de 200 000 caractères, après occultation des informations sensibles. | 07, 08, 09<br>`Relecture du diagnostic complet et absence de doublon après rejeu` |
| 3. Blocage retiré | Diagnostic d’échec d’agent | Plus de coupure au dernier saut de ligne avant 8 Kio, ni de remplacement intégral à cause de la taille. La fin non sensible reste exploitable. | 03 |
| 3. Blocage retiré | Identité du type d’erreur | Suppression de la borne de 80 octets et du filtre alphanumérique ASCII. Les types ne doivent pas être des secrets. Le champ SQL accepte 300 caractères. | 05 |
| 3. Blocage retiré | Lecture MCP au-delà de 1 Mio | Fin du refus d’accès fondé sur la taille du résultat. Les rôles, la portée personnelle ou d’équipe, l’approbation et la présence de la trace déterminent toujours la visibilité. | 01<br>`Lecture de 1 048 577 octets avec approbation et refus du périmètre voisin` |
| 3. Blocage retiré | Présence d’une valeur privée courte | Seules les plages privées et les identifiants sensibles sont masqués, y compris les occurrences qui se chevauchent. Aucun droit d’accès supplémentaire. | 04 |
| 3. Blocage retiré | Recherche, pagination et revue | Suppression des maxima 50 ou 500 par page, 20, 60 ou 300 caractères de filtre et 100 000 de diagnostic, de cause ou de correction. La page conserve sa valeur par défaut si elle est omise. | + |
| 3. Blocage retiré | Rétention | Plus de minuterie locale de 30 secondes ni de plafond de 500 sur la taille de lot demandée. Conservation de l’arrêt explicite et du verrouillage de la règle de rétention. | 06 |
| Notes hors limites | Regroupement compatible Python | Les 2 000 premiers caractères normalisés servent à reconnaître le même motif par son empreinte v2. Le message conservé reste complet. | + |

</details>

<a id="app-lab"></a>

### `app.lab` · Laboratoire et évaluations

Déclaré · 21 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Clé d’invocation et campagne | lab_commands et les campagnes stockent une clé de 200 caractères. Le code Process et le titre de la campagne ont des colonnes de 255 et 300 caractères. | +<br>`back/app/lab/models.rs` |
| 1. Contrainte démontrée | Expansion des adresses de pièces jointes | Avant de répéter le nom de salon pour chaque pièce, on vérifie que les copies seules restent représentables dans l’espace mémoire disponible pour le processus. La valeur fixe de 8 Mio a disparu. | +<br>`back/app/lab/datasets/preview.rs, back/core/mod.rs` |
| 1. Contrainte démontrée | Noms des jeux et des cas | Les colonnes des jeux et des cas sont respectivement varchar(300) et varchar(400) dans app/lab/models.rs. | + |
| 1. Contrainte démontrée | NUL dans les documents JSONB | La représentation PostgreSQL de cette sortie ne peut contenir le caractère nul. | 03 |
| 2. Réglage existant | MEMORY_RECALL_CANDIDATE_LIMIT, ranking_limit et output_attempts | Le nombre de candidats à obtenir, la sélection finale et le nombre de tentatives de la simulation restent déterminés par les réglages existants. | + |
| 2. Réglage existant | tool_calls_limit, context_characters, window_messages et paramètres du plan | Les réglages déjà exprimés dans les cas de simulation, la fenêtre et le plan restent applicables. | + |
| 3. Blocage retiré | Campagnes, journaux et imports | Analyse de plus de 500 cas, fin de la coupure des textes, import de plus de 500 messages et retrait des limites à 1 Mo, y compris au retour MCP. | 12, 13, 14, 15<br>`datasets/runs/analysis/report, datasets/mcp/summary` |
| 3. Blocage retiré | Cas de campagne avec fichiers | Les références ne font plus refuser la campagne en mode réel. Deux exemplaires du même fichier de 2 097 153 octets sont copiés à l’identique dans deux emplacements distincts. Un retrait de droit avant transfert empêche toute publication. | 11<br>`postgres_process_lab_replay_and_visibility_follow_live_grants` |
| 3. Blocage retiré | Dossiers et schémas de réponse | Fin des coupes dans les sections, consignes, mots-clés, réponses, preuves et nombres d’opérations. Les notes longues et les candidats au-delà du dixième parviennent au classement avant application du réglage. | +<br>`datasets/preview, worker/candidate/generation/retention` |
| 3. Blocage retiré | Exécutions et requêtes Lab | Suppression des fins à 120, 130, 180, 660 et 720 s, de l’échéance interne à 690 s et de l’expiration locale à 900 s pour les nouvelles demandes. Renouvellement tant que la même opération est active. Un ancien justificatif avec expiration la conserve. | 01, 02, 05, 21<br>`worker/inference, operations/tests` |
| 3. Blocage retiré | Historique du répartiteur | La capture HTTP et MCP n’écarte plus les messages antérieurs aux 20 derniers. Le rendu ne limite plus le contexte à 10 messages ou 500 caractères. Les tests vérifient l’ordre et le masquage du code antérieur. Les fenêtres déjà réglables de classification des sujets restent intactes. | +<br>`mcp/source_import/dispatch.rs` · `datasets/preview/dispatcher/history.rs` · `postgres_lab_dispatcher_from_work_checks_live_scope_and_freezes_confirmed_capture` |
| 3. Blocage retiré | Jetons de sortie | Les demandes du dispatcher et de génération synthétique n’imposent plus 256 ou 24 000 jetons au modèle. | +<br>`worker/inference` |
| 3. Blocage retiré | Journaux et sujets | L’import ne s’arrête plus à 10 entrées. Le rapprochement des sujets se fait sur l’identité des messages et leur salon, y compris au-delà de 24 h. Les brouillons conservent les textes et pièces disponibles. | +<br>`from_source/tests, from_message/tests` |
| 3. Blocage retiré | Publication d’une analyse du Work | Les 6 000 caractères de contexte, les coupes d’extraits et la révision courante n’invalident plus l’analyse de la version capturée. Publication et réutilisation exigent toujours un cas présent, accessible et un jeu autorisé. | +<br>`work/analysis/tests.rs, postgres_lab_generate_expected_uses_live_profile_without_changing_the_case` |
| 3. Blocage retiré | Recherche de sources et tailles de page | Lecture par pages sans arrêt à 1 024 traces, 128 Mio ou 500 candidats. Pages positives acceptées au-delà de 500, filtres et résultats MCP complets. Le parcours des Works exclut les identifiants déjà vus. | +<br>`sources/calls/tests, routes/tests` |
| 3. Blocage retiré | Relecture d’un import MCP déjà effectué | Restitution du reçu du même import après modification du texte, de la révision du Work ou du statut de l’appel. L’autorisation et l’identité de la source, du cas et du jeu restent vérifiées. Une nouvelle écriture garde la confirmation liée aux données à importer. | 16<br>`postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope` |
| 3. Blocage retiré | Relecture de l’ajout d’un Work | Une évolution ultérieure du Work n’invalide plus le reçu de la même commande. Les droits sur le Work et l’identité de la commande sont conservés. | 17 |
| 3. Blocage retiré | Saisie, simulation et synthèse | Retrait des plafonds sur les descriptions, instructions, messages, commentaires d’évaluation, dimensions et nombre de cas produits. | + |
| 3. Blocage retiré | Simulation de plus de 128 outils | Retrait du nombre maximal d’outils et de la longueur locale de leur nom. L’identité de la fonction et les arguments restent vérifiés. | 08, 09 |
| Notes hors limites | Campagne déléguée | La preuve lie le lancement d’une exécution réelle à la campagne autorisée. Une autorisation ne peut être transférée à une autre entrée. | 20 |
| Notes hors limites | Contrat des outils simulés | La simulation exécute la validation JSON des arguments avant une proposition. Elle a besoin d’un schéma interprétable. | 10 |
| Notes hors limites | Rattachement et droits | L’appel appartient au même utilisateur et au même modèle. Les droits, les révisions d’entrée d’une écriture et la validité de la session restent contrôlés. | 04, 06, 07 |
| Notes hors limites | Visibilité des lignes restituées | La relecture reste circonscrite au parent et à la page demandée. Ce contrôle protège la portée des données. | 18, 19 |

</details>

<a id="app-llm"></a>

### `app.llm` · Appels aux modèles, passerelles et fournisseurs

Déclaré · 166 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Échantillonnage Anthropic | Sur la version 2023-06-01, le protocole accepte 0 à 1 sans raisonnement sur les modèles compatibles et refuse la combinaison de temperature avec top_p. Certaines versions et certains modèles ignorent ou refusent ces réglages. La politique de Rig reste inchangée. | +<br>`rig.rs` · [Contrat](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration#sampling-parameters) |
| 1. Contrainte démontrée | Identifiant amont de l’appel | llm_calls.upstream_request_id est varchar(300). Le contrôle porte sur les caractères et non sur les octets. Un identifiant hors format n’annule pas le contenu. | 115 |
| 1. Contrainte démontrée | Nom du modèle demandé | llm_calls.requested_model est un varchar(300). La longueur est comptée en caractères. | 56 |
| 2. Réglage existant | LLM_CALL_TIMEOUT_MINUTES | Le délai configuré est appliqué à l’attente d’un créneau et à l’appel physique. Le temps global d’une inférence ne reçoit aucun plafond supplémentaire. | 141 |
| 2. Réglage existant | LLM_TRACE_RETENTION_DAYS et WORK_ACTION_TIMEOUT_SECONDS | Ces réglages existants concernent la conservation des traces et la reprise des anciens journaux sans activité. Ils ne fixent aucune durée totale pour une inférence vivante. | +<br>`trace_retention.rs` · `call_reconciliation.rs` |
| 2. Réglage existant | max_calls | Ce budget existant est transmis avec la demande d’analyse. Il inclut la synthèse. | 119 |
| 2. Réglage existant | Paramètres explicites de l’appel direct | L’appelant a demandé un réglage. Le contrôle détecte que le pilote ne peut pas le respecter. | 135 |
| 2. Réglage existant | PYDANTIC_AI_BINARY_INPUT_MAX_BYTES | La lecture des images de conversation applique la valeur du catalogue, y compris au-dessus des anciens plafonds. Aucune valeur créée pour les PDF ou le proxy. | + |
| 2. Réglage existant | WORK_AGENT_MAX_TOOL_CALLS, WORK_AGENT_MAX_REQUESTS | Le nombre de propositions et d’appels réellement autorisés reste opposable, y compris pour un lot découpé. | + |
| 3. Blocage retiré | Analyse des textes et pièces jointes | Le schéma ne coupe plus l’URI à 8 192 caractères ni la question à 16 000. Les fichiers autorisés et pièces jointes publiées de Chat sont analysables en PDF ou texte UTF-8 exploitable sans exiger le seul type text/plain. La révision continue de sélectionner la version d’un document. L’identité et l’empreinte fixent le contenu d’un fichier immuable. | 116, 118 |
| 3. Blocage retiré | Analyse documentaire | Retrait des refus à 8 Mo, 64 Mio, 500 000 caractères, 990 000 et 1 000 000 octets, y compris à la relecture. Le texte doit être lisible et les résultats liés au bon lot. | 117, 120, 166 |
| 3. Blocage retiré | Appels et lots d’analyse | Fin du refus au-delà de 512 appels lorsque le budget max_calls existant le permet. La clé d’idempotence suit le varchar(255) de la table. | + |
| 3. Blocage retiré | Audio personnel et dictée | Retrait des 120 s pendant l’attente et le transport, de la taille du formulaire et de la langue, du million d’octets de transcription et des 32 Mo de MP3. Les erreurs, l’arrêt et la révocation des droits restent pris en compte. | 109, 110, 111, 113 |
| 3. Blocage retiré | Champ max_tokens du relais Claude | Transmettre la quantité positive reçue, sans imposer la plage u32 à un nombre JSON que le relais ne convertit pas. La requête de comptage reste dépourvue de paramètres de génération. | +<br>`embedded_anthropic/tests.rs` |
| 3. Blocage retiré | Classement des passages | Le seuil de cosinus à 0,5 écartait des passages valides. Les similarités valides sont classées avec les correspondances lexicales en respectant max_results. | +<br>`chat_proxy/document.rs` · `document_hybrid_keeps_weak_matches_and_lexical_evidence` |
| 3. Blocage retiré | Compactage et réponse native complète | Retrait des 2 Mio sur le document, le contenu opaque et la sortie complète. Les formats et statuts restent vérifiés. | 80 |
| 3. Blocage retiré | Comptage des jetons Claude | Le lecteur accepte les réponses de plus de 16 Kio et n’interrompt plus l’échange après 30 s. L’annulation et les erreurs du fournisseur restent traitées. | 140 |
| 3. Blocage retiré | Consultation et export d’appels | Suppression des refus à 1 Mo et 1 Mio sur la ligne ou la page reconstruite, des 100 appels et du minimum de 8 caractères du préfixe. La sélection doit être unique dans le périmètre visible. | 92, 93, 95, 164, 165 |
| 3. Blocage retiré | Contenu multimédia | Texte, PDF et images peuvent cohabiter et accompagner une sortie structurée. Les données restent associées à leur message ou résultat d’outil. Le suffixe du nom ne décide plus du format. Détail bas ou haut et signatures GIF et WebP acceptés. | 27, 28, 29, 31, 32, 33, 66, 67, 69, 89, 90, 91 |
| 3. Blocage retiré | Contrôle interne et reprise d’inférence | La commande, ses justificatifs et les références d’appels en cas de panne restent complets au-delà de 8 Kio, 64 Kio et 64 appels. | 96, 97, 105<br>`store/execution` |
| 3. Blocage retiré | Corps Chat et Messages à 2 Mio | Lecture après authentification, en fonction des octets reçus. Le JSON et l’identité restent contrôlés. | 01, 02<br>`chat_proxy/tests/wire_protocol` |
| 3. Blocage retiré | Décisions, processus, contacts, résumés et vectorisation | Retrait des échéances ajoutées à 120 et 122 s et du délai local d’attente d’un créneau. Les appels gérés par le travailleur conservent le réglage de l’appel physique. | + |
| 3. Blocage retiré | Découverte de modèles et de voix | Retrait des 16 Mo, 8 Mo, 100 000 noms et 100 pages ainsi que des délais de découverte et de téléchargement. Les curseurs déjà parcourus empêchent une boucle. | 126, 127, 128, 129, 130 |
| 3. Blocage retiré | Demandes de crédit | Retrait des tailles de page imposées et du plafond des 25 demandes les plus récentes, qui pouvait masquer une demande en attente. Les montants, droits de gestion, périodes et budgets en vigueur ne changent pas. | +<br>`budget_router.rs` · `budget_router/page.sql` · `postgres_budget_directory_keeps_all_requests_in_their_authorized_scope` |
| 3. Blocage retiré | Détails des outils et reçus Dream | La consultation ne s’arrête plus à 8 Mio cumulés de détails ou à 50 appels Dream. Le reçu, son opération et son autorisation déterminent toujours la visibilité des valeurs expurgées. | +<br>`call_read.rs` · `call_read/tools.rs` · `supervised_tool_details_preserve_large_results_and_redact_private_values` |
| 3. Blocage retiré | Document Responses final | Plus de seuil de taille ni de longueur d’identifiant pour admettre le document du fournisseur. Les erreurs et l’intégrité du résultat sont contrôlées. | 137 |
| 3. Blocage retiré | Entretien du journal, des traces et des fichiers | Retrait des échéances dupliquées de 30 s sur les événements, les traces et les fichiers, et de 900 s sur la réconciliation. Chaque requête suit le réglage de la connexion SQL. L’arrêt du serveur reste prioritaire. Les reçus durables et les appels en cours restent protégés. | +<br>`event_retention.rs` · `trace_retention.rs` · `call_reconciliation.rs` |
| 3. Blocage retiré | État des outils et reprise | Retrait du double plafond de 5 000 et des coupures à 4 000 000 octets. Le budget d’outils demandé continue à s’appliquer. | 145, 146 |
| 3. Blocage retiré | Événements complémentaires Responses | Les extensions du fournisseur et les parties supplémentaires liées au bon message passent. L’identité des événements et les appels de fonctions restent vérifiés. | 83<br>`provider_extensions_preserve_stream_identity` |
| 3. Blocage retiré | Extensions et ordre des instructions | Les métadonnées supplémentaires ne suffisent plus à refuser Chat, Responses, un outil ou un média. Les instructions utilisent le préambule dans leur ordre. Sans flux, les options de flux sont inactives. | 03, 04, 05, 08, 10, 21, 36, 38, 65 |
| 3. Blocage retiré | Fichiers des exécutions et lecture des traces | Retrait de 32 Mio par fichier, 128 Mio par exécution ou page, 2 048 entrées et de la réserve de 5 % ou 128 Mio. La place réelle et les erreurs d’écriture restent prises en compte. | 94, 98, 99, 100, 101<br>`store/files/tests` |
| 3. Blocage retiré | Flux et journal Responses | Suppression des refus à 2 et 32 Mio, 50 000 événements et 256 blocs. Les fragments restent ordonnés et le journal découpe les grandes trames. | 40, 41, 42, 43, 87, 106<br>`rig/responses_transport/tests` |
| 3. Blocage retiré | Fonctions, historique et identifiants | Fin des plafonds à 128 fonctions, 64 octets par nom, 300 octets ou caractères par identifiant de trame, 8 Kio pour le laissez-passer Claude et 512 octets par sélecteur. L’identifiant complet reste dans le flux. La copie facultative en colonne tient compte du type SQL. | 15, 16, 23, 25, 51, 55, 59, 76, 79, 82 |
| 3. Blocage retiré | Formats, schémas et inclusions | Le schéma peut décrire une autre racine que object. strict=false reste une indication au fournisseur sans validation stricte de sa réponse. Les champs include sont transmis au pilote natif. | 12, 13, 35 |
| 3. Blocage retiré | Images Claude et Rig, PDF transmis au modèle | Suppression du plafond à 1 Mo dans Claude et à 20 Mo dans Rig, y compris au contrôle préalable. Signatures et intégrité conservées. | 52, 53, 54<br>`embedded_anthropic/tests, rig/tests/image` |
| 3. Blocage retiré | Lots d’outils et actions successives | Les opérations à traiter isolément passent en séquence dans le même tour facturé. Le reste est conservé pendant les approbations et la reprise. Un historique d’actions n’interdit plus à lui seul une délégation ou un Process. Les autorisations et prérequis réels restent nécessaires. | 142, 143, 144, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162<br>`postgres_work_http_mixed_media_batch_preserves_the_approved_image_and_recovers` |
| 3. Blocage retiré | Nettoyage des exécutions | Parcours au-delà de 256 exécutions ou producteurs. Les cycles sont détectés sur les identifiants déjà rencontrés et les séquences du journal restent contrôlées. | 107, 108 |
| 3. Blocage retiré | Pages et sélections d’appels | La lecture des appels, des événements et des trames accepte une taille positive au-delà de 50 ou 500. Un filtre peut désigner plus de 50 travaux ou exécutions. La protection des journaux privés et le contrôle des décalages calculables demeurent. | +<br>`call_router.rs` · `store.rs` · `store/execution.rs` · `store/journal/responses.rs` |
| 3. Blocage retiré | Paramètres de génération | Fin du rejet global des graines signées, de plus de quatre arrêts et des pénalités hors de la plage usuelle. L’adaptateur traite les possibilités du modèle. | 132, 133, 134 |
| 3. Blocage retiré | Passerelle Messages publique | Un appel sans budget de sortie ne reçoit plus un plafond de 4 096 jetons de la passerelle. | + |
| 3. Blocage retiré | Plafonds de génération dans les appels spécialisés | Les demandes neuves n’imposent plus 800 jetons pour un contact, 1 200 pour un document et 2 500 pour une conversation. Les demandes historiques restent contrôlées avec leurs propres contrats et preuves. | +<br>`contact.rs, document_summary.rs, worker/tools/summary.rs` |
| 3. Blocage retiré | Prix et vectorisation | Les rafraîchissements ne sont plus interrompus à 30, 45 ou 120 s. Plus de refus local à 2 048 entrées ou 16 000 dimensions. Les dimensions demandées et la cohérence des vecteurs sont vérifiées. | +<br>`postgres_profile_embedding_http_preserves_order_usage_and_scope` |
| 3. Blocage retiré | Recherche de passages | Fin des coupes du nom à 200 octets, de la question à 8 000, de l’index à 31 passages et des résultats à 12. Une estimation de contexte insuffisant ne produit plus de 413. | 73, 74, 75 |
| 3. Blocage retiré | Réponses Claude et arguments d’outils | Retrait des plafonds d’événement, de réponse, de blocs, de texte et d’arguments. Le nom, le type et l’identité de chaque outil restent vérifiés. | 47, 48, 49, 50<br>`embedded_anthropic/tests` |
| 3. Blocage retiré | Sélection des spécialistes | Reconnaissance des protocoles d’analyse compatibles, des pilotes de transcription déjà présents, et de Fireworks pour l’image. Pour générer du son ou de la musique, il faut un adaptateur qui sache soumettre et suivre cette opération. | 138<br>`compatible_vision_sends_full_instructions_and_omits_absent_key` |
| 3. Blocage retiré | Sonde déjà réussie | Les préférences de présentation ne font plus échouer un résultat disponible. L’identité du compte, les droits sur la ressource et la destination sont revérifiés. | 147 |
| 3. Blocage retiré | Suite d’un échange | Les préfixes assistant et historiques d’outils peuvent finir sur une réponse. Le dernier rôle reste celui du client, sans inventer une question. | 11, 37, 62 |
| 3. Blocage retiré | Vectorisation de profil | Le plafond de 2 048 entrées existait aussi en Python. Il a été retiré avec la borne de dimensions au titre de la règle générale. | 39 |
| 3. Blocage retiré | Verrou de dossier | Le système de fichiers arbitre les écrivains sans échec au bout de 2 s. La fermeture du descripteur libère le verrou. | 102 |
| Notes hors limites | Cache des voix | La taille détermine seulement si la liste est gardée en mémoire. La réponse complète est rendue. | 131 |
| Notes hors limites | Décodage audio | Le contrat prend un fichier et une langue par transcription. La réponse attendue par le lecteur est un MP3, dont l’en-tête est contrôlé. | 112, 114 |
| Notes hors limites | Estimation de capacité | L’arrêt du calcul de l’estimateur local laisse passer l’appel sans plafond calculé. | 136 |
| Notes hors limites | Fichiers privés et reprise | Protection de l’identité des fichiers et des écritures déjà effectuées, indépendante de leur volume. | 103, 104 |
| Notes hors limites | Fidélité des appels client | Déclaration, paramètres requis, appariement des appels et réponses, absence de doublons et respect du choix explicite. Les schémas ne provoquent aucun chargement d’une URL externe. | 14, 17, 18, 19, 20, 22, 24, 26, 57, 58, 60, 61, 63, 64, 85, 88 |
| Notes hors limites | Fonctions de protocole absentes | Le serveur ne fournit ni stockage distant des échanges, ni réponses multiples dans le même tour, ni obfuscation de flux. Un historique opaque ne se convertit pas en historique texte sans perte. | 06, 07, 09, 34, 77, 78 |
| Notes hors limites | Intégrité du flux de réponse | Un trou, une seconde réponse terminale, des identités contradictoires ou du texte incompatible ne forment pas une réponse cohérente. | 81, 84, 86 |
| Notes hors limites | Ordonnancement des inférences et des préparations | Ces files attendent une place sans rejeter une demande ni tronquer sa sortie. La séparation des appels imbriqués évite que tous les parents attendent leurs enfants dans une file saturée. | 44, 45, 46, 72 |
| Notes hors limites | Secrets, autorité et consentement | Le choix d’un compte et d’un destinataire de secret est contraignant. Changer de cible n’autorise pas le nouveau service à recevoir le secret de l’ancien. | 121, 122, 123, 124, 125, 139, 163 |
| Notes hors limites | Source de la pièce et relecture | Le chemin intégré décode un contenu fourni. Il ne déréférence pas une URL distante. Le déchiffrement privé reste lié au demandeur et au modèle. Le contenu doit correspondre au format déclaré. | 30, 68, 70, 71 |

</details>

<a id="app-mcp"></a>

### `app.mcp` · MCP, transport et outils natifs

Déclaré · 44 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Dialogue de protocole | Le serveur sait décoder les trois versions historiques et la variante moderne. Pour cette dernière, les métadonnées et les en-têtes doivent désigner le même appel. | 07, 10 |
| 3. Blocage retiré | Détails d’appel | La trace complète conserve les niveaux, clés, listes et textes longs. Le masquage des secrets reste actif dans chaque champ. | 13, 14, 15, 16 |
| 3. Blocage retiré | Négociation et notifications | Le transport historique accepte JSON seul ou SSE. Le type explicitement exclu par le client reste exclu. Les notifications sans réponse ne déclenchent pas d’action. Un identifiant entier positif sur 64 bits est renvoyé intact. | 08, 09<br>`postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope` |
| 3. Blocage retiré | Recherche de documentation | Fin du délai de 5 s sur le calcul du vecteur. Une vraie indisponibilité laisse la recherche lexicale disponible. | 18 |
| 3. Blocage retiré | Réponse de recherche et navigation | Langue, préférence de rendu et délai ne privent plus d’un résultat déjà obtenu. Le compte autorisé et la cible d’une action approuvée restent vérifiés. | 30, 34, 36 |
| 3. Blocage retiré | Requêtes et références | Fin des plafonds du corps de 64 Kio, des jetons de 512 octets, des noms et titres de compétences de 1 024 et 2 048 octets, et des chemins et références à 4 224 et 4 096. L’identité et l’origine restent vérifiées. | 01, 02, 03, 05, 11, 12 |
| Notes hors limites | Autorité et identité des appels | Les règles d’accès par pilote, jeton, agent, étape et compte restent effectives. Les opérations du plan ne peuvent pas excéder les attributions. Les reçus, fichiers, sessions, approbations et secrets restent liés à leur titulaire. | 04, 06, 17, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 31, 32, 33, 35, 37, 38, 39, 40, 41, 42, 43, 44 |

</details>

<a id="app-memory"></a>

### `app.memory` · Mémoire, recherche et graphe

Déclaré · 43 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Nom de fichier de la révision | La projection inscrit le nom dans memory_revisions.filename, en varchar(500). Les tests acceptent 500 caractères multioctets et refusent le 501ᵉ. | +<br>`models.rs` · `postgres_memory_lifecycle_preserves_receipts_scope_and_historical_content` |
| 1. Contrainte démontrée | Titre de la mémoire, de la révision et de la proposition | Les colonnes title sont en varchar(500). Seul le titre dérivé est ramené à cette largeur. Le texte et le prédicat complets restent enregistrés. | 02<br>`models.rs, acquisition.rs, items.rs` |
| 2. Réglage existant | MEMORY_CAPTURE_MIN_CHARS, MEMORY_AUTOMATION_MAX_ATTEMPTS et MEMORY_RESOURCE_MAX_BYTES | Les critères explicites de capture, d’essais et de taille de stockage restent appliqués. | +<br>`core/params/catalogue.json` |
| 2. Réglage existant | MEMORY_CONTEXT_MAX_ITEMS, MEMORY_CONTEXT_MAX_CHARS et MEMORY_RECALL_CANDIDATE_LIMIT | Les réglages existants du contexte et des candidats sont conservés sans second plafond de 500 résultats. | +<br>`router.rs, lab_recall.rs, file_search.rs` |
| 2. Réglage existant | MEMORY_RECALL_SEMANTIC_QUERY_MAX_CHARS et MEMORY_DUPLICATE_SIMILARITY_THRESHOLD | Longueur du texte envoyé au modèle et seuil de rapprochement déjà définis par les réglages. | +<br>`browse/semantic.rs, library_state.rs` |
| 2. Réglage existant | MEMORY_TEMPORAL_LOOKAHEAD_HOURS, MEMORY_AGING_AFTER_DAYS et MEMORY_FORGET_AFTER_DAYS | Horizon par défaut et politiques de conservation inchangés. L’estimation de rétention peut porter sur plus de 36 500 jours. | +<br>`library_state.rs, forgetting.rs` |
| 3. Blocage retiré | Acquisition de texte contenant un secret masquable | Comme en Python, la création masque les identifiants reconnus avant enregistrement, comparaison et indexation. Les clés privées, métadonnées dangereuses et modifications qui stockeraient un secret restent refusées. | 39<br>`item_router/write.rs, core/editorial/credentials.rs` |
| 3. Blocage retiré | Analyse multimédia au-delà de 400 000 octets | Le texte analysé peut être conservé en entier. La taille du titre projeté ne limite plus le corps. | 01<br>`media_analysis.rs` |
| 3. Blocage retiré | Capture après un Work | L’objectif, le résultat et le libellé ne sont plus tronqués à 50 000, 100 000 et 500 caractères. Les données sensibles sont masquées avant envoi. | +<br>`acquisition/enqueue.rs` |
| 3. Blocage retiré | Catalogue, preuves et faits | Fin du refus global des annotations du catalogue et des notes liées. Autorisation recalculée sur la source. Une conversion de fait en texte retire les marqueurs du fait sous droit d’administration. | 23, 24, 25<br>`items.rs, item_router.rs` |
| 3. Blocage retiré | Comparaison facultative des doublons | Une comparaison devenue indisponible, un extrait périmé ou une décision inutilisable n’empêchent plus la création. Une fusion exige une cible encore accessible. Le droit d’écriture est revérifié après l’attente. | 26, 27, 28, 29<br>`deduplication.rs, item_router.rs, router/tests/hybrid/decision.rs` |
| 3. Blocage retiré | Conflits, sources et propositions | Retrait du maximum de trois conflits et de trois sources par conflit pour les souvenirs à venir. Les propositions de Dream examinent tous les candidats au-dessus du seuil existant au lieu des dix premiers. L’agent, les droits, la version et l’empreinte sont contrôlés. | +<br>`browse/upcoming.sql` · `findings.sql` · `postgres_memory_findings_keep_all_candidates_above_threshold` |
| 3. Blocage retiré | Conservation des cycles et du texte des projections | Les cycles antérieurs au centième ne sont plus supprimés lors de la reconstruction. Fin des coupes dans descriptions, listes, outils et comptes rendus. Les archives restent soumises aux retraits d’accès et de source. | +<br>`projection/sources, app/goal/memory_source.rs` |
| 3. Blocage retiré | Contenu, fichiers et formats de notes | Le chemin de création et de modification accepte aussi base64, binaire, nom de fichier, texte brut, Markdown et autres médias. Les octets hors base passent par le stockage natif et la révision exacte. | 03, 04, 05, 12, 18, 22<br>`item_router/write.rs, binary.rs, postgres_memory_lifecycle_preserves_receipts_scope_and_historical_content` |
| 3. Blocage retiré | Expiration de l’indexation et des captures en cours | Plus d’arrêt automatique à 120 secondes. La capture conserve la même génération au-delà de 25 minutes tant que son travailleur est actif. Une perte de travailleur permet la reprise. | 43<br>`indexing.rs, acquisition/worker.rs` |
| 3. Blocage retiré | Exploration, graphe et géométrie 3D | Plus de seuils de 2 000 ou 4 000 caractères et de rejet des grandes fenêtres. Une coordonnée irrécupérable est réparée séparément sans réinitialiser les autres positions. | 36, 37<br>`graph_roots.rs, graph_expand.rs, graph_state.rs` |
| 3. Blocage retiré | Faits indépendants et références dans les résumés | Les références de documents et les contacts absents des suggestions sont vérifiés avec les droits réels du Work. Un fait irrecevable ne rejette plus ses voisins. Les demandes nouvelles acceptent plus de douze faits. | 32, 33<br>`acquisition/summary.rs, acquisition/capture.rs, app/work/native_router/tests/explicit_exec/summary.rs` |
| 3. Blocage retiré | Horizon, filtre et pagination | Plus de maximum de 500, mots-clés de 100 caractères, requêtes de 4 000, horizon explicite de 744 heures ou décalage de 10 000. L’agenda HTTP livre les occurrences dans l’ordre au fil de l’eau au-delà de 32 jours et 10 000 entrées. | +<br>`browse/request.rs, browse/agenda/http.rs, browse/upcoming.rs` |
| 3. Blocage retiré | Indexation des notes et titres imbriqués | Suppression des seuils de 4 096 passages, de 8 192 octets de titres et de 100 000 caractères à la sélection. Les chemins de titres partagés évitent les copies répétées. | 34, 35<br>`indexing/chunks.rs, indexing/eligible.sql` |
| 3. Blocage retiré | Lecture par file_info et file_read | Suppression du filtre de 8 000 000 octets, du rejet des notes historiques et du filtre de rôle. Les textes HTML sans profil de blocs se lisent par caractères. Les objets binaires vérifiés peuvent se lire en base64. Les droits du contact et de la source restent obligatoires. | 40, 41, 42<br>`file_search.rs, app/document/work_files.rs` |
| 3. Blocage retiré | Modifications partielles et provenance | Création avec référence de source, métadonnées et dates. Modification sans réécriture du corps, y compris nom, dates, mots-clés, ancrage et lecture seule. La note reste privée, ses clés internes réservées et les conflits de révision explicites. | 13, 14, 15, 16, 19, 20, 21<br>`item_router/write.rs, items.rs` |
| 3. Blocage retiré | Nombre de sources d’une analyse | Le parcours n’écarte plus une analyse après 1 024 liens. Les arêtes communes sont traitées une fois. Les cycles, les empreintes incompatibles et les droits manquants empêchent toujours la divulgation. | 38<br>`browse/media_dependencies.sql, router/tests/media_sources.rs` |
| 3. Blocage retiré | Souvenirs récents | Le seuil de 50 existait déjà en Python. La requête utilise le nombre positif demandé, sans préallocation. Le défaut de 8, les droits et la validité des preuves sont conservés. | +<br>`library_state/recent.rs` · `postgres_memory_library_state_http_enforces_live_policy_and_scope` |
| 3. Blocage retiré | Suggestions de liens | Lecture progressive au-delà de 10 000 passages. Les propositions ne s’arrêtent plus à la centième. La comparaison des vecteurs enregistrés s’appuie sur l’identité du modèle sans exiger la clé d’un appel externe. | +<br>`link_reconciliation/topic_maintenance.rs` |
| 3. Blocage retiré | Taille et forme des faits et mots-clés | Retrait des bornes sur le prédicat, la valeur, l’unité et les mots-clés, y compris après consolidation. Les symboles et sauts de ligne sont échappés pour le rendu. | 30, 31<br>`acquisition/fact.rs, consolidation/note.rs, topic_projection.rs` |
| 3. Blocage retiré | Texte ordinaire, liens et signes de ponctuation | Le contrôle par préfixe, CRLF, :// ou ![ a disparu. Le contenu éditorial est normalisé. Les références qui exigent un accès à une pièce jointe restent vérifiées. | 06, 07, 08, 09, 10<br>`item_router/tests.rs` |
| Notes hors limites | Correction du comparatif sur le titre | Le service Python refusait déjà de renommer une note personnelle. Le titre dérivé peut être renvoyé tel quel. Les annotations modifiables du catalogue acceptent un titre. | 17<br>`b17f16862, app/memory/service.py 1382–1411, décision 0162` |
| Notes hors limites | Résolution du fournisseur | La casse et les espaces sont normalisés. Le registre Python n’enregistrait que native. Aucun fournisseur inexistant n’est inventé pour accepter la requête. | 11<br>`b17f16862, core/storage/resources.py, get_storage` |

</details>

<a id="app-messenger"></a>

### `app.messenger` · Messagerie et historique

Déclaré · 42 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Identifiants du journal | Les colonnes des identifiants de message, salle, émetteur, destinataire et réponse sont en varchar(512). Le NUL est interdit par PostgreSQL. Une référence locale provisoire ne peut confirmer une livraison distante. | 02, 22 |
| 2. Réglage existant | Canaux actifs | La liste MESSENGER_ENABLED_CHANNELS détermine les transports éligibles. Un transport doit être implémenté et lié au Service choisi. | 01 |
| 2. Réglage existant | Réception et stockage | MESSENGER_CONTENT_MAX_MB et GALARIS_INTERNAL_MESSENGER_MAX_BYTES restent effectifs. | + |
| 3. Blocage retiré | Compteurs et diagnostics | La consultation ne coupe plus à 2 ou 8 s, le diagnostic à 20 s. Le rapport de réparation restitue aussi les échecs au-delà du centième. | + |
| 3. Blocage retiré | Écoute, requêtes et transferts | Suppression des délais globaux de 10, 20 et 120 s et du plafond de réponse JSON à 16 Mio. Les erreurs de transport, la révocation et l’arrêt restent effectifs. | 12, 15, 16, 40 |
| 3. Blocage retiré | Entrées externes et demandes de contact | Suppression des maxima de 100 000 caractères, 20 pièces, 100 messages à reprendre et 8 000 caractères par question. Le journal reste ordonné. | 04, 05, 08, 11 |
| 3. Blocage retiré | Historique, recherches et tableaux | Les références après la huitième et les noms historiques après 30 messages restent accessibles. Pagination des pièces au-delà des premières fenêtres. Un tableau invalide n’efface plus ses voisins. Fin des 16 colonnes et 100 lignes. | +<br>`postgres_chat_browser_scopes_deduplicates_and_preserves_old_attachment_ids` |
| 3. Blocage retiré | Identités répétées | Une répétition identique dans l’annuaire ne condamne plus le résultat. Des adresses contradictoires pour le même compte ou des droits retirés restent refusés. | 30 |
| 3. Blocage retiré | Liens de pièces et rattachement aux Work | Fin du test à 2 048 octets, du refus des fichiers vides identifiables et des lots limités à 500 salons. | 41, 42 |
| 3. Blocage retiré | Messages internes et résumé | Suppression des rejets à 65 536 octets, 500 ou 512 octets, 80 ou 200 messages et 32 000 caractères. Les secrets reconnaissables sont masqués. Le titre de Mémoire tient dans le varchar(500) de destination. | 31, 32, 34 |
| 3. Blocage retiré | Participants proposés dans Chat | La recherche ne s’arrête plus aux 50 premiers participants. Avec 51 correspondances, l’identité et le salon autorisés restent déterminants, y compris en vue agent et après révocation. | +<br>`native_room_list.rs` · `postgres_chat_participants_respect_identity_and_management_scope` |
| 3. Blocage retiré | Questions en attente et rappels | Plus de délai automatique de 72 h pour la clarification, de 7 jours pour les invitations à décider ni de 3 650 jours pour les réponses humaines. Les expirations existantes et les autorisations liées restent honorées. Les rappels n’abandonnent plus après 10 s. | + |
| 3. Blocage retiré | Réponses en plusieurs parties | Fin des plafonds à 128 parties et à 100 000 caractères ou 400 000 octets au total. Le format v1 encode chaque longueur et le nombre de parties en u32. | 17, 18<br>`journal_accepts_large_external_replies_and_preserves_every_part_in_the_digest` |
| 3. Blocage retiré | Retard de traitement et reprise | Le seuil d’une heure existait aussi en Python. Il est retiré des observations reçues en direct et de la reprise Chat. Les imports initiaux, le classement dream_only et les traitements déjà liés ne rouvrent pas de travail. | +<br>`postgres_matrix_sync_journals_before_ack_and_stops_on_revocation` |
| 3. Blocage retiré | Salons, historique et annuaire | La recherche continue après 500 personnes ou salons. Fin du test préalable de 512 octets sur la salle et le curseur. L’identifiant reste résolu exactement. | 25, 26, 27, 29 |
| 3. Blocage retiré | Téléchargement depuis un Service mixte ou multicomptes | L’UUID et le message fixent la connexion détentrice. La présence d’un autre compte, d’un Service mail ou fichiers, ou un renommage pendant la lecture ne suffisent plus à refuser. L’accès, l’identité, la référence et la taille réelle restent contrôlés. | 37, 38, 39<br>`postgres_archived_download_follows_the_original_account_and_drops_revoked_bytes` |
| Notes hors limites | Accès aux salons, fichiers et résumés | Conserver la portée du compte et du contact, les droits de lecture, la publication confirmée et l’exclusion des commandes de mode. Un lien ne donne pas accès au fichier. | 24, 28, 33, 35, 36 |
| Notes hors limites | Envoi unique et preuve de livraison | Garder l’ancrage, les autorisations, l’ordre des parties et le refus de renvoyer en cas de livraison incertaine. | 19, 20, 21, 23 |
| Notes hors limites | Identité, propriété et unicité | Conserver l’ordre du curseur, les correspondances compte, message et demandeur, le verrou du listener et le refus de boucler sur ses propres messages. Aucun quota de traitement. | 03, 06, 07, 09, 10, 13 |
| Notes hors limites | Origine du transport | Le client reconstruit les chemins et l’authentification sur le serveur HTTP(S) du compte. Préserver la destination sans inclure de secret dans l’adresse. | 14 |

</details>

<a id="app-multimedia"></a>

### `app.multimedia` · Analyse et génération multimédia

Déclaré · 18 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Colonnes de réparation | multimedia/models.rs impose varchar(2048) pour l’URI et varchar(4000) pour le justificatif. Compter les caractères. | + |
| 1. Contrainte démontrée | Rang de la sortie | Le rang est un entier signé de 32 bits en base. Le fournisseur doit renvoyer au moins un média utilisable. | + |
| 3. Blocage retiré | Clé de répétition | Les clés longues et les caractères de contrôle représentables sont acceptés. Une empreinte distincte préserve la déduplication quand la clé assemblée dépasserait la colonne. | 12 |
| 3. Blocage retiré | Contenu audio, vidéo et transcription | Fin des refus à 20 minutes ou 32 Mo, du maximum de huit pistes et des coupes à 120 000 caractères de transcription ou 10 000 de contexte. Le traitement conserve le préfixe demandé explicitement. | +<br>`full_transcript_reaches_the_specialist_without_losing_json_escapes` |
| 3. Blocage retiré | Génération et publication | Suppression des arrêts à 900 s et 660 s, du maximum de quatre sorties et de 100 Mo par média. Le bail est renouvelé pour un travail vivant. La reprise reste conditionnelle après perte du bail. | +<br>`postgres_multimedia_scheduler_recovers_and_tracks_confirmed_cancellation_once` |
| 3. Blocage retiré | Lecture de la génération | Suppression de l’erreur au-delà d’un million d’octets de JSON. | 13 |
| 3. Blocage retiré | Médias, sous-titres et langue | Lecture avec droits par ressource. Plus de filtre à 256 caractères sur les URI ni à 32 sur la langue. Les sous-titres sont traités sans coupe à un Mo. | 01, 02, 03, 04 |
| 3. Blocage retiré | Préparation des médias | Les décodeurs attendent leur tour après fermeture de la transaction. Suppression des 15 s de sondage, 90 s de préparation et des 256 000 octets de métadonnées. L’annulation reste active. | 05, 06, 07 |
| 3. Blocage retiré | Réparation | Suppression du plafond de 2 048 octets et du minimum arbitraire de dix caractères pour une preuve. | 14 |
| 3. Blocage retiré | Sous-titres sans extension reconnue et cache incomplet | Laisser le décodeur identifier le format des sous-titres. Réextraire localement les pistes tronquées du cache historique, conserver une transcription vocale partielle avec son avertissement et poursuivre les segments suivants si un extrait ne contient pas de parole exploitable. | +<br>`analysis/transcript.rs` · `caption_probe_and_cache_preserve_usable_evidence` |
| 3. Blocage retiré | Transcription et synthèse facultative | La saturation du modèle de synthèse pouvait annuler une transcription déjà payée. Valider le texte avant la synthèse, le délivrer seul si celle-ci est indisponible et le réutiliser lors de la demande suivante. Les droits, l’annulation, les erreurs de stockage et les limites configurées restent effectifs. | +<br>`analysis/summary.rs` · `postgres_chat_published_pdf_reloads_authorized_physical_pages` |
| 3. Blocage retiré | Vérification de la livraison | Plus d’expiration à 120 s ni de refus immédiat à la troisième vérification. | 15, 16 |
| Notes hors limites | Compte, autorisation et destination | Le permis de génération déléguée autorise la publication sur le stockage personnel file://. Il ne donne aucun droit de déposer sur un autre compte. La reprise correspond au même mandat et à la même opération payante. | 09, 10, 11 |
| Notes hors limites | Identité du demandeur | L’autorisation de l’agent et le rôle du demandeur conditionnent l’accès à une ressource privée. | 08 |
| Notes hors limites | Plateforme et outil retiré | La preuve locale dépend du mécanisme Linux d’accès au stockage. La génération vidéo était déjà retirée du catalogue. Ce ne sont pas des plafonds. | 17, 18 |

</details>

<a id="app-onboarding"></a>

### `app.onboarding` · Prise en main

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. Route authentifiée, cartes affichées selon les droits et la présence des données. La lecture Rust est regroupée en une transaction cohérente, sans nouveau droit requis identifié pour entrer.

<a id="app-plugin"></a>

### `app.plugin` · Extensions installables

Déclaré · 17 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Codes et versions stockés | Les colonnes document_format, plugin_releases.code et plugin_releases.version imposent respectivement 80, 100 et 32 caractères. La version d’un format doit tenir dans un entier PostgreSQL. | 09 |
| 1. Contrainte démontrée | Format de signature et extraction réelle | La signature Ed25519 occupe 64 octets. Les longueurs ZIP doivent correspondre aux octets décompressés et aucune allocation contiguë ne peut excéder la mémoire adressable. | + |
| 1. Contrainte démontrée | URL de base conservée | La destination principale d’un compte LLM est enregistrée dans llm_providers.base_url, varchar(500). Les protections de la destination et des identifiants s’appliquent séparément. | 12 |
| 2. Réglage existant | Confiance, catalogue et stockage | Les listes d’éditeurs, le dossier et l’URL du catalogue, sa clé, la plage hôte, l’expiration signée et le quota MEMORY_RESOURCE_MAX_BYTES sont conservés. | + |
| 3. Blocage retiré | Alias de fournisseur | Plus de 16 alias maximum ni de limite de 500 caractères sur les alias sans colonne correspondante. Un alias ne décide toujours pas de l’adresse à laquelle envoyer une clé. | 13 |
| 3. Blocage retiré | Archive, champs multipart et relecture | Aucun maximum local de 2 Mio au dépôt ni à la relecture SQL, de 512 Kio par membre, de 4 Mio après décompression, de 34 entrées ou de 16 contributions. L’inventaire et les tailles réelles du ZIP sont vérifiés. | 04<br>`Installation concurrente, activation et restitution exacte d’une archive de plus de 4 Mio contenant 35 modèles` |
| 3. Blocage retiré | Catalogue, présélections et historique | Fin des maxima de 64 archives locales, 1 Mio d’index, 128 versions, 2 048 retraits, 7 jours de validité signée, 53 bits de séquence et 50 événements. Fin des délais de 5, 12 et 30 secondes. Le parseur YAML suit celui des Services. | + |
| 3. Blocage retiré | Champs répétés ou inconnus | Un champ additionnel inerte ou une répétition identique ne fait plus échouer l’installation. Des fichiers différents ou des preuves contradictoires ne désignent pas une opération unique. | 05 |
| 3. Blocage retiré | Compatibilité du manifeste historique | Les archives de version 2 contenant uniquement des fiches de Service et modèles de données réutilisent leurs contrats YAML et JSON d’origine. | 06 |
| 3. Blocage retiré | Fichiers déclarés et extensions | Suppression des 16 noms, des 128 octets et de la restriction ASCII. Les doublons identiques sont fusionnés. Un nom doit toujours représenter un seul élément du répertoire autorisé. | 03<br>`17 noms longs avec espaces, refus des chemins sortants` |
| 3. Blocage retiré | Libellés, versions et contenus | Suppression de 2 000 caractères par libellé, de 9 chiffres par composante, de 99 999 par version de format, de 16 Kio par aperçu et des plafonds propres au PNG. Contrôle du texte par blocs et des images par ligne. | + |
| 3. Blocage retiré | Listes de prérequis vides | Les anciennes clés python_requirements et runtime_requirements sont acceptées quand elles ne demandent aucun moteur. Un prérequis non satisfait ne peut être ignoré à l’activation. | 08 |
| Notes hors limites | Codec et fournisseur implémentés | L’éditeur déclare le codec PNG et son module signé. Le code de l’exemple intégré est réservé. L’adaptateur déclaré parle Chat Completions. Le charger ne fournit pas un autre protocole. | 10, 11 |
| Notes hors limites | Formats exécutables disponibles | L’hôte lit les aperçus UTF-8 et le protocole de fichiers HTTP authentifié, sans exécuter de programme fourni par le ZIP. Un autre transport ou codec requiert une implémentation. | 01, 02 |
| Notes hors limites | Scripts backend des anciennes archives | Le serveur Rust ne possède pas le moteur d’extensions Python. Un script ne peut pas être annoncé comme chargé ou exécuté. | 07 |
| Notes hors limites | Sélection, signature et droits | Les contributions actives doivent rester identifiables sans ambiguïté. La signature, la séparation entre éditeur et autorité, les révocations et la vérification des privilèges dans la transaction restent des protections d’accès. | 14, 15, 16, 17 |

</details>

<a id="app-process"></a>

### `app.process` · Process, exécution et simulation

Déclaré · 139 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Boucle déterministe de simulation | À nœud, scénario, entrées, sorties précédentes et événements restants identiques, la simulation reproduirait la même transition indéfiniment. Le moteur détecte cette répétition ou un appel récursif identique sans autre réponse disponible. | +<br>`simulation/tests.rs` |
| 1. Contrainte démontrée | Colonnes PostgreSQL | Les colonnes engine_process_id, label, node_key, event_id et idempotency_key sont effectivement en varchar(255). Un caractère nul est refusé pour les chaînes destinées à PostgreSQL. | +<br>`models.rs` |
| 1. Contrainte démontrée | Cycle des parents déjà persistés | Un parent qui est son propre ancêtre rend impossible la remontée à une racine. Détection directe du cycle dans PostgreSQL, sans profondeur prédéfinie. | +<br>`external_admission.rs` |
| 1. Contrainte démontrée | Enveloppe du superviseur Python | Le serveur indépendant refuse un message de plus de 2 000 000 octets, un programme au-delà de 200 000 caractères, plus de 16 références d’opération, les opérations en mode calcul et les jetons de moins de 32 octets ASCII imprimables sans espace. Il accepte 16 appels par programme. Après les 86 400 s de conservation garantie, seule l’observation est sûre si un envoi a déjà pu avoir lieu. | +<br>`process-runner/supervisor.py, python_runner.rs` |
| 1. Contrainte démontrée | Synchronisation impossible | Pour une jonction parallèle, des nombres d’arrivées différents laissent nécessairement des jetons sans partenaire. La vérification ne s’applique à la compilation que si les quantités sont démontrables. Un intervalle répété nul ne progresse jamais. | +<br>`bpmn_linear_compiler/timer_cycle.rs` |
| 1. Contrainte démontrée | Titres et codes des définitions | Le code, le libellé et l’identifiant moteur sont stockés en varchar(255). La vérification utilise les caractères et s’applique à la valeur qui sera écrite. | +<br>`models.rs, mcp/change/definitions.rs` |
| 2. Réglage existant | Attente et observation | PROCESS_WAIT_MAX_SECONDS détermine l’échéance enregistrée pour une attente n8n. Les processus Galaris gardent une échéance nulle, comme en Python. PROCESS_REFRESH_TIMEOUT_SECONDS concerne la lecture distante de chaque exécution. PROCESS_REFRESH_STALENESS_SECONDS règle sa cadence. | + |
| 2. Réglage existant | Fichiers et exécutions externes | PROCESS_FILE_REF_TTL_SECONDS, PROCESS_START_TIMEOUT_SECONDS, PROCESS_START_MAX_RETRIES et PROCESS_START_RETRY_BACKOFF_SECONDS continuent de piloter les durées et les reprises. | + |
| 2. Réglage existant | Journaux des appels entrants | PROCESS_SANITIZE_MAX_BYTES reste le seuil explicite pour les résultats et le journal externes. | + |
| 2. Réglage existant | Rétention et dédoublonnage | Respect des politiques PROCESS de conservation et de PROCESS_IDEMPOTENCY_WINDOW_SECONDS, ainsi que de la durée de validité explicite PROCESS_FILE_REF_TTL_SECONDS pour les références externes. | + |
| 3. Blocage retiré | Activités REST ignorées par la sélection SQL | Retrait des cinq prédicats à 2, 4, 5 ou 18 Mo sur données, instantané du lancement, contexte, état et reçu. Une taille seule ne peut plus rendre une activité invisible au worker. | 76, 77, 78, 79, 80<br>`rest_activities/scope.sql` |
| 3. Blocage retiré | Admission du plan et consignes | Suppression des maxima de 500 entrées, 1 024 rôles, 128 nœuds, 200 variables, 64 000 ou 100 000 caractères par consigne et 2 Mo de données dans le plan. Les déclarations et l’identité des rôles restent vérifiées. | 23, 24, 28, 29, 33<br>`execution_plan.rs` |
| 3. Blocage retiré | Affichage des activités en cours | La requête d’observation ne masque plus les activités après les 100 premières. | +<br>`scheduled_run_router/operational.rs` |
| 3. Blocage retiré | Arrêt d’un Process interne | L’annulation d’une file ou d’une attente ne requiert plus la recompilation du plan ni un bail expiré. Les transitions locales sont sérialisées sous verrou. Un possible effet distant est signalé, le superviseur Python doit confirmer l’arrêt physique. | 101, 121, 122, 123<br>`scheduled_control.rs` · `mcp/change/controls.rs` |
| 3. Blocage retiré | Attendre la fin depuis MCP | L’option n’invalide plus le lancement. Un Work appelant peut rattacher une attente durable même sur une réponse déjà terminée. Sans Work, on retourne l’identifiant de suivi. | 92<br>`postgres_process_wait_replay_after_completion_links_one_child_to_its_agent` |
| 3. Blocage retiré | Attentes combinées | Le plan ne rejette plus globalement une attente de signal combinée à une intervention humaine ou à une activité Python. Chaque exécution reste soumise aux droits de son acteur. | 40<br>`execution_plan.rs` |
| 3. Blocage retiré | Avertissements de variables | Un chemin long ou plus de 2 Mo de diagnostics ne font plus échouer un brouillon valide. L’analyse peut signaler une couverture partielle. | 67<br>`definition_validation/diagnostics.rs` |
| 3. Blocage retiré | Boucles REST et instances multiples | La condition, le compteur ou la collection de la définition gouverne les occurrences. Le moteur gèle les entrées et conserve une preuve par appel. Les occurrences sont exécutées en série, y compris si le modèle autorise le parallélisme. | 08, 09<br>`repeated_rest_freezes_input_and_uses_the_declared_stop` · `postgres_process_http_launch_rest_sends_once_and_replays_terminal_receipt` |
| 3. Blocage retiré | Calendar et activités | Les tâches d’agent, les interventions humaines et les calculs suivent les autorisations du responsable réel et les capacités du moteur. Les calculs passent par le runner isolé. | 49, 50, 51<br>`scheduled_admission::scheduled_plan` |
| 3. Blocage retiré | Calendar vers n8n | Le rappel peut déposer un démarrage dans la file n8n. La remise revérifie le rappel et le processus autorisés avant le premier envoi. | 48<br>`postgres_services_calendar_coexist_reads` |
| 3. Blocage retiré | Chaînes d’appels, lots et embranchements | Fin des seuils de 32 appels imbriqués, 128 instances et 254 choix. La chaîne réelle de parents, le compteur du modèle et les clés de branche déterminent le parcours. | +<br>`external_admission.rs` · `bpmn_linear_compiler/complex_error.rs` · `execution_plan.rs` |
| 3. Blocage retiré | Clé du demandeur et clé interne | Les préfixes réservés au Lab, à Calendar ou à une reprise et les clés longues sont encodés pour la colonne existante. Une nouvelle soumission identique retrouve la même exécution. | 25, 26<br>`postgres_process_http_launch_executes_frozen_plan_and_replays` |
| 3. Blocage retiré | Consignes HTML des activités | Le texte des consignes et les liens sont transmis sans seuil de 100 000 caractères. Une référence dans la consigne ne vaut jamais permission de lire une ressource. | 118<br>`core/editorial/mod.rs` |
| 3. Blocage retiré | Contexte et fichiers d’une activité | Le parcours courant transporte les fichiers et les phases de code. Une ancienne occurrence conserve ses fichiers et ses résultats si sa position est vérifiable. Les états historiques incomplets ne sont pas assimilés à une occurrence neuve. | 11<br>`postgres_process_legacy_rest_graph_preserves_fences_and_uncertain_effects` |
| 3. Blocage retiré | Contributions sur dossier réservé | La présence de rôles ou d’un ancien format ne bloque plus à elle seule une contribution. Les types compris par le moteur sont acceptés, au-delà de 2 Mo. Le lancement reste subordonné aux entrées effectivement nécessaires et à un plan exécutable. | 45, 46, 47<br>`run_inputs.rs` · `run_inputs/apply.rs` |
| 3. Blocage retiré | Correspondance des messages | Une clé de corrélation ou une opération déclarée ne disqualifie plus la route. Vérification du message effectivement porté, de la référence et du destinataire. | 132, 133<br>`message_flow_requires_exact_qualified_route_and_receiver` |
| 3. Blocage retiré | Débogage et points d’arrêt | La demande de pas n’a plus à recompiler le plan. Les points sont vérifiés dans le graphe figé et ses corps imbriqués. L’état d’attente accepte les commandes, les états terminaux et l’annulation restent irréversibles. | 124, 125, 126<br>`scheduled_control.rs` |
| 3. Blocage retiré | Décisions selon les données de l’exécution | Les comparaisons, combinaisons booléennes et branches multiples utilisent le même évaluateur sans effet de bord que la simulation. Une donnée absente ne sélectionne pas arbitrairement une sortie. | 39<br>`typed_conditions_can_compare_current_values_and_select_multiple_arms` |
| 3. Blocage retiré | Découverte des activités REST | Retrait de l’arrêt de la recherche après cinq secondes. Pendant un transfert, le serveur renouvelle la réservation du seul envoi, y compris si aucun octet ne revient. La perte du serveur reste détectable sans répéter la requête. | 120<br>`rest_activities.rs et rest_activities/dispatch.rs` |
| 3. Blocage retiré | Délais sur le programme et sur ses appels | Suppression des couperets de 4, 60, 960 et 3 600 s. Le renouvellement périodique signale une opération en cours. Les refus temporaires de capacité permettent de réessayer la même demande. Annuler utilise toujours le superviseur d’origine. | +<br>`scheduled_worker/python.rs` |
| 3. Blocage retiré | Demandes humaines et purge | Les instructions SQL ne sont plus interrompues à 5 ou 60 secondes. Les cycles de demandes et de signaux conservent leurs contrôles de fermeture et de reprise, sans échéance d’une minute. | 138, 139<br>`human_requests.rs` · `retention.rs` |
| 3. Blocage retiré | Départ par message ou signal | La charge utile voyage avec son événement. Une association directe peut alimenter les variables. Les branches suivantes sont compilées avec les contrôles d’exécution ordinaires. Un participant explicitement désigné reste lié à la bonne collaboration. | 127, 128, 129, 130, 131<br>`signal_starts::tests et message_flows::tests` |
| 3. Blocage retiré | Durées ISO et délais numériques | Fin des maxima de 120 et 256 caractères, de huit chiffres et d’une année. La conversion utilise les représentations effectives du calendrier et des horodatages. | +<br>`bpmn_legacy_timers.rs` |
| 3. Blocage retiré | Édition, restauration et archivage par MCP | Le contrôle exclusif du propriétaire est remplacé par le droit d’écriture du partage ou la portée d’administration Process de ce compte. La restauration conserve les sources de la révision. Sauvegarder vérifie les cibles appelées, archiver ne les exécute pas. Une modification concurrente attend le verrou puis relit la révision. | 84, 85, 86, 87<br>`mcp/change/definitions.rs, definition_validation/calls.rs` |
| 3. Blocage retiré | Enregistrement de nœuds reconnus | Suppression de la seconde liste qui écartait des nœuds pourtant compris par le compilateur. Les activités que le moteur ne sait pas exécuter ne sont pas déclarées réussies. | 60<br>`definition_validation.rs` · `bpmn_linear_compiler/validation/authoring.rs` |
| 3. Blocage retiré | Entrées et sorties REST structurées | Suppression des maxima de 512 variables, 128 sorties, 1 024 octets et 32 attributs. Les projections résolvent aussi les index de listes, objets et formules avec les types déclarés. Le contrôle 512 doublonnait un ancien seuil commun plus bas. | 02, 03, 04, 05, 06, 10, 38<br>`rest_mappings_accept_large_structured_values_and_full_expressions` |
| 3. Blocage retiré | Exécution imbriquée et questions | La référence exacte au Work, au nœud, à la tentative et à son agent est conservée. Le chemin imbriqué et une quatrième tentative ne rendent plus une question inadmissible. | 108, 110<br>`mcp/activity.rs` |
| 3. Blocage retiré | Exports et mémoire des processus | Suppression de la coupure de l’export à 64 Kio ou dix niveaux, des 12 000 caractères et de l’éviction après vingt succès pour la projection privée. Les secrets sont toujours masqués. | +<br>`diagnostic_export_redacts_at_any_depth_without_cutting_utf8` |
| 3. Blocage retiré | Fichiers du programme isolé | Le programme reçoit les références locales du lancement et les variables ressources. Les sorties autorisées alimentent les opérations suivantes. L’URI privée d’origine reste dans Galaris. | 55<br>`python_runner.rs, scheduled_worker/python.rs` |
| 3. Blocage retiré | Fichiers et documents dans les variables du plan | Un document ou fichier peut avoir une valeur par défaut, être lu, produit et remplacé. L’autorité est vérifiée à la résolution de la référence et à la publication. Seule la sélection explicite du demandeur permet une copie depuis son fournisseur. Une nouvelle valeur est reconnue par le reçu du dernier rédacteur. | 41, 42, 43, 44, 109<br>`run_inputs/tests.rs, execution_plan.rs, mcp/activity.rs, scheduled_worker.rs` |
| 3. Blocage retiré | Fichiers fournis au lancement et à la reprise | Le serveur accepte les références avec leur description et leur rôle. Avant la première étape il copie chaque pièce dans un fichier distinct du run, en flux, avec contrôle du propriétaire et du quota existant. Un retrait de droit empêche la copie. Le rejeu par clé retrouve la même exécution. | 18, 91, 102<br>`postgres_process_lab_replay_and_visibility_follow_live_grants` |
| 3. Blocage retiré | Historique, provenance et taille des résultats | Les listes et les preuves ne s’arrêtent plus après 20, 25, 50, 100 ou 501 entrées. Taille des noms, des URI et des métadonnées de provenance libérée. Les éléments sensibles restent soumis aux droits actuels. | +<br>`postgres_process_run_detail_applies_live_scope_and_never_exposes_execution_secrets` |
| 3. Blocage retiré | Imbrication des conversations BPMN et parenthèses des expressions | Suppression des niveaux 128 et 32. Le parcours et la sérialisation des sous-conversations utilisent une pile explicite, et les opérandes sont lus en boucle. | +<br>`collaborations.rs, bpmn_linear_compiler.rs` |
| 3. Blocage retiré | Lancement MCP sur une définition partagée | La visibilité effective permet de lancer une définition partagée. Les appels personnels peuvent utiliser le même moteur de calcul, les demandes humaines, les décisions LLM et les attentes qu’en HTTP. Aucune délégation implicite des pouvoirs du propriétaire. | 95, 96, 97, 98, 99<br>`mcp/change/start.rs` · `native_launch/access.rs` |
| 3. Blocage retiré | Lecture et remise des fichiers | Retrait des refus à 1 Mio sur les pièces jointes et 512 Mio lors de la sélection, de la préparation du transfert et du téléchargement. L’agent et les droits réellement liés à la pièce restent vérifiés. | +<br>`postgres_process_directory_attachments_page_verify_bytes_and_recheck_grants` · `postgres_process_external_resource_metadata_rechecks_agent_access` |
| 3. Blocage retiré | Lecture XML, schéma et taille du graphe | Retrait des plafonds à 12 niveaux, 5 s, 128 Mio de mémoire, 32 imports, 18 Mo cumulés, 2 Mo de XML ou de JSON, 1 024 nœuds et 2 048 flux. Le nettoyage de l’arbre est itératif. Le validateur travaille sans accès réseau et attend une place au lieu de rejeter la requête. | 61, 62, 63, 64, 65, 66<br>`collaborations/schema.rs` · `bpmn_linear_compiler.rs` |
| 3. Blocage retiré | Lectures et modifications MCP | Requêtes de consultation sans plafond de 500, sortie sans rejet à 900 000 ou 1 000 000 octets, retrait du seuil de 524 288 octets sur la définition. La pagination reste utilisable. | 82, 83, 88, 89, 90, 117<br>`mcp/change` |
| 3. Blocage retiré | Minuterie de bord et chemins de sortie | Accepte les sorties directes, les jonctions et branches multiples, les débuts et fins internes explicites et les indications graphiques sans incidence. Le chemin spécialisé exécute les sous-processus de temporisation. Il ne simule pas de tâches absentes du moteur. | 68<br>`bpmn_linear_compiler/timer_cycle.rs` |
| 3. Blocage retiré | Modifications concurrentes et changements de page | Les modifications MCP attendent la libération de la ligne. Le déplacement d’une demande humaine entre deux pages n’annule plus une réponse valable. Le destinataire, le contenu et l’état de sa demande restent contrôlés. | +<br>`mcp/pending.rs` · `mcp/change` |
| 3. Blocage retiré | Observation de plusieurs exécutions | Suppression de la seconde échéance qui interrompait l’ensemble des observations, y compris les résultats déjà terminés. | + |
| 3. Blocage retiré | Options d’une tâche et rôle de décision | La tâche utilise la consigne et l’acteur déclaré sans rejeter les options descriptives supplémentaires. Un rôle de présentation ne change pas les identifiants du modèle. | 32, 34 |
| 3. Blocage retiré | Paquets XML et sélection du Process | Le validateur, l’éditeur et la simulation utilisent les documents fournis, avec résolution locale des références. L’attribut de sélection est conservé dans le XML, y compris si le processus demandé n’est pas le premier. Une cible absente ou ambiguë reste une erreur précise. | 56, 57, 58<br>`definition_validation.rs` · `collaborations/schema.rs` · `simulation/profile.rs` |
| 3. Blocage retiré | Participant au lancement HTTP | Le serveur résout la référence du participant dans le paquet XML autorisé. Il refuse toujours une référence ambiguë ou liée à un autre processus. | 19<br>`postgres_process_http_launch_executes_frozen_plan_and_replays` |
| 3. Blocage retiré | Plusieurs points de départ | Sélection par identifiant et parcours des branches atteignables avec le suffixe commun. Sans identifiant, l’unique entrée manuelle est utilisable. On ne choisit pas entre deux départs ambigus. | 30<br>`signal_starts::tests` |
| 3. Blocage retiré | Préparation et contributions | Suppression des plafonds à 80 entrées, 120 000 octets de consigne, 200 noms de sorties, 65 536 octets d’arguments, 12 caractères de référence et 12 000 caractères de réponse. | 113, 114, 115<br>`mcp/preparation.rs` · `mcp/reply.rs` |
| 3. Blocage retiré | Préparation et traitement du résultat REST | Les expressions de mapping, le prétraitement et le post-traitement passent par le parcours ordinaire. Chaque phase de code utilise une identité distincte dans le moteur isolé et ne reçoit aucun droit d’appel implicite. | 07, 37<br>`port_scripts_are_isolated_and_outputs_stay_within_the_selected_variables` |
| 3. Blocage retiré | Provenance | Suppression du plafond de 16 références, de l’échéance de 2 s par vérification, du refus des noms longs et de la pagination plafonnée à 500. Un refus de lecture masque toujours la source. | +<br>`provenance.rs` |
| 3. Blocage retiré | Questions successives d’une même activité | Une réponse acquise reste consultable. Une autre question ouvre une nouvelle interaction sur le même Work avec le budget d’origine. La question en attente et les reçus rejoués conservent leur identité. | 111<br>`postgres_process_work_admission_keeps_one_assigned_activity` |
| 3. Blocage retiré | Recherche et pagination | Fin des rejets après 500 éléments, des tailles de page prédéfinies et des plafonds sur la recherche, la taille des noms de variables et des URI. Les contrôles de page positive et d’accès sont conservés. | + |
| 3. Blocage retiré | Redémarrage et continuation | Les entrées déclarées de l’interface et la présence d’une reprise antérieure sont prises en compte. Suppression du refus à 5 000 000 octets. On conserve les reçus déjà validés et on ne rejoue pas un effet dont l’issue est inconnue. | 134, 135, 137<br>`scheduled_run_router::retry` |
| 3. Blocage retiré | Réponse partielle sur un ancien dossier | Le marqueur partial suffit pour conserver des valeurs déjà renseignées. Les décisions réservées aux boutons de la personne restent sous son contrôle, y compris lorsque l’interaction est relue. | 116<br>`mcp/reply.rs` |
| 3. Blocage retiré | Reprise à partir d’une activité en échec | Sur un chemin linéaire vérifié, le point de reprise peut être une étape de code ou un appel REST refusé. La révision, le préfixe et les résultats connus restent nécessaires pour éviter de répéter un effet. | 136<br>`retry_checkpoint_requires_receipts_and_unmodified_prefix` |
| 3. Blocage retiré | Reprise et origine | Le serveur reprend les reçus de départ et la sélection du participant. Il retrouve le processus appelé par son identité XML, sans remplacer le résultat du parent. Sur MCP, les droits actuels et la fin effective de l’exécution remplacent les restrictions sur le canal d’origine. Les compensations restent pilotées par l’appelant. | 104, 105, 106, 107<br>`postgres_process_internal_retry_replays_command_and_refreshes_internal_defaults` |
| 3. Blocage retiré | Ressources externes | Une ressource doit être lisible dans le périmètre du lancement. Un fichier d’un autre fournisseur peut obtenir un lien de téléchargement temporaire. Contrôle du rôle lors de la lecture et séparation des métadonnées publiques et de l’URI privée. | 119<br>`postgres_process_external_admission_serializes_replays_before_dispatch` |
| 3. Blocage retiré | REST après une décision, une minuterie ou une tâche | Le moteur ordinaire prend aussi les activités REST et les affectations d’agent. Les séquences simples gardent la préparation immédiate du premier appel. Le compte exact et ses droits sont vérifiés de nouveau avant chaque envoi. | 16, 17, 35, 36<br>`postgres_process_work_admission_keeps_one_assigned_activity` · `postgres_process_http_launch_rest_sends_once_and_replays_terminal_receipt` |
| 3. Blocage retiré | Rôles, agent de repli et reprise | Le rôle déclaré peut désigner un autre agent autorisé ou une personne joignable. L’agent global sert de repli. La préparation, l’exécution et la reprise conservent les affectations. Le serveur vérifie les droits du demandeur et de chaque exécutant avant de créer le Work. | 20, 21, 22, 27, 31, 59, 93, 103, 112<br>`native_launch.rs` · `execution_plan.rs` · `mcp/activity.rs` |
| 3. Blocage retiré | Services du programme isolé | La restriction à une opération puis le refus intégral disparaissent. Les noms sont résolus exactement sur le service autorisé. Chaque appel est lié à une occurrence et aux arguments enregistrés. La reprise conserve les approbations et ne répète pas un envoi incertain. | 52, 53, 54<br>`scheduled_worker/broker.rs, work/inference/process_operation.rs` |
| 3. Blocage retiré | Signaux successifs et attente longue | Les attentes linéaires ne s’arrêtent plus à cinq nœuds, à sept jours ou à une seule déclaration. Le mode non interruptif traite chaque signal depuis le journal, une seule fois, sans recalculer la date d’échéance. | +<br>`signal_chain_keeps_each_declaration_and_long_timer et postgres_process_noninterrupting_signals_preserve_the_original_deadline` |
| 3. Blocage retiré | Simulation, appels et expressions | Retrait des seuils de 500 étapes ou définitions, 32 appels imbriqués, 16 Mio de trace, 8 Mio pour les valeurs, 48 ou 64 niveaux, 512 éléments de syntaxe, 10 000 caractères, 4 300 chiffres et 32 768 bits. Les conteneurs de l’expression réutilisent les valeurs déjà lues. | 01, 72, 73, 74<br>`simulation/engine.rs` · `simulation/expressions` |
| 3. Blocage retiré | Taille des requêtes et des résultats REST | L’entrée enregistrée n’est plus transformée en null au-delà de 2 000 000 octets. Suppression du budget de 18 000 000 octets à la préparation et des plafonds à l’intégration. Les données restent soumises aux véritables types des ports. | 81<br>`postgres_process_http_launch_rest_sends_once_and_replays_terminal_receipt` |
| 3. Blocage retiré | Taille et types des graphes enregistrés | Suppression du plafond de 500 nœuds. Les ports déclarés, les rôles et les types du codec peuvent être relus avec les valeurs de l’exécution initiale. | 12, 13, 14, 15<br>`legacy_graph/profile.rs` · `legacy_graph/lock.sql` |
| 3. Blocage retiré | Valeurs typées et valeurs par défaut | Suppression des maxima de 500 déclarations, 20 000 valeurs, profondeur 32 et 500 000 ou 2 000 000 octets, ainsi que du rejet systématique des entiers dès 2^53. Le format, le type, les champs obligatoires et les valeurs nulles restent contrôlés. | 75<br>`bpmn_legacy_variables.rs` · `bpmn_linear_compiler/call_profile/variables.rs` |
| 3. Blocage retiré | Volume et calendrier des cycles | Retrait des 128 éléments, 64 nœuds, 64 répétitions, 256 arrivées, 512 sorties et du compteur à 4 096. Les échéances sont calculées à la demande à partir de la date de départ, avec périodes ISO, dates et répétition ouverte jusqu’à la fin du sous-processus. | 69, 70, 71<br>`cycles_scale_without_expansion_and_reject_stranded_arrivals` |
| Notes hors limites | Clé MCP facultative | Le point d’entrée commun affectait déjà la clé stable de l’opération si elle était absente. La protection des relances identiques reste nécessaire. | 94<br>`services/service_change.rs` |
| Notes hors limites | États que le moteur ne sait pas reconstruire | La reprise d’un ancien graphe interrompu sans preuve du chemin actif, des portées internes incomplètes ou un outil sans moteur d’exécution restent des incompatibilités fonctionnelles. Le traitement ne se déclare jamais réussi en ignorant ces étapes. | + |
| Notes hors limites | Objet de l’accord | Une définition différente pourrait exécuter des actions jamais approuvées. Le contrôle lie l’accord à la définition proposée et protège les effets. | 100 |

</details>

<a id="app-project"></a>

### `app.project` · Projets et tâches

Déclaré · 4 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Libellés et valeurs enregistrées | Les colonnes PostgreSQL limitent notamment le titre de tâche à 400 caractères, le libellé à 150 et le code de statut à 60. Les contraintes imposent une durée positive et une progression de 0 à 100. | +<br>`models.rs` · `inputs.json` |
| 2. Réglage existant | Quota des pièces | Conserver MEMORY_RESOURCE_MAX_BYTES sur chaque ressource, vérifié pendant le transfert puis à la validation. Le cumul de plusieurs pièces valides ne fait plus échouer le lot. | +<br>`attachments.rs` · `postgres_project_tasks` |
| 3. Blocage retiré | Événement des outils publics | Générer un UUID si event_id manque. Un identifiant fourni reste vérifié et permet de rejouer le même appel sans doubler son effet. Les appels gérés gardent l’identité d’opération. | 01<br>`mcp.rs` · `app/mcp/tests.rs` · `postgres_project_tasks` |
| 3. Blocage retiré | Pièces jointes, commentaires et listes | Retirer la limite de 2 Mio sur la commande, les plafonds de 20 fichiers, 100 liens, 4 096 caractères par URI, 2 000 000 caractères de texte, 262 144 octets d’icône et 500 résultats. Restituer tous les liens et titres accessibles dans le contexte. | +<br>`attachments.rs` · `write.rs` · `inputs.json` · `tests.rs` |
| 3. Blocage retiré | Tâches avec plusieurs sujets existants | Accepter un nouveau sujet sur une tâche historique déjà liée à plusieurs sujets. Ne supprimer aucun lien sans désignation explicite dans ce cas. Le couple tâche et sujet reste unique. | 03<br>`write.rs` · `postgres_project_tasks` |
| Notes hors limites | Réutilisation des observations | Vérifier les droits actuels sur les projets, tâches, pièces, sujets et travaux évite qu’un ancien résultat divulgue une ressource après révocation. | 04<br>`observations.rs` · `postgres_project_tasks` |
| Notes hors limites | Sélection d’un sujet unique | Quand la tâche a un seul sujet actif, le sélecteur le remplace comme le prévoit l’interface actuelle. Cette différence avec la façade Python ne refuse aucune action. | 02<br>`write.rs` · `docs/fr/user/project.md` · `postgres_project_tasks` |

</details>

<a id="app-services"></a>

### `app.services` · Services, autorisations, REST et MCP externe

Déclaré · 82 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Arguments d’un outil tiers | Le contrat déclaré par l’outil impose les arguments requis et leur type. Seul le schéma effectivement retenu s’applique à l’appel. | 36 |
| 1. Contrainte démontrée | Boucles et réservations irréalisables | Une répétition de curseur signifie que la suite ne progresse plus. Une taille décodée incompatible avec la mémoire adressable ne peut pas être allouée. | + |
| 1. Contrainte démontrée | Identifiant d’autorisation | La colonne capability_name de la demande contient 2 000 caractères. Les valeurs persistées dans la politique ont leurs propres colonnes de 50 et 255 caractères. | 55 |
| 1. Contrainte démontrée | Identifiant JSON-RPC | La représentation JSON de ce relais doit conserver la valeur entière sans arrondi. Les identifiants chaîne restent pris en charge. | 65 |
| 1. Contrainte démontrée | Négociation MCP | Le client ne peut pas déclarer la prise en charge d’une version dont il ne sait pas traiter le contrat. Il vérifie la version convenue. | 16 |
| 2. Réglage existant | REST et recherche | Le Service conserve timeout et max_response_bytes, dont les valeurs par défaut de 60 s et 2 Mio. La recherche respecte SEARCH_TIMEOUT. | + |
| 3. Blocage retiré | Actualisation après approbation et icônes | Plus de délai global de 20 s à l’actualisation, de limite de 128 Kio, de largeur imposée ou de maximum local d’images par icône. | + |
| 3. Blocage retiré | Administration déléguée | Valeurs par défaut non sensibles, renommage malgré un catalogue, suppression des états de fonction en cascade et attente réelle du verrou. Fin du maximum de 100 paramètres globaux. Les liens actifs, secrets et changements vides restent contrôlés. | 41, 45, 46, 47, 51 |
| 3. Blocage retiré | Aperçu de Service MCP | Plus de 100 paramètres ou en-têtes, pas de coupe arbitraire du résultat ni de délai de requête propre au diagnostic. | 71, 72 |
| 3. Blocage retiré | Capture Desktop | Retrait des limites de poids et de dimensions supplémentaires. Le JPEG doit rester lisible et correspondre à la session. | 67, 68 |
| 3. Blocage retiré | Contenus MCP mixtes | Conserver les blocs publics compatibles, dont les médias, les ressources et le texte. Les métadonnées privées ne sont pas publiées. | 34, 35<br>`mixed_prompt_returns_public_blocks_and_keeps_unfamiliar_metadata_private` |
| 3. Blocage retiré | Corps et aperçus d’approbation | Suppression des maxima de taille d’arguments, de preuve et d’enveloppe et des coupes arbitraires de champs. Les secrets restent masqués. | 38, 53, 54, 57, 58 |
| 3. Blocage retiré | Demandes en attente et annuaire | Plus de veto à 50 demandes par agent ou 200 par approbateur. Retrait des plafonds des pages et des filtres. Les opérations simultanées restent distinctes et un même effet ne peut pas être exécuté deux fois. | +<br>`postgres_team_list_serializes_approvals_without_rejecting_the_201st_request` |
| 3. Blocage retiré | Envois REST dans Deep | Retour des corps binaires, des formulaires à valeurs répétées et des fichiers multipart. Lecture en flux des fichiers immuables que le partage de fichiers autorise à lire et transmettre. Le compte, les métadonnées et les empreintes des contenus sont liés à la demande. Les fournisseurs sans export dans ce contexte restent indisponibles. | 03, 04<br>`postgres_claude_deep_native_rest_uploads_bind_files_and_account` |
| 3. Blocage retiré | Identités des membres et description des équipes | Retrait des coupes à 700 caractères pour les noms, à 300 pour le code et la fonction et à 1 000 pour la description. Le masquage des secrets et les contrôles d’appartenance et de révocation continuent de s’appliquer. | +<br>`team_directory.rs` · `team_directory/members.rs` · `postgres_team_members_filters_current_members_and_excludes_private_account_data` |
| 3. Blocage retiré | Import YAML et catalogue | Suppression des seuils de 512 Kio, 65 536 événements, longueurs, nombre de préréglages et délais HTTP. Chaque Service correspond toujours à un document compréhensible par le lecteur. | 52, 75, 76 |
| 3. Blocage retiré | Montage et découverte MCP | Fin du maximum de 16 comptes, de la coupe des politiques à 1 024, des durées fixes, des 8 ou 10 pages et des plafonds d’enveloppe, de catalogue, d’événement et d’adresse. Les pages sont conservées si le serveur répète un curseur. L’origine et les informations d’authentification restent vérifiées. | 08, 10, 11, 12, 13, 14, 15, 17, 18, 19, 24, 25 |
| 3. Blocage retiré | Outils, prompts et schémas MCP | Retrait des seuils de noms, descriptions et schémas. Noms Unicode, objets implicites, références locales et motifs admis. Résolution de schémas externes et adresses privées non autorisées restent exclues. | 26, 27, 28, 29, 30, 31, 37, 70 |
| 3. Blocage retiré | Racine et chemins REST | Le chemin est facultatif. Plus de seuil à 8 192 octets, huit décodages ou rejet des octets échappés hors UTF-8. L’adresse émise reste dans la base du Service et les chemins de sortie sont refusés. | 02, 06<br>`services_rest_rejects_non_relative_targets_and_transport_overrides` |
| 3. Blocage retiré | Recherche web | L’adresse suit Compose, y compris quand APP_NAME est vide. Fin du plafond de réponse local. Le nom reste une composante d’hôte, jamais une URL complète. | 59, 60 |
| 3. Blocage retiré | Relais Desktop | Retrait des maxima de messages, de travaux et de sessions ainsi que des délais de premier message, d’écriture et d’exécution. Le bail est renouvelé pour un travail vivant. Le relais suit la durée de l’appel. Le SDK conserve son propre comportement. | 62, 63, 64<br>`postgres_services_desktop_mcp_retries_and_independent_credentials` |
| 3. Blocage retiré | Ressources MCP | Les paramètres simples peuvent être répétés ou entourés de texte fixe. Un bloc inexploitable ou destiné à une autre URI ne supprime plus les blocs valides. Une correspondance ambiguë ne confère aucun droit. | 32, 33<br>`template_variables_keep_static_parts_and_repeated_values` |
| 3. Blocage retiré | Schémas et protocoles de la demande | Les champs supplémentaires, les définitions de plusieurs protocoles et les schémas de plus de 16 Kio peuvent figurer dans l’empreinte d’approbation. Les portées restent typées. | 77, 78, 79, 80, 81 |
| 3. Blocage retiré | Sélection d’un compte REST ou MCP | Deep accepte account_email et identifie une seule connexion active, y compris si plusieurs comptes sont configurés. Le code de Service, la politique, le compte approuvé et sa disponibilité sont contrôlés. Les appels sans sélecteur ne choisissent jamais arbitrairement un compte. | 01, 09<br>`postgres_claude_deep_native_connected_scope` |
| 3. Blocage retiré | Sessions et rappels | Retrait des limites supplémentaires de 300 caractères et de 1 Mio sur les actions. Une session, un rappel ou un nom doivent identifier l’opération sans ambiguïté. | + |
| 3. Blocage retiré | Verrous d’approbation | Le verrou n’échoue plus au bout de trois secondes. Les erreurs transactionnelles et les changements de droits sont conservés. | 82 |
| Notes hors limites | Autorité du compte | Préserver le destinataire des identifiants, les en-têtes réservés et l’identité de l’unique authentification utilisée. | 20, 21, 22, 23 |
| Notes hors limites | En-têtes REST | Faux positif de la première lecture. try_insert retourne une valeur remplacée. Le test établit que l’en-tête du compte l’emporte déjà sur celui de la requête. | 05<br>`services_rest_account_headers_override_the_request_and_redact_echoes` |
| Notes hors limites | Périmètre des actions déléguées | Les droits sur une définition simple, un protocole, une cible ou un secret restent distincts. Un droit d’édition limité ne permet pas de remplacer les protocoles, URL de confiance ou identifiants du compte. | 39, 40, 42, 43, 44, 48, 49, 50, 56 |
| Notes hors limites | Processus local stdio | Ce transport suppose d’exécuter une commande locale. Le serveur ne donne pas cette autorité aux définitions externes. | 07 |
| Notes hors limites | Session, doublons et diagnostic | Conserver l’identité de l’appareil, la session de capture, la distinction des outils homonymes, le consentement OAuth et la destination réseau admise. | 61, 66, 69, 73, 74 |

</details>

<a id="app-share"></a>

### `app.share` · Partage

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. Les droits de gestion, révision, doublons, destinataire inconnu et cohérence des groupes correspondent aux refus déjà présents. Les contrôles propres aux ressources figurent dans leurs domaines.

<a id="app-signals"></a>

### `app.signals` · Réveil des traitements en arrière-plan

Transversal · 2 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Réveil des consommateurs | Retirer l’attente systématique de 100 ms. Le canal watch regroupe déjà les salves. Une nouvelle notification peut être traitée immédiatement, sauf échéance explicite du consommateur. | 01<br>`app/signals.rs` · `clock_coalesces_bursts_without_delaying_the_next_notice` |
| Notes hors limites | Rattrapage des notifications absentes | Les passages de secours à 30 et 300 secondes relancent la découverte pour les anciens producteurs sans notification. Ils ne coupent aucun travail et un événement peut réveiller le consommateur avant le passage prévu. | 02<br>`app/signals.rs` · `décision 0348` · `postgres_queue_commits_wake_all_consumers_and_rollback_stays_idle` |

</details>

<a id="app-skill"></a>

### `app.skill` · Compétences

Déclaré · 24 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Capacité physique et taille déclarée dans le ZIP | L’extraction en mémoire de toutes les entrées ne peut dépasser l’espace adressable ou la mémoire totale du processus. Une taille différente de celle annoncée signale une entrée corrompue. | +<br>`app/skill/archives.rs, core::allocation_capacity` |
| 1. Contrainte démontrée | Méthodes de décompression et entrées particulières | Le lecteur zip 9.10.0 compilé avec deflate-flate2-zlib-rs ne décode ici que Stored et Deflate. Sans clé il ne peut pas déchiffrer. Les répertoires sont reconnus par leur nom ou leur attribut. Les liens et fichiers spéciaux sortent du contrat de stockage ordinaire. | 08, 09<br>`back/Cargo.toml, app/skill/archives.rs` |
| 1. Contrainte démontrée | Stockage des identifiants et des preuves | Le schéma skills stocke 100 caractères pour le code et 255 pour le libellé. skill_learning_evidences impose la confiance entre 0 et 1 et une preuve unique par compétence et empreinte. | +<br>`app/skill/models.rs` |
| 2. Réglage existant | SKILL_LEARNING_MIN_EVIDENCE, SKILL_LEARNING_ACTIVATION_SCORE et SKILL_LEARNING_MAX_ACTIVE | Seuils existants d’activation et de nombre de compétences personnelles actives conservés avec les valeurs choisies. | +<br>`core/params/catalogue.json` |
| 3. Blocage retiré | Catalogue temporairement occupé | Les accès attendent la libération du verrou PostgreSQL. Un catalogue occupé ne signifie plus que les compétences ont disparu ou que l’accès est refusé. | 22<br>`postgres_agent_assignments_keep_override_and_roll_back_with_creation` |
| 3. Blocage retiré | Champs supplémentaires et fichiers en double | Les champs sans effet sont ignorés et les copies identiques fusionnées. Deux contenus différents pour le même emplacement ne sont pas écrasés silencieusement. | 05, 07<br>`postgres_skill_shared_archive_and_lifecycle_enforce_privileges_and_keep_identity` |
| 3. Blocage retiré | Chemins relatifs et identifiants de propriétaire | Fin des plafonds de 1 024 et 255 octets, de la liste de caractères et du rejet des noms cachés. Normalisation des points et séparateurs. Les zéros initiaux ne changent pas le propriétaire contrôlé. | 10, 12, 13, 14<br>`auxiliary_files_allow_unicode_and_dotfiles_within_one_authorized_package` |
| 3. Blocage retiré | Création et révision pendant le bilan | Rétablissement de CREATE et REVISE pour les paquets personnels autorisés. Les fichiers annexes sont conservés. Une révision dépassée laisse le travail humain intact et renvoie zéro modification. | 17, 18<br>`postgres_work_weekly_review_uses_the_bound_occurrence` |
| 3. Blocage retiré | En-têtes et options de chargement | Décodage des champs YAML au-delà de 64 Kio, 8 192 événements et 4 096 octets pour la politique. Les erreurs de syntaxe du lecteur restent explicites. | 01, 02<br>`long_flat_metadata_and_runtime_preserve_the_policy_and_body` |
| 3. Blocage retiré | Génération depuis un Service | L’objectif enrichi accepte plus de 100 000 caractères. La génération laisse en place un paquet du même nom déjà présent. | 15 |
| 3. Blocage retiré | Installation et réouverture de grands paquets | Retrait des plafonds du formulaire, du ZIP, du taux de compression, du nombre de fichiers, des répertoires, des octets cumulés et des quotas du propriétaire. La lecture ne coupe plus les textes à 10 Mio. | 03, 04, 06<br>`identical_copies_and_large_compressible_files_survive_import` |
| 3. Blocage retiré | Pages d’administration et sommaires des fichiers | Retrait du plafond de page à 500 et de la coupure de la liste des titres à 2 048 octets. Les lots SQL internes avancent jusqu’à la fin de la page demandée. | + |
| 3. Blocage retiré | Preuves et champs de la proposition | Plusieurs observations du même travail sont recevables avec une preuve pertinente. Pas de vote en double, ni de blocage sur un champ sans effet ou sur un ancien numéro de révision pour un simple vote. Les motifs longs restent lisibles et les identifiants privés sont masqués. | 19, 20, 21, 24 |
| 3. Blocage retiré | Reprise d’une écriture déjà prouvée | Le reçu scellé et les droits en vigueur déterminent la reprise. Une édition ultérieure du fichier ou une nouvelle preuve ne relance ni n’invalide l’écriture réussie. | 16, 23<br>`postgres_skill_service_package_create_is_exclusive_and_replay_rechecks_delegation` |
| Notes hors limites | Périmètre du paquet | Le descripteur Linux conserve le cloisonnement des montages, liens, ressources externes et traversées. Les mutations annexes ne peuvent pas réécrire SKILL.md. | 11 |

</details>

<a id="app-topic"></a>

### `app.topic` · Sujets et classement

Déclaré · 6 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Titre et texte PostgreSQL | Le titre normalisé doit tenir dans topics.title varchar(500). Les colonnes texte et jsonb de PostgreSQL ne peuvent pas stocker de caractère nul littéral. | +<br>`models.rs` · `edit.rs` |
| 3. Blocage retiré | Brouillons générés | Masquer les identifiants sensibles détectés dans les propositions d’outils et les projections générées, puis traiter le reste du brouillon. Une saisie directe ne subit aucune modification silencieuse de secret. | 06<br>`edit.rs` · `extended_topic_metadata_preserves_text_but_never_plain_credentials` |
| 3. Blocage retiré | Recherches et pagination | Accepter les recherches au-delà de 500 caractères et les pages de plus de 500 résultats en HTTP et dans les outils. Les tailles non positives, décalages négatifs et caractères nuls restent invalides. | 01<br>`tools.rs` · `router.rs` · `postgres_topic_reads_are_bounded_by_live_function_policy_and_the_exact_account` |
| 3. Blocage retiré | Sélections, références et contexte | Retirer les plafonds de 500 éléments par scission ou résolution, 5 000 souvenirs et 100 sujets candidats. Conserver le texte des aperçus, les descriptions, les mots-clés et les identifiants de salon. Accepter les mois valides sans zéro initial. Une édition ultérieure ne fait plus échouer le reçu de création du même sujet. | +<br>`change.rs` · `content.rs` · `read.rs` · `app/memory/topic_projection.rs` · `tools/tests.rs` |
| Notes hors limites | Accès aux résultats réutilisés | Revérifier les droits sur les sujets, documents et jeux de données avant de restituer un reçu évite une divulgation après retrait des droits. | 02, 03<br>`tools.rs` · `postgres_topic_reads_are_bounded_by_live_function_policy_and_the_exact_account` |
| Notes hors limites | Confidentialité des saisies | Le contrôle des secrets sur les écritures directes et le refus des clés privées que le masquage ne sait pas isoler empêchent de les exposer dans la projection publique. | +<br>`edit.rs` · `core/editorial/credentials.rs` |
| Notes hors limites | Périmètre du transfert approuvé | L’empreinte lie l’accord à la sélection. Le nombre de lignes réellement transférées garantit que chaque élément appartient encore au périmètre autorisé. Un écart ferait publier une mutation partielle. | 04, 05<br>`change.rs` · `postgres_topic_reads_are_bounded_by_live_function_policy_and_the_exact_account` |

</details>

<a id="app-voice"></a>

### `app.voice` · Voix et appels

Déclaré · 33 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Identifiants de salle et de membres | messenger_rooms.external_id et messenger_users.external_id sont des varchar(512). La vérification porte sur les caractères réellement stockés, préfixe compris. Le libellé est ajusté au varchar(500). | 17 |
| 2. Réglage existant | VOICE_ENABLED, VOICE_AUTO_ANSWER_ENABLED, voice.auto_answer | Les réglages globaux, le choix du compte et les outils vocaux activés gardent leur portée. | + |
| 3. Blocage retiré | Appel en attente plus de 30 secondes | Le travailleur contrôle l’autorisation réelle avant de composer. L’ancien rejet sur la seule date de création a disparu. | +<br>`listeners/outgoing/tests` · `24 h et deux prises concurrentes` |
| 3. Blocage retiré | Appels sortants | Le traitement ne s’arrête plus à 32 appels. Chaque réservation est suivie jusqu’au départ du travailleur. Un verrou sur la ligne et le passage de DIALING à ACTIVE réservent l’effet à un seul travailleur. | 02 |
| 3. Blocage retiré | Consultation et export | Retrait de la barrière de 1 000 000 octets, des plafonds de page et des longueurs de filtres sans contrainte de stockage. La portée de l’historique reste vérifiée. | 06<br>`postgres_voice_history_http_replays_filtered_transcripts_and_rechecks_scope` |
| 3. Blocage retiré | Jeton de salon Talk | Retrait de la liste de caractères ASCII et de la barre à 255 octets. L’adaptateur encode chaque segment et refuse une substitution de chemin. | 19 |
| 3. Blocage retiré | Négociation, transport et sortie Talk | Suppression des délais de 1 à 6 s sur l’accès, les envois et la fermeture, du plafond de 1 Mio pour la page de connexion et du délai global de 45 s. L’annulation interrompt la négociation. Une activation confirmée est nettoyée. | 24, 25, 26, 27, 31, 32, 33<br>`listeners/talk/ocs/tests` |
| 3. Blocage retiré | Pilote de l’agent | Le transport vocal utilise son propre profil. Les appels ne sont plus exclus par le nom du pilote de texte. Le compte du responsable doit rester actif. | 14<br>`listeners/tests` · `claude_embedded` |
| 3. Blocage retiré | Raccrochage et arrêt | Le serveur donne l’état réel du verrou après validation du raccrochage. Il ne fait plus dépendre la réponse d’une seconde d’attente et ne force plus la sortie du moniteur après 15 s. | +<br>`postgres_voice_hangup_fences_exact_contexts_and_closes_calls_before_owner_ack` |
| 3. Blocage retiré | Réponses d’une session | La 4 097ᵉ réponse distincte est admise. Une réponse déjà terminée ne peut pas rouvrir le micro ou réexécuter un outil. | 01<br>`response_gate` |
| 3. Blocage retiré | Salle Talk sans indicateur hasCall | L’absence de ce champ n’est plus assimilée à un conflit. Un appel effectivement en cours, un autre jeton ou un refus de l’audio restent opposables. | 22 |
| 3. Blocage retiré | Salles Talk, serveurs ICE et candidats | Retrait des seuils de 16 salles, 16 serveurs, 128 candidats et 1 Mio par message. Plusieurs appels indépendants peuvent être servis en parallèle. | 21, 28, 30<br>`listeners/talk` · `17ᵉ salle et 17 serveurs` |
| 3. Blocage retiré | Surveillance des droits et des connexions | Retrait des délais de 5 s, y compris pour acquérir et consulter le verrou PostgreSQL. Une erreur de découverte ne vide plus toute la liste. Une perte réelle d’autorisation ou de propriété reste effective. | 08, 13, 15, 16 |
| Notes hors limites | Événements tardifs ou déjà appliqués | On ignore les doublons, les sorties des réponses interrompues et les appels déjà traités pour empêcher une reprise d’audio ou un deuxième effet. | 03, 04, 05 |
| Notes hors limites | Identité des interlocuteurs et session | La réservation porte sur une salle directe, un compte, un destinataire et une session. Un autre compte, des participants ambigus ou une seconde prise du même appel ne constituent pas une demande autorisée. | 07, 09, 10, 12, 18, 20, 23 |
| Notes hors limites | Permission de téléphoner | CHAT_CALL, la disponibilité du profil et l’accès à la connexion restent nécessaires. | 11 |
| Notes hors limites | Protection du secret de signalisation | Maintien de la vérification d’hôte et de l’absence de rétrogradation du chiffrement. | 29 |

</details>

<a id="app-webhook"></a>

### `app.webhook` · Webhooks génériques

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. Le module n’expose pas de route générique. Le routeur Python disait déjà que le webhook partagé avait été retiré. Les entrées spécifiques sont traitées dans WhatsApp et n8n.

<a id="app-work"></a>

### `app.work` · Travaux, planification et reprise

Déclaré · 88 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Indice d’étape et révision | Les index et le total sont liés comme integer PostgreSQL. Vérifier la représentation avant écriture empêche une conversion signée incorrecte. | + |
| 1. Contrainte démontrée | Libellé persisté | La colonne work.label est un varchar(400). PostgreSQL refuse aussi le caractère nul dans text. La demande complète reste séparée. | 13 |
| 1. Contrainte démontrée | Titre de clôture d’une collection | La colonne work.label est un varchar(400). Borne réservée à cette colonne pour la clôture ordinaire, anticipée ou reconstituée. Conserver le titre complet dans le plan. | +<br>`models.rs` · `native_plan/collection.rs` |
| 2. Réglage existant | WORK_AGENT_MAX_REQUESTS, WORK_AGENT_MAX_TOOL_CALLS, WORK_PLAN_MAX_DEPTH, WORK_PLAN_MAX_LEAVES | Les paramètres d’admission et leurs plages existantes sont conservés. Une correction après une vraie erreur de structure n’autorise pas à rejouer un effet déjà enregistré. | + |
| 3. Blocage retiré | Activité et historique des outils | Conserver les reçus publiables au-delà de 4 exécutions et 40 effets. Lever les coupes à 8 niveaux, 64 clés ou lignes, 256 caractères par clé, 500 caractères par identifiant et 1 000, 4 000 ou 8 000 caractères par contenu. Maintenir le masquage, la confidentialité du journal privé et la déduplication à la reprise. | +<br>`native_read/activity/checkpoints.rs` · `native_read/activity/history.sql` · `native_router/tests/management_reads/admission.rs` |
| 3. Blocage retiré | Annotations | Les données complémentaires inertes ne bloquent plus l’ouverture d’un brouillon ou une reprise. Les champs qui constituent une identité, un reçu, un contrôle, une portée ou un état de service restent réservés au serveur. | 33<br>`native_create.rs` · `native_router/tests/management_reads/admission.rs` |
| 3. Blocage retiré | Appels de dispatch, planification et synthèse | Suppression des budgets supplémentaires de 3, 4 et 2 requêtes, et des 256 jetons de dispatch. Utilisation de l’allocation existante avec conservation des engagements historiques. | + |
| 3. Blocage retiré | Après arrêt, notification et remplacement | Délais fixes de 500 ms et 1, 2, 3 ou 5 s retirés. Réconciliation indépendante du renouvellement des baux et exclusion des modifications concurrentes. | 75, 76, 77, 88 |
| 3. Blocage retiré | Attendre un Process depuis un Work ou une étape de plan | Un processus en attente ne bloque plus le plan à son admission et ne consomme plus un créneau d’inférence. Son reçu est conservé. Le Work reprend son propre tour une fois l’enfant terminé, sans relancer l’effet. | +<br>`postgres_work_http_process_wait_yields_capacity_and_uses_the_same_turn, postgres_work_native_plan_publishes_all_leaves_once_under_its_planning_lease` |
| 3. Blocage retiré | Brouillons et instructions | Objectif facultatif ou effaçable, reprise du libellé et mise à jour des droits dérivés. Texte, Markdown, HTML et références inertes acceptés. Suppression des seuils de 100 000 caractères, 1 000 ressources et 2 000 caractères par URI. Le sujet et les ressources n’excluent plus un lancement. Une référence ne vaut pas accès. | 12, 19, 28, 30, 32<br>`postgres_work_http_run_uses_the_native_worker_and_updates_the_canonical_work` |
| 3. Blocage retiré | Champs fournis à la création | Acceptation de l’effort high, du sujet existant et des valeurs historiques sans effet, y compris les liens nuls et listes vides. Les preuves d’exécution, le coût facturé, les identités et filiations ne sont pas déclaratifs. | 15, 16, 17, 18 |
| 3. Blocage retiré | Création programmée | Une ressemblance avec un secret ne supprime plus le Work de Goal ou de Process. Les étiquettes publiques sont expurgées et la demande privée reste intacte. | 73, 74 |
| 3. Blocage retiré | Diagnostic et progression d’un travail | Conserver tous les outils distincts dans l’ordre du premier appel, au-delà de 128 noms ou 256 caractères, et les champs publics des diagnostics au-delà de 100 à 1 000 caractères. Garder l’objectif du plan au-delà de 4 000 caractères et les décomptes de plus de neuf chiffres. Les permissions, la sélection de la dernière erreur et le masquage des secrets restent appliqués. | +<br>`progress/read/diagnostics.sql` · `progress/read/plan_progress.sql` · `postgres_work_tools_fence_mutations_across_attempts` |
| 3. Blocage retiré | Exécutions simultanées | Suppression de la file limitée à huit exécutions actives et de la valeur implicite d’un seul Work par agent Claude. Les quotas configurés et le verrou anti-doublon restent actifs. | 10 |
| 3. Blocage retiré | Instructions additionnelles | Fin des 99 ajouts, 8 000 caractères par ajout, 100 000 caractères cumulés et 100 lignes au rejeu. Les références déjà autorisées sont conservées et les révisions s’incrémentent sans débordement. | 57, 86, 87 |
| 3. Blocage retiré | Inventaire vérifié | L’URI annoncée identifie la bonne création même si d’autres existent. Gel du contenu courant et de sa révision. Contrôle du compte et de la provenance de l’opération. Suppression de 2 000 000 caractères, 1 000 éléments, 32 entrées et des longueurs fixes de libellé, de clé et de champ. | 69 |
| 3. Blocage retiré | Liens présentés au dispatch | Suppression des coupes à 4 096 octets, 48 mots, 48 caractères de titre, 4 ou 8 lignes SQL, 2 candidats et 512 octets par dossier. Les identifiants exacts restent locaux. Tous les liens explicites autorisés priment sur les suggestions du même type. | 58, 59<br>`dispatch_context_keeps_all_candidates_and_route_independent` |
| 3. Blocage retiré | Migration des anciennes tâches | La migration des tâches en travaux n’impose plus 5 s d’attente pour le verrou en plus du délai de commande DbAdmin. Le verrou global, le contrôle du transfert et la transaction subsistent. | +<br>`dbadmin.rs` · `rename_persisted_domain.sql` |
| 3. Blocage retiré | Mutations externes | Suppression des seuils de 65 536 octets, 128 reçus et 131 072 octets. L’identité de la mutation et sa preuve restent contrôlées. | 53, 54 |
| 3. Blocage retiré | Objectifs et titres de plan | Références de liens et d’images inertes, titre issu de l’objectif si vide. Conservation du titre complet du groupe et de la feuille dans le plan. Seul le libellé de la ligne Work est limité à la capacité SQL. | 66 |
| 3. Blocage retiré | Opérations liées au courrier | Lever le plafond SQL de 500 résultats dans les deux consultations de courrier en conservant la portée du propriétaire et du demandeur. | +<br>`native_read/origins.rs` · `native_router/tests/management_reads/admission.rs` |
| 3. Blocage retiré | Outils, cibles et fichiers des étapes | Les cibles déjà accordées et la production de fichiers sont admises dans les étapes et par élément. Les outils dupliqués sont dédoublés. Une clôture peut être imbriquée. La politique de la feuille est propagée puis vérifiée. Aucune nouvelle capacité de livraison ni aucun droit d’écriture ne vient du plan. | 62, 63, 64, 65, 68 |
| 3. Blocage retiré | Pilotage et sous-arbre | UUID simple admis. Un préfixe d’agent est résolu uniquement s’il est sans ambiguïté dans son périmètre visible. Les 500 éléments et 64 niveaux sont remplacés par la détection des cycles réels. | 48, 49 |
| 3. Blocage retiré | Politique du flux | Les valeurs de délai d’inactivité, de fermeture et de volume ne rendent plus une politique incompatible avec le lancement du texte natif. Un pont qui reçoit réellement ce flux applique toujours sa politique. | 23, 24, 25, 26, 27<br>`transport_policy_does_not_block_a_native_text_launch` |
| 3. Blocage retiré | Position et nombre de collections | Une collection peut suivre une étape, figurer dans un groupe ou précéder une autre collection. Les inventaires et la progression sont enregistrés séparément. Le mode historique des plans déjà publiés reste lisible. | 67<br>`postgres_work_http_plan_inventory_after_a_prefix_and_inside_two_groups` |
| 3. Blocage retiré | Profil et routage | Le brouillon n’attend plus un modèle opérationnel. Normalisation de la casse et des espaces. En automatique high, sans répartiteur, emploi de l’exécuteur high. Le lancement recontrôle le modèle et les droits. PLAN exige un modèle réellement disponible au niveau requis. | 20, 21, 22 |
| 3. Blocage retiré | Publication du plan | Un périmètre avec des ressources admises n’est plus rejeté. Une version de catalogue indiquée par le modèle ne fait plus échouer la publication. Seule la version calculée par le serveur autorise les outils. Les propriétaires et identifiants d’exigences doivent rester cohérents. | 60, 61 |
| 3. Blocage retiré | Questions d’organisation | La clarification reste disponible si le contexte peut recevoir une réponse. Une question localisée est proposée si nécessaire. Suppression des refus de répétition et des seuils de trois questions et 2 000 caractères. | 78, 79, 80, 81<br>`current_and_frozen_dispatcher_contracts_normalize_defaults` |
| 3. Blocage retiré | Reprise de l’exécution | Suppression de l’échec au-delà de 4 000 000 octets de reçus sérialisés. Les preuves et la liaison à la tentative sont conservées. | 09 |
| 3. Blocage retiré | Réveil et reprise du texte | Suppression des 50 autorisations et du million de caractères dans la demande restaurée. L’attente et les contributions doivent toujours correspondre à la tentative. | 70, 71, 72 |
| 3. Blocage retiré | Révision d’un amendement | L’appel peut apporter la révision, ou reprendre celle d’une lecture du tour. La comparaison sous verrou reste obligatoire. Aucune seconde lecture artificielle n’est exigée et une révision explicitement périmée est refusée. | 55 |
| 3. Blocage retiré | Suivi des baux actifs et expirés | Retirer le plafond de 100 tentatives du suivi. Les parents en attente de Process gardent un bail sans occuper de place d’exécution. Ils pouvaient masquer indéfiniment les baux expirés classés après eux. Conserver les vérifications du propriétaire, du jeton et de l’état avant toute reprise. | +<br>`native_text/runtime/active.rs` · `postgres_work_native_recovers_durable_results_and_preserves_cancellation` |
| 3. Blocage retiré | Suivi, lecture et historique | Suppression des coupures de 20 jalons, 20 000 caractères, 500 travaux, des limites d’objectifs, d’observations et des références tronquées. Les clés des jalons, les révisions et le sens des étapes déjà terminées sont conservés. | +<br>`work_tracking_preserves_large_updates_and_opaque_references` |
| 3. Blocage retiré | Synthèse des étapes | Fin des 12 000 caractères à la synthèse, du résumé des motifs à 2 000 caractères et des coupes à 4 000 caractères du résultat et des rapports de fermeture. Les aperçus séparés qui donnent accès à la réponse complète ne remplacent pas le résultat. | + |
| 3. Blocage retiré | Travail délégué | Libellé jusqu’à la capacité réelle de 400 caractères au lieu de 200. Objectif long ou contenant une URI admis. La ressource reste soumise aux droits de l’agent. | 43, 45 |
| 3. Blocage retiré | Volume des plans | Suppression de la limite cumulée de 1 250 étapes, des lots imposés de 5, de la coupe à 4 000 caractères par compte rendu et 12 000 par historique. La taille de vague configurée reste applicable. | + |
| Notes hors limites | Autorité et contrôle d’une délégation | L’admission exige un parent détenant la tentative. Les modes pris en charge exécutent le contrat enfant. Les droits, les pauses de tiers, les verrous et les états terminaux ne peuvent pas être contournés par une commande externe. | 44, 46, 47, 50, 51, 52 |
| Notes hors limites | Bail actif | Le bail renouvelé toutes les fractions de sa durée protège la reprise après disparition d’un travailleur. Les 45 s ne bornent pas la durée d’un Work. | 11 |
| Notes hors limites | Édition, exécution et relance | L’état, les liens actifs, la tentative et le pilote déterminent le chemin de reprise. Ne pas écraser un contexte spécialisé, relancer un effet déjà appliqué ou changer le moteur d’une opération engagée. | 29, 31, 34, 35, 36, 37, 38 |
| Notes hors limites | État et origine | Une admission humaine ne peut fabriquer un état déjà exécuté, s’attribuer l’identité du moteur ou contourner une approbation. Les sept tentatives de forger une filiation ou une portée sont refusées à la création et à la modification. Les champs historiques nuls ne confèrent aucun droit. | 14<br>`native_create.rs` · `native_router/tests/management_reads/admission.rs` |
| Notes hors limites | Modification depuis une conversation | Seul le brouillon de la même conversation peut recevoir cet amendement. L’agent, le demandeur, le sujet, l’état d’exécution et la notification sont vérifiés sous verrou. | 56 |
| Notes hors limites | Réponse et reprise dans Chat | La réponse doit venir de la bonne conversation et du bon interlocuteur. Les autres pauses et la sélection autorisée du moteur restent applicables. | 82, 83, 84, 85 |
| Notes hors limites | Suppression et purge | Un travail en cours, une réponse ou notification en attente et les références encore utilisées par Goal, Process, les tentatives et la comptabilisation ont un propriétaire. L’effacement les rendrait orphelins. Pas de quota temporel ajouté. | 01, 02, 03, 04, 05, 06, 07, 08, 39, 40, 41, 42 |

</details>

<a id="bridge-affine"></a>

### `bridge.affine` · AFFiNE

Transversal · 8 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Réponse de fréquence du serveur | Respecter un Retry-After transmis par le serveur. Retirer le délai inventé en son absence et le plafond de dix minutes sur ce délai. | +<br>`affine/session.rs` · `Grant::limited` |
| 3. Blocage retiré | Base et redirections | Conserver la requête configurée et ignorer le fragment. Accepter les redirections de connexion et lecture du même service, avec conservation de la plage de lecture. Détecter un cycle au lieu de limiter le nombre de sauts. | 03, 04<br>`affine.rs` · `redirects_stay_within_the_account_and_preserve_range_cookie_and_key` |
| 3. Blocage retiré | Cible et longueur du blob | Accepter une adresse complète de blob de la même base ou une clé de plus de 4 096 octets. Encoder les délimiteurs de la clé sans détourner le téléchargement. | 01, 02<br>`affine.rs` · `redirects_stay_within_the_account_and_preserve_range_cookie_and_key` |
| 3. Blocage retiré | Cookies et sessions | Accepter les noms HTTP valides et les domaines parents compatibles. Appliquer le chemin à chaque requête, l’expiration et le transport sécurisé. Garder les cookies chiffrés au-delà de 16 Kio. Les sessions actives ne bloquent plus un autre compte après 128 ouvertures. | 06, 07<br>`affine/session.rs` · `blob_session_respects_cookie_scope_expiry_and_retained_size` |
| 3. Blocage retiré | Création, copie et écriture annoncées | Rétablir l’envoi multipart setBlob via le transport connecté. Utiliser l’espace autorisé et renvoyer la vraie clé sous forme d’URI. L’écriture crée le blob adressé par son contenu et préserve l’original, comme en Python. | 08<br>`affine.rs` · `app/file_share/tools/tests.rs` · `postgres_connected_blob_mutations_use_issued_keys_and_keep_account_checks` |
| 3. Blocage retiré | Durée de téléchargement | Retirer les coupures locales de 10 et 60 secondes. Les erreurs du transport et les refus du serveur restent effectifs. | 05<br>`affine.rs` · `Blobs::new` |
| Notes hors limites | Compte et destination | Aucun identifiant vers une autre origine ou hors de la base configurée. Préserver la version explicitement fournie et l’invalidation sur 401 sans réexécuter la mutation. | +<br>`affine.rs` · `connected/operations.rs` · `tools/change.rs` |

</details>

<a id="bridge-anthropic"></a>

### `bridge.anthropic` · Anthropic API

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. La température plafonnée à 1, l’exclusion de top_p en présence de température et l’omission des paramètres d’échantillonnage selon le raisonnement existaient. Voir LLM pour le protocole natif et Claude Agent pour le pilote CLI.

<a id="bridge-azure-speech"></a>

### `bridge.azure_speech` · Azure Speech

Déclaré · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Prosodie | Les anciennes bornes de vitesse 0,25–4 et de hauteur ±20 demi-tons ne bloquent plus Azure. Le moteur interprète ses propres suggestions SSML. | + |
| 3. Blocage retiré | Région Azure | Retrait des 40 octets et acceptation du tiret dans le composant d’hôte. Un service avec une adresse complète peut fonctionner sans région à substituer. | 01<br>`azure_uses_the_selected_voice_locale_and_escaped_prosody` |

</details>

<a id="bridge-calendar"></a>

### `bridge.calendar` · Passerelle CalDAV, Google et Microsoft

Déclaré · 11 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Boucle de continuation | Une URL ou un jeton de continuation déjà visité dans le même parcours signale un cycle. Le parcours s’arrête sans publier de suppressions à partir d’un instantané incomplet. | +<br>`transport/fixture.rs, transport/fixture/native.rs` |
| 1. Contrainte démontrée | ETag pour les écritures DAV | L’en-tête If-Match requiert une version forte syntaxiquement valide. Un guillemet intérieur rend le validateur ambigu. | 08<br>`RFC 9110 §8.8.3 et §13.1.1` |
| 1. Contrainte démontrée | Stockage de la version distante | La largeur de remote_etag est de 500 caractères. Elle est désormais vérifiée en caractères. Un joker ne protège pas la révision choisie. | 10<br>`app/calendar/models.rs, rest.rs, app/calendar/sync.rs` |
| 3. Blocage retiré | Carnet CardDAV | Fin des 100 000 ressources et de 1 Mio par fiche. La consultation accepte une fiche sans ETag et les entrées répétées. La modification reste conditionnelle. | 11<br>`carddav.rs` |
| 3. Blocage retiré | Découverte, redirections et pages | Fin des 4 étapes de découverte, 5 redirections, 100 pages DAV, 1 000 pages REST et 100 000 objets. Les pages sont parcourues jusqu’au dernier jeton. | +<br>`caldav.rs, transport.rs, rest.rs` |
| 3. Blocage retiré | Encodage DAV | Lecture XML UTF-8 et UTF-16, petit et grand boutisme. Le rejet des déclarations d’entités reste assuré par roxmltree. | 07<br>`caldav.rs` |
| 3. Blocage retiré | Identifiants Google et Microsoft | Suppression du seuil de 2 048 octets. Un segment vide, point ou double point ne représente pas un identifiant adressable par le constructeur d’URL. | 09<br>`rest.rs` |
| 3. Blocage retiré | Pourcentage dans le nom d’une ressource | Un pourcentage littéral encodé est accepté. Le décodage distingue les séparateurs et les segments de remontée, interdits pour ne pas sortir du carnet ou du calendrier autorisé. | 05<br>`caldav.rs` |
| 3. Blocage retiré | Répétition d’une ressource DAV | Une ligne identique ne fait plus échouer une page. Deux versions contradictoires pour le même objet ne peuvent servir de base à une synchronisation avec suppression. | 06<br>`caldav.rs, tests UTF-16` |
| 3. Blocage retiré | Transfert et résolution réseau | Suppression des délais de 10 et 60 secondes et de la barrière de 64 Mio en envoi, réponse et agrégation. Chaque requête suit toujours la politique DNS et HTTPS. | 01, 02, 03<br>`transport.rs, rest.rs` |
| Notes hors limites | Identité du destinataire | L’autorisation, les cookies et les en-têtes propres à une origine ne sont pas transmis à une autre origine non autorisée. | 04<br>`transport.rs` |

</details>

<a id="bridge-cerebras"></a>

### `bridge.cerebras` · Cerebras

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. Les omissions user et logit_bias et la conversion de l’effort par modèle existaient. Règle Rust par préfixe et profil Python externe, sans divergence confirmée sur un modèle commun.

<a id="bridge-claude-agent"></a>

### `bridge.claude_agent` · Pilote Claude intégré

Transversal · 21 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 2. Réglage existant | Budgets de l’exécution | WORK_AGENT_MAX_REQUESTS et WORK_AGENT_MAX_TOOL_CALLS restent pilotés par les limites de l’exécution admise. Le délai des appels LLM reste celui de LLM_CALL_TIMEOUT_MINUTES. | +<br>`app/llm/embedded_limit.rs` · `mod.rs` |
| 3. Blocage retiré | Approbation Deep | Attendre l’écriture réelle de la proposition, la fin du processus ou une annulation, sans échéance de 350 ms. Ne plus attendre 250 ms pour une réponse au CLI retiré après mise en attente confirmée. Garder la preuve exacte de la proposition. | 21<br>`tools.rs` · `session/pending/tests.rs` |
| 3. Blocage retiré | Arrêt et transcription | Ne plus interrompre la vidange du fichier de session après 2 s. Vider la sortie en attendant la fermeture du SDK. S’il ferme le flux sans résultat, remonter cette erreur avec les diagnostics disponibles. | 10<br>`mod.rs` · `process_failure_never_exports_cli_output_or_a_success_result` |
| 3. Blocage retiré | Compteur ajouté par le SDK | Retirer le seuil de 20 chiffres sur l’annotation &lt;total_tokens&gt; sans interprétation numérique. Conserver le format exact du suffixe et la validation du reçu. | +<br>`app/llm/embedded_anthropic/wire.rs` · `wire/console.rs` · `tests.rs` |
| 3. Blocage retiré | Image et interruption | Permettre au pilote de recevoir un signal d’interruption avec une image dans une session sans persistance. Le justificatif actuel lie une seule image à Deep et ne confère ni outil ni accès à une autre session. | 14<br>`mod.rs` · `execution.rs` · `app/llm/embedded_anthropic.rs` |
| 3. Blocage retiré | Initialisation et interruption | Supprimer les 30 s de démarrage, les deux fenêtres de 8 s et les 2 s après fermeture de l’entrée. Lire le résultat tardif, préserver l’annulation et ne déclarer une redirection qu’après confirmation de la bonne session. | 07, 08, 09<br>`mod.rs` · `steering.rs` · `tests/interrupt.rs` |
| 3. Blocage retiré | Instructions et historique | Écrire tout le texte système dans le fichier privé et transmettre l’historique et la demande sans plafond local de 2 Mio. | 01, 02<br>`wire.rs` · `large_prompts_and_open_blocks_preserve_all_content` |
| 3. Blocage retiré | Nom du modèle | Retirer le filtre de caractères du nom transmis au CLI en un argument. Conserver l’autorité locale exacte du serveur, les chemins maîtrisés et le justificatif HTTP signé. | 12<br>`mod.rs` · `rejects_gateway_with_credentials_or_non_loopback_authority` |
| 3. Blocage retiré | Proposition refusée et réponse disponible | Quand le hook de blocage est actif, refuser l’appel local non admis au niveau du hook et du serveur MCP sans rejeter le texte ultérieur. Conserver un résultat terminal réussi malgré le motif intermédiaire tool_use, pause_turn ou max_tokens. Les échecs réels et appels non protégés restent refusés. | 16, 17<br>`wire.rs` · `tools.rs` · `tests.rs` |
| 3. Blocage retiré | Propositions, rappels du SDK et identifiants | Lever les seuils de 64 propositions, 256 rappels, 500 et 200 octets et le filtre ASCII. Corréler l’identifiant exact, les arguments et l’outil entre passerelle, hook, appel et reprise. Refuser les doubles effets. | 05, 06, 15<br>`tools.rs` · `session.rs` · `app/llm/embedded_anthropic/wire.rs` |
| 3. Blocage retiré | Répertoire absent | Créer la racine privée manquante si possible. Continuer d’exiger un dossier du compte de service et d’en exclure les liens symboliques et les accès tiers. | 11<br>`mod.rs` · `missing_private_workspace_can_be_created_but_shared_roots_are_refused` |
| 3. Blocage retiré | Trames et réflexion | Lire chaque trame JSON entière et réunir les blocs sans coupure à 1 Mio. Les deltas déjà transmis ne sont pas conservés en double. Une vraie erreur JSON reste signalée. | 03, 04<br>`wire.rs` · `tests.rs` |
| 3. Blocage retiré | Transcription et reçus | Supprimer le plafond de 4 Mio et de 4 000 caractères par retour. Ignorer les marqueurs de compactage, les branches secondaires et les lignes vides, compléter les UUID locaux manquants sans inventer d’identité de session ou d’appel. Conserver les couples d’outils vérifiables et la séparation des sessions. | 19, 20<br>`session.rs` · `session/pending.rs` |
| Notes hors limites | Identité de continuation | Une reprise exige l’identifiant de la session autorisée. Un autre identifiant ne prouve pas l’accès au dialogue demandé. | 18<br>`mod.rs` |
| Notes hors limites | Portée du lancement | Le contrat Claude transporte une réponse texte. L’origine, l’exécution, le modèle et l’effort sont liés à la tentative ou à la soumission. Les options non véhiculées par ce contrat ne sont pas appliquées silencieusement. | 13<br>`execution.rs` · `mod.rs` |

</details>

<a id="bridge-code-server"></a>

### `bridge.code_server` · Code Server

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. Le module Rust ne porte que la déclaration. L’ouverture, le proxy, la surveillance et le transport sont examinés sous Code et Console. L’ancien adaptateur appelait déjà un courtier distant.

<a id="bridge-cohere"></a>

### `bridge.cohere` · Cohere

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. Filtres sur appels parallèles, usage en flux, utilisateur, biais et probabilités déjà prévus. La prise en charge du raisonnement suit le profil de modèle.

<a id="bridge-deepseek"></a>

### `bridge.deepseek` · DeepSeek

Déclaré · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Choix forcé en Chat Completions | Le protocole Chat Completions de DeepSeek renvoie HTTP 400 si le raisonnement est actif et le choix d’une fonction est obligatoire ou nominatif. Le contrôle est circonscrit à cette combinaison. | +<br>`mod.rs` · `api-docs.deepseek.com/api/create-chat-completion/` |
| 1. Contrainte démontrée | Température de génération | Chat Completions et Responses documentent 0 à 2 et précisent que la température est sans effet pendant le raisonnement. La borne reste appliquée lorsque le champ est transmis. | +<br>`mod.rs` · [Contrat](https://api-docs.deepseek.com/api/create-chat-completion/) · [Contrat](https://api-docs.deepseek.com/guides/responses_api/) |
| 3. Blocage retiré | Outils et raisonnement V4 | La présence d’outils ne suffit plus à bloquer la requête. Le choix automatique reste disponible et le protocole Responses peut demander un résultat structuré obligatoire. | 01<br>`mod.rs` · `deepseek_v4_forced_output_and_thinking_follow_the_selected_endpoint` |

</details>

<a id="bridge-elevenlabs"></a>

### `bridge.elevenlabs` · ElevenLabs

Déclaré · 8 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Inactivité, stabilité et ressemblance | Le service limite à 180 s l’inactivité négociable pour la synthèse. Stabilité et similarité sont normalisées entre 0 et 1 par son contrat. | + |
| 3. Blocage retiré | Blocs audio, JSON et transcriptions | Les blocs PCM dépassant 512 Kio sont transmis par fragments. Le transport et le texte cumulé peuvent dépasser 1 Mio. | 01, 02, 03<br>`realtime/tests` · `636 800 octets de PCM en un bloc et 1 048 577 caractères transcrits` |
| 3. Blocage retiré | Ouverture, écoute et fermeture | Retrait des délais locaux de 2, 10, 15 et 180 secondes. Une fin de synthèse reçue est directement utilisable. | 04, 05 |
| 3. Blocage retiré | Validation spontanée d’un segment | Le texte confirmé par le fournisseur est conservé jusqu’à la fin du tour demandé par le client. Le découpage interne n’interrompt pas la parole. | 06<br>`provider_commit_keeps_a_large_transcript_until_the_manual_end_of_turn` |
| 3. Blocage retiré | Vitesse et style | Les fourchettes locales de 0,7 à 1,2 pour la vitesse et de 0 à 1 pour le style sont retirées. Les valeurs sont transmises au fournisseur. | + |
| Notes hors limites | Chemin de voix et protection des clés | Une voix absente ou un segment de navigation ne désigne pas la voix demandée. La liaison distante reste chiffrée. | 07, 08 |

</details>

<a id="bridge-fireworks"></a>

### `bridge.fireworks` · Fireworks

Déclaré · 0 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Température de génération | Les opérations Chat Completions et Responses documentent la plage de 0 à 2. Les tests vérifient la borne haute sur les deux routes. | +<br>`mod.rs` · [Contrat](https://docs.fireworks.ai/api-reference/post-chatcompletions) · [Contrat](https://docs.fireworks.ai/api-reference/post-responses) |

</details>

<a id="bridge-google"></a>

### `bridge.google` · Google et Gemini

Déclaré · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Alias de modèle de génération | Suppression de la liste de caractères ASCII. Le nom est encodé dans un seul segment URL. Les caractères de l’alias ne peuvent modifier l’hôte, le chemin parent ou la requête. | 01<br>`native_image.rs` · `aliases_are_encoded_as_one_segment_of_the_selected_endpoint` |

</details>

<a id="bridge-groq"></a>

### `bridge.groq` · Groq

Déclaré · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Température de génération | Groq indique 0 à 2 pour les deux routes textuelles. Ce contrôle ne concerne pas la transcription. La valeur demandée de 0 reste transmise. | +<br>`mod.rs` · [Contrat](https://console.groq.com/docs/api-reference) |
| 3. Blocage retiré | Transcription depuis le profil de l’agent | Le spécialiste reconnaît le code Groq et son protocole compatible multipart. Le transport sait déjà transmettre la langue et lire le reçu. | 01<br>`app/llm/model_admission/specialist.rs` · `groq_compatible_transcription_sends_multipart_and_reads_the_receipt` |

</details>

<a id="bridge-huggingface"></a>

### `bridge.huggingface` · Hugging Face

Déclaré · 4 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Sélection des dimensions du vecteur | La route native feature-extraction ne reçoit pas de paramètre dimensions. Les dimensions explicites sont transmises à la route DeepInfra qui les accepte. Aucun changement automatique de fournisseur. | +<br>`embeddings.rs` · `huggingface.co/docs/inference-providers/en/tasks/feature-extraction` |
| 3. Blocage retiré | Catalogue et vecteurs | Suppression des maxima de 4 et 32 millions d’octets. Tests de réponses valides de 5 et 33 millions d’octets. Les redirections, les routes indisponibles et les vecteurs non valides restent refusés. Les segments de modèle sont encodés séparément. | +<br>`embeddings.rs` · `app/llm/embedding/tests.rs` |
| 3. Blocage retiré | Destination des opérations audio | Une adresse de conversation personnalisée ne bloque plus la synthèse ni la transcription. La résolution et l’appel utilisent exclusivement le Hub et le routeur de confiance. | 01<br>`app/llm/audio_transport.rs` · `app/llm/speech_transport.rs` |
| 3. Blocage retiré | Durée et identifiant de résolution audio | Retrait des 20 s, des 300 octets et des restrictions de caractères supplémentaires. Un identifiant non vide reste une donnée, jamais une URL à appeler. La tâche, le fournisseur sélectionné et la disponibilité sont encore vérifiés. | 02, 03<br>`audio.rs` · `hub_ids_are_data_and_cannot_override_the_audio_router` |
| 3. Blocage retiré | Transcription via les outils | Le spécialiste accepte le fournisseur Hugging Face et utilise le pilote audio existant. Les restrictions d’accès au modèle et au compte sont conservées. | 04<br>`app/llm/model_admission/specialist.rs` |

</details>

<a id="bridge-mail"></a>

### `bridge.mail` · Courrier IMAP et SMTP

Déclaré · 49 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Champs persistés et trames | Les clés d’idempotence occupent 128 caractères en base, les identifiants de livraison 255, les références de reçu 2 048 et les expéditeurs 320. Un en-tête non insérable n’empêche pas les autres résultats. Les littéraux incomplets et les injections de commandes restent refusés. | +<br>`models.rs` · `agent/read.rs` · `imap.rs` · `smtp.rs` |
| 1. Contrainte démontrée | Format des lignes SMTP | DATA impose des lignes de 1 000 octets au maximum, CRLF compris. Les nouveaux messages replient leurs champs et encodent leur contenu pour respecter cette contrainte. Les anciens messages signés ne sont pas réécrits. | 21<br>`smtp.rs` · `agent/outbound/message.rs` · `RFC 5321 § 4.5.3.1.6` |
| 2. Réglage existant | Délais du compte | Les réglages existants connect_timeout_s et operation_timeout_s continuent à borner la connexion et les opérations. | +<br>`administration.rs` · `imap.rs` |
| 2. Réglage existant | Taille des pièces jointes | Les options max_attachment_mb et max_total_attachment_mb conservent leurs valeurs et s’appliquent aux pièces décodées, y compris les pièces transférées. Elles ne limitent plus la lecture du corps entier. | +<br>`agent/outbound/attachments.rs` · `imap/search/body.rs` · `attachment_settings_apply_to_decoded_bytes_without_internal_ceilings` |
| 3. Blocage retiré | Adresses internationales | Les domaines sont encodés en IDNA sur le fil. Les parties locales internationales passent si le serveur annonce SMTPUTF8. Un serveur incompatible reçoit un refus explicite avant DATA. | 22<br>`smtp.rs` · `smtp_utf8_tracks_the_envelope_and_headers_not_the_body` |
| 3. Blocage retiré | Arborescence des dossiers | Suppression des 512 octets sur le chemin et ses descendants. Les dossiers spéciaux, les descendants existants et les cycles restent protégés. | 37<br>`imap/folders.rs` |
| 3. Blocage retiré | Autres seuils de contenu et de recherche | Fin des 50 destinataires, 998 caractères de sujet, 500 000 caractères de corps, 500 résultats ou dossiers et 2 000 caractères de motif. Un filtre sans pièce jointe est accepté. Les noms MIME longs utilisent des continuations. | +<br>`agent/outbound/message.rs` · `imap/search/query.rs` · `journal.rs` · `journal/outbound/review.rs` |
| 3. Blocage retiré | Brouillons, pièces et préférences | Suppression des plafonds de 20 pièces, 180 octets par nom et 256 000 octets de préférences. Les révisions, la protection des chemins et les quotas du compte restent effectifs. L’interface personnelle reçoit des pièces fournies par le client et ne donne aucun droit de lire des URI serveur. | 39, 40, 43<br>`personal/drafts.rs` · `personal/submission.rs` · `personal/workspace.rs` |
| 3. Blocage retiré | Corps et résultats IMAP | La longueur du littéral fait foi. Fin du préalable RFC822.SIZE et du rejet global sur doublon, UID non demandé ou répétition identique de la génération. Seuls les UID demandés sont restitués. | 09, 10<br>`imap/search.rs` · `imap/search/body.rs` · `imap/fixture.rs` |
| 3. Blocage retiré | Déplacements et copie dans Envoyés | Première destination autorisée du rôle demandé en cas de doublon. Une destination identique ne déclenche aucune copie. Les confirmations COPYUID identiques sont acceptées. Un déplacement réussi reste acquis même si la référence cible ne peut être établie. | 14, 15, 16<br>`imap/search/change.rs` · `imap/search/archive.rs` · `imap/fixture.rs` |
| 3. Blocage retiré | Dossiers et réponses IMAP | Retrait des plafonds de 10 000 dossiers, 2 Mio cumulés, 16 Kio par ligne ou littéral, 4 096 octets par argument et 256 Kio d’en-têtes. Lecture progressive des littéraux. Une chaîne vide est admise lorsque le champ le permet. | 01, 02, 03, 04, 08<br>`imap.rs` · `response_bounds_and_mailbox_filenames_are_not_interchangeable` |
| 3. Blocage retiré | Échéance d’un envoi programmé | Une date déjà atteinte entre dans la file normale. Le travailleur contrôle toujours propriétaire, rôle, compte, expéditeur et révision avant envoi. Annuler avant la réservation reste possible. | 42<br>`personal/submission/scheduled.rs` · `administration/tests/personal.rs` |
| 3. Blocage retiré | HTML et texte des messages | La conversion dépasse 2 000 000 octets, sans plafond local de 500 parties ni de 50 000 caractères par lecture. La version HTML brute reste réservée au webmail et la pagination continue de restituer le texte. | 11<br>`imap/search/body.rs` · `only_the_web_reader_receives_original_html` |
| 3. Blocage retiré | Lecture directe, réponse et transfert | Si le reçu manque, le serveur lit les en-têtes puis applique la politique de traitement. La composition peut lire le contenu autorisé sans mail_get préalable, compléter une page et joindre les pièces d’origine. La validation ultérieure utilise le MIME figé, sans imposer que le fournisseur IMAP reste joignable. | 25, 26, 29, 30<br>`agent/read.rs` · `agent/outbound/origin.rs` · `app/mcp/tests/administration/mail.rs` |
| 3. Blocage retiré | Marqueurs et étiquettes | Fin de la recherche préalable imposée à chaque modification. Après STORE, restitution de l’état réellement relu, même si un autre client l’a changé. Étiquettes numériques au-delà de cinq et combinaison avec les drapeaux possibles. | 12, 13, 38<br>`imap/search/change.rs` · `edit_combines_flags_and_numeric_labels_without_assuming_five_colours` |
| 3. Blocage retiré | Notifications d’approbation | Fin des échéances du cycle, de la tentative et du retrait, et de la sélection limitée à 20 décisions par passage. Les réservations, le contrôle du destinataire et l’arrêt demandé restent actifs. | 33<br>`approval_notifications.rs` · `approval_notifications/tests.rs` |
| 3. Blocage retiré | Parallélisme et délai global | Fin des huit places IMAP et SMTP, du verrou unique pour les corps et de l’échéance supplémentaire de 120 s. Une annulation interrompt toujours la socket. | 05, 06, 07<br>`imap.rs` · `imap/search/body.rs` |
| 3. Blocage retiré | Plafonds ajoutés aux réglages | Suppression des maximums internes de 60 et 120 secondes, de 25 et 50 Mio, et du refus de lire les courriels lié à la fréquence de relève. Aucune nouvelle option. | +<br>`administration.rs` · `indexed.rs` · `agent/outbound/attachments.rs` |
| 3. Blocage retiré | Références et enveloppe MIME | Fin des plafonds de 50 références, 255 octets par référence et 66 ou 75 millions d’octets pour le MIME. Les références exploitables sont repliées et les identifiants malformés isolés pour éviter les injections. | 23, 27<br>`agent/outbound/message.rs` · `agent/outbound.rs` · `journal/outbound/review.rs` |
| 3. Blocage retiré | SMTP et authentification | Suppression des budgets de 64 Kio cumulés et 16 Kio par ligne, et du maximum de 4 096 octets des identifiants. Le serveur doit encore accepter une méthode d’authentification prise en charge sur le canal chiffré. | 19, 20<br>`smtp.rs` · `imap.rs` |
| 3. Blocage retiré | Veille IMAP | Fin du maximum de quatre observations et du blocage de nouvelle tentative après échec. La veille reprend à la prochaine sollicitation authentifiée. La fermeture à l’expiration de la présence et le renouvellement des sessions IDLE restent actifs. | 48<br>`personal/watching.rs` · `imap/idle.rs` · `idle_notices_arrivals_and_closes_the_socket_on_cancellation` |
| Notes hors limites | Admission en Work | L’écouteur autonome de Python n’a pas de parcours équivalent à débloquer. Le lancement explicite reste soumis aux droits Mail et Work, au reçu autorisé et à l’exclusion des doubles lancements. | 31, 32<br>`admission.rs` · `agent.rs` · `app/mcp/tests/administration/mail.rs` |
| Notes hors limites | Aperçu et compteurs | Les 3 072 octets, 80 mots et 200 caractères concernent seulement l’extrait facultatif. La lecture intégrale est indépendante. L’interface demande successivement toutes les pages de 32 compteurs. | 45<br>`imap/search/display.rs` · `personal.rs` · `MailboxView.vue` |
| Notes hors limites | Cache et synchronisation personnelle | Les 64 entrées, 1 Mio, 128 regroupements et durées de fraîcheur concernent le cache. Une lecture directe reste disponible. La synchronisation précharge une page et replanifie les autres comptes sans utiliser de délégation. | 46, 47, 49<br>`personal/cache.rs` · `personal/sync.rs` · `administration/tests/personal.rs` |
| Notes hors limites | Confidentialité et droits | Les mots de passe restent secrets. Les droits, l’identité et les paramètres sont contrôlés de nouveau après les échanges distants pour ne rien restituer en cas de révocation. | 17, 18<br>`administration.rs` · `administration/tests.rs` |
| Notes hors limites | Délégation et suppression ciblée | Le compte, les droits par ressource, la hiérarchie, la destination et le rôle du dossier doivent être prouvés. Le vidage exige une suppression ciblée pour préserver les autres messages. Un délégué déplace explicitement vers un dossier autorisé. | 34, 35, 36<br>`agent.rs` · `personal.rs` · `imap/search/empty.rs` |
| Notes hors limites | Fichiers privés du Work | Le pont ne dispose d’un export autorisé que pour les fichiers privés du Work courant. Sa propriété et le droit documentaire sont revérifiés. Le résolveur générique de Python n’est pas reproduit sans preuve d’accès équivalente. | 24<br>`agent/outbound/attachments.rs` · `app/document/work_files.rs` |
| Notes hors limites | Idempotence du brouillon | La clé liée au brouillon et à sa révision empêche de réutiliser une réservation pour un autre contenu ou un second envoi. | 41<br>`personal/submission.rs` · `administration/tests/personal.rs` |
| Notes hors limites | Identité et suppression IMAP | Une génération contradictoire ne permet pas de cibler un message. En l’absence de MOVE, une copie signalée avec une correspondance contradictoire interdit de supprimer l’original. Aucune référence cible incertaine n’est publiée. | +<br>`imap/search.rs` · `imap/search/change.rs` |
| Notes hors limites | Rattachement à un Work | La référence de message doit être autorisée et désigner une cible accessible et non ambiguë. Une référence ne vaut pas droit d’accès. | 44<br>`personal/workspace.rs` |
| Notes hors limites | Signature et reprise d’un envoi | Le même compte, les droits de lecture indépendants, les fichiers, le contenu approuvé et sa signature restent exigés. Un résultat SMTP perdu ne déclenche pas un second envoi. | 28<br>`agent/outbound.rs` · `agent/approval.rs` |

</details>

<a id="bridge-mammouth"></a>

### `bridge.mammouth` · Mammouth

Déclaré · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Création et modification d’image | La capacité annoncée sélectionne désormais le transport Chat Completions, y compris pour les images de référence. Conservation des dimensions réelles, de l’usage et du reçu. Le pilote ne suit aucune URL externe renvoyée par le modèle. | 01<br>`native_image.rs` · `mammouth_creation_and_edit_preserve_inline_images_and_usage` |

</details>

<a id="bridge-matrix"></a>

### `bridge.matrix` · Matrix

Déclaré · 16 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Adresse Matrix de contenu | Un identifiant de média mxc est un seul composant. Le serveur du média ne choisit jamais la destination du jeton d’accès. Les chemins relatifs et ambigus restent exclus. | 05 |
| 1. Contrainte démontrée | Champ de durée de validité de l’invitation | Matrix exige une durée annoncée dans m.call.invite. Les 60 s envoyées auparavant restent la valeur du champ, pas un maximum imposé par Matrix. La préparation et la connexion ne sont plus interrompues à 60 s. Une autre durée de sonnerie relève du choix du propriétaire. | +<br>`voice/outgoing.rs` · `Matrix m.call.invite` |
| 1. Contrainte démontrée | Identifiants persistés | La salle, l’émetteur et l’identifiant d’événement enregistrés ont 512 caractères en base. Le jeton de reprise opaque reste entier. Les identifiants de protocole et la syntaxe des URL ne concernent pas la taille du contenu. | 03 |
| 2. Réglage existant | MESSENGER_MATRIX_SYNC_TIMEOUT_MS | L’attente de synchronisation reste celle du réglage, sans ajouter de date limite HTTP imposée au transfert. | + |
| 3. Blocage retiré | Appels et candidats ICE | Suppression de la limite de 16 tâches, du rejet systématique d’un second identifiant d’appel dans la salle, de la perte après 16 événements ou 128 candidats et du seuil de 4 096 octets. Les files de signalisation attendent de la place au lieu d’annuler l’appel. | 10, 13, 14 |
| 3. Blocage retiré | Heure de démarrage | Une invitation antérieure au démarrage reste recevable pendant sa durée Matrix. Les autres signaux rejoignent l’appel identifié, y compris si l’horloge du serveur diffère. | 09<br>`postgres_matrix_sync_journals_before_ack_and_stops_on_revocation` |
| 3. Blocage retiré | Identifiants et SDP | Fin du test à 512 octets sur la signalisation et à 1 000 000 octets sur les descriptions de session. Les clés réellement enregistrées gardent la contrainte en caractères de leur colonne. | 11, 12<br>`matrix_voice_listener_rejects_stale_self_and_misdirected_invites` |
| 3. Blocage retiré | Réponse en groupe | Les salles de groupe autorisées bénéficient d’une preuve propre à la salle. Le bot et l’auteur doivent y être présents. La confidentialité d’un message direct exige toujours une salle à deux membres. Aucun envoi en clair dans une salle chiffrée. | 06, 07<br>`postgres_matrix_delivery_rechecks_account_and_room_and_journals_effects` |
| 3. Blocage retiré | Texte reçu | Le texte peut dépasser 100 000 caractères. Le NUL reste incompatible avec la colonne texte de PostgreSQL. | 04 |
| 3. Blocage retiré | Transfert et annuaire | Plus de délai total de 120 s sur le téléchargement. La requête d’annuaire utilise la capacité entière du champ numérique, sans plafond local de 10 000 résultats. | + |
| 3. Blocage retiré | Vérification en cours d’appel | Une vérification lente de la salle ne coupe plus l’appel au bout de 5 s. Le retrait d’accès, le raccrochage et l’arrêt du serveur restent effectifs. Les 10 s sont un rythme de vérification. | 16 |
| Notes hors limites | Compte et adhésion | Le compte lié doit être celui de la session et la salle rejointe doit être celle de l’invitation. Une divergence changerait le destinataire. | 01, 02 |
| Notes hors limites | Reçu et interlocuteur | La preuve d’envoi doit être un événement Matrix. L’émetteur et la partie choisie pour la voix sont liés à l’appel. Un reçu ambigu ne déclenche aucun deuxième envoi. | 08, 15 |

</details>

<a id="bridge-mistral"></a>

### `bridge.mistral` · Mistral

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. Les omissions de user, seed, logprobs, top_logprobs, logit_bias et stream_options ainsi que les niveaux de raisonnement sont repris de la politique Python.

<a id="bridge-models-dev"></a>

### `bridge.models_dev` · Catalogue models.dev

Déclaré · 3 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Lecture et prix des modèles | Le lecteur JSON commun ne s’interrompt plus à 16 000 000 octets. Suppression du délai indépendant de 20 s. Un tarif situé après 16 000 001 octets reste accessible. | 03<br>`catalog.rs` · `discovery_reads_the_complete_catalog_beyond_the_old_wire_limit` |
| Notes hors limites | Rétention du catalogue en mémoire | Les 32 768 modèles et 16 Mio portent seulement sur la conservation d’une copie partagée. Tous les modèles de la réponse sont lus et accessibles, y compris au-delà. Les tests de non-rétention, d’invalidation et de concurrence restent en place. | 01, 02<br>`catalog/registry.rs` · `catalog.rs` |

</details>

<a id="bridge-n8n"></a>

### `bridge.n8n` · n8n

Déclaré · 27 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Boucle de pagination | Un curseur déjà demandé renverrait la même page dans un cycle sans fin. Arrêter cette pagination erronée sans déclarer le catalogue complet. | 04<br>`client.rs` · `invalid_catalogues_are_not_read_unboundedly_or_returned_partially` |
| 1. Contrainte démontrée | Identifiant persistant et chemin | process_runs.engine_run_id est un varchar(255). Les segments point et double point seraient supprimés ou résolus comme une remontée dans le chemin. Les valeurs non représentables ne permettent pas de suivre le même lancement. | 20<br>`app/process/models.rs` · `client.rs` · `engine.rs` |
| 1. Contrainte démontrée | Méthode du webhook | n8n route sur le couple chemin et méthode. Le lancement Galaris envoie un POST. Un nœud exclusivement GET au même chemin ne recevrait pas le POST, qui pourrait déclencher un autre workflow. Les déclarations multiméthodes avec POST sont acceptées. | 14<br>`engine.rs` · [Contrat](https://docs.n8n.io/integrations/builtin/core-nodes/n8n-nodes-base.webhook/common-issues/#only-one-webhook-per-path-and-method) |
| 1. Contrainte démontrée | Taille d’une page de l’API | n8n accepte au plus 250 éléments par page. L’utilitaire de test respecte cette taille et suit toutes les pages disponibles. | +<br>`client.rs` · [Contrat](https://docs.n8n.io/connect/n8n-api/pagination.md) |
| 2. Réglage existant | Budget temporel de démarrage | Conserver PROCESS_START_TIMEOUT_SECONDS et le partage de l’échéance entre découverte et remise du webhook. | +<br>`configuration.rs` · `prepared_launch_can_be_abandoned_and_does_not_restart_the_timeout` |
| 3. Blocage retiré | Bases et segments de chemin | Conserver les paramètres de routage, ignorer le fragment HTTP, accepter les segments intérieurs vides et encoder les caractères réservés du chemin sans changer d’hôte. L’adresse de destination et les secrets restent sous contrôle de l’installation. | 09, 10, 15<br>`client.rs` · `engine.rs` · `tests.rs` |
| 3. Blocage retiré | Curseur fourni sous une autre forme | Convertir le curseur en texte pour la page suivante, y compris les curseurs numériques. Un marqueur de fin arrête la lecture. | 05<br>`client.rs` · `tests.rs` |
| 3. Blocage retiré | Diagnostic du fournisseur | Supprimer les coupures à 120, 2 000 et 255 caractères du pont. La projection SQL du code utilise sa colonne varchar(100). Le diagnostic complet masqué reste soumis à PROCESS_SANITIZE_MAX_BYTES. | 27<br>`engine.rs` · `app/process/external_refresh.rs` · `app/process/models.rs` |
| 3. Blocage retiré | Identifiants numériques | Porter l’identité décimale sans conversion forcée en entier sur 64 bits, y compris au-delà de 18 446 744 073 709 551 615. | 19<br>`engine.rs` · `webhook_encodes_path_segments_and_keeps_exact_ids_and_diagnostics` |
| 3. Blocage retiré | Pages, lignes et octets | Parcourir toutes les pages en projetant les lignes au fil de l’eau. Les seuils de 128 pages, 50 000 entrées, 8 Mio par réponse et 32 Mio cumulés ont disparu. Le scénario couvre 201 pages et conserve 50 249 entrées valides. | 01, 02, 03, 06<br>`client.rs` · `catalogue_keeps_late_workflows_and_convertible_metadata_across_large_pages` |
| 3. Blocage retiré | Réponse sans JSON | Préserver le texte entier, avec masquage des secrets. Un accusé textuel d’arrêt reste en attente de confirmation. Une page sans liste ou un lancement sans identifiant ne peuvent pas servir de reçu. | 08<br>`client.rs` · `webhook_encodes_path_segments_and_keeps_exact_ids_and_diagnostics` |
| 3. Blocage retiré | Synchronisation partielle des workflows | Un libellé vide utilise l’identifiant. Une ligne sans identité exploitable est signalée sans faire échouer les autres. Accepter les valeurs booléennes, numériques et textuelles de l’état actif. | 11, 12<br>`engine.rs` · `catalogue_keeps_late_workflows_and_convertible_metadata_across_large_pages` |
| Notes hors limites | Confidentialité des reçus | Ne pas exposer une clé renvoyée comme identifiant. Masquer les échos des secrets connus avant de publier le résultat ou le diagnostic. | 21, 26<br>`engine.rs` · `tests.rs` |
| Notes hors limites | Confirmation d’annulation | Distinguer demande reçue et exécution arrêtée. Un succès ou un échec déjà acquis ne peut pas être remplacé par une fausse annulation. | 25<br>`engine.rs` · `app/process/external_cancel.rs` |
| Notes hors limites | Corrélation et cible autorisée | Comparer l’identité du workflow avant le lancement et vérifier l’identité d’exécution lors du rattachement, de la lecture ou de l’arrêt. Cette liaison empêche d’appliquer un résultat ou un ordre à un autre processus. | 13, 22, 23, 24<br>`engine.rs` · `app/process/agent_call/lookup.rs` · `app/process/external_cancel.rs` |
| Notes hors limites | En-têtes d’authentification | Les jetons ne doivent pas écraser la clé de corrélation, les en-têtes de transport ou un autre secret. Les noms absents en configuration utilisent les noms déjà prévus. | 17, 18<br>`configuration.rs` · `engine.rs` · `invalid_launch_is_not_replayed_or_redirected` |
| Notes hors limites | Idempotence | Un lancement doit conserver sa propre clé de corrélation pour empêcher les effets en double après une perte de réponse. | 16<br>`engine.rs` · `replays_only_under_stable_correlation_and_follows_the_exact_execution` |
| Notes hors limites | Redirections et secrets | Ne pas retransmettre les clés, le jeton de rappel ou un lancement à une autre adresse. Le client Python ne suivait déjà pas les redirections. | 07<br>`client.rs` · `catalogue_paginates_on_the_configured_origin_and_health_is_read_only` |

</details>

<a id="bridge-nextcloud"></a>

### `bridge.nextcloud` · Nextcloud Talk et WebDAV

Déclaré · 24 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Taille des pages Talk et des colonnes | L’API de conversation accepte jusqu’à 200 événements demandés par requête. La pagination continue ensuite. Dans messenger_files, le nom et le type MIME ont respectivement 512 et 255 caractères. L’identifiant indexé est limité à 512 caractères. | + |
| 2. Réglage existant | MESSENGER_NEXTCLOUD_TALK_ROOM_DISCOVERY_INTERVAL | Réutilisation du paramètre de découverte existant. Les changements de configuration réveillent le lecteur. Une connexion lente ne doit pas geler les autres. Le délai de reprise technique n’expire aucun message. | 06 |
| 3. Blocage retiré | Chemin DAV vérifié | Un fichier dans un sous-dossier de Talk peut être ouvert si son identifiant distant est prouvé. Un pourcentage littéral n’est plus rejeté par principe. Le serveur, le préfixe du compte et la racine restent imposés. | 16<br>`talk_uses_the_receiving_folder_even_for_absolute_dav_hrefs` |
| 3. Blocage retiré | Confirmation de livraison | Le reçu ne doit plus avoir un numéro supérieur à celui de la question. Il doit identifier le nouveau message, le compte et la bonne salle. Un résultat ambigu n’est jamais renvoyé automatiquement. | 10 |
| 3. Blocage retiré | Conversations de groupe Talk | La synchronisation et la réponse acceptent les groupes et salles publiques. La preuve de réponse distingue message direct et groupe. Vérification du compte, des membres et de la salle. Un Goal adressé en privé ne bascule pas dans un groupe. | 01, 02<br>`talk_keeps_the_authorized_audience_and_encodes_the_whole_token, postgres_goal_referrer_waits_reminds_and_resumes_once` |
| 3. Blocage retiré | Jeton de conversation | Suppression de l’alphabet imposé à la synchronisation, de la mesure en octets et du plafond distinct de 31 caractères pour les pièces archivées. Le jeton est encodé en un segment. Les colonnes de salle et de message ont 512 caractères. | 03<br>`talk_keeps_the_authorized_audience_and_encodes_the_whole_token` |
| 3. Blocage retiré | Légendes de pièces jointes | Le texte accompagne les fichiers, y compris si l’import passif a précédé la réception et pour un retour au référent. Les fichiers restent rattachés au message. | 08 |
| 3. Blocage retiré | Origine et date | Un acteur sans type explicite peut être rapproché de la liste des membres authentifiés. Une date hors plage n’empêche plus la journalisation. Les identités absentes, non démontrées ou étrangères ne valent pas une autorisation. | 07 |
| 3. Blocage retiré | Pages trop fournies | Le serveur accepte les événements supplémentaires, y compris dans l’historique. Suppression du refus global à 500 et des rejets de pages excédant 100 ou la demande initiale. Un retour sur le même curseur arrête la boucle. Un jeton de salle divergent ne peut être importé. | 11, 12<br>`postgres_chat_external_identity_scope_and_history, postgres_goal_referrer_waits_reminds_and_resumes_once` |
| 3. Blocage retiré | Paramètres, texte et pièces jointes | Plus de 16 Mio, de 20 pièces ou de 2 000 caractères de chemin. Les valeurs sont substituées une fois sans réinterpréter un nom comme une commande. Les métadonnées JSON gardent le nom complet et le type. Aucun identifiant n’est raccourci pour l’associer à un autre fichier. | 13, 14, 15<br>`talk_history_renders_mentions_and_references_without_downloading` |
| 3. Blocage retiré | Réponse avant l’accusé | Une réponse arrivée avant l’accusé de la question peut attendre dans le journal sans paralyser toute la page. Un lien parent ne dépend plus de l’ordre numérique des deux identifiants. | 09 |
| 3. Blocage retiré | Requêtes et réponses PROPFIND | Suppression de la borne de 4 096 octets sur le chemin, de 8 Mio de réponse et de 100 000 nœuds XML. Les DTD restent désactivées. Les séparateurs d’URL doivent être encodés comme des données. | 18, 22, 24<br>`talk_uses_the_receiving_folder_even_for_absolute_dav_hrefs` |
| 3. Blocage retiré | Titres Markdown et nom de compte | Un titre commençant par ## ou un expéditeur nommé sample ne fait plus disparaître un vrai message. | +<br>`talk_history_renders_mentions_and_references_without_downloading` |
| 3. Blocage retiré | Transferts WebDAV | Retrait des délais internes de 10, 60 et 120 secondes. La lecture pour empreinte traverse le flux complet, y compris au-delà de 512 Mio. Les erreurs réseau effectives restent remontées. | 19, 21 |
| Notes hors limites | Chemin sans preuve d’identifiant | Un nom seul peut désigner un fichier de Talk. Le chemin transmis par l’émetteur ne lui donne aucun droit sur les autres dossiers du destinataire. | 17 |
| Notes hors limites | Compte et reprise | La reprise appartient au serveur et au compte d’origine. La première observation établit un point de départ, y compris pour les groupes auparavant non suivis. Une consultation d’historique ne réveille pas les anciennes actions. | 04, 05 |
| Notes hors limites | Identifiants et cible d’écriture | Une mutation conserve le serveur, la racine et les segments de la ressource liée. Ni chemin relatif ni remplacement du compte ou de sa preuve. | 20, 23 |

</details>

<a id="bridge-nvidia"></a>

### `bridge.nvidia` · NVIDIA

Déclaré · 0 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Température minimale | Maintien du minimum documenté de 0. Les maxima diffèrent entre GPT-OSS 20B et Mistral Large 4. Aucune nouvelle restriction par modèle. | +<br>`mod.rs` · [Contrat](https://docs.api.nvidia.com/nim/reference/openai-gpt-oss-20b-infer) · [Contrat](https://docs.api.nvidia.com/nim/reference/mistralai-mistral-large-4-1t-a52b-infer) |
| 3. Blocage retiré | Plafond commun à tous les modèles NIM | Les spécifications varient selon le modèle. NVIDIA signale des déploiements acceptant plus de 2. Suppression du plafond uniforme pour Chat et Responses. Le test vérifie la transmission de 2,5, sans présumer que toutes les cibles l’acceptent. | +<br>`mod.rs` · [Contrat](https://docs.nvidia.com/nim/large-language-models/about-nim-llm/release-notes/) |

</details>

<a id="bridge-ollama"></a>

### `bridge.ollama` · Ollama

Déclaré · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Nom du modèle demandé | Le serveur Ollama analyse le nom du modèle lors de l’installation et de la suppression. Un nom vide ou composé d’espaces n’est pas une référence de modèle valide et renvoie HTTP 400. Maintien du message local explicite. | 01<br>`app/llm/provider_resources.rs` · `Ollama server/routes.go et types/model/name.go` |
| 3. Blocage retiré | Température de Chat Completions | Le pont ne ramène plus les valeurs à 0 ou 2. La couche OpenAI d’Ollama relaie le nombre fourni au modèle et ne renseigne rien en son absence. Tests sur −0,5, 2,5 et sans valeur. | +<br>`mod.rs` · [Contrat](https://github.com/ollama/ollama/blob/main/openai/openai.go) |

</details>

<a id="bridge-one-bot"></a>

### `bridge.one_bot` · OneBot 11

Déclaré · 15 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Accusé OneBot 11 | Le protocole distingue la réussite ok avec retcode 0, l’acceptation asynchrone sans résultat garanti et l’échec. La réponse doit correspondre à la requête. | 06 |
| 1. Contrainte démontrée | Réservation de mémoire WebSocket | Le lecteur réserve la taille de trame annoncée avant de la recevoir. Refus avant allocation si cette seule réservation excède la capacité physique accessible au processus. Le message peut rester fragmenté. | + |
| 1. Contrainte démontrée | Stockage des pièces | messenger_files impose 512 caractères pour l’identifiant et le nom, 255 pour le type. Un chemin local ou des octets en ligne ne sont pas un identifiant réutilisable par get_file. | 13 |
| 2. Réglage existant | Taille des pièces | MESSENGER_CONTENT_MAX_MB et borne explicite de lecture restent appliqués. | + |
| 3. Blocage retiré | Annuaire et commandes | Fin des échéances à 5, 10 et 20 s. Une file pleine ralentit les producteurs. Chaque réponse porte son echo et peut arriver dans le désordre. Fermeture, révocation ou remplacement de la socket interrompent les attentes sans rejouer la commande. | 03, 04, 05 |
| 3. Blocage retiré | Date, texte, CQ et pièces | Le texte reste disponible au-delà de 100 000 caractères, avec plus de 20 fichiers ou des segments inconnus. La première réponse identifiable est conservée. Lecture du temps en nombre, chaîne ou date puis date de réception à défaut. | 09, 10, 11, 12<br>`cq_and_structured_parts_preserve_captions_and_all_usable_files` |
| 3. Blocage retiré | Messages privés et identité en cache | Le message privé temporaire issu d’un groupe reste privé. L’identité de premier niveau fait foi. Les données de profil en cache contradictoires sont ignorées. | 07, 08 |
| 3. Blocage retiré | Trames et pièces OneBot | Levée du plafond de trame de 4 Mio et de la déduction forfaitaire de 4 096 octets pour le JSON. La pièce décodée suit la limite effective demandée. Un fichier vide est valable. | 01, 02<br>`onebot_file_responses_obey_the_callers_limit_and_match_the_receipt` |
| Notes hors limites | Preuve du destinataire et du fichier | L’identifiant, les octets et le compte doivent correspondre à la pièce. L’appartenance au groupe est revérifiée avant envoi. Ce sont des contrôles d’accès et d’intégrité. | 14, 15 |

</details>

<a id="bridge-openai"></a>

### `bridge.openai` · OpenAI et Codex

Déclaré · 22 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Accusé de configuration audio | L’annonce de création d’une session ne confirme pas la modification audio demandée. Une seconde création à la place de l’accusé laisse les deux côtés en attente. L’adaptateur signale cette transition contradictoire et accepte les notifications intermédiaires sans délai supplémentaire. | +<br>`realtime_greeting_requires_acknowledged_audio_settings` · `realtime_session_exchanges_audio_tools_and_fenced_interruptions` |
| 1. Contrainte démontrée | Paquet audio OpenAI | L’audio PCM 16 bits exige deux octets par échantillon. Le protocole annonce 15 Mio par ajout. Les blocs sont découpés sans supprimer le reste. | + |
| 1. Contrainte démontrée | Validité de connexion sans durée fournie | Codex annonce une validité de 15 minutes pour le code unique si la durée est absente. La cadence par défaut de 5 s est celle du protocole OAuth pour appareils. | + |
| 3. Blocage retiré | Code temporaire, catalogue et renouvellement | Retrait des intervalles forcés à 3–60 s, de la durée forcée à 60–1 800 s, des seuils de 8 000 et 128 octets, des délais de 20 s et des 64 Kio du retour OAuth. Les valeurs annoncées par le fournisseur priment. | 17, 18, 19, 20, 21<br>`provider_router/tests/oauth/device` · `8 016 octets, 133 caractères, 90 s et 2 000 s` |
| 3. Blocage retiré | Flux PCM | Suppression de la limite locale de 4 secondes par bloc dans les deux sens. | 08, 09 |
| 3. Blocage retiré | Jeton encore valable | Retrait de la marge de 120 s. Une rotation concurrente doit toujours fournir un nouveau jeton pour le même compte après un refus. Le jeton rejeté ne peut pas être renvoyé. | 22<br>`codex/oauth/tests` · `rotation, renouvellement supérieur à 64 Kio et dernière demi-seconde` |
| 3. Blocage retiré | Messages et outils en temps réel | Plus de maximum de 255 octets par nom, de 128 outils, de 512 Kio de texte, de 1 Mio par JSON, de 32 appels ni de 65 536 octets d’arguments. Retrait du délai d’écriture de 5 s. Un doublon ou un appel illisible n’annule plus ses voisins. | 02, 03, 04, 05, 06, 07, 10, 11, 12, 13, 14<br>`realtime` · `129 outils, instructions de 1 048 577 caractères et plus de 32 appels` |
| Notes hors limites | Outils autorisés et identité du service | Une sortie interrompue ne déclenche pas d’effet. Le secret d’un abonnement Codex ne doit partir que vers le service auquel il est destiné. | 15, 16 |
| Notes hors limites | Transport et adresse de base | Les clés distantes sont envoyées via une liaison chiffrée. L’adresse de base déclarée pour le fournisseur est un préfixe de chemins sans requête. Le doublon de vérification du connecteur vocal a été retiré. | 01 |

</details>

<a id="bridge-openai-messages"></a>

### `bridge.openai_messages` · Moteur externe compatible OpenAI

Transversal · 23 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Session Deep de 512 caractères | La colonne deep_sessions.native_session est varchar(512) dans app/conversation/models.rs. La session passe aussi dans un en-tête HTTP. | 16 |
| 2. Réglage existant | execution_timeout_seconds et idle_timeout_seconds | Limites d’exécution et d’inactivité conservées lorsqu’elles sont définies pour le moteur. | + |
| 2. Réglage existant | max_result_bytes, max_message_bytes, max_stream_bytes, stream_close_timeout_seconds | Les réglages existants du moteur régissent le résultat, les fragments, le flux et sa fermeture. | 07, 08, 09, 15 |
| 3. Blocage retiré | Durées imposées en l’absence de consigne | Retrait des valeurs de repli de 24 h et 10 min, des 30 s par échange et du délai local de demande d’arrêt. Le suivi s’interrompt toujours sur annulation ou perte de la tentative. | 01, 02, 03, 04, 05, 06<br>`deep_stream` |
| 3. Blocage retiré | Lots de 50 approbations et identifiant de 300 octets | Toutes les demandes sont dédupliquées et vérifiées par Work. La métadonnée de suivi conserve les identifiants longs. | 22, 23 |
| 3. Blocage retiré | Texte utilisable en fin de budget et métadonnées SSE | Un texte reçu avec finish_reason=length est rendu avec sa cause de fin. Les champs SSE supplémentaires ne rejettent plus le texte. Les erreurs, appels d’outil incompatibles et flux interrompus restent signalés. | 11, 12, 14<br>`deep_stream` |
| Notes hors limites | Résultat, identité et confidentialité | Le contrat attend une réponse textuelle attribuable à la bonne exécution, sans action non prise en charge, erreur explicite ou jeton exposé. Les traces ne confèrent aucune autorisation. | 10, 13, 17, 18, 19, 20, 21 |

</details>

<a id="bridge-openrouter"></a>

### `bridge.openrouter` · OpenRouter

Déclaré · 3 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Choix du format d’image | Suppression de la coupure de la consultation des capacités à 3 s. L’absence de capacités utilisables laisse la requête d’origine intacte. Aucune répétition d’un envoi dont le résultat est incertain. | +<br>`native_image/capabilities.rs` · `native_image_openrouter_keeps_defaults_without_trustworthy_sizes` |
| 3. Blocage retiré | Décisions et authentification facultative | Le pont conserve une requête dans l’adresse, laisse de côté le fragment HTTP et permet l’absence de clé. Un refus du serveur reste un refus. Les identifiants dans l’URL ne remplacent pas le compte autorisé. | 02, 03<br>`usable_decisions_survive_large_bodies_and_optional_provider_metadata` |
| 3. Blocage retiré | Types de vidéo | Les variantes de type vidéo sont transmises à l’adaptateur. | 01 |

</details>

<a id="bridge-perplexity"></a>

### `bridge.perplexity` · Perplexity

Déclaré · 0 constat dans le comparatif initial.

Aucun écart individualisé dans la comparaison initiale. Les exclusions sur choix parallèles, seed, biais, probabilités et effort Chat existaient. Le suffixe /v1 de l’URL est normalisé dans les deux adaptateurs.

<a id="bridge-samba"></a>

### `bridge.samba` · Samba et SMB

Déclaré · 13 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Syntaxe de smbclient | L’option -c sépare les commandes au point-virgule même dans le texte entre guillemets. Ne pas interpoler de commande, guillemets, masque ou séparateur de chemin dans un nom. NUL et fins de ligne ne permettent pas de transmettre une valeur intacte au fichier -A. | +<br>`samba/client.rs` · `nested_paths_stay_under_the_selected_share_and_cannot_change_commands` |
| 1. Contrainte démontrée | Transport Linux | La commande de distribution utilise des fichiers scellés et les descripteurs /proc/self/fd pour passer les secrets et les octets. L’exécution de ce transport nécessite son environnement Linux. | 13<br>`samba/client.rs` · `core/storage` |
| 3. Blocage retiré | Chemin SMB | Supprimer le rejet au-delà de 4 096 octets et de 64 composants. Préserver la normalisation et la portée du partage sélectionné. | 01<br>`samba/client.rs` · `formatted_paths_and_browsable_siblings_survive_without_widening_removal` |
| 3. Blocage retiré | Commandes et transferts | Retirer les six places et les échéances globales de 30 ou 120 secondes des commandes, de la lecture par plages, du calcul d’empreinte et de la suppression. La fermeture du flux arrête toujours le processus. | 05, 06, 10, 11, 12<br>`samba/client.rs` · `client/playback.rs` |
| 3. Blocage retiré | Hôte et identifiants | Laisser le parseur d’hôtes traiter IPv6 et les domaines internationalisés. Les contrôles du compte se concentrent sur l’identité et les séparateurs du fichier d’authentification. | 03, 04<br>`samba/client.rs` · `nested_paths_stay_under_the_selected_share_and_cannot_change_commands` |
| 3. Blocage retiré | Noms dans les dossiers | Accepter une espace initiale. Un nom non représentable ou un lien ne masque plus les autres entrées en lecture. Une suppression reste conditionnée à un inventaire complet avant son premier effet. | 02<br>`samba/client.rs` · `formatted_paths_and_browsable_siblings_survive_without_widening_removal` |
| 3. Blocage retiré | Sortie, contenu et empreinte | Retirer les plafonds de 8, 64 et 512 Mio. Lire par blocs jusqu’à la fin demandée. Détecter une lecture incomplète et calculer l’empreinte sans conserver tout le fichier. | 07, 08, 09<br>`samba/client.rs` · `output_and_byte_ranges_reach_the_requested_end_and_detect_short_reads` |
| 3. Blocage retiré | Volume des dossiers et des arbres | Retirer les seuils de 10 000 entrées en lecture et 9 999 en suppression, ainsi que les limites répétées de profondeur et de taille de chemin. | +<br>`samba/client.rs` · `listing` · `remove_tree` |
| Notes hors limites | Autorisation et effet de suppression | Conserver le refus de sortir du partage, de suivre les liens ou de supprimer un objet dont la version ne correspond plus. | +<br>`samba/client.rs` · `directories_and_reparse_points_do_not_authorize_byte_reads` |

</details>

<a id="bridge-sunoapi"></a>

### `bridge.sunoapi` · SunoAPI

Déclaré · 3 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Requête musicale | SunoAPI documente un maximum de 3 000 caractères en mode simple et une durée facultative de 10 à 360 secondes en mode personnalisé. | + |
| 3. Blocage retiré | État et identifiant | Identifiants de tâche transmis comme données de requête sans alphabet artificiel. Suppression du délai global de lecture. | 02, 03 |
| 3. Blocage retiré | Sons et générations récentes | Suppression du refus à 500 caractères pour les effets et de l’exclusion de la famille V6. | + |
| Notes hors limites | Rappel | Le secret de rappel est lié à une destination HTTPS sans identifiants incorporés. | 01 |

</details>

<a id="bridge-systemone"></a>

### `bridge.systemone` · System One

Déclaré · 3 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Corps supérieur à 2 000 000 octets | Lecture jusqu’à la fin avec allocation vérifiée. Les choix étrangers à la demande ne sont pas utilisés. | +<br>`usable_decisions_survive_large_bodies_and_optional_provider_metadata` |
| 3. Blocage retiré | Indications facultatives de la réponse | Une réponse dont les choix sont valides reste exploitable malgré un modèle absent ou long, un signal de troncature ou des options fusionnées. Le signal donne un avertissement. Une question sans réponse conserve le mécanisme de reprise. | 01, 02, 03<br>`systemone_keeps_valid_choices_and_usage_when_input_is_partial` |

</details>

<a id="bridge-telegram"></a>

### `bridge.telegram` · Telegram

Déclaré · 16 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Métadonnées stockées | Identifiant et nom tiennent dans varchar(512), type dans varchar(255) en caractères. Si une pièce ne possède pas de référence exploitable, garder le reste du message. | 09, 10 |
| 1. Contrainte démontrée | Pagination et découpage Telegram | La requête getUpdates accepte au plus 100 mises à jour et sendMessage 4 096 caractères. Les pages et morceaux se succèdent. Le prochain curseur du journal doit être représentable en i64. | + |
| 1. Contrainte démontrée | Webhook et polling | Telegram ne délivre pas getUpdates tant qu’un webhook est installé. Ne pas avancer le curseur sans résultat confirmé. | 04 |
| 2. Réglage existant | Relève et fichiers | MESSENGER_TELEGRAM_POLL_TIMEOUT_S, MESSENGER_TELEGRAM_UPDATE_MAX_AGE_SECONDS et MESSENGER_CONTENT_MAX_MB restent appliqués. | + |
| 3. Blocage retiré | Albums, légendes et groupes | Plus de 20 fichiers ne suppriment plus le message. Une légende exploitable reste disponible même si la pièce dépasse le réglage. Le groupe autorisé passe en respectant les listes, la mention ou la réponse et le consentement courant. | 08, 11, 12, 13<br>`telegram_settles_album_from_pending_cursor_and_filters_attachments` |
| 3. Blocage retiré | Attentes et taille du transfert | Délais locaux 10, 30, 120 s et marge de 10 s retirés. Une limitation explicite HTTP 429 suit retry_after sans raccourcir l’attente à une minute ni abandon après trois refus. La taille admissible réelle vient du serveur et du réglage, sans second seuil de 20 Mo. | + |
| 3. Blocage retiré | Enveloppe, taille du lot et jeton | Fin des 16 Mio par réponse, du rejet de tout lot de plus de 100 mises à jour et de la limite locale à 256 octets pour le jeton. L’identité du bot et le chemin du serveur restent vérifiés. | 01, 02, 05<br>`telegram_accepts_a_large_envelope_and_defers_to_the_bot_api_for_token_length` |
| Notes hors limites | Compte, album, destination et accusé | Préserver le bot, le même auteur et la salle de l’album, le chemin du compte et la destination. Si le fournisseur a pu envoyer le message sans accusé fiable, aucun renvoi automatique. | 03, 06, 14, 15, 16 |
| Notes hors limites | Source entrante | Les comptes automatiques, échos du bot et cibles hors autorisation restent exclus. Une observation doit avoir une salle, un auteur et un identifiant de message. | 07 |

</details>

<a id="bridge-together"></a>

### `bridge.together` · Together

Déclaré · 0 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Température minimale | La plage décrite par Together commence à 0. Conservation du plancher existant. Test avec une valeur négative. | +<br>`mod.rs` · [Contrat](https://docs.together.ai/reference/chat-completions) |
| 3. Blocage retiré | Température maximale de Chat Completions | Le plafond de 2 repris de Python ne figure pas dans le contrat Together. Le texte décrit une plage de 0 à 1 sans spécifier de rejet au-delà. Aucune nouvelle borne à 1. Le test vérifie que le client peut transmettre 3 au fournisseur, qui peut refuser cette valeur. | +<br>`mod.rs` · [Contrat](https://docs.together.ai/reference/chat-completions) |

</details>

<a id="bridge-whatsapp"></a>

### `bridge.whatsapp` · WhatsApp

Déclaré · 11 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Règles WhatsApp Cloud | Les messages texte sont fractionnés à 4 096 caractères. Hors de la fenêtre de service de 24 h, WhatsApp exige un modèle autorisé. Le fournisseur tranche sur le contenu du modèle. | + |
| 2. Réglage existant | MESSENGER_WHATSAPP_WEBHOOK_MAX_BYTES et MESSENGER_WHATSAPP_HTTP_TIMEOUT_S | Les plafonds explicites du webhook et des requêtes Graph restent appliqués. La vérification de signature porte toujours sur les octets reçus. | + |
| 3. Blocage retiré | Accusé de réception | Une identification numérique ou répétée à l’identique est utilisable. Des identifiants contradictoires, une réponse vide ou le statut failed ne prouvent pas le succès. | 10 |
| 3. Blocage retiré | Conversation occupée | Un autre tour occupé peut différer durablement le message signé. La file reprend cette observation précise. Aucun acquittement de réussite si l’écriture ou l’autorisation requise est indéterminée. | 03<br>`postgres_external_telegram_round_keeps_consent_scope_and_freezes_exact_inputs` |
| 3. Blocage retiré | Expéditeur sans numéro de téléphone | Le champ officiel from_user_id est utilisable quand from est absent. Le pays et le préfixe de l’identifiant sont conservés. Une autorisation portant sur un numéro ne vaut jamais pour un identifiant professionnel contenant les mêmes chiffres. | +<br>`verifies_exact_payload_and_limits_stream_even_without_declared_length` |
| 3. Blocage retiré | Média | Un identifiant non numérique exploitable comme segment est admis. La référence retournée doit toujours correspondre à la demande. Le téléchargement perd son délai local de 120 s et respecte la limite de ressource existante. | 06 |
| 3. Blocage retiré | Réception | Un identifiant numérique exact et un corps texte scalaire, même 0, ne sont plus ignorés. Une chaîne vide sans pièce jointe n’apporte aucune entrée. Les expéditeurs restent soumis à la liste autorisée. | 02<br>`verifies_exact_payload_and_limits_stream_even_without_declared_length` |
| 3. Blocage retiré | Réponse du serveur Graph | Les réponses de profil et de livraison ne s’arrêtent plus à 65 536 octets. Les deux lectures passent par le lecteur JSON sans plafond supplémentaire. | 05, 09<br>`postgres_whatsapp_push_replay_preserves_media_without_caption_and_contact_consent` |
| 3. Blocage retiré | Réponse hors fenêtre | Un gabarit configuré peut servir à chaque partie de la réponse. Chaque envoi dispose de son propre reçu. Un échec indéterminé ne déclenche pas de nouvelle émission automatique. | 08<br>`postgres_whatsapp_push_replay_preserves_media_without_caption_and_contact_consent` |
| 3. Blocage retiré | Version de Graph | Le nom de version est un segment de chemin et ne doit plus suivre un motif local v suivi de chiffres. Le serveur autorisé, le numéro du compte et les identifiants restent vérifiés. | 01 |
| Notes hors limites | Identité et envois multiples | Le jeton ne peut quitter l’origine autorisée. Vérification du numéro Graph et du compte avant de lire l’archive. Chaque partie de la réponse reste liée au destinataire, au compte et au gabarit approuvés. | 04, 07, 11 |

</details>

<a id="bridge-xai"></a>

### `bridge.xai` · xAI

Déclaré · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Plage envoyée à Grok | Les deux API acceptent 0 à 2. Le fournisseur limite lui-même l’échantillonnage à 1. Galaris continue de transmettre 1,5 et ramène 2,5 à 2. | +<br>`mod.rs` · [Contrat](https://docs.grok.com/developers/rest-api-reference/inference/chat-completions) · [Contrat](https://docs.grok.com/developers/rest-api-reference/inference/responses) |
| 3. Blocage retiré | Effort maximal des modèles Grok | Le profil Python 2.61.0 ne déclarait pas xhigh. Le service accepte ce niveau sur Grok 4.6 et 4.7. Il est transmis sur les deux protocoles sans modifier le modèle ni son réglage par défaut. | 01<br>`mod.rs` · `xai_uses_matching_model_effort_grades_and_preserves_sampling` |

</details>

<a id="core-authorize"></a>

### `core.authorize` · Rôles et autorisations

Déclaré · 2 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Recherche de comptes et affectations | Retrait des plafonds de 200 caractères et 500 résultats par page. L’autorisation et la pagination de la demande sont conservées. | + |
| Notes hors limites | Catalogue et rôles | Les seuils du cache déclenchent une lecture SQL complète. Aucune autorisation ni ligne n’est perdue. | 01, 02 |

</details>

<a id="core-backup-validation"></a>

### `core.backup_validation` · Compatibilité de l’installation avant sauvegarde

Transversal · 6 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Métadonnées Compose | Suppression de la coupure de stdin à 32 Mio. Le lecteur JSON consomme l’entrée jusqu’à sa fin. | 01 |
| Notes hors limites | Identité et cohérence de la sauvegarde | Les montages, le réseau, les secrets et la base doivent correspondre à l’installation ciblée. Les vérifications évitent le remplacement d’une autre base ou une sauvegarde incomplète. | 02, 03, 04, 05, 06 |

</details>

<a id="core-dbadmin"></a>

### `core.dbadmin` · Sauvegarde, restauration et migration

Déclaré · 12 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Restauration et archive | Espace requis par les fichiers effectivement restaurés, fin du format TAR et présence du répertoire annoncé par l’archive. Pas de marge de confort ajoutée. | 02, 04, 05, 06 |
| 2. Réglage existant | DBADMIN_COMMAND_TIMEOUT_SECONDS | La synchronisation conserve le délai configuré pour ses requêtes, y compris pour le verrou consultatif partagé. La valeur zéro laisse la durée ouverte. | +<br>`core/dbadmin/mod.rs` · `back/tests/dbadmin/populated.sh` |
| 3. Blocage retiré | Connexion aux utilitaires de sauvegarde et diagnostics | Retrait du délai de connexion forcé de 10 s et de la coupe des diagnostics à 8 000 caractères. L’identité de la cible reste contrôlée et les secrets restent masqués dans l’intégralité du message. | +<br>`backup/postgres.rs` · `native_backup_redacts_installed_credentials_and_rejects_connection_strings` |
| 3. Blocage retiré | Détails du diagnostic | Le centre d’un diagnostic au-delà de 4 000 caractères reste visible. Le mot de passe est masqué partout et le caractère nul est écarté. | +<br>`diagnostics.rs` · `preserves_entire_diagnostic_and_masks_credentials` |
| 3. Blocage retiré | Vérification préalable de la base | Fin des deux coupures à 10 s sur la connexion et les requêtes. La session reste en lecture seule. La base et la clé attendues doivent toujours être reconnues. | +<br>`volume.rs` |
| Notes hors limites | Protection des données et reprises | L’exclusion mutuelle protège la permutation des bases. Les autres contrôles portent sur les droits, la provenance, la cible et l’état transactionnel de la restauration ou migration hors ligne. | 01, 03, 07, 08, 09, 10, 11, 12 |

</details>

<a id="core-editorial"></a>

### `core.editorial` · Contenu HTML et instructions

Transversal · 0 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Attributs de présentation | Suppression des maxima de taille d’image, de carte, de largeur et de taille de police. La syntaxe, les sources autorisées et l’isolation des documents demeurent vérifiées. | + |
| 3. Blocage retiré | Texte long, nombre de balises et imbrication | Les paragraphes, instructions, blocs HTML et équations ne sont plus refusés à 100 000 caractères, 2 000 000 octets, 500 000 caractères visibles, 50 000 éléments, 64 niveaux ou 10 000 caractères par formule. Les parcours et la libération de l’arbre sont itératifs. | +<br>`long_and_deep_content_does_not_depend_on_the_thread_stack` |

</details>

<a id="core-health"></a>

### `core.health` · Disponibilité et bascule

Transversal · 2 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Identifiant de propriétaire | Le contrôleur de bascule écrit exactement les douze premiers chiffres hexadécimaux du conteneur dans le fichier de propriété. Une autre valeur ne pourrait pas activer ce serveur. Voir bin/online-update.sh. | 02 |
| 3. Blocage retiré | Âge de la dernière mesure | Un moniteur vivant ne rend plus le service indisponible sur le seul constat d’un retard de 30 secondes. Le retard reste visible. Un superviseur réellement arrêté ou une défaillance critique rend toujours la sonde négative. | +<br>`health.rs` · `readiness_reports_actual_worker_exit_without_owning_domain_recovery` |
| 3. Blocage retiré | Collecte par app.progress_metrics | La collecte des mesures de progression et de stockage ne s’interrompt plus après 10 s. Deux cycles ne se chevauchent pas. Une demande d’arrêt interrompt aussi une collecte en cours. | +<br>`app/progress_metrics.rs` · `runtime_progress_shutdown_interrupts_an_active_sample` |
| 3. Blocage retiré | Disponibilité PostgreSQL | Suppression du verdict négatif après 2 s alors que le pool ou la requête peut encore réussir. Les erreurs PostgreSQL et les délais configurés restent observés. La sonde de vie reste indépendante de la base. | +<br>`core/health.rs` · `health_http_liveness_does_not_depend_on_the_pool_but_readiness_does` |
| Notes hors limites | Bascule de serveur | La suspension des nouvelles réservations empêche deux générations du serveur de prendre les mêmes travaux. | 01 |

</details>

<a id="core-http"></a>

### `core.http` · Accès HTTP

Transversal · 4 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 2. Réglage existant | HTTP_RATE_LIMIT_PER_MINUTE | La politique existante par client et route reste appliquée, y compris si plusieurs méthodes partagent une route. | 02 |
| 3. Blocage retiré | Actualisation et métriques | Retrait des échéances de 3 s et de 750 ms. La tâche d’actualisation reste annulable et conserve l’ancienne valeur en cas d’erreur réelle. | 03, 04 |
| 3. Blocage retiré | Contrat OpenAPI des opérations corrigées | Le contrat diffusé aux clients n’annonce plus les anciens seuils des champs et pages concernés. Les valeurs par défaut, types, permissions et tailles imposées par le stockage ou le protocole sont distincts. L’indice de média WebRTC peut couvrir tout l’entier non signé de 16 bits utilisé par l’adaptateur. | +<br>`openapi/public.json` · `public_openapi_distinguishes_page_defaults_and_storage_constraints` |
| 3. Blocage retiré | Corps HTTP | Désactivation du plafond implicite Axum à 2 Mio et des seuils locaux de l’enveloppe HTTP. Les modules appliquent les réglages effectifs du contenu. Voir back/main.rs et back/core/http.rs. | + |
| 3. Blocage retiré | Nombre d’IP actives | Une adresse nouvelle était rejetée après 16 384 clients différents. Seuls les compteurs expirés sont retirés. Aucun client actif ne perd son quota. | 01<br>`endpoint_capacity_expires_without_evicting_active_counters` |

</details>

<a id="core-outbound-https"></a>

### `core.outbound_https` · Requêtes HTTPS sortantes

Transversal · 2 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Connexion et transfert | Retrait des chronomètres imposés aux consommateurs HTTPS. L’arrêt du serveur reste traité par les appelants concernés. | + |
| 3. Blocage retiré | Taille d’URL et adresses DNS | Retrait des 8 192 octets et des 32 réponses DNS. Toutes les adresses sont vérifiées puis épinglées. Les contrôles d’origine, de port, d’identifiants et d’accès au réseau interne restent actifs. | 01, 02<br>`accepts_long_signed_paths_without_accepting_userinfo` |

</details>

<a id="core-params"></a>

### `core.params` · Paramètres et consignes

Déclaré · 4 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Valeurs entières | Représentation i64 du moteur de paramètres. Un nombre non représentable ne peut pas être utilisé tel quel. | 04 |
| 2. Réglage existant | Catalogue des réglages | Les bornes et valeurs définies par le contrat des réglages explicites sont conservées. | + |
| 3. Blocage retiré | Syntaxe des prompts personnalisés | Les balises connues et appariées fonctionnent. Un exemple en ligne, une condition inconnue ou une balise isolée restent du texte, sans erreur à la sauvegarde ni au lancement. | 01, 02, 03<br>`conditional_prompt_evaluates_only_matching_blocks_and_preserves_literal_text` |

</details>

<a id="core-settings"></a>

### `core.settings` · Configuration du serveur

Transversal · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Taille totale du pool | Le pilote reçoit un nombre de connexions de type u32. Une addition débordante n’est pas représentable. | 01 |
| 2. Réglage existant | DB_POOL_TIMEOUT, DB_STATEMENT_TIMEOUT_MS et DB_LOCK_TIMEOUT_MS | Les limites existantes du pool et des sessions PostgreSQL restent réglables. La maintenance des journaux, les sondes et la collecte de mesures n’ajoutent plus de délai local plus court. | +<br>`core/settings.rs` · `core/dbadmin/driver/postgresql/connection.rs` |

</details>

<a id="core-storage"></a>

### `core.storage` · Stockage

Déclaré · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Nom enregistré | Les colonnes files.name et files.original_name sont en varchar(512), comme process_run_files.name. Les noms de chemins et de contrôle restent refusés. | + |
| 3. Blocage retiré | Nom de fichier avant normalisation | La vérification s’effectue après suppression des blancs de bord et normalisation Unicode NFC. Retrait du seuil de 500 et des découpes au chargement. | 01<br>`file_display_names_preserve_unicode_without_path_components` |

</details>

<a id="core-team"></a>

### `core.team` · Équipes

Déclaré · 1 constat dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 3. Blocage retiré | Fiche et annuaire | Les colonnes name et description n’ont pas les maxima de 255 et 4 000 caractères. Ces bornes et celles de recherche et de pagination ont été retirées. | + |
| Notes hors limites | Catalogue des équipes | Au-delà de 500 équipes ou de la capacité du cache, la demande utilise une page SQL. Cette bascule préserve les résultats. | 01 |

</details>

<a id="core-user"></a>

### `core.user` · Comptes et sessions

Déclaré · 5 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Champs d’identité | Le stockage impose 100 caractères pour le nom affiché, le libellé de jeton et la clé d’aide, et 512 pour le client de session. Le moteur bcrypt ne distingue pas les octets au-delà de 72. | + |
| 3. Blocage retiré | Adresse d’un compte | Le compte n’est plus rejeté à 64 ou 254 octets. L’adresse avec nom affiché est normalisée. Les contrôles des caractères de commande et du domaine demeurent. | 03 |
| 3. Blocage retiré | Avatar et annuaires | Suppression des 5 Mo de l’avatar, de la taille des formulaires, des recherches de 200 caractères et des coupures à 50 ou 500 comptes. Les privilèges et l’identification du contenu restent exigés. | + |
| 3. Blocage retiré | Courrier de la plateforme | Suppression du délai global de 8 s, des 128 Kio de réponse ou de trace, des 64 lignes et des huit défis Kerberos. Lecture et écriture simultanées pour éviter le blocage des tubes du processus. | 04, 05 |
| 3. Blocage retiré | Délai du relais SMTP de la plateforme | Fin du rejet après huit secondes d’attente. En cas d’annulation, la connexion du relais Kerberos est fermée et le processus de transmission est arrêté. Une autre méthode d’authentification n’est essayée qu’après un refus avant l’envoi du corps. | +<br>`smtp.rs` · `smtp/kerberos.rs` · `core::user::smtp` |
| 3. Blocage retiré | Saturation des tentatives par IP | Suppression du rejet de la 16 385ᵉ IP, sans effacer les compteurs encore actifs des autres clients. | 02 |
| Notes hors limites | Authentification | Les dix tentatives de connexion par minute proviennent de Python. La protection est partagée par les deux formes de connexion au même compte. Elle ne s’applique pas aux traitements métier. | 01 |

</details>

<a id="core-websocket"></a>

### `core.websocket` · Temps réel

Transversal · 4 constats dans le comparatif initial.

<details>
<summary>Décisions, justifications et repères</summary>

| Catégorie | Contrôle | Décision et motif | Repères |
|---|---|---|---|
| 1. Contrainte démontrée | Allocation d’une trame entrante | Tungstenite réserve dès l’en-tête le nombre d’octets déclaré. Une réservation qui dépasse la mémoire adressable, la machine ou le conteneur peut faire tomber le processus. Le seuil découle de ces capacités. | + |
| 1. Contrainte démontrée | Relais PostgreSQL | Le serveur fourni accepte les notifications strictement inférieures à 8 000 octets. Seuil aligné à 7 999. Les projections longues se transmettent par référence autorisée. | 02 |
| 3. Blocage retiré | Salles, abonnements et messages | Retrait des 512 octets par ressource, 128 abonnements, 128 caractères par événement, 8 192 octets par jeton et 32 Kio de message. Vérification des salles et des droits conservée. | 01<br>`subscriptions_and_room_names_are_authorized_without_size_quotas` |
| Notes hors limites | Files et concurrence | Les groupes de huit et la file de 64 temporisent le traitement des notifications. Ils ne refusent aucune demande supplémentaire. | 03, 04 |

</details>

## Sources techniques

Les repères des fichiers Python et Rust sont disponibles dans le relevé comparatif. Les contraintes externes se lisent avec le protocole et la version de l’outil réellement employés.

- [Telegram · getUpdates](https://core.telegram.org/bots/api#getupdates)
- [Telegram · sendMessage](https://core.telegram.org/bots/api#sendmessage)
- [Telegram · délai de reprise](https://core.telegram.org/bots/api#responseparameters)
- [OneBot · messages et expéditeur](https://github.com/botuniverse/onebot-11/blob/master/event/message.md)
- [OneBot · codes CQ](https://github.com/botuniverse/onebot-11/blob/master/message/string.md)
- [OneBot · écho WebSocket](https://github.com/botuniverse/onebot-11/blob/master/communication/ws.md)
- [OneBot · codes de réponse](https://github.com/botuniverse/onebot-11/blob/master/communication/http.md)
- [ElevenLabs · effets](https://elevenlabs.io/docs/api-reference/text-to-sound-effects/convert)
- [ElevenLabs · musique](https://elevenlabs.io/docs/api-reference/music/compose)
- [ElevenLabs · plans](https://elevenlabs.io/eleven-music-api)
- [SunoAPI · musique](https://docs.sunoapi.org/suno-api/generate-music)
- [SunoAPI · sons](https://docs.sunoapi.org/suno-api/generate-sounds)
- [LibreOffice · canal local](https://raw.githubusercontent.com/LibreOffice/core/master/sal/osl/unx/pipe.cxx)
- [Linux · Landlock](https://docs.kernel.org/userspace-api/landlock.html)
- [Matrix · identifiants, voix et contenu](https://spec.matrix.org/latest/client-server-api/)
- [Matrix · durée de validité annoncée](https://spec.matrix.org/latest/client-server-api/#mcallinvite)
- [Matrix · identifiants de médias](https://spec.matrix.org/latest/client-server-api/#matrix-content-mxc-uris)
- [WhatsApp · envoi de messages texte](https://developers.facebook.com/documentation/business-messaging/whatsapp/messages/text-messages)
- [WhatsApp · fenêtre de service](https://developers.facebook.com/documentation/business-messaging/whatsapp/messages/send-messages)
- [Nextcloud Talk · messages, pagination et capacités](https://nextcloud-talk.readthedocs.io/en/latest/chat/)
- [Nextcloud Talk · conversations](https://nextcloud-talk.readthedocs.io/en/latest/conversation/)
- [WhatsApp · identité liée au compte professionnel](https://developers.facebook.com/documentation/business-messaging/whatsapp/business-scoped-user-ids)
- [Nextcloud Talk · types de conversation et acteurs](https://nextcloud-talk.readthedocs.io/en/latest/constants/)
- [OpenAI · ajout de PCM à un échange temps réel](https://developers.openai.com/api/reference/resources/realtime/client-events)
- [ElevenLabs · durée d’inactivité négociée pour la synthèse](https://elevenlabs.io/docs/api-reference/text-to-speech/v-1-text-to-speech-voice-id-stream-input)
- [ElevenLabs · transcription](https://elevenlabs.io/docs/api-reference/speech-to-text/v-1-speech-to-text-realtime)
- [ElevenLabs · segments et validation](https://elevenlabs.io/docs/developers/guides/cookbooks/speech-to-text/realtime/transcripts-and-commit-strategies)
- [ElevenLabs · paramètres de voix](https://elevenlabs.io/docs/api-reference/voices/settings/get)
- [Azure · valeurs suggérées de prosodie](https://learn.microsoft.com/en-us/azure/ai-services/speech-service/speech-synthesis-markup-voice#adjust-prosody)
- [Codex · validité du code de connexion](https://raw.githubusercontent.com/openai/codex/main/codex-rs/login/src/device_code_auth.rs)
- [OAuth · RFC 8628 § 3.2](https://www.rfc-editor.org/rfc/rfc8628.html#section-3.2)
- [Web Push · taille minimale acceptée par le service, RFC 8030 § 7.2](https://www.rfc-editor.org/rfc/rfc8030.html#section-7.2)
- [Web Push · enregistrement unique, RFC 8291 § 4](https://www.rfc-editor.org/rfc/rfc8291.html#section-4)
- [Web Push · champ rs sur quatre octets, RFC 8188 § 2.1](https://www.rfc-editor.org/rfc/rfc8188.html#section-2.1)
- [CardDAV, une seule fiche par ressource et taille fixée par le serveur](https://www.rfc-editor.org/rfc/rfc6352.html#section-6.2.3)
- [vCard, délimiteurs et lignes repliées](https://www.rfc-editor.org/rfc/rfc6350.html#section-3.3)
- [pgvector, vecteur 16 000 dimensions](https://github.com/pgvector/pgvector#vector-type)
- [SMTP, taille des chemins à l’envoi](https://www.rfc-editor.org/rfc/rfc5321.html#section-4.5.3.1)
- [Google Calendar, propriétés étendues par événement](https://developers.google.com/workspace/calendar/api/guides/extended-properties#limits)
- [Google Calendar, rappels](https://developers.google.com/workspace/calendar/api/v3/reference/events)
- [Microsoft Graph, format des événements et du rappel](https://learn.microsoft.com/en-us/graph/api/resources/event?view=graph-rest-1.0)
- [iCalendar, types des bornes, fuseaux et règles de récurrence](https://www.rfc-editor.org/rfc/rfc5545.html)
- [WebDAV, XML et encodages](https://www.rfc-editor.org/rfc/rfc4918.html)
- [HTTP, validateur de version et If-Match](https://www.rfc-editor.org/rfc/rfc9110.html#section-8.8.3)
- [Samba, client SMB](https://www.samba.org/samba/docs/current/man-html/smbclient.1.html)
- [Cookies, sélection du chemin](https://www.rfc-editor.org/rfc/rfc6265.html#section-5.1.4)
- [n8n, pagination](https://docs.n8n.io/connect/n8n-api/pagination/)
- [n8n, unicité d’un chemin de webhook par méthode](https://docs.n8n.io/integrations/builtin/core-nodes/n8n-nodes-base.webhook/common-issues/#only-one-webhook-per-path-and-method)
- [xAI et modèles de raisonnement](https://docs.x.ai/developers/model-capabilities/text/reasoning)
- [Ollama, API du serveur](https://github.com/ollama/ollama/blob/main/server/routes.go)
- [DeepSeek, Chat Completions](https://api-docs.deepseek.com/api/create-chat-completion/)
- [DeepSeek, Responses API](https://api-docs.deepseek.com/guides/responses_api/)
- [Ollama, identifiants de modèles](https://github.com/ollama/ollama/blob/main/types/model/name.go)
- [Hugging Face, calcul de vecteurs](https://huggingface.co/docs/inference-providers/en/tasks/feature-extraction)
- [reqwest, délais du client](https://docs.rs/reqwest/0.13.5/reqwest/struct.ClientBuilder.html#method.timeout)
- [app.llm · Échantillonnage Anthropic](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration#sampling-parameters)
- [bridge.n8n · Taille d’une page de l’API](https://docs.n8n.io/connect/n8n-api/pagination.md)
- [bridge.ollama · Température de Chat Completions](https://github.com/ollama/ollama/blob/main/openai/openai.go)
- [bridge.xai · Plage envoyée à Grok](https://docs.grok.com/developers/rest-api-reference/inference/chat-completions)
- [bridge.xai · Plage envoyée à Grok](https://docs.grok.com/developers/rest-api-reference/inference/responses)
- [bridge.groq · Température de génération](https://console.groq.com/docs/api-reference)
- [bridge.nvidia · Plafond commun à tous les modèles NIM](https://docs.nvidia.com/nim/large-language-models/about-nim-llm/release-notes/)
- [bridge.nvidia · Température minimale](https://docs.api.nvidia.com/nim/reference/openai-gpt-oss-20b-infer)
- [bridge.nvidia · Température minimale](https://docs.api.nvidia.com/nim/reference/mistralai-mistral-large-4-1t-a52b-infer)
- [bridge.together · Température maximale de Chat Completions](https://docs.together.ai/reference/chat-completions)
- [bridge.fireworks · Température de génération](https://docs.fireworks.ai/api-reference/post-chatcompletions)
- [bridge.fireworks · Température de génération](https://docs.fireworks.ai/api-reference/post-responses)
- [OpenAI Realtime, événements de création et de mise à jour](https://developers.openai.com/api/docs/guides/realtime-conversations)
