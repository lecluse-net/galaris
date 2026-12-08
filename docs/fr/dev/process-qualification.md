<p align="right"><strong>Français</strong> · <a href="../../en/dev/process-qualification.md">English</a></p>

# Protocole de test des processus

La qualification couvre la définition BPMN, le moteur, les points d’entrée utilisateur et les intégrations. Elle s’applique aux changements d’éditeur, de contrat de variables, d’acteurs, de reprise, de Service et de sous-processus. [Profil BPMN exécutable](native-processes.md) · [Catalogue des garanties déjà testées](functional-tests.md)

## Exécuter la qualification

| Étape | Commande | Preuve attendue |
| --- | --- | --- |
| Moteur, droits, Lab, Chat, travaux et objectifs, éditeur | `make tests-processes` | Résultats pytest et Playwright, dont les suites du bridge n8n et des références Process dans les documents. Les processus sont créés dans PostgreSQL éphémère. Les composants tournent dans Chromium avec des réponses HTTP contrôlées. |
| Typage, logique du frontend et traductions | `make typecheck` sur la pile de développement | Pyright, TypeScript et les tests unitaires du frontend, dont l’édition du graphe, les variables, la concurrence et les actions sur les runs. |
| Application assemblée | `make tests-processes-e2e` | Une pile isolée par navigateur, avec l’API, PostgreSQL et le frontend de production. Les journaux et rapports indiquent le résultat de chaque parcours dans Chromium, Firefox et WebKit. |
| API REST réelle et réconciliation | `make qualify-process-n8n` | Une instance n8n jetable permet de vérifier la reprise à partir d’une écriture distante confirmée. |
| Appel **BPMN → n8n → BPMN** | `test_n8n_qualification_maps_a_result_between_two_native_runs` sur une instance n8n jetable avec le workflow `qualification-cycle.json` importé et publié | Le workflow transforme la valeur, le processus suivant la reçoit et un agent sans droits est refusé. Les prérequis `QUALIFY_N8N_URL` et `QUALIFY_N8N_TOKEN_FILE` sont décrits dans le [catalogue fonctionnel](functional-tests.md). |
| Harnais réel | `make qualify-process-harness` | Un processus utilise le SDK Claude épinglé avec un modèle déterministe local. |
| Python et arrêt physique | `make qualify-process-python` | Un runner TLS **dédié aux tests** vérifie l’isolation, les appels MCP/REST, l’arrêt et l’endurance. Les URL et jetons sont fournis par l’environnement de qualification. |

Les commandes suivantes isolent un échec à partir du fichier et de l’identifiant du cas signalés dans le rapport.

```bash
make tests TEST_ARGS_BACK= ARGS='app/process/tests/test_process_qualification.py -k expense_deadline'
make tests-front-components ARGS='native-processes.spec.mjs -g "draft simulation"'
make tests-processes-e2e ARGS='--project=chromium -g "FOREACH"'
```

## Examiner les garanties cas par cas

| Famille | Cas à couvrir | Résultat à vérifier |
| --- | --- | --- |
| Définition et édition | Création, import/export, ouverture, brouillon invalide, révision concurrente, restauration et archivage. | Les données et liens sont conservés au rechargement. L’historique permet de restaurer une définition. Chaque nouveau lancement résout la version courante. |
| Variables et fichiers | Valeur absente, `null` explicite, défaut, faux/zéro/vide, type incorrect, fichier hors périmètre. | Les valeurs attendues sont comparées avec leur type. L’historique conserve l’origine, les changements intégrés et les itérations. Les écritures refusées restent absentes. |
| Acteurs et admissions | Chat, objectif, travail, agent lanceur, acteur explicite, absence de participant, droits révoqués. | La bonne personne reçoit la demande. L’agent autorisé exécute l’activité. Les droits sont revérifiés à l’admission et à la lecture. |
| Parcours | Conditions aux bornes, chemin par défaut, convergence, boucles vides et répétées, sous-processus, branches parallèles. | La trace indique les étapes réellement visitées et les admissions uniques. Vérifiez la sortie exacte de chaque fin. |
| Appels de processus | Entrées suffisantes, supplémentaires ou à demander, sortie de type différent ou devenue absente, révision modifiée avant l’appel. | Le sélecteur suit le contrat de sortie courant. Les entrées supplémentaires sont ignorées, les informations manquantes sont demandées, l’incompatibilité est localisée et l’enfant est admis sur la version courante si son contrat est compatible. |
| Attente et événements | Réponse humaine avant et après échéance, message/signal non corrélé ou rejoué, minuteur interruptif, arrêt pendant l’attente. | Une seule branche continue. Toute réponse tardive laisse l’état terminal intact. |
| Effets et reprise | Refus avant envoi, HTTP en erreur, réponse perdue, panne après écritures, commande rejouée, reprise confirmée. | Vérifiez le nombre d’effets, les reçus, l’état d’origine et la révision du nouveau run. Un effet incertain demande une réconciliation. |
| Simulation et Lab | Cas associé, sortie et erreur attendues, branchage synthétique, premier écart, échec du test puis poursuite ou annulation de l’enregistrement. | La simulation donne le résultat prévu sans créer de run réel. Le Lab rejoue le cas avec la version courante et l’éditeur vérifie le brouillon. |
| Accès et interface | Propriétaire, lecteur, utilisateur hors périmètre, opérations interdites, mobile, clavier, reconnexion, réponse réseau tardive. | L’API applique les droits et l’interface conserve le bon brouillon, le bon run et la sélection courante. |

La matrice `test_process_qualification.py` crée des workflows de note de frais. Elle croise les montants aux bornes du seuil, la décision humaine, un commentaire `null` ou absent et la sélection du montant dans le nœud IF. Elle vérifie aussi les délais, l’arrêt et les variations du contrat du sous-processus avec ou sans entrée supplémentaire. Chaque combinaison est un cas pytest nommé. Les suites spécialisées couvrent notamment les événements BPMN, les imports, les révisions, les effets et les reprises qui ne tiennent pas dans cette matrice.

Pour ajouter un cas, donnez-lui une situation métier et notez les entrées, l’acteur, les versions, la branche et la sortie attendues. Testez au moins le cas nominal, une frontière et un refus pertinent. Ajoutez une combinaison lorsqu’une fonctionnalité en modifie une autre, par exemple un changement de révision pendant l’attente d’un appel. Observez les sorties, les occurrences persistées, les effets et les droits. Remplacez les dépendances externes pendant les tests déterministes et exercez les intégrations réelles dans les passes dédiées.

Pour un processus métier particulier, conservez les exemples synthétiques dans le Lab et associez-les à la définition. Rejouez-les sur le brouillon depuis **Valider**. Si une simulation ne peut pas représenter le comportement, ajoutez un cas d’exécution isolé correspondant à la branche et aux effets à observer.

## Consigner le résultat

Pour chaque passe, consignez la révision ou l’état du checkout, la commande, l’environnement et le lien vers les preuves. Listez les cas réussis, les échecs et les cas ignorés ou non exécutés avec leur raison. Après une correction, rejouez le cas reproducteur et les consommateurs du contrat modifié. Utilisez uniquement des processus, comptes, secrets et fichiers synthétiques. Le rapport doit distinguer les simulations, les exécutions du moteur et les intégrations réelles. La qualification atteste les cas exécutés et leurs résultats.
