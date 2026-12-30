<p align="right"><strong>Français</strong> · <a href="../../en/dev/process-qualification.md">English</a></p>

# Protocole de test des processus

La qualification couvre la définition du processus, le moteur, les points d’entrée utilisateur et les intégrations. Elle s’applique aux changements d’éditeur, de contrat de variables, d’acteurs, de reprise, de Service et de sous-processus. [Profil d’exécution](native-processes.md) · [Catalogue des garanties déjà testées](functional-tests.md)

## Exécuter la qualification

Pour le parcours courant, lancer `make tests-process-journeys ARGS='--project=chromium'`.
Omettre `ARGS` pour parcourir les navigateurs pris en charge. La sélection
`@process-journey` couvre la collecte des entrées dans le Chat, la recherche
et le partage des pièces, la reprise après correction, les décisions, les
activités humaines et agentiques et les boucles. Les modèles sont simulés.
Vérifier le nombre de lancements, les valeurs finales et les notifications.
Après une correction de date, ouvrir la pièce à fournir avant la fin du
rafraîchissement. Vérifier que le formulaire utilise la révision confirmée,
qu’une écriture sur l’ancienne révision échoue et que le Chat reprend
le même dossier avec la date corrigée et la pièce.
Dans le cas des deux factures, vérifier que les deux noms sont proposés,
qu’aucune étape ne démarre avant la réponse et que seule la facture choisie
revient dans le Chat. Le scénario de révocation retire l’accès au document,
le rétablit puis reprend la même demande pendant le chargement des vignettes.
Le scénario de livraison rejoue le même événement avant une réponse humaine
en deux temps. Il vérifie la pièce conservée et la branche de refus.

Le parcours « one invoice » suit une demande du premier message à la réponse finale.
Le Chat trouve la procédure accessible, la date est corrigée dans le
formulaire et la facture est ajoutée dans le Chat. Vérifier les 24 étapes
dans l’ordre, le total de 7 après FOR et WHILE, le premier choix de CASE,
la validation humaine puis la branche IF qui confie le calcul à l’agent.
Une seule exécution et une seule notification doivent conserver les deux
pièces d’origine.

Le fichier `native-processes.spec.mjs` contient aussi des scénarios historiques
d’import hors de cette sélection.

Les commandes suivantes isolent un échec à partir du fichier et de l’identifiant du cas signalés dans le rapport.

```bash
make tests-rust ARGS=app::process::
make tests-rust ARGS=bridge::n8n::
make tests-process-python
make tests-front-components ARGS='native-processes.spec.mjs -g "draft simulation"'
make tests-processes-e2e ARGS='--project=chromium -g "FOREACH"'
make tests-processes-e2e ARGS='--project=chromium -g "one invoice"'
make tests-processes-e2e ARGS='--project=chromium -g "Chat rechecks document access" --repeat-each=5'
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

Les [tests de simulation](../../../back/app/process/tests/simulation/mod.rs) comparent les branches suivies pour un montant de 120 quand le seuil passe de 100 à 150. Ils vérifient que le simulateur demande la décision manquante. Les [tests HTTP des tâches humaines](../../../back/app/process/tests/run_router/control/human.rs) exercent l’attente, la réponse et l’annulation sur PostgreSQL jetable.

Les [tests du pont n8n](../../../back/bridge/n8n/tests/mod.rs) utilisent un serveur HTTP local. Les [tests de reprise](../../../back/app/process/tests/external_refresh/mod.rs) vérifient notamment qu’un rafraîchissement tardif conserve le résultat terminal. La commande `make tests-process-python` utilise un serveur TLS de test et des images jetables pour CPython et Monty. Ces essais ne qualifient ni une instance n8n réelle ni un runner distant installé.

Pour ajouter un cas, donnez-lui une situation métier et notez les entrées, l’acteur, les versions, la branche et la sortie attendues. Testez au moins le cas nominal, une frontière et un refus pertinent. Ajoutez une combinaison lorsqu’une fonctionnalité en modifie une autre, par exemple un changement de révision pendant l’attente d’un appel. Observez les sorties, les occurrences persistées, les effets et les droits. Remplacez les dépendances externes pendant les tests déterministes et exercez les intégrations réelles dans les passes dédiées.

Pour un processus métier particulier, conservez les exemples synthétiques dans le Lab et associez-les à la définition. Rejouez-les sur le brouillon depuis **Valider**. Si une simulation ne peut pas représenter le comportement, ajoutez un cas d’exécution isolé correspondant à la branche et aux effets à observer.

## Consigner le résultat

Pour chaque passe, consignez la révision ou l’état du checkout, la commande, l’environnement et le lien vers les preuves. Listez les cas réussis, les échecs et les cas ignorés ou non exécutés avec leur raison. Après une correction, rejouez le cas reproducteur et les consommateurs du contrat modifié. Utilisez uniquement des processus, comptes, secrets et fichiers synthétiques. Le rapport doit distinguer les simulations, les exécutions du moteur et les intégrations réelles. La qualification atteste les cas exécutés et leurs résultats.
