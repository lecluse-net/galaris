---
name: galaris-agent-execution
description: Architecture d’exécution de Galaris. À utiliser pour tracer ou modifier l’orchestration agentique, les inférences simples, les appels physiques, les moteurs Rig et Claude Agent, les flux et la reprise des travaux.
---

# Maîtriser l’exécution agentique Galaris

## Charger le contexte minimal

Appliquer les [directives des agents](../general/references/directives.md#agents).
Pour les prompts, conserver les portées personnelles, les sources autorisées
et le [contexte Agenda](../general/references/directives.md#ressources).

Lire dans cet ordre :

1. `docs/fr/architecture/flows/agent-execution.md` ;
2. `docs/fr/architecture/state-machines.md` ;
3. la section agentique de `docs/fr/dev/README.md` ;
4. les contrats et tests des fichiers réellement touchés.

Utiliser `docs/fr/architecture/generated/project-map.md` pour trouver modules, routes et arêtes,
mais vérifier toute règle métier dans le code.

## Garder les responsabilités séparées

Suivre les décisions [0365](../../../_bmad-output/decisions/0365-orchestration-inference.md)
et [0368](../../../_bmad-output/decisions/0368-module-dependencies.md).

| Domaine | Responsabilité |
|---|---|
| `app.agent` | Gestion des agents, de leur identité, de leurs droits et de leur configuration |
| `app.llm` | Gestion des fournisseurs, modèles, tarifs, capacités et profils |
| `app.work` | Gestion des travaux et de leur état métier durable |
| `app.orchestration` | Conduite des tours, choix du moteur et du modèle, contexte, instructions, outils, approbations et reprise |
| `app.inference` | Demandes simples et appels physiques des deux parcours, admission, concurrence, flux, coûts et journal commun `llm_calls` |
| `bridge.rig`, `bridge.claude_agent` | Intégration des moteurs |
| Bridges fournisseurs | Adaptations propres à chaque fournisseur |
| `app.dispatch` | Sélection de la route selon les contraintes du travail et du pilote |
| `app.goal` | Objectif durable, cycles de jugement et décision de continuation |
| `app.harnesses` | Catalogue, configuration et politiques des moteurs, sans lancement ni pilotage de l’exécution |
| `app.tools` | Catalogues d’outils et de compétences par agent et destination |

Construire les prompts dans [l’orchestration](../../../back/app/orchestration/prompts.rs),
y compris pour la préparation commune aux appels simples et aux tours. Un client
peut transmettre un texte déjà prêt. Garder la traduction de son format et la
journalisation distinctes de la construction des instructions. Pour suivre un
retour d’outil, lire le [contrat](../../../back/app/inference/turns.rs) puis son
[implémentation](../../../back/app/orchestration/turns.rs).

Les contrats et les flux résident dans `app.inference`. Les points de reprise
agentiques résident dans `app.orchestration`. Distinguer une demande
simple d’un tour selon qui décide de la suite. Les deux peuvent produire
plusieurs lignes dans `llm_calls`.

`app.work` et `app.llm` ne dépendent ni de `app.inference` ni de `app.orchestration`.
Les contrats de gestion ne transportent aucun type de ces modules.
`app.agent` reste indépendant de Work et d’Inference. Pour suivre un appel, partir du
[consommateur Work](../../../back/app/orchestration/work/execution.rs). Le pilote conserve
le modèle sélectionné et respecte la décision de planification.

Orchestration sélectionne la [destination du catalogue](../../../back/app/orchestration/execution/catalogue.rs).
Conversation et Deep utilisent Chat. Work utilise sa propre destination.
Vérifier les [droits de la soumission Deep](../../../_bmad-output/decisions/0351-claude-deep-tool-catalogue.md)
séparément. Les accords restent hors du cache. Ajouter VNC après lecture du cache
pour la seule conversation privée autorisée.

## Tracer un run

1. Retrouver l’agent, le demandeur, le travail durable et sa tentative active.
2. Identifier la route autorisée et retenue. Ne suivre le planificateur que si la route l’utilise.
3. Suivre la résolution du modèle et la construction de l’`InferenceRequest`
   jusqu’à la façade d’inférence puis au pilote.
4. Suivre les événements du [contrat Rust](../../../back/app/inference/contracts.rs)
   jusqu’au résultat terminal et à la transition persistée par le domaine appelant.

Lors d’un diagnostic, relever l’identifiant de travail, le driver, l’effort, la phase, la
tentative, le lease, la décision du dispatcher et l’événement terminal avant de conclure.

## Préserver le contrat de stream

Les champs éditoriaux du run suivent `docs/fr/dev/editorial-html.md` : l'agent lit et rédige
du HTML pour les objectifs Work, les descriptions/suivis Goal, sa personnalité/fiche de poste,
les contenus Memory et les documents HTML. Créer les documents Données avec
`file_create(path="data://", content=..., name=...)`, en JSON sans normalisation HTML.
Le planner utilise cette URI pour les nouveaux inventaires ; seuls les anciens alias documentaires
vérifiés restent lisibles. Toujours fournir le JSON complet dans `content`.
Les formulaires et petites applications sont du HTML ordinaire avec `form`, `style` et
`script`, décrit dans `docs/fr/dev/document-apps.md`. Le runtime les isole sans ajouter de
mode d'édition ou d'habillage. Les documents n'ont pas de vue Source ; celle-ci reste disponible
pour les champs `rich-text` hors documents. Les lecteurs génériques restent inertes.
Conserver les métadonnées de format dans les projections
et expliciter ce format dans les prompts qui font produire ces champs. L'enveloppe du prompt,
le stream conversationnel et les arguments non éditoriaux gardent leur propre contrat.
Les tests vérifient la sémantique HTML et les profils, sans réintroduire une attente Markdown.

Quand le résultat appelle un contenu rédigé durable à conserver, réviser ou partager, et que
Memory et les opérations nécessaires sont disponibles, privilégier un document `document://`
pertinent existant. Un travail ne nécessite pas à lui seul un document ; ne pas en ajouter pour
attester une action ou remplacer une ressource métier. Réutiliser son URI entre
recherche, rédaction, revue, délégation et conversation ; conserver les sources et liens dans
le document. Les messages portent la discussion et le renvoi au contenu. Ne pas remplacer ce
document par un fichier `.md` ou `.html` à cause d'une erreur temporaire. Préserver la politique
conversation/Work et le partage explicite avant transmission à un collaborateur. Memory et
File Sharing sont des services système obligatoires, comme Galaris et Chat ; les ACL
des ressources et les restrictions de contexte restent prioritaires.
Voir `docs/fr/dev/editorial-html.md`, section « Documents comme pivot de l'information ».

Un stream valide contient zéro ou plusieurs événements non terminaux, exactement un
`AIResult`, puis se ferme. Refuser et tester :

- un stream sans résultat ;
- plusieurs résultats ;
- un événement après le résultat ;
- une annulation annoncée par un driver qui ne déclare pas cette capacité.

## Modifier une politique ou une transition

Appliquer la [décision 0352](../../../_bmad-output/decisions/0352-best-effort-inference.md).
Un jugement automatique peut avertir. Il ne justifie ni rejet d’un résultat exploitable,
ni replanification, ni répétition d’un outil réussi. Réutiliser le reçu, vérifier les
droits actuels et conserver les erreurs d’exécution. Renouveler le bail indépendamment
des sorties du modèle et pendant les outils. Ne pas créer de délai implicite.

1. Identifier l’unique propriétaire de la décision.
2. Écrire le test de matrice driver × effort × route ou le test de transition durable.
3. Modifier le contrat et l’implémentation dans la même responsabilité.
4. Vérifier reprise, erreur, annulation, suspension et redémarrage du scheduler.
5. Mettre à jour `state-machines.md` si l’ensemble d’états ou de transitions change.

Ne pas utiliser un texte final du modèle comme preuve qu’un outil a réellement été exécuté.
S’appuyer sur les événements et résultats structurés.

Le Working Set conserve des URI de ressources canoniques (`console://` seulement si une console
est active, `document://`, `galaris://`, schémas exacts de Service), jamais des chemins relatifs,
chemins hôte ou contenu. Sans console, il n'existe aucun fallback local. Une livraison n'est
prouvée que par un artefact final et un reçu enregistrés après succès du transport.

Les arguments fichier des outils spécialisés sont eux aussi des URI canoniques. Un agent passe la
référence source exacte à l'image, l'audio ou Messenger ; `app.file_share` effectue en interne le
transfert temporaire borné requis par la bibliothèque ou le bridge. Le planner ne doit pas ajouter
une étape de copie locale uniquement pour rendre le fichier consommable. Il planifie
`file_copy` seulement lorsqu'une copie persistante dans un autre provider fait partie du résultat.

L'inspection agentique ordinaire des travaux et des rounds passe par `file_list`, `file_search` et
`file_read` sur `galaris://work/`, `galaris://text/` et `galaris://voice/`. `work_get` reste la vue
opérationnelle compacte d’un travail (progression, attentes, pause et amendabilité), tandis que
`file_read` fournit son snapshot complet. `work_update` enregistre les jalons du travail
courant. `work_run` admet du travail en conversation sans `agent_id` et délègue à un
collègue en cours d'exécution avec `agent_id`.

En conversation, sur demande explicite de l’utilisateur,
[`work_resume`](../../../back/app/orchestration/work/progress/control/conversation.rs)
lève une pause (`resumed`) ou lance une nouvelle tentative dans tout autre état
(`retried`), même après un succès. Contrôler les droits et la révision sous verrou.
Suivre `new_work_uri` si le reçu la fournit. Répéter la même commande dans le tour
sans autre intervention renvoie `unchanged`. Une reprise automatique respecte les
attentes et ne rejoue pas les effets accomplis.
`work_cancel` applique les contrôles d'arrêt propres au contexte.
La projection de travail et ses commandes lisent la portée de la connexion `work`. Les
inspections enrichies des tours et appels lisent la portée de la connexion `service`
en plus des permissions de fonction sur Chat ou Galaris.

Un travail présenté à un humain ou à un modèle est toujours référencé par son URI canonique
complète `galaris://work/<uuid>`. L'UUID nu reste réservé aux champs techniques internes, aux clés
étrangères et aux contrats de persistance. Les sorties copiables, prompts, skills et résultats
d'outils doivent exposer ou privilégier l'URI complète.

L'historique conversationnel conserve chaque fichier dans son message d'origine sous forme de
référence `<service.code>://<room-locator-provider>/<file-uuid-local>`. Les runtimes doivent garder un message qui ne
contient qu'un fichier et rendre cette référence au modèle ; ils ne reconstruisent ni chemin local,
ni URL de provider, ni liste parallèle détachée de la chronologie.

## Valider

Exécuter les tests ciblés du domaine. Utiliser `make typecheck` pour les contrats
typés et `make architecture-check` pour les frontières entre modules. Ajouter un
test d’intégration PostgreSQL pour toute nouvelle persistance ou évolution de la
reprise et des baux.
