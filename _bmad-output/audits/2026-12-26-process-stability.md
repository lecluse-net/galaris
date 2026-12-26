# Fiabilisation des processus Galaris

## Demande du 26 décembre 2026

Privilégier la fiabilité et les optimisations mesurées. Aucun gros changement
fonctionnel attendu. Terminer en priorité les processus, qui n'ont jamais été
mis en production. Galaris définit ses propres concepts métier. Abandonner le
vocabulaire de la norme dans le produit et l'objectif de conformité exhaustive.

Précision de la demande, le même jour. Retrouver les parcours métier du
précédent serveur Python. Valider en premier la collecte des entrées,
la recherche des pièces non jointes par l'agent et la demande des éléments
encore manquants. Vérifier ensuite les décisions IF et CASE, les interventions
humaines avec jugement de complétude par le modèle décisionnel, les tâches
agentiques et les boucles FOR et WHILE.

Deux demandes de point d'étape le même jour. Distinguer les modifications
effectuées, les contrôles effectivement réussis et les cas encore en échec.

Dernière précision du 26 décembre. Se limiter aux corrections de bugs.
Ne pas ajouter de fonctionnalité non demandée. Vérifier les changements
déjà entrepris contre les parcours existants et les régressions du portage.

## Périmètre de la campagne

Parcourir les commandes de l'éditeur et leurs consommateurs. Suivre une
définition depuis la création jusqu'au résultat visible, y compris les refus,
les réponses humaines et les reprises. Conserver les données historiques et
les contrôles d'accès. Distinguer les scénarios métier des exemples d'échange
qui ne correspondent à aucune commande proposée. Utiliser uniquement des
données synthétiques et des environnements de test isolés.

Le dépôt se trouvait sur `09ab8d187` avec des modifications locales
en cours. Les preuves locales sont dans `artifacts/process-stability/`.

Les demandes suivantes de point d'étape portent aussi sur les corrections
réellement effectuées. Distinguer une reproduction, une correction locale,
un rejeu réussi et une vérification en production. La demande de délai du
même jour porte sur la fin des vérifications prioritaires. Tenir compte de
l'attente de compilation sur la machine partagée.

À la demande de l'utilisateur, la première passe a été enregistrée dans
`8eda456a7`. La demande suivante porte sur la fiabilisation complète des
parcours existants. Reprendre les échecs historiques et les incidents
intermittents sans élargir le périmètre fonctionnel. Distinguer une
garantie vérifiée d'une fonction abandonnée et d'un cas encore en échec.
Les points d’étape suivants portent sur l’avancement des corrections,
le résultat des rejeux et les limites encore observées, y compris les
échecs intermittents propres à un navigateur.
Le 26 décembre, l’utilisateur a demandé d’enregistrer aussi la deuxième
passe dans un commit local.

## Suite de la campagne après le premier commit

Les contrôles suivants concernent le serveur Rust, les workers, PostgreSQL
et l’interface assemblée sur des données synthétiques. Les fournisseurs de
modèles sont simulés. Ils vérifient les outils disponibles, les données
transmises, les décisions reçues et leurs effets. Ils ne mesurent pas la
capacité d’un modèle réel à comprendre toutes les formulations possibles.

### Résultats de la deuxième passe

Sur PostgreSQL jetable, les 211 tests Rust ciblés passent, dont 106
avec persistance. Un premier serveur optimisé a aussi exécuté les 38
parcours de processus et les cinq cas d’approbation d’image dans Chromium. Les
43 réussissent. Les scripts de suivi ont été interrompus pendant ces
deux campagnes. Les conteneurs ont terminé avec le code 0 et leurs
journaux complets sont conservés dans `matrix-final-48b.log` et
`journeys-release-47b.log`. Le compteur d’interblocages est à zéro
dans la base des parcours Chromium. Les tests Rust renouvellent la base
entre les cas, donc son compteur final ne couvre pas toute la série.

La sélection finale sur le serveur optimisé passe en totalité dans
`matrix-release-49.log`. Les 245 tests comprennent 112 contrôles sans
base et 133 sur des copies jetables de PostgreSQL. La sélection couvre
139 tests du domaine des processus et huit du connecteur n8n. Le journal
du serveur PostgreSQL couvre toute la série et ne contient aucun signalement
d’interblocage (`postgres-full-release-52.log`).

Le scénario réunissant les 24 étapes en une seule demande a également
réussi dans `joined-release-47.log`.
Dans `joined-manual-50.log`, la date invalide est corrigée dans le
formulaire de l’exécution après la recherche du document. Le Chat reprend
la même demande pour le commentaire et la facture, avec la bonne date.
Les 24 étapes, le total de 7, les pièces et la notification finale sont
vérifiés après la réponse humaine et le travail de l’agent.
Le même essai isolé réussit dans `joined-manual-firefox-51.log` et
`joined-manual-webkit-51.log`. Le parcours intégré « one invoice »
reprend cette demande dans `native-processes.spec.mjs` et utilise le même
jeu de données que la collecte du Chat. Les contrôles de la collecte
seule, du calcul seul et de la chaîne complète passent dans `chain-52.log`.
Le [protocole de test](../../docs/fr/dev/process-qualification.md) indique
la commande de rejeu.

Les tests isolés de `sandbox-cpython-48.log` et `sandbox-http-48.log`
vérifient le calcul, la décision, les échanges avec le serveur par TLS,
le rejeu, la remontée d’une sortie invalide, l’annulation et le nettoyage
des exécutions. Les contrôles ont réussi.
Les 23 contrôles d’accès, de recherche et d’indexation des fichiers de
`attachments-50.log` passent, dont dix sur PostgreSQL.

Après les dernières corrections du Chat, les 38 parcours de processus
passent sur chacun des trois navigateurs avec le serveur optimisé
(`process-chromium-opt-50.log`, `process-firefox-opt-50.log` et
`process-webkit-opt-50.log`). Le rejeu suivant ajoute la demande
complète de 24 étapes. Les 117 exécutions vérifient les mêmes 39
scénarios. PostgreSQL n’a enregistré aucun interblocage dans les trois
bases isolées.

| Navigateur | Parcours réussis | Journal |
| --- | ---: | --- |
| Chromium | 39 sur 39 | `process-chromium-opt-52.log` |
| Firefox | 39 sur 39 | `process-firefox-opt-52.log` |
| WebKit | 39 sur 39 | `process-webkit-opt-52.log` |

Trois répétitions supplémentaires du dossier complet par navigateur
réussissent sans interblocage. Les neuf rejeux vérifient chacun une seule
exécution, l’ordre des 24 étapes, les deux références de fichiers et
l’unique notification finale (`invoice-chromium-52.log`,
`invoice-firefox-52.log`, `invoice-webkit-52.log`).

Les 279 tests de composants Chromium de `ui-core-51.log` passent.
`typecheck-52b.log` confirme la vérification des types Rust et Vue, les
692 tests unitaires de l’interface et les 9 643 entrées de chaque langue.
Le premier lancement de ce dernier contrôle avait été interrompu pendant
la vérification Vue. La commande complète a été relancée avec succès.
Les contrôles des fichiers d’interface, de la documentation et des
contrats d’architecture passent dans `ui-lint-51.log` et `docs-map-52.log`.
Les [résultats du Chat et des agents](2026-12-26-agent-reliability.md)
détaillent les autorisations et les accès concurrents.

La sélection historique séparée reste à 3 succès et 64 échecs
(`process-history-38.log` et `process-history-opt-52.log`). La comparaison
par nom de scénario donne les mêmes succès et les mêmes échecs sur le
serveur optimisé. Le serveur refuse 44 graphes et 18 imports XML.
Deux autres cas attendent un diagnostic plus précis pour un lien interne
invalide et la sélection ambiguë dans un document qui contient plusieurs
processus. Le scénario d’édition
d’un appel direct, auparavant en échec, est désormais couvert dans les
parcours courants. Aucun de ces 64 échecs n’a été retiré ni transformé
en succès attendu. Cette campagne ciblée n’est pas une validation globale.

### Collecte, correction et choix de la pièce

- Deux réponses contradictoires pouvaient donner un dossier prêt à lancer.
  La normalisation éliminait une date impossible, puis le serveur retenait
  l’autre proposition. Deux des quatre cas de `conflict-input-18.log`
  échouaient. Les quatre passent dans `conflict-input-19.log`. Le serveur
  garde le champ en attente et préserve les autres réponses.
- Une correction manuelle modifiait les valeurs sans mettre à jour les
  champs manquants relus par le Chat. Elle pouvait aussi remplacer la
  définition réservée par sa dernière version. Les reproductions figurent
  dans `correction-input-22.log` et `correction-contract-22.log`. Le dossier
  relit la révision courante de la demande et conserve le contrat réservé.
  Un contrôle pendant une inférence en cours vérifie que la correction
  manuelle survit à la réponse tardive (`correction-late-22b.log`).
  Les trois rejeux sur le serveur optimisé (`correction-late-52.log`)
  conservent la date saisie dans le formulaire et le refus explicite
  communiqué dans le Chat. Le dossier est prêt, sans étape déclenchée
  ni double réservation.
- Ouvrir la pièce jointe aussitôt après la correction de date figeait
  l’ancienne révision dans le formulaire. Le serveur refusait les deux
  envois avec le statut 409 à 1 440 et 390 pixels (`manual-race-44.log`).
  L’interface applique ensemble les données et la révision du reçu avant
  de rouvrir le formulaire. Une lecture plus ancienne en cours ne peut
  plus les remplacer. Les deux envois passent avec la révision 2 et les
  deux démarrages aboutissent (`manual-race-45.log`). Le test permanent
  conserve le refus d’une date impossible et d’une vraie écriture périmée.
  Dans `manual-race-48.log`, les deux tailles d’écran aboutissent aussi
  en démarrant le processus directement depuis le formulaire.
  La première intégration du test libérait deux fois une requête interceptée.
  Le rejeu avec une seule interception obtient trois succès dans Chromium
  (`manual-editor-46b.log`) et trois dans WebKit (`manual-browser-46.log`).
- Après une réponse structurée invalide du modèle, la demande reste en
  attente et conserve la quantité zéro. En rechargeant le Chat, fournir
  la date manquante termine la même demande. Les trois rejeux de
  `malformed-43.log` passent.
- La recherche par nom et la consultation des fichiers de l’agent retrouvent
  la facture de mars parmi deux pièces (`managed-39.log`). Le cas avec
  demande de précision vérifie le booléen `false` sur le reçu de préparation.
  La première version du test cherchait par erreur ce champ sur la vue des
  étapes. Après correction du contrôle, la même demande attend le choix puis
  remet uniquement la facture retenue (`selected-invoice-40b.log`).

### Concurrence dans le Chat

Sur WebKit, 4 des 32 essais de `clarify-load-21.log` échouaient. Trois
publications recevaient une réponse 409 pendant la sauvegarde automatique.
Pour la quatrième, les fichiers étaient déjà transmis. Le test attendait
uniquement l’envoi multipart alors que le Chat peut publier par références
privées. Les contrôles suivent les deux voies. Le serveur vérifie les clés
privées et les octets en transit et publie les seules pièces sélectionnées.
Les 32 rejeux de `clarify-load-22.log` et les quatre ordres d’arrivée de
`race-mixed-23.log` passent.

Retirer une pièce juste avant l’envoi déclenchait deux refus sur deux
(`remove-pending-26.log`). Le navigateur pouvait aussi effacer une version
qu’un autre onglet venait de sauvegarder (`parallel-draft-30.log`). Le
nettoyage utilise la révision réellement enregistrée. Les six retraits,
les six sauvegardes concurrentes et deux essais avec deux onglets préservent
les bons fichiers, y compris au rechargement (`remove-pending-32.log`,
`parallel-draft-32.log`, `two-tabs-32.log`).
Sur le serveur optimisé, deux onglets réels de la même session envoient
une seule pièce et conservent les deux pièces du brouillon concurrent
après rechargement. Le retrait de la première pièce et celui de la seconde
réussissent dans chaque navigateur (`two-tabs-chromium-52.log`,
`two-tabs-firefox-52.log` et `two-tabs-webkit-52.log`).

Dans `journeys-chromium-33.log`, le rétablissement des droits du document a
laissé la demande en attente. PostgreSQL a interrompu l’inférence avant
tout appel au fournisseur. La collecte détenait la discussion, un lecteur
du Chat attendait cette discussion et une vignette attendait le compte.
Le cas contrôlé de `lock-order-37.log` reproduit le cycle. La collecte prend
maintenant le compte en lecture avant de verrouiller la discussion. Le test
Rust bloque le compte et vérifie que la discussion reste accessible pendant
cette attente. Dans `doc-lock-38.log`, les 16 rétablissements successifs
réussissent avec zéro interblocage dans la base.

### Exécution et éditeur

- Dans `joined-flow-39.log`, une seule demande passe par la recherche du
  document, une date corrigée et la facture fournie ensuite. Les deux tours
  de FOR et de WHILE donnent 7. CASE prend la première branche applicable,
  la réponse humaine est évaluée, IF ouvre la tâche agentique et le Chat
  reçoit le résultat. Les 24 étapes attendues figurent dans la trace.
- Les tests des décisions IF et CASE utilisent un profil explicite puis
  le modèle de décision par défaut (`model-gates-24b.log`, `model-gates-25.log`).
  Les deux passages humains d’une boucle conservent leurs propres réponses
  (`loops-review-25b.log`). Sur le serveur optimisé, une acceptation puis
  un refus restent attachés aux deux tours correspondants. Deux boucles
  imbriquées redonnent 73 et restaurent la valeur et l’indice de la boucle
  extérieure (`loops-review-52.log`). Une activité agentique reprend après une
  demande de précision avec le montant corrigé (`chat-worker-25.log`).
- L’attente d’un événement nommé et le minuteur de l’éditeur ne survivaient
  pas à la sauvegarde. La livraison vérifie la corrélation et conserve son
  reçu. L’échéance est calculée une fois, même après reprise. Une entrée
  de date, un décalage horaire à la fin du mois et un cycle épuisé couvrent
  les écarts observés. Neuf variantes passent dans `timers-38.log`. Les
  cycles sans occurrence restante acceptent la pause, la reprise et
  l’annulation sans produire de déclenchement (`exhausted-pause-39.log`).
  Un premier test unitaire confondait deux cycles valides déjà écoulés
  avec une expression invalide. Ce test échouait dans `matrix-release-38.log`
  (223 succès sur 224). Il distingue désormais ces deux situations, garde
  les exemples initiaux et vérifie aussi le rejet d’une période nulle.
  Ce contrôle passe sur le serveur optimisé dans `matrix-release-49.log`.
- Dans l’éditeur, un clic sur une boucle pendant le chargement du partage
  provoquait un déplacement du graphe sous le pointeur. Le panneau de
  chargement ajoutait 40 pixels. Les deux échecs de `panel-gesture-26.log`
  sont suivis de six succès dans `panel-gesture-27.log`. Les deux mesures
  à 390 pixels de large dans `panel-phone-30.log` confirment la stabilité.
- Une autre alerte `ResizeObserver` a été signalée par WebKit pendant le
  chargement de FOR dans `journeys-webkit-48.log`. Les étapes et le résultat
  étaient corrects mais le contrôle des erreurs du navigateur a échoué.
  Les 20 essais isolés (`resize-record-48.log`), les 19 parcours de
  l’éditeur instrumenté (`editor-monitor-50.log`) et les 78 ouvertures
  sans cache (`editor-cold-50.log`) n’ont pas reproduit cette alerte.
  Les douze essais avec le chargement du partage suspendu pendant le
  clic gardent le diagramme à la même position (`editor-delayed-50.log`).
  Les 38 parcours de `process-webkit-opt-50.log` et les 39 parcours de
  `process-webkit-opt-52.log` passent. La cause de cette dernière alerte
  isolée reste indéterminée. Le contrôle des erreurs du navigateur reste
  actif.
- En simulation mobile, le test cliquait sur le bouton d’enregistrement
  encore masqué par l’ouverture de la section (`ui-core-50.log`, 278 succès
  sur 279). La trace confirme l’absence de seconde requête. Huit reprises
  isolées passaient déjà avant correction. Le test attend désormais que
  le bouton soit entièrement visible et vérifie toujours la conservation
  du refus dans le jeu d’essai. Les huit rejeux de `draft-simulation-51.log`
  passent.
- Le contrôle de l’appel direct dans l’éditeur est rétabli. Il vérifie la
  cible visible, les correspondances typées et les modifications simultanées.
  Le rejeu de l’éditeur passe dans `direct-editor-20.log`. L’exécution
  d’un appel enfant et la synchronisation générale des branches restent
  hors du moteur actuel. Les scénarios historiques restent conservés.

## Bilan de la première passe enregistrée dans `8eda456a7`

| Vérification | Résultat |
| --- | --- |
| 27 parcours actuels, dont 8 de préparation dans le Chat | 27 sur 27 dans Chromium, Firefox et WebKit, zéro interblocage dans chacune des trois bases |
| Chat, Work, approbation par courrier et incidents | 42 sur 42 dans Chromium, zéro interblocage |
| Serveur Rust | 192 sur 192 dont 90 sur PostgreSQL jetable |
| Composants d'interface | 262 sur 262 dans Chromium |
| Types, tests unitaires d'interface et traductions | Rust et Vue vérifiés, 692 tests réussis, 9 643 entrées vérifiées par langue |
| Documentation et architecture | Préparation et contrôles réussis |

Le parcours courant se rejoue avec `make tests-process-journeys`. Il vérifie
des droits réels et des traitements réels sur données synthétiques. Les
réponses des fournisseurs de modèles sont simulées. Une réponse humaine
incomplète garde la demande ouverte jusqu'au complément. Aucun retour
automatique à une autre étape n'a été ajouté.

Les derniers résultats proviennent de `journeys-webkit-17.log`,
`finish-chromium-17.log`, `finish-firefox-17.log`, `chat-matrix-15.log`,
`matrix-core-8.log`, `ui-core-17.log`, `ui-lint-17.log`, `typecheck-17.log`
et `docs-map-17b.log`. Les deux commandes de suivi initiales de Chromium
et Firefox se sont interrompues. Les navigateurs ont continué dans leurs
conteneurs. Les journaux complets, le code de sortie et les compteurs
PostgreSQL ont été recueillis avant suppression des deux piles.

La sélection historique distincte conserve 65 échecs antérieurs détaillés
plus bas. Aucune validation globale ni mise en production n'a été effectuée.

## Défauts reproduits et contrôles ciblés

Les tests navigateur utilisent le serveur Rust, une application assemblée et
une base jetable. Les réponses des modèles sont déterministes. La qualification
des fournisseurs réels et une intervention en production sont hors de ce relevé.

| Parcours | Défaut observé | Contrôle |
| --- | --- | --- |
| Préparation dans le Chat | Les pièces et les dates bloquaient la préparation. Une seconde lecture du dossier après recherche était refusée. | Conserver les réponses valides, demander seulement le reste, refuser une absence sans preuve et vérifier les droits sur la pièce. |
| Correction manuelle | Le dossier de conversation pouvait diverger des données de l'exécution en attente. | Changer la date, refuser une ancienne révision, déposer une pièce et reprendre dans le Chat. |
| Relance et pièces | Des verrous croisés entre la conversation et le traitement de l'exécution bloquaient la relecture d'un reçu. | Rejouer un lancement et relire le reçu sans bloquer la prise de l'exécution par un autre worker. |
| Tâche humaine | Un fichier seul ne pouvait pas répondre à la demande. Le journal du modèle décisionnel refusait le tour de conversation lié. | Vérifier le destinataire et la pièce, conserver l'attente après une réponse incomplète, puis accepter la réponse suivante. Un refus explicite vaut une réponse. |
| Décisions et boucles | Des diagrammes sauvegardés par l'éditeur ne pouvaient pas être exécutés. | Recharger IF et CASE, vérifier la priorité et la sortie par défaut, modifier les corps FOR et WHILE existants et parcourir une liste avec FOREACH. |
| Tâche agentique | Après la question d'une activité, la remise du résultat pouvait être refusée dès l'enregistrement de son effet. | Reprendre la même activité et conserver le mandat, la tentative et les contrôles d'identité du modèle. |

La commande ciblée est `make tests-process-journeys ARGS='--project=chromium'`.
Les exemples historiques d'import ne sont ni supprimés ni assimilés aux
parcours actuels. Une première exécution de `native-processes.spec.mjs`
avant les corrections comptait 8 réussites sur 79. Plusieurs exemples
dépendent de profils d'échange qui ne sont plus proposés dans l'éditeur.
Ce résultat n'est pas comparable au nombre de cas de la sélection ciblée.

## Éléments de reproduction

- Dans la première collecte, la recherche a renvoyé un descripteur sous forme de
  JSON sérialisé. L'accès direct au même document après partage réussissait.
  Le contrôleur lit maintenant les seuls descripteurs de navigation vérifiés.
  Un dossier ne peut pas tirer une pièce d'un extrait, du contenu d'un fichier
  ou d'un argument inventé. Le parcours du document homonyme privé et de la
  copie partagée passe dans Chromium, y compris la remise finale de la facture.
- Une valeur par défaut typée dont le contenu est `null` apparaissait à tort
  dans les champs manquants du Chat. Le test distingue cette valeur de
  l'absence de réponse sur un autre champ qui autorise aussi `null`.
- Un dossier de dépense préparé sans ordre de départ conservait le booléen
  `false` mais perdait son origine lors de la réservation. Après modification
  dans l'éditeur, la réponse suivante déclenchait la version 2 à la place de
  la version 1 réservée. Les deux erreurs ont été observées dans la même
  exécution (`frozen-before-9.log`). Le contrôle porte sur l'historique de
  l'entrée, la version, les étapes effectivement parcourues et la sortie.
- Deux transactions sur des données de test ont reproduit une contention
  à la relecture d'une réponse déjà enregistrée. Les verrous immédiats
  échouaient sur l'exécution et sur la tentative. Les deux sont disponibles
  avec une relecture simple (`receipt-lock-9.log`). La première écriture
  conserve les verrous et la vérification du participant.
- Sur un CASE, le menu des variables pouvait reprendre le focus et détourner
  la fin de la saisie vers sa zone de recherche. Le problème se reproduit
  16 fois sur 16 avec des frappes espacées de 25 ms. La suppression de la
  transition différée de ce menu donne 16 réussites sur 16 dans les mêmes
  conditions. Le test vérifie le champ actif et la valeur avant et après
  sauvegarde. Les 100 tests de composants ciblés passent ensemble.
- Le premier groupe de 145 contrôles Rust a réussi, dont 135 dans Process.
  Les contrôles HTTP des calculs isolés passent aussi pour le rejeu, la
  décision, la sortie invalide et l'annulation. Après la correction du focus
  et de la reprise du dossier, `make typecheck` a réussi pour Rust et Vue,
  les 692 tests unitaires de l'interface et les 9 643 entrées de chaque
  langue. Voir `typecheck-2.log`. La préparation de la documentation et
  les contrats d'architecture ont aussi réussi (`docs-map-8.log`).

### Sélection complémentaire

Rejeu Chromium des 69 scénarios de `native-processes.spec.mjs` hors étiquette
`@process-journey` sur la même image que la passe de 24 parcours. Quatre
réussites et 65 échecs. Sur ces échecs, 45 demandes de création sortent du
profil accepté ou sont jugées invalides, 18 fichiers sont refusés par le
schéma et 2 cas s'arrêtent sur la précision du diagnostic d'import attendu.
Les scénarios de traitement qui suivent ces refus restent non vérifiés.
Aucun interblocage n'a été compté dans les deux bases jetables.

La comparaison par nom des 79 parcours présents au départ confirme les
8 succès initiaux et 6 réparations. Les 65 échecs existaient avant les
corrections. Les nouveaux tests et les rejeux sont comptés séparément.

### Rejeu des étapes sensibles

Sur l'image Chromium de `journeys-chromium-10b.log`, les huit parcours de
collecte passent. Les valeurs vides et nulles déclarées sont bien distinguées
des réponses manquantes. La modification de la définition après réservation
conserve la première réponse, son origine, la version et les étapes prévues.

La première passe comporte un dépassement des 30 secondes d'attente du test
FOR, WHILE et CASE. L'exécution s'est terminée en 36,333 s. Sur la même
image et une base neuve, la même exécution a pris 7,367 s. Les 21 étapes
ont suivi le même ordre dans les deux cas, avec un total de 7, la branche
attendue et sans fuite de la variable locale. Les quatre calculs isolés
ont pris respectivement 14,536, 3,377, 2,076 et 15,001 s au premier essai,
puis 2,055, 2,057, 1,036 et 2,050 s. Les deux bases indiquent zéro
interblocage. Ces durées situent le retard sans en prouver la cause.
Le seuil n'a pas été modifié. Voir `stepped-total-10.log` et
`stepped-total-11.log`.

### Concurrence lors d'une demande de décision humaine

Firefox interceptait le clic sur le champ natif placé sous la valeur de
l'acteur responsable. La sélection utilise désormais le clavier avec la
même aide que les autres champs de l'éditeur. Le scénario vérifie encore
l'affectation dans le graphe sauvegardé puis dans l'exécution.

Les 27 parcours ont ensuite réussi dans Chromium, Firefox et WebKit.
Un interblocage a été comptabilisé malgré le succès des parcours sous
Firefox puis WebKit. Le rejeu du scénario Chat vers tâche humaine seul,
six fois sur une base WebKit, a donné six résultats corrects et deux
interblocages. Voir `human-deadlock-1.log` et `pg-human1.log`.

Lors de la création de la discussion de validation, la requête de
réutilisation des identités prenait un verrou exclusif sur l'agent puis
sur l'humain. La vérification simultanée des membres lisait l'humain puis
l'agent. Les deux traces montrent ces requêtes sur `messenger_users`.
Un verrou partagé suffit pour une identité déjà conforme. Le chemin de
création ou de mise à jour des autres identités reste inchangé.

La reproduction avec deux connexions et les requêtes avant et après
correction (`identity-lock-13b.log`) a confirmé le blocage de la lecture
initiale, puis la lecture immédiate des deux identités. Dans les deux cas
aucune identité n'était disponible pour une écriture concurrente.

Les six répétitions du même parcours WebKit ont ensuite abouti avec zéro
interblocage (`human-deadlock-2.log`). Le contrôle PostgreSQL crée une
discussion pendant la lecture des appartenances. Il vérifie que les deux
lecteurs avancent et qu'un tiers ne peut toujours pas modifier les deux
identités entre-temps. Ce contrôle fait partie des 192 tests Rust réussis
ensemble dans `matrix-core-8.log`, dont 135 dans Process. Sur les 192 tests,
90 utilisent PostgreSQL, dont 50 dans Process.

### Affichage du document dans le Chat

Avec la correction des verrous, les 27 parcours ont réussi dans Chromium
et Firefox. WebKit a bien refusé le document privé puis accepté la même
pièce après partage, mais a signalé une erreur `ResizeObserver` dans le
Chat. Les trois bases jetables ont compté zéro interblocage. Le contrôle
des erreurs de page a été conservé.

Le parcours isolé a reproduit trois erreurs sur six (`resize-record-1.log`).
La désactivation des calculs de défilement virtuel des conversations courtes
n'a pas suffi et a été retirée. La trace des mutations montre que la ligne
passe de 172 à 79 puis 174 pixels pendant le remplacement de l'indicateur
par la carte (`resize-record-3.log`). Fixer seulement une hauteur minimale
sur la nouvelle grille n'empêche pas la disparition de l'ancien élément.

Le Chat conserve désormais le conteneur de l'aperçu lors du remplacement
de l'indicateur par la carte. Il libère toujours l'emplacement en l'absence
de résultat. Le même scénario a réussi douze fois de suite dans WebKit
(`resize-record-4.log`). Les contrôles d'accès, l'annulation des lectures
et l'actualisation des aperçus n'ont pas changé.

### Navigation dans une discussion

Sur 260 tests de composants, le défilement dans la discussion liée à une
ressource a échoué une fois. Le serveur ne recevait aucune demande de
page 2 malgré la remontée en haut de la discussion. Douze répétitions
ordinaires ont ensuite réussi sans modification. Un changement de hauteur
du message suivi du même geste avant le prochain rafraîchissement a
reproduit six échecs sur six. La restauration différée de la position
précédente annulait le geste avant son traitement.

La navigation annule ce repositionnement en attente. Huit répétitions
sur huit ont alors réussi. Le contrôle reproduit ce geste pendant le
chargement des anciens messages puis vérifie la position de lecture, la
navigation au clavier et la réouverture de la discussion. Les 260 tests
de composants passent ensemble (`ui-core-16.log`). Voir aussi
`window-repeat-15.log`, `window-resize-1.log` et `window-resize-2.log`.

Deux contrôles dans l'application assemblée ont ouvert une discussion
de 200 messages à 1 440 et 390 pixels. La carte d'accès est simulée.
La lecture paginée des messages utilise le serveur Rust et la base
synthétique. Les deux contrôles passent (`room-dialog-16c.log`).

### Sélection d'un processus pendant un filtrage

Sur WebKit, la recherche a répondu entre l'appui et le relâchement du
bouton d'accès aux exécutions. La ligne sélectionnée a changé de position.
Aucune requête d'exécution n'est partie. L'attente de la réponse a expiré
(`journeys-webkit-16.log`). Un test de composant avec deux processus et
une réponse livrée pendant l'appui a reproduit la perte du clic à 1 440
et 390 pixels. Dans les deux cas, le bouton est resté fermé.

Le catalogue reçoit toujours la réponse mais reporte le remplacement
des lignes pendant l'appui. Le changement de session supprime les anciennes
lignes immédiatement. Le garde contre les réponses périmées reste actif.
Les huit rejeux ont ouvert la bonne liste d'exécutions, y compris après
le déplacement de la ligne (`catalogue-click-3.log`, `catalogue-click-4.log`).
Dans l'application assemblée, WebKit a d'abord laissé la liste fermée
(`catalogue-real-before-16b.log`). Après correction, les trois essais
ont affiché les cinq exécutions du bon processus (`catalogue-real-after-17.log`).

### Incidents intermittents sous WebKit

Lors d'un passage de `journeys-webkit-15.log`, la question de choix entre
deux factures n'est pas apparue dans les 30 secondes du test. Les deux
pièces étaient visibles. Le test isolé a ensuite réussi six fois de suite
(`uploads-replay-16.log`) et les trois navigateurs ont réussi ce parcours
dans la série 16. Aucun interblocage n'a été compté. Ces observations
n'identifient pas la cause du retard. Le délai de test reste inchangé.

Dans l'éditeur, WebKit a signalé un changement de taille au chargement
d'un processus existant. Les étapes de la boucle WHILE ont toutes abouti,
avec les deux tours attendus. Trois répétitions sur dix ont déclenché
l'erreur de page (`resize-while-1.log`). Le champ de partage chargé
séparément ajoutait 40 pixels au-dessus du graphe (`resize-while-6.log`).
L'éditeur réserve la place du champ dès le premier affichage.
Les dix rejeux WebKit ont réussi. Les vingt mesures à l'ouverture et à
la réouverture donnent la même hauteur dès le premier rendu, y compris
avant le chargement du champ (`resize-while-7.log`).

### Coût du contrôle des pièces déposées

Mesures locales sur PostgreSQL 17 avec 20 000 pièces synthétiques. Pour
chaque taille, 41 mesures après amorçage alternent les requêtes préparées
sur les mêmes données et index. Les médianes de `measure-pieces-5.log`
concernent le temps SQL cumulé par lot, en millisecondes.

| Pièces | Avant | Après |
| ---: | ---: | ---: |
| 1 | 0,062 | 0,073 |
| 2 | 0,097 | 0,181 |
| 4 | 0,224 | 0,261 |
| 8 | 0,304 | 0,292 |
| 16 | 0,692 | 0,506 |
| 64 | 2,568 | 1,083 |

Une pièce conserve un accès direct. Plusieurs pièces partagent une requête.
Le gain SQL concerne surtout les lots importants. Les petits lots coûtent
un peu plus sur cette machine. La mesure exclut les délais réseau, les
fournisseurs de modèles et le transfert du contenu des fichiers.
