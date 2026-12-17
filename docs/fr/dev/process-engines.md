<p align="right"><strong>Français</strong> · <a href="../../en/dev/process-engines.md">English</a></p>

# Intégrer un moteur de processus externe

Le domaine `back/app/process/` possède les définitions et les exécutions. L’intégration n8n fournit un exemple de bridge Rust opérationnel.

## 1. Choisir le parcours

| Besoin | Parcours |
|---|---|
| Appeler un logiciel depuis un workflow n8n existant | Utiliser le [guide n8n](../n8n/README.md) ; aucun nouveau moteur Galaris n'est nécessaire. |
| Relier directement un moteur externe de workflows métier | Ajouter un `bridge.<logiciel>` qui implémente `ProcessEngine`. |
| Obtenir immédiatement une sortie sans suivi durable métier | Exposer un outil MCP dans le domaine ou bridge concerné. |
| Effectuer une opération technique appartenant déjà à un domaine | Garder son état dans ce domaine ; la durée seule ne justifie pas un Process. |

La définition représente un workflow métier, même si le service externe l'expose comme
un seul job. Les conversions isolées, générations multimédia et évaluations du Lab conservent
leur état dans leur domaine propriétaire. Une intégration durable doit permettre de retrouver
l'issue du workflow après une interruption, par lecture distante ou notification rejouable.
Une réponse HTTP perdue ne prouve pas que le traitement n'a pas commencé.

## 2. Responsabilités et identités

`app.process` possède les définitions, runs, événements, jobs de démarrage, transitions,
attentes de travaux et rétention. Le bridge possède la traduction du protocole externe,
l'authentification distante, la validation métier et la normalisation des résultats.
Il ne crée pas un second état canonique et ne modifie pas directement les tables Process.

| Identifiant | Contrat actuel |
|---|---|
| `engine.code` / `Service.code` | Même code stable, par exemple `example` ; le registry sélectionne ce moteur. |
| `engine_process_id` / `workflow_id` | Opération externe ; `workflow_id` est le nom public utilisé au lancement et dans les URI. |
| `ProcessDefinition.id` | Identifiant SQL interne, utilisé par le CRUD administratif. |
| `run.id` | UUID Galaris canonique de l'exécution. |
| `run.engine_run_id` | Référence externe ; unique pour un moteur parmi les runs enregistrés. |
| `run.correlation_id` | Identité stable de livraison, à transmettre au logiciel pour dédupliquer ses effets. |
| `run.callback_token` | Secret propre au run pour ses callbacks et téléchargements ; jamais une sortie métier. |

La base impose l'unicité d'une définition active par `(service_id, engine_process_id)`.
Les appels personnels résolvent pourtant `workflow_id` dans le périmètre de l'agent sans
paramètre moteur. Choisir des identifiants publics distincts entre moteurs, idéalement
avec un préfixe, évite une résolution ambiguë. Une même définition active porte une seule
affectation `agent_id`, éventuellement vide ; elle n'est alors pas lançable par un agent.

Sources : [contrat du moteur](../../../back/app/process/mod.rs),
[schémas](../../../back/app/process/mod.rs),
[modèles](../../../back/app/process/models.rs) et
[flux durable](../architecture/flows/process.md).

## 3. Implémenter le contrat

Suivre la déclaration du module dans `back/modules.rs` et les exports de
`back/bridge/n8n/mod.rs`. Le moteur décrit ses capacités, ses délais et sa
politique d’annulation. Le domaine Process conserve les contrôles d’accès et
les transitions. Séparer la découverte de définitions de leur autorisation.

## 4. Exemple avec n8n

Lire `back/bridge/n8n/engine.rs` et `client.rs` pour la traduction du protocole.
Suivre la soumission dans `back/app/process/external_admission.rs` puis
`external_dispatch.rs`. Le bridge associe la corrélation locale à la référence
distante. Si l’accusé de réception est perdu, rechercher l’exécution distante
avant de relancer. Vérifier le retour par `external_callback.rs` et le traitement
des annulations dans `external_cancel.rs`. n8n déclare une annulation
`best_effort`. Une demande acceptée ne confirme pas l’arrêt physique.

## 5. Enregistrer, configurer et affecter

Déclarer le moteur dans le domaine Process et vérifier les Services annoncés par
`engine_services.rs`. Utiliser les paramètres de connexion standard pour les
identifiants du compte. Vérifier les droits de l’agent et les restrictions de
l’utilisateur avant chaque lancement. Limiter les données transmises aux
entrées autorisées et aux références de fichiers prévues par le contrat.
Ne jamais envoyer le contexte interne complet ni les secrets de connexion.

## 6. Lancement, reprise et erreurs réseau

L'admission écrit un run `queued` et un `ProcessStartJob` avant tout effet externe.
Elle déduplique par clé explicite ou, en son absence, par empreinte d'entrée dans la
fenêtre `PROCESS_IDEMPOTENCY_WINDOW_SECONDS` (300 secondes par défaut).
Une clé explicite est unique par agent et définition. La corrélation de livraison reste
la même lors de la reprise du job.

Les workers prennent des leases récupérables avec verrous SQL et traitent jusqu'à quatre
démarrages concurrents par moteur, en répartissant les agents. La persistance du job
survit au redémarrage ; elle ne garantit pas qu'un POST externe n'a été exécuté qu'une fois.
Le service distant doit dédupliquer **avant** tout effet et conserver sa référence et son
résultat. Un registre d'idempotence en mémoire ne suffit pas.

Lever `ProcessEngineError(code, message, retryable=...)` pour une erreur attendue.
Classer les erreurs de validation/authentification comme définitives et les indisponibilités
transitoires selon le protocole. Les démarrages récupérables utilisent un backoff borné
et `PROCESS_START_MAX_RETRIES`. Un effet soumis sous autorisation différée dont la réponse
est perdue peut être classé `unknown` avec `authorization_outcome_unknown`, au lieu
d'être rejoué automatiquement : il faut réconcilier l'issue.

Un échec d'observation ne prouve pas l'échec du job distant. Le polling conserve ses
possibilités de reprise, ajoute un diagnostic et peut passer à `unknown` après dégradation.
`get_run` doit être une lecture répétable ; si une observation déclenche de nouveaux
effets, utiliser les protections d'autorisation et les checkpoints durables appropriés.
Les délais, limites de réponse et diagnostics doivent être bornés dans le client du bridge.

## 7. Statuts, callbacks et annulation

| Statut Galaris | Sens |
|---|---|
| `queued` | Admis ; démarrage ou exécution encore en attente. |
| `running` | Traitement en cours. |
| `waiting` | Job distant en attente d'un événement ou d'une dépendance. |
| `unknown` | Issue ou observation incertaine ; pas un terminal. |
| `cancelling` | Arrêt demandé ; confirmation encore attendue. |
| `success`, `error`, `cancelled` | Terminaux ; sortie et état ne sont pas remplacés par une observation tardive. |

La matrice effective figure dans [les machines d'état](../architecture/state-machines.md)
et `process_service.TRANSITIONS`. Un callback peut terminer le run avant la réponse du
POST initial ; le worker conserve ce terminal. Le polling récupère son état sous verrou
après l'appel distant. La fin résout l'éventuelle travail d'attente, avec reprise idempotente
de cette résolution.

Un service peut envoyer `POST /api/processes/runs/{UUID}/events` avec
`Authorization: Bearer <token du run>`. Le header configuré
`PROCESS_N8N_CALLBACK_AUTH_HEADER` est aussi accepté, malgré son nom spécifique à n8n ;
s'il est présent, il est prioritaire sur Bearer. L'adaptateur décide comment transmettre
l'URL et le token au logiciel ; il n'existe pas d'enveloppe réseau universelle imposée
par `ProcessEngine`.

```json
{
  "event_id": "job-42-completed",
  "status": "success",
  "engine_run_id": "job-42",
  "event_type": "conversion.completed",
  "output": {"result_uri": "https://processor.example/results/report.pdf"},
  "occurred_at": "2026-10-01T10:00:00Z"
}
```

Les callbacks acceptent uniquement `running`, `waiting`, `success`, `error` et
`cancelled`, même si les snapshots de polling ont davantage de statuts.
Pour une erreur, fournir `error: {"code": "conversion_failed", "message": "..."}`.
Conserver le même `event_id` pour la redelivery du même événement : l'unicité est par run.
Les UUID et références de job ne remplacent pas le token.
Les moteurs doivent utiliser les URL de callback sous `/api/processes/`.

Une annulation d'un job encore non soumis peut être locale. Sinon, le moteur reçoit la
demande ; une acceptation HTTP d'arrêt n'est pas une preuve d'arrêt physique.
Si l'annulation est indisponible, le socle ordinaire peut marquer le run localement
`cancelled` avec `remote_may_continue=true`. Les opérations intégrées peuvent refuser
cette annulation et conserver le suivi. Un remplacement de travail reste bloqué tant que
l'arrêt distant reste incertain. Voir [le flux Process](../architecture/flows/process.md).

## 8. Fichiers et provenance

Les entrées utilisent `files=[{"uri": "https://source.example/report.txt",
"description": "Invoice source"}]`. Une URI peut aussi provenir d'un provider
Galaris autorisé ; elle n'accorde pas de droit par elle-même.
Le snapshot conserve l'URI et le nom de la source. Le bridge reçoit des
`ProcessFileRef` avec nom, type, taille, expiration et `download_url`.

Le logiciel télécharge cette URL avec le token du run dans Bearer ou dans le header
configuré. L'accès est limité au fichier, au run et à son expiration, et réutilise le
contexte autorisé de l'agent. La source est matérialisée à la demande dans un temporaire
borné, supprimé après la réponse. La limite Process actuelle est de 512 Mio par fichier ;
le TTL vaut 3 600 secondes par défaut et ne se renouvelle pas automatiquement à chaque
tentative. Ne pas transmettre de chemin hôte ou de credentials provider.

Les sorties volumineuses restent dans un provider adapté ; la sortie JSON conserve leurs
URI et métadonnées, sous les limites du sanitizer. Voir
[les médias et ressources](../architecture/flows/media-resources.md).
Si le logiciel appelle les gateways LLM ou Agent de Galaris, transmettre la corrélation
du ProcessRun selon [le flux Process](../architecture/flows/process.md) et les droits
du token Agent : le token de callback ne donne pas accès à ces gateways.

Une exécution commencée ailleurs peut être rattachée avec
`POST /api/processes/workflows/{workflow_id}/runs/{engine_run_id}/sync`.
Le moteur doit alors pouvoir lire la référence externe sans checkpoint local préalable.
Le service vérifie `raw.workflowId` lorsqu'il est fourni ; le bridge doit également
garantir que le job appartient à l'opération et au périmètre attendus.

## 9. Vérifier l'intégration

| Garantie à vérifier | Scénario |
|---|---|
| Isolation | Agent affecté autorisé, autre agent refusé ; découverte et lecture sans fuite. |
| Validation avant effet | Entrée, fichier ou opération invalide : aucun POST distant. |
| Déduplication distante | Même corrélation, soumissions concurrentes et réponse perdue : un seul effet métier. |
| Reprise | Redémarrer le worker après soumission, avant reçu local et après terminal avant reprise de travail. |
| Ordre des événements | Callback terminal avant réponse de départ ; redelivery ; observation tardive sans mutation du terminal. |
| Observation dégradée | Timeout, 429, réponse invalide, panne prolongée puis retour : aucune réussite ni erreur métier inventée. |
| Annulation | Job non soumis, demande distante en attente, arrêt confirmé, API indisponible et fin concurrente. |
| Fichiers | URI autorisée, téléchargement avec token, mauvais token/run, expiration, limite et nettoyage. |
| Exploitation | Santé sans lancement, journal sans secret, références corrélables et résultat accessible. |

Remplacer la frontière réseau dans les tests du bridge avec `httpx.MockTransport`.
Utiliser les tests DB de Process pour les workflows durables, puis exercer un traitement
synthétique complet avec le logiciel réel : fichier source, sortie, reprise et annulation.
Un test de santé ou un transport simulé ne valide pas cette intégration réelle.

```bash
make tests ARGS=process
make typecheck
make architecture-check
APP_ENV=dev make docs-prepare
git diff --check
```

La commande de tests ci-dessus vérifie les références existantes ; ajouter les tests du
nouveau bridge au ciblage. Consulter
[le catalogue de tests fonctionnels](functional-tests.md) avant de dupliquer une garantie.
Avant publication sans CI, exécuter `make validate` sur les sources finales.
`APP_ENV=dev make docs-update` propage la documentation préparée à la recherche partagée
de développement ; le déploiement normal `make update` indexe les sources préparées.

## 10. Limites actuelles et points de référence

- Le registry accepte plusieurs moteurs et le scheduler crée des jobs par moteur.
  Le réglage du moteur par défaut reste limité à `n8n` ; un nouveau moteur est choisi
  par le Service de sa définition, pas en changeant ce réglage.
- Il n'existe pas de connexion/instance de moteur dans `ProcessDefinition`.
  Plusieurs installations du même logiciel nécessitent une stratégie explicite dans
  le bridge et des identités sans collision ; ce n'est pas un réglage multi-instance prêt à l'emploi.
- Le catalogue ne publie pas de schémas d'entrée/sortie par définition. Documenter
  l'entrée dans la description et la valider dans l'adaptateur.
- La découverte ne constitue pas une autorisation ni un import automatique.
  Les définitions supprimées ne sont plus lançables ; leurs runs historiques restent suivis.
- Le bridge n8n choisit le premier nœud webhook et attend une référence d'exécution ;
  ces contraintes sont celles de ce bridge, pas celles de `ProcessEngine`.

Références concrètes :
[adaptateur n8n](../../../back/bridge/n8n/engine.rs),
[workers](../../../back/app/process/mod.rs),
[service Process](../../../back/app/process/mod.rs),
tests de reprise et
tests de crash.
