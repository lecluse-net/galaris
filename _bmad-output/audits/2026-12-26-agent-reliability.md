# Fiabilité agentique du 26 décembre 2026

Demande du 26 décembre : rechercher les défauts qui rendent les actions réelles
peu fiables, rejouer les parcours et transformer les incidents en régressions.
L'observation de production est en lecture seule. Les reproductions utilisent des
comptes synthétiques, des bases jetables et des fournisseurs simulés.

## Constats de production

Du 19 décembre inclus au matin du 26 (date de la base), les 76 Works créés
se répartissent en 68 succès, 6 erreurs et 2 pauses. Pour les tours de Chat,
422 succès techniques, 10 remplacements et 3 erreurs sont enregistrés.
Sur ces trois erreurs, une notification a été livrée, un tour est resté en
livraison en attente et un autre a été clôturé sans envoi. La seule soumission
Deep de la période est en échec. Ces populations peuvent se recouper.
Une réussite technique ne mesure pas la qualité de la réponse.

Les trois appels du tour sans envoi ont abouti chez le fournisseur. L'inférence
a été enregistrée comme terminée. Environ 20 secondes séparent la fin de
l'inférence de la clôture du tour. Les baux libérés ne permettent pas de
prouver une expiration rétroactivement. Après révocation de droits, une réponse
retenue peut être légitime. Les six erreurs Work demandent un diagnostic
distinct. Des incidents de conflit documentaire et de reprise apparaissent
aussi sur des Works en erreur, sans établir la cause finale.

## Parcours et preuves à rejouer

| Parcours | Point de contrôle | Test ou filtre |
|---|---|---|
| Demande, accord et création | Une seule tâche et un reçu après rechargement | `make tests ARGS=--agent-browser` |
| Panne partielle puis deuxième demande | Un avis durable, une nouvelle réponse, aucun doublon après rechargement | `chat.spec.mjs` / `partial provider failure` |
| Chat vers Work et retour | Même identifiant, une seule livraison | `chat.spec.mjs` / `conversation admission runs` |
| Questions successives | Le même Work reprend | `chat.spec.mjs` / `ordinary replies resume` |
| Perte de connexion ou de notification | Historique durable après reconnexion | `chat.spec.mjs` / `reconnection catches up`, `lost terminal event` |
| Image et permissions | Une seule génération autorisée, refus respecté | `chat.spec.mjs` / `image approval` |
| Deep et Chat après expiration | Heure de fin persistée, identité et droits actuels | [Registre](../regressions.json), entrée du 26 décembre |
| Pause et reprise serveur | Aucun effet répété | `postgres_work_http_live_pause_resume_and_restart_from_committed_receipt` |
| Arrêt pendant un appel | Interruption avant ou pendant l'appel | `postgres_chat_http_work_preparation_stops_before_and_during_provider_call` |
| Délégation | Transmission après dispatch | `postgres_chat_http_plain_work_run_delegates_after_dispatch` |
| Mémoire et fichiers | Confidentialité du contact, du Work et du Chat | `postgres_conversation_memory_search`, `postgres_work_http_file_copy` |

## Ordre de traitement

1. Rejouer les lectures Deep de liste et de détail Work. Le contrôle initial de
   fin utilise l'heure durable mais la seconde vérification des reçus utilisait
   l'horloge courante. Utiliser l'heure durable uniquement pour la projection.
   Un outil actif reste soumis à l'heure courante. Le retrait du membre doit
   toujours interdire la restitution.
2. Vérifier la réutilisation effective du Chat après échec des deux tentatives.
   Conserver l'avis d'erreur et ne pas afficher le diagnostic brut du fournisseur.
3. Isoler les conflits documentaires et les reprises après effet avant tout
   rejeu d'écriture. Recouper le reçu et la mutation sur données synthétiques.
4. Qualifier les mêmes parcours sur la révision à livrer avec les fournisseurs
   et comptes de test autorisés. Les tests isolés ne vérifient ni les quotas
   distants, ni les réponses spontanées des modèles, ni les services de production.

## Résultats de la campagne locale

Les sources ont évolué pendant la campagne. Les résultats portent sur les
images construites à chaque étape et ne qualifient aucune livraison.

- Les 115 tests de composants Chat et Work et les 30 tests d'exécution ont
  réussi sous Chromium. Le contrôle des types, les 686 tests frontend, les
  traductions et le contrôle d'architecture ont réussi.
- Sur la première sélection de 41 scénarios par navigateur, Chromium en a
  passé 39, Firefox et WebKit 38 chacun. Deux échecs étaient communs aux
  trois navigateurs. La simulation attendait l'ancien message de refus de
  lecture, alors que le modèle reçoit désormais un conseil sans les arguments
  privés. Le test d'interruption supposait le pilote historique pour une
  nouvelle étape de plan. La base jetable a confirmé le pilote Claude Agent.
  L'interruption locale n'est pas prise en charge pour cette étape.
- Le parcours courant vérifie l'alerte de silence, l'absence de commande
  indisponible et la fin de la même tentative, en un appel. Il ne couvre plus
  d'interruption locale depuis le navigateur assemblé. La commande reste
  exercée par `front/browser-tests/execution.spec.mjs` et le scénario Rust
  `postgres_work_http_explicit_exec_reopens_historical_rig_turns`.
- Après modification, les 41 parcours ont réussi ensemble sous Chromium.
  Les sept rejeux ciblés ont réussi sous Firefox et sous WebKit, y compris les
  échecs observés pendant la saturation mémoire. Le journal des incidents a
  été vérifié séparément après reconstruction du frontend.
- La première sélection élargie de 123 tests comprenait des scénarios déjà
  comptés. Elle a donné 47 succès et 76 échecs. Parmi les échecs Process,
  40 réponses « Not authenticated » masquaient le résultat du parcours.
  Une trace a confirmé un HTTP 429 suivi d'une requête sans jeton valide.
  Les connexions utilisent maintenant le helper commun et respectent le
  délai de reprise indiqué par le serveur.
- Sur les 79 scénarios Process rejoués après ce changement, 8 succès et
  71 échecs, sans erreur d'authentification. Le serveur a refusé 51 définitions
  au titre du profil et 18 pour le schéma XML. Deux diagnostics génériques
  ont remplacé les explications attendues. Ce total compte des variantes
  de scénarios. Il ne permet pas de déduire le nombre de causes indépendantes.
- La fixture d'activité humaine utilise désormais `human_task` et le
  fournisseur synthétique du Chat. Le cas booléen conserve `false` et laisse
  la sortie facultative absente. La réponse humaine libre fonctionne aussi.
  Le cas fichier échoue au lancement, avant que le Chat puisse recevoir la
  pièce jointe. Le plan direct ne dispose pas de l'identité de run requise
  pour rattacher une variable File. La création de la définition est permise.
  Ne pas contourner le contrôle d'accès aux ressources pour lancer ce cas.
  Les autres variantes BPMN restent à distinguer entre exemples obsolètes,
  XML invalide et comportements absents du moteur natif.

## Diagnostic Rust sur PostgreSQL jetable

La sélection initiale de 15 tests a donné 12 succès et trois échecs. Elle
incluait la perte du worker après approbation, la révocation en cours de tour,
la copie privée, la réouverture d'un ancien tour Rig et la reprise sur reçu.
Ces cinq contrôles ont réussi. Les points suivants distinguent reproduction
locale et attribution d'un incident de production.

- **Deep**. Le nouveau cas a échoué avant correction avec `Forbidden` sur un
  reçu valide. Après correction il passe, y compris au seuil exact d'expiration
  (refus), après retrait du membre (refus) et en lecture active hors bail
  (refus). L'heure de fin vient de l'inférence persistée.
- **Délégation**. Après les trois tentatives du parent et la réussite du
  sous-travail, les deux résultats étaient en base. La notification était
  encore `IDLE`. La requête de preuve de la contribution retrouvait le bon
  enfant. La requête de publication excluait explicitement Claude Agent pour
  la synthèse déléguée. Rejouée sur les mêmes lignes, elle renvoie faux avec
  l'exclusion et vrai sans elle. Le correctif conserve les vérifications de
  la contribution, du mandat, du bail, du modèle et du reçu de synthèse.
- **Relance**. En affectant un exécuteur externe après l'échec d'une tentative
  embarquée, la commande HTTP consommait la révision (200 au lieu de 409).
  La récupération du profil accepte désormais les anciennes affectations
  externes pour un nouveau Work. La relance manuelle d'une tentative embarquée
  en erreur contrôle désormais le pilote à la demande et au démarrage.
  Une affectation externe toujours en place impose de repasser sur un pilote
  embarqué pour cette relance. Aucun envoi effectif vers un tiers n'a été démontré.
- **Annuaire Deep**. Le fournisseur simulé recevait trois outils au lieu du
  seul annuaire attendu. Le test isole les compétences partagées de ce scénario.

Les journaux locaux sont sous `artifacts/agent-reliability-1226/`. Les fichiers
`before.log`, `after.log`, `journeys.log`, `proof.log`, `domains.log`,
`dispatch.log` et `second.log` correspondent à des images successives.
Pour isoler un cas, utiliser `make tests ARGS=<nom_du_test>` avec son nom Rust
complet sans le chemin du module. La migration vidéo a besoin de sa base
DbAdmin dédiée. Elle échoue dans la sélection élargie sans cette préparation
et réussit avec le filtre `video_output_migration`.

### Sélection élargie et rejeux

Le flux Docker complet de la sélection Rust (`domains-docker.log`) contient
533 noms de tests distincts, 522 réussites et 11 échecs. Le client qui suivait
le conteneur s'est arrêté avant la fin. Le journal a été repris directement
sur le conteneur jusqu'au bilan. Domaines couverts : Agent, Chat, Conversation,
Harness, LLM, MCP et Work. Les variantes exigeant SSH, une session de navigateur
ou le rendu distant des miniatures et la comparaison de journaux sont exclues.
La sélection a utilisé le lanceur Docker du dépôt avec un filtre groupé adapté
pour réutiliser l'image de tests locale. Ce n'est pas une validation complète.

| Échec de la sélection élargie | Rejeu et diagnostic |
|---|---|
| Migration vidéo | Réussite avec la préparation DbAdmin dédiée. |
| Fournisseur signé | Réussite avec le filtre `app::llm::provider_router::tests::signed` et la politique synthétique du lanceur. |
| Délégation Work | Réussite après correction, résultat remis au Chat. |
| Délégation par message | Réussite après la même correction. La double révocation est également exercée. |
| Relance Work | Réussite après correction, y compris révision inchangée, retrait du rôle et redémarrage. |
| Annuaire Deep | Un lecteur de compétence et `agent_get` s'ajoutaient au seul outil prévu. La fixture désactive explicitement les deux sources. |
| Effort du premier `@work` explicite | Échec reproduit, le premier appel d'exécution sans surcharge reçoit `medium` et le test attend `high`. Les deux appels avec surcharge sont conformes. |
| Publication interne du plan | Échec reproduit. La fixture transmet `None` pour la clé de chiffrement tandis que le pilote Claude Agent l'exige. La réservation échoue avant l'exécution. |
| Image approuvée puis conversion | Le scénario atteint son délai de test à l'état `EXEC`. |
| Plan explicite | Le parent n'atteint pas le résultat terminal dans le délai de test. |
| Séquence ordonnée | Le parent passe en erreur et désigne le quatrième enfant après redémarrage. |

Les cas HTTP de planification avec une étape puis synthèse, la progression
de l'inventaire, la reprise du seul élément bloqué et le refus d'une contribution
révoquée ont réussi. Les délais de test et les limites d'inférence sont inchangés.
Les résultats des rejeux ne sont pas additionnés aux 533 cas.

### Dernière vérification

Les trois corrections applicatives ont été rejouées avec succès sur une
même image (`confirmation.log`). Le contrôle de l'annuaire Deep et la perte
du worker après accord passent ensemble (`paired.log`). Pour rejouer ces deux
cas utiliser `make tests ARGS=app::chat::message_router::tests::directory_http::postgres_chat_`.
Le filtre d'un seul test a aussi mis en évidence une différence de préparation
du volume jetable. Le contrôle d'identité du stockage échouait avant le début
du parcours (`directory.log`). Le lanceur groupé synchronise la base modèle
dans le conteneur monté et utilise une copie par cas. Aucun contrôle du volume
n'a été désactivé.

À cette étape, 6 des 11 échecs initiaux avaient donc un rejeu réussi.
Les journaux `confirmation.log`, `explicit.log`, `sequence.log` et
`plan.log` reproduisent les échecs média, effort, plan explicite, séquence et
préparation interne de la première étape.

### Rejeu avec les correctifs de processus

Dans Chromium, les 42 scénarios Chat, validation du courrier, Work et incidents
ont réussi ensemble sur une base neuve. La lecture finale du compteur
PostgreSQL donne zéro interblocage. Le journal de cette exécution se trouve
dans `artifacts/process-stability/chat-matrix-8.log`. Les échanges avec les
fournisseurs sont simulés. Le serveur, les files et la base sont réels.

Le rejeu Rust sur base jetable dans `matrix-core-5.log` confirme aussi la
publication des tâches du plan sous le mandat de planification et
l'exécution ordonnée des quatre tâches. Le cas de publication utilise
explicitement le pilote historique qu'il doit exercer. Les contrôles
d'unicité et d'ordre restent actifs.

Les trois autres échecs passent dans `matrix-core-6.log`. Les corrections
portent sur les conditions de test.

- Pour `@work`, le stockage confirme l'absence de surcharge. Le client
  embarqué utilise alors `medium`. Une demande explicite de `low` sur le
  modèle haut de gamme vérifie séparément le choix du modèle et l'effort.
  Les anciennes demandes déléguées sont rejouées avec leur cible enregistrée,
  y compris lorsque son affectation a changé.
- Le plan explicite doit joindre la passerelle locale de l'exécuteur pour
  les tâches enfants. La vérification du journal suit l'identifiant de
  tentative du premier événement de la passerelle et vérifie le Work
  propriétaire, le but de l'appel, le résultat final et le coût.
- L'approbation d'image suivie d'une conversion dans un même lot exerce
  le pilote historique qui émet ces lots. Le cas vérifie la reprise avec
  l'image déjà approuvée. Il ne démontre pas qu'un autre pilote produit
  le même lot.

Les 11 échecs initiaux ont désormais chacun un rejeu réussi. Ils proviennent
de plusieurs sélections et environnements isolés. Les 533 cas n'ont pas
été relancés ensemble sur l'état final du dépôt.

## Suite des contrôles de fiabilisation

### Autorisations du Chat et décision de courrier

Dans `artifacts/process-stability/chat-matrix-38.log`, les 42 parcours
Chromium ont abouti. PostgreSQL a pourtant interrompu une transaction de
lecture pendant une décision de courrier. La vérification du dialogue
détenait l’agent et attendait le compte. L’approbation du courrier détenait
le compte et attendait l’agent.

Le scénario SQL de `mail-order-40.log` reproduit le cycle sur une base
jetable. La lecture est interrompue. En prenant d’abord le compte actif
puis l’agent, les deux opérations se terminent sans nouvel interblocage.
Le test Rust place le lecteur en attente sur le compte de l’approbateur.
Il vérifie que l’agent reste disponible pour la décision, puis que le
dialogue garde bien son verrou partagé jusqu’à la fin de la transaction.
L’autorisation, le choix du rôle et la gestion du reçu restent inchangés.
Les 24 décisions de courrier de `mail-check-42.log` aboutissent sans
interblocage dans la base.

### Approbation d’une image pendant la lecture du travail

Dans `chat-matrix-43.log`, 41 des 42 parcours ont abouti. L’approbation
« Toujours autoriser » a reçu une réponse HTTP 500. PostgreSQL a interrompu
la transaction au moment de verrouiller le travail. Le Chat détenait le
compte et l’agent. La transaction qui avait verrouillé le travail attendait
la lecture de ces deux identités.

La reproduction `image-block-45b.log` réserve le travail, déclenche
l’approbation dans la page et observe la transaction en attente. La lecture
partagée de l’agent et du compte est alors bloquée. Le même cas échoue
sur l’ancien serveur dans `image-block-baseline-46b.log`.

Le Chat réserve le travail et la tentative liés à la demande avant les
identités. Cette lecture ne décide d’aucune permission. L’application
revérifie la session, les droits, la discussion et la proposition chiffrée
à la prise de décision. Le test Rust vérifie qu’un autre utilisateur ou
une autre discussion ne réserve pas ces lignes. Le test dans le navigateur
vérifie la lecture concurrente et la reprise jusqu’au résultat de l’outil.

### Lecture simultanée de la discussion

Les trois rejeux du conflit entre le travail et son approbateur ont réussi
dans `image-review-46.log`. Sur les quinze parcours, le dernier contrôle
des droits retirés a révélé un autre interblocage. Le serveur a échoué sur
la lecture de la discussion au moment où la requête de consultation du
mode Deep, déjà propriétaire du verrou de discussion, attendait le compte.

Le test `chat-room-47.log` retient le compte et exerce séparément la
consultation du mode Deep, le brouillon, une commande d’arrêt et la
publication d’un message. Les quatre opérations empêchaient l’approbateur
de lire la discussion pendant l’attente. Elles prennent désormais le verrou
du compte et du rôle avant celui de la discussion. Le contrôle utilise
toujours le compte actif, la même session, les mêmes privilèges et les
mêmes règles de dialogue. Le test Rust reproduit l’ordre de démarrage
des deux transactions avec une vraie lecture HTTP de la discussion.

Les quatre opérations laissent la discussion disponible dans
`chat-room-48.log`. Le premier contrôle s’arrêtait à l’acceptation du message
et attendait à tort cinq appels au modèle. Le rejeu complet attend une seule
génération et la réponse enregistrée dans le Chat. Les trois passages de
`chat-room-48b.log` réussissent. La consultation du mode Deep et celle du
brouillon répondent 200, l’arrêt d’une activité inexistante répond 404 et
la publication répond 201.

Les 25 essais d’approbation des images de `image-review-48.log` passent.
Les 42 parcours Chromium de `chat-matrix-48.log` aboutissent également,
y compris les décisions de courrier et la récupération des travaux.
Le compteur PostgreSQL reste à zéro interblocage dans chacune des bases.

### Accès aux détails après exécution

WebKit a terminé les 42 parcours de `chat-webkit-48.log`. Dans Firefox,
40 sur 42 ont réussi. Les deux travaux ont abouti et ont produit le bon
résultat. Les échecs concernent l’ouverture des détails.

Dans une section fermée, Quasar mesurait la barre d’onglets à largeur
nulle. À l’ouverture sur grand écran, le centre du bouton « Réponse »
passait de 1 216 à 512 pixels depuis le bord gauche. Le clic se perdait
entre les deux positions. La reproduction contrôlée de `dispatch-tab-49.log`
échoue trois fois. L’alignement prévu pour un conteneur large s’applique
désormais dès la première image. Dans `dispatch-tab-50.log`, les trois
clics réussissent au même endroit et la réponse structurée est lisible.
Les trois essais de `dispatch-mobile-50.log` ouvrent aussi le détail
à 390, 660 et 1 440 pixels, au clavier sur petit écran.

Dans le second cas, la capture montre que le travail parent changeait
encore de hauteur après la fin de l’étape enfant. Le test attend la
livraison du résultat dans le Chat avant de déplier cette étape. Il
conserve les contrôles de l’avertissement, du nombre de tentatives,
du statut et du résultat après rechargement. Les deux scénarios
réussissent trois fois chacun dans `firefox-work-50.log`. Les 28 tests
de composants de `llm-panels-50.log` passent. La sélection complète des
42 parcours Firefox réussit ensuite sans interblocage dans
`chat-firefox-50.log`.

### Chat et travaux sur le serveur optimisé

Les mêmes 42 parcours réussissent dans chacun des trois navigateurs.
Les 126 exécutions couvrent notamment les interruptions de réponse, la
reprise après rechargement, les autorisations d’image, les décisions de
courrier et les effets visibles dans le Chat. Les trois bases jetables
indiquent zéro interblocage. Les fournisseurs externes sont simulés.

| Navigateur | Parcours réussis | Journal |
| --- | ---: | --- |
| Chromium | 42 sur 42 | `chat-chromium-opt-50b.log` |
| Firefox | 42 sur 42 | `chat-firefox-opt-50.log` |
| WebKit | 42 sur 42 | `chat-webkit-opt-50.log` |

Le suivi de Chromium s’est interrompu après le 40e test. Le journal
complet et le code de sortie 0 ont été récupérés directement auprès du
conteneur resté en cours d’exécution.

### Coût local des deux changements d’ordre

Les médianes de `measure-identity-42.log` couvrent 41 séries de 100
lectures alternées après amorçage sur les mêmes lignes, dans une transaction
PostgreSQL sans concurrence. La vérification du dialogue passe de 3,84 à
4,86 microsecondes par lecture. Pour la [collecte des entrées](2026-12-26-process-stability.md),
le verrouillage de la discussion passe de 5,12 à 6,81 microsecondes.
Ces chiffres excluent le réseau et les attentes sur les verrous concurrents.

### Rejeux des tests du serveur

Les quatre sélections `agent-chat-48.log`, `agent-work-48.log`,
`agent-conversation-48.log` et `agent-llm-48.log` couvrent respectivement
103, 103, 84 et 251 tests. Les 541 réussissent, dont 250 exécutés sur
PostgreSQL. Les vérifications dédiées
du fournisseur signé, de l’aperçu HTML, de la session de navigation privée
et de la reprise des analyses vidéo passent dans `signed-provider-48.log`,
`browser-chat-48.log`, `browser-work-48.log` et `upgrade-video-48.log`.
L’union de ces tests avec ceux de `matrix-final-48b.log` compte 694 tests
distincts et un banc d’essai du journal d’exécution. Ce dernier imprime
ses mesures avant le résultat `ok` sur une ligne séparée. Les 23 tests de
`attachments-50.log` portent ce total à 717 tests et un banc d’essai.
Certains scénarios du Chat et des travaux figurent dans plusieurs sélections.

Sur le serveur optimisé, sept tests supplémentaires avec PostgreSQL et
un dépôt SSH jetable réussissent dans `checkout-agent-49.log`. Ils couvrent
la console liée au travail, le dépôt autorisé, les images, la reprise de
l’ancien historique, les accès de l’équipe et l’aperçu du dépôt. La
construction de cette même image de test vérifie aussi 12 cas de console
et 7 échanges SSH isolés sans base.

Les tests Rust sur PostgreSQL utilisent une nouvelle copie de la base par
cas. Le compteur final de la base initiale ne donne donc pas le total des
interblocages de ces copies. Le journal du serveur PostgreSQL de la
[dernière série optimisée](2026-12-26-process-stability.md) couvre les 133
copies et ne signale aucun interblocage. Les parcours dans les navigateurs
utilisent une même base pour la durée de chaque série.

Après dédoublonnage par nom complet, les sélections Rust de cette deuxième
passe comptent 751 tests distincts et un banc d’essai, pour 1 050 exécutions
réussies. Ce décompte inclut les 19 tests de construction de l’image, les
sept cas SSH sur base et les 245 tests de `matrix-release-49.log`. Les
20 références des quatre entrées du 26 décembre dans le
[registre des régressions](../regressions.json) ont toutes un résultat
positif. Les parcours navigateur et les cas historiques sont comptés
séparément.

Les essais locaux non optimisés dépassaient la pile du thread dans des
scénarios de Chat, de réception dans l’ordre et de délégation. Les futures
volumineuses des tests sont désormais allouées sur le tas comme dans les
autres scénarios HTTP. Aucun réglage de pile du serveur n’a changé.
Les 30 cas de `stack-28.log` passent.

Une autre intermittence touchait la vérification d’un travail délégué
pendant une révocation. Le worker pouvait légitimement constater la
révocation et annuler le travail que le test attendait ensuite terminé.
Le test contrôle maintenant la prise du travail enfant. La perte d’accès
est vérifiée pendant le retrait, puis le travail repart après restauration
des droits. Les huit rejeux de `work-live-29.log` passent. La vérification
des droits du worker en production reste inchangée.
