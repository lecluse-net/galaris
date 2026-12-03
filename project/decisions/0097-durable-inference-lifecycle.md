# ADR 0097 — Cycle de vie durable des inférences

- Statut : Accepted
- Date : 2026-09-14
- Complète [0095](0095-pydantic-ai-request-ownership.md) et précise les changements de compatibilité de [0088](0088-provider-request-parameters.md).

## Contrat réalisé

`app.llm.facade` expose `start_inference`, `read_inference`, `control_inference` et
`stream_inference`. Les requêtes texte, structurées et de protocole sont versionnées dans
`app.llm.contracts`. Une inférence est admise et committée avant son exécution autonome.
Une identité d’admission réutilisée doit conserver la même requête et la même autorité.

`LLMInference` possède la requête figée, l’autorité du demandeur et la génération courante.
`LLMInferenceAttempt` possède le lease, le résultat terminal et les appels physiques associés.
`LLMInferenceCommand` conserve les reçus idempotents. `LLMCall` reste l’autorité de facturation ;
`LLMCallEvent` conserve requêtes, messages, résultats et trames de protocole. Ces tables sont
déclaratives et convergent par DbAdmin. Le journal de flux reste disponible pendant
l’exécution et dix minutes après la clôture de l’appel et de sa tentative durable.
La rétention des autres détails s’applique après sept jours par défaut et attend la fin de
leurs usages. La ligne de l’appel conserve ses coûts et ses durées.

Le worker est supervisé au démarrage de l’application. Ses transactions d’admission, heartbeat
et journalisation sont indépendantes et courtes. Il restaure l’autorité et la corrélation
enregistrées, sans hériter du contexte du premier appelant. La perte du lease ferme les appels
abandonnés et invalide les écritures tardives ; elle ne relance jamais implicitement le fournisseur.

Le stream d’une tentative publie les messages persistés puis un unique `AIResult` terminal.
Le curseur permet une reconnexion sans nouvelle génération. Après expiration des événements,
le flux d’une tentative terminée peut encore renvoyer son résultat terminal. Fermer cet
abonnement laisse le worker travailler. Les adaptateurs synchrones et HTTP conservent leur contrat
d’annulation : abandonner leur appel demande l’arrêt et conserve les fragments déjà écrits.

`pause` et `stop` interrompent aussi un fournisseur silencieux. `resume` crée une nouvelle
tentative d’une inférence suspendue ou interrompue ; il soumet de nouveau la requête figée et
ne prétend pas reprendre le calcul interne du fournisseur. `replay` crée une autre inférence
liée à l’originale. Les anciennes tentatives et leurs résultats restent immuables.
Cette couche ne réalise aucun effet d’outil ; les harnais et leurs checkpoints conservent ce rôle.

Les sorties structurées utilisent un registre de types et validateurs possédé par le code.
La requête conserve la clé versionnée, le schéma, le mode et le contexte de validation JSON.
Un contrat inconnu ou un schéma incompatible est refusé ; les validateurs contextuels sont
reconstruits pour chaque demande. Dispatcher, Briefing et le pilote Memory du Lab utilisent
ces adaptateurs en préservant les retries de validation, les URI et les coûts.

Les routes sous `/api/llm/openai/inferences` exposent création, lecture, commandes et SSE.
Elles exigent l’authentification LLM et vérifient le demandeur ou le périmètre de gestion.
La création autonome HTTP refuse les corrélations de runtime ; celles-ci passent par le
gateway existant. Les réponses Chat/Responses portent `X-Galaris-Inference-Id`.

## Paramètres et protocoles

Les tables locales de familles et versions supprimées sont remplacées par les profils SDK
et les politiques d’endpoint. Un routeur sans résolveur officiel ne reçoit plus un profil
déduit d’un préfixe ou emprunté à un autre fournisseur. Les extensions inconnues passent au
fournisseur ; cela remplace volontairement leur rejet local systématique et les plafonnements
d’effort propres aux versions de modèles. Les assertions de ces anciennes tables ne sont plus
un contrat ; les tests conservent les garanties de contenu, budgets, outils et sorties structurées.

Après un HTTP 400/422 contenant un code de paramètre non supporté et son chemin explicite,
le gateway peut retirer ce réglage optionnel puis réessayer. Chaque essai retire un champ
existant : cette négociation est bornée. Elle ne retire ni budget, ni outil, ni schéma et ne
se déclenche pas sur un timeout, un 429 ou un stream partiel. Le repli Perplexity Responses
vers Chat est confié au `FallbackModel` SDK sur les statuts de refus déclarés par le bridge,
sans découper le nom du modèle. Les contraintes propres aux endpoints restent actives.

### Transport Rust des inférences agentiques en développement

L’admission enregistre le choix du transport pour les appels de réponse du Chat texte
d’un agent configuré avec le pilote Rust et un modèle DeepSeek ou OpenRouter compatible.
Le worker réutilise ce choix lors d’une nouvelle tentative. Les requêtes antérieures
utilisent le transport habituel. La passerelle applique les autorisations, les limites
et la comptabilité communes avant et après l’appel HTTP. En cas d’interruption du
tour, elle ferme l’appel et le processus Rust qui le porte.

Le pilote v6 recompose les événements SSE Responses et Chat Completions avant leur
journalisation. Pydantic AI construit les requêtes à partir de l’historique, traduit
les événements en messages et orchestre les outils. Les réponses multimodales,
vocales et Deep gardent leur transport actuel.

En développement, une décision structurée du Dispatcher rattachée à une Task
ou à un tour de conversation enregistre les modèles admis utilisant Rust, y compris
le modèle secondaire lorsqu’il est éligible. Le Planner choisit le même transport
à l’admission de chacune de ses requêtes de décomposition, de reprise ou de synthèse.
Ces usages sont indépendants du harnais d’exécution. Pydantic AI valide les sorties,
conserve le budget de correction et renvoie ses retours au modèle. Les requêtes
structurées historiques conservent leur transport par défaut.

Le pilote v7 prend en charge un tour de Chat interne composé d’une seule URI
`galaris://task/<uuid>`. L’agent sélectionne le pilote Rust et OpenRouter
Responses fournit le modèle. Rust assemble et vérifie les fragments de la demande
`task_get`, limite la lecture à l’URI du message et prolonge l’échange avec le reçu.
Le service Tâches applique sa portée, le mode de la fonction et le budget du tour.

Le pilote v8 prend aussi en charge une demande de comparaison de deux Tasks
explicitement désignées. Rust assemble les appels, vérifie que chaque cible et
chaque identifiant d’appel sont distincts et associe chaque réponse à son
identifiant. Les lectures s’exécutent successivement. Un reçu enregistré est
réutilisé après interruption et réautorisation. La lecture en cours au moment
d’une interruption peut être réexécutée si son reçu n’a pas été sauvegardé.
Une Task qui échappe à la portée de l’agent produit un refus sans données
métier. Si l’accès à une Task déjà lue a été révoqué, la reprise échoue avant
de renvoyer le reçu au modèle.

Le pilote v9 accepte un appel natif `task_run` dans une demande explicite de
création. Rust valide les arguments exacts et suspend le tour si l’outil attend
une autorisation. Le checkpoint chiffré lie l’identité d’opération, les
arguments, l’appel fournisseur et la continuation d’autorisation. À la reprise,
le runtime relit ce checkpoint et réutilise la même identité d’opération.
Le domaine Conversation récupère la création par le lien canonique du tour
et l’empreinte des arguments. Si le lien prouve une création committée, le
runtime peut achever la demande d’autorisation et accuser réception de la
Task existante. Une autorisation consommée sans preuve reste en erreur.

Le pilote v10 fait préparer l’objectif d’une Task par Rust après cette
autorisation lorsque le profil fournit un modèle OpenRouter Responses
compatible. Chaque réponse structurée traverse la passerelle durable et garde
la lignée du tour avec le motif `conversation.task_objective`. Rust relie la
correction à l’appel fournisseur et limite la préparation à trois requêtes. Le
domaine fournit les références littérales et décodées selon le contrat
éditorial. Rust utilise ces projections pour vérifier les URI de l’objectif,
le verbatim de la demande et le contexte de chaque cible, puis retient l’URI
exacte si la citation du contexte était paraphrasée. Un nouveau message peut
interrompre la préparation et fermer le flux avant l’écriture. La garde de
fraîcheur du tour s’applique à la création.

Le pilote v11 fige aussi l’emploi de la boucle Rust dans l’inférence durable
du Dispatcher texte. Le sous-processus traite la sortie de l’outil pour une
Task ou le JSON de la réponse du modèle pour le Chat. Il vérifie les valeurs
du schéma et commande les corrections dans le budget de la requête.
L’adaptateur conserve le modèle secondaire après un repli et les appels
restent rattachés à la même tentative d’inférence. Le contrat enregistré
normalise encore la sortie et les règles de routage s’appliquent après
l’inférence. Un arrêt ferme le flux fournisseur et le sous-processus.

Le checkpoint chiffré lie le reçu à la tâche, au modèle et à la connexion fournisseur.
Si le worker s’arrête après la sauvegarde du reçu et avant l’admission de la
réponse, le suivant vérifie les droits courants et reprend avec ce reçu. Une réponse
déjà sauvegardée peut être livrée après reprise. Le checkpoint enregistre aussi
l’identité de l’inférence finale et de sa tentative de conversation avant son
admission. En cas d’arrêt avant la sauvegarde du résultat du tour, Galaris vérifie
la requête complète et le résultat terminal, puis Rust relit le flux conservé.
Cette lecture réutilise la comptabilité et le reçu existants. Si l’inférence a
été interrompue ou si le flux a été purgé, la reprise échoue sans nouvel appel.
La livraison garde le contrôle de bail habituel.

## Limites et preuves

Ce lot ne réalise pas toutes les signatures prospectives du plan initial : création différée,
révision attendue, échéance globale et généralisation aux médias restent des extensions séparées.
La reprise est une nouvelle tentative, potentiellement facturable ; ce n’est pas une garantie
de reprise token par token. Les comptes fournisseurs réels restent à qualifier dans leur contexte.

Les scénarios `test_text_inference`, `test_structured_inference`, `test_protocol_inference`,
`test_inference_lifecycle`, `test_dispatcher_inference` et `test_briefing_inference` vérifient
la persistance PostgreSQL, les refus d’accès, les sorties SDK, les annulations, la concurrence,
les erreurs, la reprise, la relecture et la conservation des coûts. Les transports externes
sont simulés ; les services internes du parcours et la base sont réels. La qualification finale
est le rapport de `make validate` sur l’instantané du code courant.
