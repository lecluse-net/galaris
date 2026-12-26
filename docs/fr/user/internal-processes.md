<p align="right"><strong>Français</strong> · <a href="../../en/user/internal-processes.md">English</a></p>

# Processus métier internes

Un processus Galaris décrit qui intervient, quelles données sont nécessaires et
quelle étape vient ensuite. L'éditeur enregistre le diagramme. Chaque lancement
crée une exécution avec ses propres données, son historique et ses pièces jointes.

## Préparer une demande dans le Chat

Par exemple, demandez à votre agent de vérifier une note de frais. Précisez le
montant et la date. Si la procédure applicable existe déjà dans vos documents,
indiquez comment la retrouver. Joignez la facture si vous l'avez sous la main.

1. L'agent retrouve le processus et vérifie les entrées choisies sur **Début**.
   La demande de lancement réserve une exécution en attente. Aucune activité
   métier n'est encore partie.
2. L'agent recherche les pièces manquantes parmi les sources accessibles. Deux
   pièces plausibles appellent une question. Précisez par exemple « celle de mars ».
   Une pièce privée reste inaccessible à l'agent tant que ses droits ne le permettent pas.
3. Complétez uniquement les champs demandés. Une réponse négative ou un montant
   nul compte comme une valeur. Une date impossible demande une correction.
   Si le champ accepte une absence, dites explicitement « aucun commentaire ».
4. Le lancement nécessite des entrées valides et une demande claire de lancer une
   seule fois. L'agent conserve les réponses déjà reçues. Vous pouvez retirer votre
   accord, poursuivre plus tard ou annuler la préparation.

Si vous avez les droits nécessaires, ouvrez l'exécution en attente pour saisir une
correction ou déposer un fichier. **Enregistrer la donnée** conserve le dossier
en attente. **Démarrer ce processus** lance ce même dossier. En cas de modification
simultanée, rouvrez la donnée pour voir la dernière valeur avant de la corriger.

## Comprendre une étape

Dans un diagramme existant, FOR et WHILE possèdent un corps que vous pouvez
rouvrir et modifier. La palette propose FOREACH pour parcourir une liste.

| Besoin | Étape | Comportement |
| --- | --- | --- |
| Suivre l'une de deux branches | **Décision** (IF) | Le résultat vrai ou faux choisit la suite. En mode humain, la personne choisit elle-même un bouton. |
| Appliquer la première règle qui convient | **Choix par cas** (CASE) | Classez les conditions par priorité et prévoyez une sortie par défaut. Si deux conditions sont vraies, la première l'emporte. |
| Obtenir une réponse ou une pièce | **Tâche humaine** | Le destinataire répond dans le Chat. Le modèle décisionnel vérifie si la réponse suffit. « Je m'en occupe demain » laisse la tâche ouverte. Un refus explicite peut constituer une réponse complète. |
| Confier une action à un agent | **Tâche** | L'agent reçoit les entrées sélectionnées et remet les sorties attendues. La suite attend leur validation. |
| Répéter un groupe d'étapes pour chaque ligne | **Boucle sur une liste** (FOR) | Vérifiez l'expression du tableau, par exemple `input.lignes`. Un tableau vide passe directement à la suite. |
| Montrer le traitement de chaque ligne sur le diagramme | **Pour chaque élément** (FOREACH) | Reliez la branche de traitement et la sortie de fin de liste. Chaque ligne produit un passage, y compris si sa valeur vaut zéro. |
| Répéter tant qu'une condition est vraie | **Répéter tant que** (WHILE) | Le test précède chaque passage. Sélectionnez les entrées utilisées, par exemple `input.reste > 0`, et prévoyez une étape qui modifie la valeur testée. |

Dans ces boucles, la variable courante est locale au passage. Utilisez une
autre variable pour conserver un cumul. Par exemple, deux lignes de 2 et 3
portent un total initial de 0 à 5. Une boucle qui ajoute 1 tant que le total
est inférieur à 7 s'exécute ensuite deux fois.

## Retrouver un processus

Les diagrammes et leurs miniatures utilisent la même charte graphique, en clair comme en sombre.
Dans le diagramme, une pastille identifie l’acteur responsable d’un nœud. Les sorties **Oui**
et **Non** sont indiquées à l’écart des traits. Un nœud **Décision** affiche son titre
personnalisé s’il en possède un.

Dans le suivi d’une exécution, les fichiers proposent **Renommer** si vous avez les droits
de contrôle du processus. Cette action change leur nom affiché et téléchargé sans modifier
leur contenu, leur URI, les variables ni l’état de l’exécution.

Les processus sont gérés exclusivement dans **Processus**. Leur définition et leur
historique leur appartiennent ; ils ne figurent jamais dans la bibliothèque **Documents**,
qui contient du HTML. Les variables et les pièces jointes de chaque run sont stockées directement dans Process.

La page **Processus** affiche les processus métier internes. Cliquez sur une ligne ou
sur l’icône de modification pour ouvrir l’éditeur. La flèche à gauche déplie les
exécutions. Dans l’éditeur, **Retour à la liste** se trouve sous le titre. La
recherche filtre les processus et **Archivage** permet d’accéder aux archives.
La liste est paginée côté serveur, avec 50 processus par page par défaut. Elle affiche aussi
la description, la dernière exécution, le nombre d’exécutions actives et celles qui attendent
une réponse humaine. Ces résumés suivent les droits du lecteur et s’actualisent sans ouvrir
les exécutions. Une recherche sans résultat propose **Effacer les filtres**.
Le retour de l’éditeur conserve la recherche, le tri, la pagination
et les processus dépliés pendant la session courante. Les sous-listes retrouvent aussi leur
page après un repli puis une réouverture. Ces préférences sont effacées à la déconnexion
ou au changement d’utilisateur ; un rechargement complet de l’application les réinitialise.
Les sous-listes ouvertes s’actualisent lors des événements d’exécution, d’une reconnexion
et du retour sur l’onglet, sans changer leur page. Si la dernière page disparaît après
une suppression, la dernière page disponible est chargée. Les listes repliées ne chargent
ni leurs listes d’exécutions ni les fiches détaillées ; seuls les résumés du catalogue sont lus.
Les exécutions présentent la date et l’heure de début, la durée,
l’identifiant, le statut, puis le résultat avant les actions. Le bouton **Rafraîchir**
en haut de page recharge aussi les sous-listes ouvertes. La durée exclut l’attente avant
le démarrage, évolue pendant l’exécution et se fige à la fin. Une date de début absente
laisse la durée indisponible.
Chaque processus interne a un propriétaire humain ou agent et des droits de lecture ou d'écriture attribués aux
utilisateurs, agents et groupes ; il peut aussi être partagé publiquement. Les utilisateurs voient aussi les
processus des agents gérés. Sans propriétaire actif, la définition est réservée aux
administrateurs humains PROCESS_ADMIN.

Le bouton **Créer un processus interne** figure dans la barre du catalogue, dans tous les
environnements, pour les utilisateurs disposant du privilège `PROCESS_EDIT` ou `PROCESS_ADMIN`.

## Construire et enregistrer

Les réglages disponibles dépendent du type de nœud et de la définition ouverte. Certaines options décrites ici concernent les anciens diagrammes importés. La validation du fichier vérifie sa structure. Le lancement vérifie aussi les activités exécutables, les accès et les services disponibles.

Pour un fichier XML qui contient plusieurs processus, l’API d’import accepte
l’identifiant XML du processus à ouvrir dans `process_ref`. Les autres processus,
les participants et les flux de message restent dans le fichier enregistré
quand vous éditez le processus sélectionné.

Ouvrez **Créer un processus interne** pour partir d’un diagramme avec un début
et une fin. Ajoutez les activités au fil des connexions, puis utilisez
**Valider** et **Enregistrer**. La validation indique les erreurs de structure
du diagramme et les éléments à corriger. **Télécharger le processus en XML** exporte le fichier
complet de la dernière révision enregistrée. Si un fichier historique ne peut
pas être affiché dans l’éditeur, il reste téléchargeable.
[Importer un fichier XML par l’API](../dev/native-processes.md#bpmn-model-projection)

Si le modèle importe d’autres fichiers XML, fournissez-les avec le fichier
principal via l’API. Les fichiers référencés sont enregistrés avec la révision
et restaurés avec elle. **Valider** utilise ces fichiers pour la révision
ouverte. Le moteur y retrouve les messages, les signaux et les définitions
d’événements utilisés par le processus, y compris les Link. Une activité d’appel
peut aussi désigner un processus de ces fichiers avec `calledElement`. Ses
associations de données peuvent transmettre des entrées et récupérer des
sorties dont le nom diffère dans le processus appelant. Dans le XML, une
transformation XPath peut aussi combiner plusieurs valeurs avant de les
transmettre ou de les récupérer.
Si plusieurs ensembles d’entrée sont définis dans le XML, l’appel utilise le
premier dont les données requises sont disponibles.
Un appel multi-instance peut transmettre un élément par exécution et
récupérer l’ensemble des résultats dans l’ordre de la collection d’origine.
Une activité d’appel peut aussi réutiliser une tâche de script globale
définie dans le XML ou dans un fichier importé. L’exécution se poursuit
dans le même processus.
Une tâche utilisateur globale apparaît dans la file de la personne désignée.
La réponse utilise les noms des ports du travail, puis les associations
transmettent le résultat au processus appelant.
Une tâche globale de règles métier peut confier son calcul à une opération
de Service. Les autorisations du Service s’appliquent à cet appel.
[Validation d’un modèle multifichier](../dev/native-processes.md#bpmn-model-projection)

Un flux de message relie deux participants d’une collaboration. Les
collaborations et leurs flux de message sont conservés dans le fichier XML.
Si les deux processus se trouvent dans des fichiers XML différents,
joignez les sources de la collaboration à la révision de chacun. À
l’exécution, un flux de message peut reprendre le processus destinataire
ou le démarrer sur un événement de début Message.
Si deux pools utilisent le même processus, un flux raccordé au pool
destinataire peut distinguer les participants. Pour une exécution
lancée manuellement par l’API, choisissez le participant au lancement
afin que l’attente puisse recevoir les messages destinés à son pool.
Si une conversation relie plusieurs débuts Message, ses flux peuvent
viser la bordure du pool ou raccorder les débuts. Pour une même clé de
corrélation, les messages destinés au même pool rejoignent une seule
exécution active.

[API des collaborations](../dev/native-processes.md#bpmn-model-projection)


Le menu des poignées du diagramme regroupe les actions dans **Travaux**, **Choix**,
**Début et fin**, **Attentes**, **Boucles** et **Appels**. Il affiche les groupes disponibles à l’endroit
où vous insérez le nœud. Le nœud **Début** est fourni à la création du diagramme.
Insérez une **Travail**, puis choisissez son **Traitement**. Pour un **Appel MCP**,
renseignez l’opération et ses arguments. Pour un **Appel API**, indiquez le code du
Service et la requête REST. Pour un travail **Python**, donnez-lui un titre,
sélectionnez ses variables d’entrée et de sortie, puis saisissez le programme dans
le bloc de code. Le bouton **Traitement** dans l’en-tête permet de changer de mode.
[Consulter la référence Python](../dev/native-processes.md#python-capabilities)

Dans un nouveau processus, chaque lien qui arrive directement à un travail
la lance. Pour régler combien de branches doivent arriver avant de lancer le travail, choisissez
**Choix → Synchronisation** sur sa poignée d’entrée. Reliez les nœuds précédents
à la synchronisation et sa sortie au travail. Chaque antécédent compte une seule
fois, même si deux de ses sorties arrivent au même endroit. Dans **Attendre**, choisissez la règle.

- **La première arrivée** lance la suite dès qu’un des chemins atteint le nœud.
- **Au moins…** déclenche la suite dès que le nombre d’entrées distinctes est
  atteint. Avec un seuil de **2 sur 3**, la deuxième entrée distincte lance le travail.
  La troisième arrivée du même passage ne la relance pas.
- **Tous les antécédents** attend une arrivée de chaque nœud précédent.

Un nœud déjà enregistré avec **Les branches actives** conserve cette règle à la réouverture.

Dans **Choix → Choix par cas**, ajoutez un nœud avec une entrée à gauche, une
sortie par cas à droite et **Sinon** en bas. Raccordez les sorties, puis
ouvrez le nœud pour saisir une condition XPath par cas raccordé.
**Ajouter un cas** crée une sortie et les flèches changent l’ordre des
conditions. Le processus suit le premier cas dont la condition est vraie.
Si aucun ne correspond, il suit **Sinon**.

Dans un diagramme contenant déjà une **Passerelle exclusive**, celle-ci choisit une seule
sortie à chaque arrivée. Saisissez une condition XPath pour chaque chemin,
puis utilisez les flèches pour régler l’ordre d’évaluation. Le premier chemin
dont la condition est vraie est suivi. Vous pouvez désigner un **Flux par
défaut** pour le cas où aucune condition ne correspond. Une passerelle qui
réunit des branches vers un seul flux transmet chaque arrivée séparément.

Les passerelles déjà présentes dans un diagramme gardent leurs
réglages dans l’éditeur. Le [profil du moteur Galaris](../dev/native-processes.md)
détaille leurs règles.

Une activité avec plusieurs sorties peut porter directement des conditions
XPath. Sélectionnez l’activité ou un de ses liens pour les modifier. À la
fin de l’activité, les sorties sans condition et celles dont la condition
est vraie sont suivies. Choisissez un **Flux par défaut** pour le cas où
aucune autre sortie ne s’applique. Le petit losange marque une sortie
conditionnelle et la barre oblique marque le flux par défaut.

Dans une nouvelle définition ou un processus importé, reliez une sortie à une
activité en amont pour répéter le traitement. Avec une **Passerelle exclusive**,
placez la condition de répétition sur un flux et désignez le flux qui quitte la
boucle comme **Flux par défaut**. Pour faire une pause, insérez un événement
intermédiaire **Minuteur** sur le chemin qui revient en arrière.

Dans une définition historique Galaris, raccordez **Oui** d’un nœud **Décision** à la
première étape du traitement et **Non** à la suite du processus. Reliez la sortie de la
dernière étape à l’entrée de la même décision. Si cette étape menait directement à **Non**,
le retour remplace ce lien. Toutes les branches ouvertes par le traitement doivent se
rejoindre avant le retour.

Sélectionnez **Retour au test** sur le diagramme pour régler la pause. Saisissez une
durée entière en secondes, minutes, heures, jours, semaines ou mois. `0` relance le test
immédiatement. La pause commence à la fin du traitement. Elle reprend à la même échéance
après un redémarrage. Les mois suivent le calendrier UTC et s’arrêtent au dernier jour
du mois si le jour de départ n’existe pas dans le mois d’arrivée.

Pour réutiliser des étapes dans plusieurs processus, ajoutez **Appeler un processus**.
Sélectionnez les **Variables d’entrée** à transmettre et les **Variables de sortie**
à récupérer, puis choisissez le **Processus appelé** par son titre. La liste se filtre
sur les sorties. Les entrées compatibles sont transmises par nom, les entrées
supplémentaires sont ignorées et les valeurs par défaut complètent les entrées absentes.
S’il manque encore une information, l’agent la demande au demandeur authentifié
et reprend l’appel après une réponse valide. **Valider** vérifie les sorties contre
la dernière révision du processus appelé et signale les incompatibilités sur le nœud
concerné. Il indique aussi les fins susceptibles d’omettre une sortie attendue.
Le moteur répète le contrôle au moment de l’appel. Avant d’enregistrer une révision
qui fragilise un appel ou d’archiver le sous-processus, l’éditeur affiche les appels
affectés que vous pouvez lire et demande confirmation.
Si la liste change entre son affichage et la confirmation, l’éditeur vous soumet la
liste actualisée. **Valider** signale aussi les appels circulaires, par exemple
`A → B → A`. Le moteur limite les appels imbriqués à 32 exécutions dans une même chaîne.
Pour planifier une relance, utilisez l’agenda de l’agent.

Les diagrammes de processus peuvent fonctionner sans événements **Début** et **Fin**.
Lorsque vous retirez les deux, les activités sans flux entrant démarrent
ensemble et l’exécution se termine lorsque le dernier chemin aboutit.
Pour rétablir un début explicite, utilisez le point d’entrée de la première
activité, puis ajoutez au moins une **Fin**. Vous pouvez ajouter un autre
**Début** au point d’entrée d’une branche sans flux entrant. Un lancement
par API choisit alors le début du run et démarre les chemins qui en partent.

Pour une activité dont le diagramme contient déjà une répétition conditionnelle,
les paramètres permettent de modifier la **Condition XPath**, par exemple
`$remaining > 0`. **Tester avant la
première itération** permet de passer directement à la suite si la condition
est fausse. Sinon, le premier passage a lieu avant le test. Le **Nombre maximal
d’itérations** est facultatif.

Pour un travail multi-instance, choisissez la **Source des instances** dans ses paramètres.

Avec **Variable entière**, sélectionnez la variable qui contient le nombre
d’instances, par exemple `instance_count`. Le moteur lit sa valeur au démarrage
de l’activité. Avec `0`, le flux poursuit directement.
Avec **Expression XPath**, saisissez un calcul comme `$instance_count + 1`
qui renvoie un entier positif ou nul. Il est enregistré dans
`loopCardinality` dans le XML. Le moteur utilise le résultat initial pendant
toute la boucle.

**Terminer après ce nombre d’instances** permet de poursuivre quand le seuil
est atteint. En parallèle, la suite attend la confirmation de l’arrêt des
instances restantes. Dans le XML, une `completionCondition` XPath peut aussi
utiliser les compteurs et les résultats déjà collectés pour décider quand
poursuivre. Sans condition d’arrêt, la boucle attend toutes les instances.
En séquentiel, `numberOfInstances` compte les instances déjà créées.
Pour une boucle sur tableau, `count($loopDataInput)` donne le nombre
d’éléments prévu à l’entrée.

Dans **Signaux d’achèvement**, choisissez **Au premier achèvement** (`One`)
ou **À chaque achèvement** (`None`). Gardez le signal par défaut ou
sélectionnez un signal nommé sous **Signal émis**. Depuis la sortie de
l’activité, choisissez **Ajouter un signal de bordure** et raccordez sa
sortie au traitement à lancer. La bordure reprend le signal de l’activité.
Activez **Interrompre l’activité associée** pour arrêter les instances
restantes lorsque la bordure reçoit le signal. Le signal peut transmettre
les compteurs de l’activité, par exemple le nombre d’instances terminées.
Choisissez **Règles XPath (Complex)** pour associer une condition XPath à
chaque signal. Dans **Modifier les règles d’achèvement**, vous pouvez ajouter
plusieurs règles et réutiliser le même signal. Après chaque achèvement,
chaque règle vraie émet son signal. Avec zéro règle, l’activité termine sans
émettre de signal.

Si le diagramme importé contient une règle d’achèvement qui émet un message,
**Modifier les règles d’achèvement** affiche le **Message émis** et permet de
modifier sa condition XPath. Le flux de message peut démarrer le processus
du participant destinataire.

Pour une règle importée qui déclenche une erreur, le même dialogue affiche
**Erreur émise** et permet d’en modifier la condition XPath. Une bordure
d’erreur compatible interrompt les instances restantes et ouvre son chemin
de traitement.

Pour émettre une escalade, ajoutez une règle d’achèvement et sélectionnez
**Escalade** dans **Type d’événement émis**. Renseignez le **Code d’escalade**
et la condition XPath. Une bordure compatible de l’activité multi-instance
ouvre son chemin de traitement. Activez **Interrompre l’activité associée**
pour arrêter les instances restantes avant ce traitement.

Pour une tâche multi-instance existante en mode tableau, sélectionnez la variable
d’élément courant dans les entrées du travail. Cette variable est en lecture seule
pendant l’instance.

Pour récupérer un résultat par instance, sélectionnez une sortie scalaire dans
les **Variables de sortie** du travail. Choisissez ensuite un **Tableau de
résultats** et associez-lui cette **Sortie par instance**. L’étape suivante reçoit
le tableau des instances terminées dans l’ordre où elles ont été lancées.

Pour un sous-processus, choisissez le **Tableau de résultats** et la **Sortie
par instance** dans ses paramètres. Dans le corps, ajoutez cette variable aux
sorties d’un travail qui la renseigne. Les étapes de la même instance peuvent
ensuite la lire et la modifier. Le tableau reçoit sa valeur à la fin de l’instance.

Pour insérer une boucle qui traite les éléments un par un, cliquez sur un point
de connexion et choisissez **Boucles → Pour chaque élément**. Raccordez
**Traiter l’élément** à son traitement et **Liste terminée** à la suite du processus.

Choisissez la **Liste à parcourir** et la **Variable de l’élément courant** parmi
les variables du processus. Le nœud renseigne cette variable à chaque passage,
dans l’ordre de la liste. Il attend la fin du traitement avant de passer à l’élément
suivant. Une liste vide emprunte directement **Liste terminée**. La variable
de l’élément courant est en lecture seule dans le traitement.

Si la configuration ou la requête REST est rejetée avant envoi, le travail **Appel API** termine
en erreur.

Un travail **Python** s’exécute dans une sandbox CPython dédiée. Sélectionnez
des entrées et sorties de type entier, booléen ou texte. Pour calculer une sortie
`total` à partir de deux entiers, écrivez `return {"total": amount + delta}`.
Une **Décision** Python utilise Monty, un interpréteur restreint, et attend
un booléen, par exemple `return amount > 0`.

Ces scripts ne peuvent pas joindre de fichiers ni appeler directement un Service.
Si le moteur isolé est indisponible, contactez l’administrateur. Une annulation
attend la confirmation de la suppression de la sandbox. Si cet arrêt reste
incertain, vérifiez l’état de l’exécution avant de la relancer.

Quand vous demandez à l'agent de lancer un processus, il doit d'abord réunir toutes les
entrées sélectionnées dans l'étape Début. Il réutilise les informations connues, recherche
les documents accessibles et vous demande les renseignements ou pièces encore manquants.
Vous pouvez répondre en plusieurs messages et joindre les fichiers ensuite : le dossier
conserve les réponses déjà obtenues. L'exécution commence seulement quand les entrées sont
complètes et valides. Une correction conserve les autres réponses : l'agent redemande
uniquement les éléments encore manquants ou incorrects. Vous pouvez retirer votre accord
de lancement tout en conservant le dossier en attente. Le run apparaît entre-temps
**En attente**, avec les informations encore
nécessaires, et conserve le même identifiant au démarrage. Dans sa modale, les variables
apparaissent sous forme de cartes indiquant nom, type et valeur. Les fichiers et documents
s'ouvrent en cliquant sur leur aperçu ; les sections de pièces jointes séparées et les blocs
JSON d'entrée/sortie ne sont plus affichés. Un champ nullable ne signifie pas « ignorer la question » ; si la pièce
ou l'information est indisponible, dites-le explicitement. Vous pouvez annuler la préparation.
Une demande comme « relance-le » reprend le contexte de l'exécution précédente lorsqu'il
permet d'identifier le processus sans ambiguïté.

Si vous avez les droits de lancement et de contrôle ainsi que la gestion de l'agent lanceur,
les cartes des entrées attendues proposent **Compléter** : saisissez une valeur ou déposez
un fichier directement. **Enregistrer la donnée** conserve le run en attente, sans appel IA.
Une fois toutes les entrées valides, **Démarrer ce processus** lance ce même run explicitement.
Une modification concurrente refuse l'enregistrement ; fermez puis rouvrez le champ pour
retrouver les données actuelles. Les libellés et descriptions métier des variables aident
à identifier la personne ou le document demandé ; leur nom technique reste visible.

Les nouvelles entrées gardent une trace séparée de leur origine : défaut déclaré, saisie
humaine, proposition de l'agent ou contexte conversationnel. Cette trace se consulte à la
demande, notamment pour retrouver la page d'un PDF converti. Elle n'encombre pas le contexte
habituel de l'agent. Les corrections restent historisées et une référence ne donne aucun
droit supplémentaire sur sa source ; une source révoquée ou indisponible reste masquée.

Créer un processus et saisir son titre dans la barre compacte. Le champ **Description**
permet d'ajouter un texte facultatif, modifiable puis conservé avec **Enregistrer**.
En lecture seule, la description reste consultable. Le champ **Propriétaire** reste visible
à la création et lors de la réouverture. Il propose **Moi**, puis les autres utilisateurs
autorisés, puis les agents gérés. La recherche parcourt chaque liste ; au-delà de 50 résultats
pour un type, sa pagination apparaît indépendamment de l’autre type, avec 50 résultats par défaut.
Le propriétaire ou un administrateur Process peut transférer la propriété ; l’ancien
propriétaire conserve un droit d’écriture, et le diagramme ainsi que les brouillons restent présents.
Un conflit de version refuse le transfert et demande de recharger. Le champ **Partage** est disponible dès
la création pour donner des droits **Lecture** ou **Écriture** aux utilisateurs, agents
et groupes, ou choisir un partage public. Enregistrer applique ces choix au nouveau
processus ; pour un processus existant, les modifications du partage sont enregistrées
directement. Si le partage échoue après la création, réessayer conserve le processus et
les droits choisis sans créer un doublon.
Le sélecteur d'agent de la première ligne utilise par défaut **Agent qui lance le
processus** : aucun agent spécifique n'est imposé. Choisir un agent exécutant y impose cet
agent aux travaux sans affectation spécifique ; sélectionner **Agent qui lance le processus**
rétablit le défaut.
Le code créé est unique et immuable. Le diagramme commence avec un **Début** et une **Fin**
déjà reliés. Cliquer sur
une poignée d'entrée ou de sortie ouvre un menu pour poursuivre le traitement, insérer
une activité dans le flux, ajouter une branche ou relier une activité existante. Les liens
se modifient depuis ce menu ou leur libellé : départ, arrivée et condition. Ajouter une
**Fin** supplémentaire pour fermer une branche. Pour raccorder deux éléments existants,
glisser une poignée de sortie vers la poignée d'entrée de l'autre élément : un lien
apparaît pendant le geste et est créé au relâchement. Le geste inverse fonctionne aussi.
Échap annule le raccordement. Toute sortie visible peut être reliée à toute entrée
visible dans le brouillon. **Valider** indique les réglages encore nécessaires à
l’exécution. Le dernier événement Fin et le Début ne peuvent pas être supprimés.
Les flèches du clavier déplacent l’activité sélectionnée. En mode édition, sélectionnez
une activité ou un lien dans le diagramme et appuyez sur **Suppr** pour le supprimer.
**Organiser** aligne le graphe. Le zoom et le défilement permettent de consulter les grands
diagrammes.
Le bouton **Plein écran** du cartouche de navigation agrandit le diagramme et conserve
ses menus d'édition. Le bouton de sortie ou Échap revient à la page.
Les blocs se déplacent sur une grille invisible de 10 pixels. Sélectionnez un travail
puis tirez la poignée en bas à droite pour ajuster sa largeur par pas de 10 pixels.
Les flèches gauche et droite sur cette poignée ajustent aussi la largeur.
Glissez un segment d'une flèche pour déplacer son tracé par pas de 5 pixels. Dans les paramètres du lien,
**Rétablir le tracé automatique** efface son tracé manuel. Enregistrez pour conserver
la disposition à la réouverture.

La section **Acteurs du processus**, sous le diagramme, s’applique aussi aux sous-processus
intégrés. **Agent qui lance le processus** et **Responsable humain de l’agent déclencheur**
sont calculés à chaque lancement. **Ajouter un acteur** crée un rôle agent ou humain.
Choisissez son nom, sa couleur et une personne ou un agent précis, ou sélectionnez
**À déterminer au lancement**. Les rôles sans titulaire utilisent par défaut l’agent
qui lance le processus ou l’interlocuteur humain identifié, selon le type du rôle.

Une nouvelle activité humaine sélectionne **Humain en conversation avec l’agent**.
Ce rôle correspond à l’interlocuteur identifié dans la conversation de lancement.
Dans un objectif, il désigne le responsable humain de l’objectif. Le processus conserve
cette affectation pour toute l’exécution. Pour un travail hors objectif, il utilise
le demandeur identifié du travail d’origine. Vous pouvez choisir un autre rôle dans
**Acteur responsable**.

Choisissez **Acteur responsable** dans les paramètres d’un nœud. Un travail agentique
attend un acteur agent et une tâche humaine un acteur humain. La couleur du rôle apparaît
sur le nœud, avec son nom au survol. Les appels API ou MCP, les activités de code et les
décisions en mode code s’exécutent automatiquement et n’ont pas d’acteur à choisir.

Cliquez sur une activité ou le libellé d’un lien pour ouvrir ses paramètres au-dessus du
diagramme, y compris en plein écran. Déplacez la fenêtre en glissant sa barre de titre.
Au clavier, placez le focus sur la barre puis utilisez les flèches.
Fermez la fenêtre avec **Fermer la fenêtre**, Échap, la croix ou un clic à l’extérieur. Le nœud ou le lien
reste sélectionné. Les modifications et les brouillons JSON, même invalides, sont
conservés à la réouverture jusqu’à la sauvegarde ou au rechargement.
Après la fermeture, la poignée de redimensionnement du nœud sélectionné est accessible
sur le diagramme. Dans les paramètres d’un lien, Suppr le retire lorsque la barre de titre a le focus.
Le bouton **Enregistrer** se trouve dans la barre du diagramme, à côté de **Valider**,
et reste disponible en plein écran.
**Réessayer** rejoue la validation ou l’enregistrement sur le brouillon courant.
**Ouvrir le nœud** mène directement aux paramètres d’un diagnostic localisé.
Pour un parcours séquentiel ou une décision, **Valider** peut indiquer le chemin par
lequel une étape reçoit une variable encore non renseignée. Les entrées d’un
sous-processus peuvent toujours être demandées à l’exécution.

**Simuler** ouvre un formulaire avec les entrées déclarées du brouillon. Lancez le cas,
puis renseignez les réponses fictives demandées par les étapes rencontrées. Si une
version enregistrée existe, le même cas affiche les chemins et les sorties des deux
versions. Le premier écart indique l’étape concernée et, lorsqu’elles sont disponibles,
les conditions évaluées et leurs valeurs. La simulation conserve le brouillon et ne
lance ni service, ni travail, ni message.

Après un premier passage, **Simuler un imprévu** propose des événements sur les étapes
rencontrées. Un refus avant envoi, un HTTP 403, une absence de réponse humaine avant
un minuteur interruptif et une sortie manquante de sous-processus peuvent être injectés.
La simulation suit le traitement prévu et n’attend pas l’échéance réelle.

**Garder comme test** enregistre le début, les entrées, les réponses fictives, les
événements choisis et le résultat attendu dans un jeu de données du Lab. Le test est
associé au processus s’il est déjà enregistré. **Charger un test** permet de le retrouver
par son nom ou d’utiliser l’URI d’un jeu existant puis **Associer à ce processus**.
Après **Valider**, **Rejouer les tests associés** vérifie le brouillon. Dépliez un cas
pour voir le premier écart et comparer les résultats. Si vous enregistrez un brouillon
dont un test a échoué, la confirmation permet de poursuivre ou de revenir à l’éditeur.

Ouvrez **Conversation** sous le titre de l’éditeur et choisissez une discussion ou
démarrez-en une avec un agent. Le bandeau s’affiche à droite sur ordinateur et dans
une fenêtre dédiée sur mobile. Pour un processus enregistré, seuls les agents qui peuvent
le lire sont proposés. Le bandeau rouvre votre dernière conversation pour ce processus
si elle reste accessible. Chaque envoi transmet le processus tel qu’il est affiché,
y compris les modifications en cours, et le nœud ou le flux sélectionné. Vous pouvez
par exemple sélectionner une activité et demander à l’agent de compléter ses consignes.
Depuis ce bandeau, un utilisateur habilité à éditer les processus peut demander à l’agent
de valider un brouillon, de créer une définition enregistrée ou de modifier un processus
existant directement dans la conversation. L’agent peut aussi créer et modifier des fichiers.
Ces commandes suivent les droits et approbations des Services Processus et Partage de fichiers.
Un brouillon ouvert peut servir à préparer une proposition à reporter dans l’éditeur.

Juste sous le diagramme, **Entrées et sorties du processus** récapitule les variables acceptées
au lancement et celles rendues au demandeur. Ce récapitulatif est en lecture seule : ses entrées
proviennent de **Début**, ses sorties des nœuds **Fin**. Configurez les liens sur ces nœuds ou
depuis les variables. Il n'existe aucune sélection globale indépendante ni utilisation générique
« Processus ». Le lancement et les agents utilisent uniquement la liste de Début ; un run
retourne les sorties des Fin réellement atteintes.

Les paramètres de chaque étape permettent de choisir ses variables selon son rôle.
**Début** et **Décision** ont uniquement des **Variables d'entrée**,
**Fin** uniquement des **Variables de sortie**, les travaux peuvent avoir les deux.
La colonne **Utilisée par** du registre
présente les mêmes liens dans l'autre sens : ajouter ou retirer un élément dans **En entrée de**
ou **En sortie de** met immédiatement à jour cette étape. Les étapes des boucles sont incluses.
Une variable peut avoir les deux rôles. Renommer ou supprimer une variable actualise ces liens ;
la réordonner les conserve. Une sélection vide ne transmet aucune variable.

La section **Variables du processus**, juste sous le diagramme, définit la liste commune : nom, type,
nullable/notnull et valeur par défaut facultative. Toutes les activités, y compris les boucles,
utilisent ces variables. Les noms doivent être uniques ; les défauts sont vérifiés à la sauvegarde.
Les types sont affichés dans la langue courante : **Nombre entier**, **Nombre décimal**,
**Chaîne de caractères**, **Booléen**, **Liste**, **Objet**, ainsi que les références aux agents,
utilisateurs, équipes, documents, fichiers, travaux, objectifs, processus, contacts, compétences,
conversations, thèmes, espaces de code, outils, connexions et modèles IA.
**Date** convient à une date de naissance : saisissez une chaîne JSON comme `"2000-02-29"`,
sans heure ni fuseau. **Date et heure** utilise par exemple `"2026-11-08T14:30:00+01:00"` :
les secondes et le fuseau (`Z` ou décalage horaire) sont obligatoires. Ces types sont utilisables
en entrée, en sortie et dans les réponses humaines ; une date impossible est refusée.
Pour **Document**, le type **Texte** ou **Données** est facultatif. Pour **Fichier**, une liste
recherchable permet de choisir le format attendu, par exemple PDF ou Images ; un type MIME
personnalisé peut aussi être saisi. Laissez ce champ vide pour accepter tout format.
Le format est vérifié via les métadonnées et les droits de la ressource avant son intégration.
Si vous fournissez un PDF pour un champ qui exige une image, un travail autorisée peut utiliser
`image_from_pdf` du service **Multimédia** pour rendre la page concernée en PNG.
Il réutilise l’URI de cette image pour le lancement ou la réponse humaine ; le PDF original
reste intact. Cette conversion n’exige aucun modèle génératif ni console. Le Service doit être
actif et autorisé dans le contexte utilisé ; une sélection de page ambiguë nécessite une précision.
Dans l’autre sens, `file_to_pdf` permet à un travail de fournir un PDF depuis une image, un document
Word/Excel/PowerPoint ou OpenDocument, du RTF, du HTML/SVG/Markdown ou un contenu textuel.
Le service **Partage de fichiers** fournit cette conversion sans modèle IA ni console. L’original est conservé
et le PDF reçoit sa propre URI. La conversion suit la mise en page imprimable ; le HTML est statique,
sans exécution des scripts ni chargement de ressources externes. Les formats non pris en charge
et les fichiers corrompus sont signalés explicitement.
Les tableaux et tables de hachage peuvent être imbriqués et tous les types peuvent être nullables.
Les défauts s'appliquent au lancement de chaque run. Sans valeur, une variable reste
**Non renseignée** jusqu'à sa première écriture. Une activité peut modifier seulement une
partie des variables ; les autres gardent leur valeur. Un null explicite exige nullable
et n'est pas remplacé par le défaut. False et zéro
restent des valeurs. Une erreur de contrat indique le travail et la variable concernées.
Les anciennes activités **Boucle sur une liste** et **Répéter tant que** s’ouvrent avec un fil d’Ariane.
Une ancienne définition conserve son pool partagé ; **Configurer les variables du processus**
prépare une conversion explicite à compléter avant sauvegarde. Les runs déjà
lancés conservent leur profil d'origine.
Une erreur d'exécution arrête le processus et ses branches actives. Le suivi renvoie
le code d'erreur, avec son message ; les données du run et les fichiers sont conservés.
Après avoir inséré une **Travail**, choisissez son mode dans **Traitement**. **IA agentique** lance un travail
confiée à un agent et **Humain** attend la réponse de la personne affectée dans sa messagerie.
**Python** exécute un programme Python. Pour **IA appel LLM**, choisissez un niveau de texte,
un profil principal et un profil de secours. Les choix hérités utilisent le profil courant et
le secours par défaut, comme sur la fiche d’un agent. Les sorties LLM sont contrôlées selon
les variables sélectionnées avant intégration.

Dans le menu des poignées, choisissez **Décision**, puis sélectionnez **Python**, **IA décisionnelle**
ou **Humain** dans **Traitement**. **Python** retourne un booléen. **IA décisionnelle**
utilise la colonne Décision des profils principal et de secours. **Humain** envoie une
question à la personne affectée avec les options Oui et
Non. Saisissez une question fixe ou sélectionnez comme source une entrée texte produite par
une étape précédente, par exemple un travail Python ou LLM. Les sorties du diagramme sont
**Oui** et **Non**. Les nœuds historiques qui désignent directement un modèle peuvent être
convertis aux profils depuis l’éditeur.
Le code reçoit les variables du
run directement. Utilisez `return variable_2 != "pas mon projet"` pour une décision, ou
`return {"variable_1": variable_1 + 1}` pour mettre à jour une sortie déclarée d'un travail.
Le champ est prérempli avec un exemple commenté ; seules les sorties valides sont intégrées.
Relier la sortie d'un travail à plusieurs travaux les lance en parallèle. Depuis sa poignée
de sortie, **Ajouter une branche** conserve la liaison existante et ajoute une autre travail.
Pour relier deux activités déjà présentes, faites glisser la poignée de sortie de la première
jusqu’à la poignée d’entrée de la seconde.
Pour réunir les branches, reliez-les directement au travail suivant : elle attend la réussite
des branches activées puis démarre une seule fois. Une branche de décision non choisie ne bloque pas
cette attente. Aucun bloc de parallélisme dédié n'est à ajouter. Le harnais détermine combien
de travaux peuvent réellement s'exécuter ensemble.

Dans **Attentes**, **Attendre une échéance** reprend le même run après un délai, à une
date fixe avec fuseau horaire, ou à la date fournie par une variable d’entrée. **Attendre
un événement** attend un nom précis et une valeur de corrélation, par exemple le numéro
de commande. L’intégration qui observe la livraison doit transmettre le signal à ce run.
Le suivi affiche le motif de l’attente. Une attente armée survit au redémarrage.

Une collaboration importée peut relier un événement intermédiaire
**Émettre un message** à une attente Message par un flux de message. Importez
le même document en sélectionnant chacun des deux processus. Lorsque le processus
émetteur atteint l’événement, le destinataire reprend automatiquement si les
deux définitions ont le même propriétaire et les deux exécutions le même agent
et le même demandeur. Avec des variables typées, choisissez le numéro de commande
dans les deux événements pour distinguer plusieurs commandes en cours. Si le
destinataire commence plus tard, le message reste en attente.
Si le flux vise un pool qui propose plusieurs réceptions pour le même message,
la livraison reprend celle qui attend. Le message reste en attente tant
qu’aucune ou plusieurs réceptions correspondent.
Si le message peut démarrer le processus de plusieurs façons, les flux
reliés aux réceptions permettent de distinguer les émetteurs. Par exemple,
un flux direct depuis le fournisseur de secours réserve un démarrage à ce
fournisseur, même si le fournisseur principal utilise le même Message.
Dans un modèle importé, les références d’opération peuvent aussi
distinguer deux démarrages qui partagent le même message et le même émetteur.
Le même mécanisme relie les **Travaux d’envoi** et les **Travaux de réception**
importées. Une passerelle événementielle peut poursuivre à la réception ou
après un délai, suivant ce qui arrive en premier.
Lorsque les travaux importées déclarent une association de données, leur fiche
affiche la variable liée. Le travail d’envoi lit sa valeur et le travail de réception
la rend disponible dans les données de son exécution. Les associations directes
acceptent le texte, les booléens, les entiers, les nombres à virgule flottante,
les objets dont le type est déclaré par un schéma importé, et leurs collections.
Une transformation XPath importée peut composer le message à partir de
plusieurs propriétés ou extraire un champ à la réception. Par exemple,
le travail de réception peut écrire le seul numéro de commande dans sa variable.
Les affectations XPath importées peuvent aussi modifier des champs précis
d’un objet. Elles s’appliquent dans l’ordre indiqué dans le diagramme.
Un flux importé vers une attente existante peut aussi déclarer une clé de
corrélation. Les expressions de l’abonnement du destinataire comparent
les valeurs extraites du message à ses données courantes. Par exemple, le
numéro de commande et la région, y compris dans un objet imbriqué, peuvent
former ensemble la clé. Le message
reste en attente tant que plusieurs exécutions correspondent.
Le premier message peut fixer cette clé à l’envoi et au démarrage du
destinataire. Une réponse reprenant la clé retrouve alors l’exécution
d’origine, même si plusieurs conversations se déroulent en parallèle.
Un flux dirigé vers un **Début par message** ou vers une **Tâche de réception**
importée avec `instantiate="true"` crée une exécution chez le destinataire.
Le processus destinataire doit être importé et actif. Quand une
définition contient aussi un début ordinaire, ce début reste utilisable pour
lancer le processus manuellement. Lorsque plusieurs débuts Message de la même
définition appartiennent à une Conversation, une clé commune permet aux
messages suivants d’ouvrir leur branche dans l’exécution déjà active.
Une **Fin Message** émet son message
lorsqu’un jeton atteint la fin. Les événements Message importés peuvent transmettre
les mêmes types de valeurs que les travaux d’envoi et de réception par association directe.
Une **Fin Multiple** importée peut envoyer plusieurs messages distincts pour
chaque jeton qui l’atteint. Chaque message utilise les données de son port d’entrée.
La même fin peut aussi diffuser un signal avec ses propres données.
Elle peut également émettre une escalade pour déclencher un gestionnaire
local ou remonter au processus appelant.
Avec des messages ou des signaux, la fin peut aussi émettre une erreur. Le
gestionnaire d’erreur ou le processus appelant reçoit le détail associé.
Une fin avec des messages ou des signaux peut aussi terminer la portée d’où
elle les émet. Si cette portée est un sous-processus, son parent peut continuer.
Dans une transaction à compensation locale, une fin Multiple peut envoyer
des messages ou signaux et déclencher l’annulation. La branche d’annulation
s’ouvre une fois les compensations terminées.
Une fin Multiple peut aussi déclencher explicitement une compensation. Si
elle attend la fin du gestionnaire, le sous-processus parent reprend ensuite.
Deux résultats peuvent utiliser le même message si des opérations
distinctes permettent d’identifier leurs réceptions.
Une passerelle événementielle exclusive importée avec `instantiate="true"`
peut aussi démarrer une exécution. Le message reçu détermine quelle branche
de la passerelle démarre.
Une passerelle événementielle parallèle démarre sur le premier message et attend
les messages des autres branches. Les messages rejoignent la même exécution
quand leurs clés concordent. Les flux peuvent aussi utiliser une même
valeur de corrélation configurée sur leurs émetteurs.
Une relance réutilise les messages déjà reçus par les branches de démarrage
et conserve les attentes pour les messages encore manquants.
Un **Sous-processus sur message** s’ouvre dans une exécution en cours. Dans
son événement de début, **Interrompre la portée englobante** arrête les
activités de cette portée avant le traitement du message. Désactivez ce
réglage pour permettre aux activités de continuer.
Un **Message de bordure** est rattaché à une activité. **Interrompre
l’activité associée** arrête celle-ci avant d’ouvrir la branche du message.
En mode non interruptif, l’activité peut se terminer et continuer sur son
flux normal pendant que la branche du message se poursuit.

Dans un diagramme contenant déjà **Premier événement reçu**, ce nœud permet de poursuivre à la
livraison ou d’envoyer une relance à l’échéance. Reliez sa sortie à l’activité
de destination. Dans les paramètres du lien, choisissez l’**Événement de la branche**.
La flèche reste directe dans le diagramme. Seule la branche dont l’événement arrive
en premier démarre.
Depuis la sortie d’une activité, **Ajouter une branche d’erreur**
permet de traiter un refus REST confirmé ou un échec de calcul confirmé. Le code d’erreur
facultatif précise les erreurs prises en charge. Une opération au résultat incertain
conserve son état de réconciliation.

Valider vérifie le profil exécutable. Enregistrer crée une sauvegarde du processus.
Un brouillon JSON invalide reste visible et bloque la sauvegarde. Le diagramme s'affiche
directement, sans onglets ni éditeur XML. L'historique présente à gauche les dates des
états antérieurs. Cliquer une date ouvre son diagramme
à droite. Sur mobile, le diagramme apparaît sous la liste. L'état actuel reste visible
dans l'éditeur au-dessus.
L'icône **Revenir à cet état**, sur chaque ligne, demande confirmation avant de remplacer
le diagramme et la configuration du processus courant. Le dialogue explique que les
modifications non enregistrées seront perdues et que l'historique et les exécutions
existantes seront conservés. Aucun lancement ne sélectionne une ancienne version.
Si la restauration modifie la compatibilité d’appels existants, l’éditeur affiche les
appels affectés avant de vous laisser confirmer ou annuler.
La corbeille **Supprimer cet état** demande confirmation puis supprime définitivement
la sauvegarde choisie. L'état courant ne figure pas dans cette liste et ne peut pas être
supprimé. Supprimer une sauvegarde ne modifie ni le brouillon ni les exécutions existantes.
Annuler une confirmation ou rencontrer une erreur conserve le brouillon.
Le sélecteur numérique dans le pied de la liste règle le nombre de sauvegardes
affichées. Le pied indique aussi la plage affichée, le total et les flèches de navigation.

## Lancer et suivre

Dans le Chat, retrouvez le même dossier en précisant la réponse ou la pièce
qui manquait. Le statut **En attente** permet de distinguer la collecte initiale
d'une demande en cours de traitement. Une fois le lancement confirmé, le suivi
affiche les étapes parcourues et les interventions encore attendues.

Un appel transmet ses entrées locales au processus appelé et intègre ses
sorties validées. Pour un appel importé dont le processus propose plusieurs
débuts, ouvrez les réglages du flux qui arrive sur **Appeler un processus**
et renseignez **Identifiant du début appelé**. Chaque exécution conserve ses
propres données.

Chaque run conserve son graphe de départ et ses variables dans son champ `data`.
Une table de pièces jointes relie les fichiers à ce run. Aucun Dataset n'est créé.
Les données et fichiers suivent les droits de lecture et d'écriture du processus,
sans partage supplémentaire. Une révocation s'applique aussi aux runs existants.
Le suivi affiche **Variables du processus**, avec le type et la valeur de chaque variable
pour ce run, y compris celles encore non renseignées, ainsi que **Pièces jointes** ; les fichiers gérés peuvent
être téléchargés. Le moteur intègre les sorties validées et conserve les reçus techniques
séparément des variables métier.
Une sortie invalide n'est pas intégrée. Les changements disjoints sont conservés et un
conflit de variable est signalé. Les références de fichiers circulent sans téléchargement
ni copie automatique ; les droits sont contrôlés lors des opérations sur leur contenu.
La sortie du run contient les variables sélectionnées en sortie du processus qui ont une valeur. Le partage du processus
s’applique aussi à ses runs. Deux runs possèdent des données distinctes.
Lorsqu'un processus lancé depuis une conversation réussit, sa réponse dans le Chat conserve
le résumé et cite chaque valeur de sortie avec son nom. Les fichiers et documents de sortie
apparaissent en pièces jointes de cette réponse, y compris lorsqu'ils sont imbriqués dans une
liste ou un objet. Une même ressource n'est jointe qu'une fois. Les droits restent contrôlés ;
une pièce jointe indisponible est signalée sans masquer les autres résultats.
Dans l'ancien profil uniquement, les participants continuent à éditer le JSON partagé et
les fichiers initiaux sont copiés dans ses pièces jointes, selon le contrat historique.

Depuis le panneau **Processus** du Chat, la liste des exécutions d'un processus ou le suivi des processus dans Travaux,
ouvrir un run affiche une modale centrée sur son diagramme enregistré au lancement.
Si vous annulez un processus dont une activité Claude Agent attend un accord MCP,
l'accord est révoqué et le suivi reste en cours d'arrêt jusqu'à confirmation de l'arrêt de Claude.
Dans le Chat, les runs se lisent du plus ancien au plus récent, en bas. Remonter la liste
charge les runs plus anciens en conservant la position de lecture. L'arrivée d'un nouveau
run fait défiler la liste vers le bas ; une simple mise à jour d'état conserve la position.
Le code du diagramme est préparé en arrière-plan dès qu'un run interne est présent,
et la modale ne charge les autres écrans de ressources que lorsqu'ils sont ouverts.
Les activités en cours sont mises en évidence, y compris les branches parallèles.
Cliquer un nœud ouvre sa fiche d'exécution en lecture seule : statut, dates,
tentatives, instructions réellement exécutées, erreurs et liens vers les travaux ou
sous-processus disponibles. Les valeurs se consultent dans les cartes des variables du
processus ; la fiche n'affiche plus les anciens blocs JSON d'entrée, de sortie ou de
retour d'opération. Le sélecteur de la fiche permet de consulter les
différentes exécutions d'une activité, avec pagination si nécessaire.
**Historique** sur une carte de variable affiche sa valeur au lancement et les écritures
enregistrées ensuite, avec les valeurs avant et après, l’étape et l’itération concernée.
**Ouvrir l’étape** affiche l’occurrence qui a produit le changement. L’historique commence
avec les écritures enregistrées depuis l’ajout de cette fonction.
Une activité non exécutée l'indique explicitement. Fermer la modale arrête son rafraîchissement.
Le diagramme et la fiche d'activité ouverte suivent les événements du run en temps réel,
sans perdre la sélection. Après une reconnexion, l'affichage rattrape les changements
manqués ; un contrôle toutes les deux secondes reste actif tant que le run est en cours.
Le graphe et les détails restent consultables pendant le chargement des coûts et
statistiques, qui se mettent à jour séparément.
Le Chat, le catalogue, le suivi dans Travaux et les liens de runs ouvrent la même modale.
Son titre regroupe l'état,
la dernière activité, puis le temps écoulé et le coût total du processus avec ses
sous-processus. L'UUID cliquable sur fond transparent se trouve à gauche du conseil de
consultation dans la barre du graphique. Cliquer l'UUID copie la référence interne
`galaris://processes/runs/<uuid>`. Le graphique remplace les compteurs et listes d'occurrences ou de
sous-processus ; la fiche de l'activité appelante permet d'ouvrir le sous-processus lancé.
Les agents peuvent la lire avec `file_info` et `file_read`, selon les droits
du processus ou avec le droit dédié d'administration Process.

Le suivi montre le graphe, les occurrences, les prompts réels, erreurs, données,
sous-processus et métriques disponibles. Les corps de boucle et les enfants s'ouvrent
à la demande. Pause suspend les nouvelles admissions tout en observant les effets
acceptés. Pas à pas admet une occurrence et laisse ses descendants composites avancer
jusqu'à sa fin. Pause et points d'arrêt persistent après redémarrage. Annuler reste
en cours jusqu'à confirmation des arrêts nécessaires.

Le cartouche **Avancement de l’exécution** indique les occurrences terminées, actives,
prêtes et en échec, la dernière activité et les attentes précises : réponse dans la
messagerie, autorisation, travail ou sous-processus. **Reprendre** poursuit la même
exécution. **Arrêter l’exécution** demande confirmation, ferme les demandes humaines
et interrompt les travaux et enfants. Une exécution arrêtée ne peut plus être reprise.
Un résultat d'opération incertain exige une réconciliation avant reprise ; une longue
attente ne suffit pas à déclarer un blocage.

Dans une activité Claude Agent, une fonction MCP **Sur demande** attend l'accord avant
d'agir. La même activité se poursuit après la décision.

Les agents utilisent `file_read` sur l’URI de l’exécution pour cette vue. Ils poursuivent la
lecture des occurrences avec `selector="/nodes/<page>"` et celle des événements avec
`selector="/events/<cursor>"`. Les droits du processus autorisent
la lecture de ses runs et de leurs données ; son droit d'écriture autorise les contrôles.
L'administration dédiée `process` reste disponible. Le partage d'un processus
s'applique à ses exécutions existantes.

Une réponse à la question d'une activité concerne l'exécution existante : elle ne demande
pas un nouveau lancement. L'agent répond brièvement par défaut ; demandez les détails utiles.
Dans le Chat, les nouveaux lancements sont bornés à la demande reçue : un réessai technique
retrouve le même run. Un changement de processus ou de paramètres exige une demande qui le prévoit.
Si le lancement a été refusé avant toute création d'exécution, vous pouvez demander à l'agent
de réessayer avec les informations et fichiers déjà fournis. Les formats et droits restent vérifiés.

Toutes les interactions humaines passent par la messagerie : Chat interne ou messagerie
externe. Une activité IA peut aussi poser une question en cours de travail : elle attend
votre réponse dans la conversation, puis reprend avec les informations reçues, sans créer
de travail supplémentaire pour attendre. La réponse enregistrée est conservée lors de la reprise,
même si l'agent reformule la même demande.
Une activité
sans variable de sortie peut simplement produire un message de résultat.

Une activité affectée à un humain utilise une messagerie reliée au compte de cette personne.
Une tâche humaine envoie ses consignes
dans la conversation et attend durablement la réponse, sans lancer de travail IA pour attendre.
Le suivi de l’exécution affiche le destinataire, la confirmation d’envoi et le lien vers
la conversation lorsque vous y avez accès.
Répondez naturellement ou joignez le fichier demandé, même sans texte. L'agent retrouve les
demandes en attente et leurs données attendues ; il demande une précision si la réponse est
incomplète ou pourrait concerner plusieurs étapes. Un message sans rapport laisse le processus
en attente. Les fichiers conservent leur référence dans leur messagerie d'origine.
Seule la personne affectée peut répondre ; les sorties sont validées avant la reprise.
Une réponse retransmise à l'identique ne termine pas deux fois l'activité, et une réponse
après annulation ne relance pas le processus. L'affectation ne donne aucun accès aux données
des autres exécutions. Le suivi reste dans Processus ; la boîte « Mes activités humaines »
est remplacée par ces échanges dans la messagerie.

Durées et coûts sont des mesures sans budget Process bloquant en v1. Un coût indisponible
ou partiel n'est pas présenté comme nul. Le total inclusif ajoute les enfants accessibles
et conserve la distinction des coûts estimés. Une reprise réattache les travaux/Runs admis ;
un effet Service sans reçu certain n'est pas rejoué automatiquement.
Le montant facturé et la valeur d'inférence sont séparés, notamment sous abonnement.
La table détaille ces mesures pour chaque occurrence, y compris les boucles et retries.
Archiver une définition conserve son diagramme, son historique et les liens de ses runs.

**Relancer depuis le début** ouvre une nouvelle exécution. La confirmation rappelle
qu’elle peut rejouer des étapes terminées et répéter leurs effets. **Reprendre à l’étape
en échec** apparaît pour un parcours linéaire dont les étapes terminées ont des reçus
confirmés. L’étape en échec doit être un calcul ou une opération de Service dont le refus
avant exécution est confirmé. Une erreur HTTP distante ou un résultat incertain exige
un autre traitement. La reprise réutilise les résultats acquis, utilise la version
courante et vérifie que le parcours déjà exécuté est identique. L’exécution d’origine
reste dans l’historique.

## Auditer et tester

Les agents autorisés inspectent la définition complète par MCP, ses prompts, acteurs et
historique, puis proposent ou appliquent une correction selon leurs droits.
Une capacité Service ne remplace pas l'accès au processus et à ses données.

**Lab → Processus** prépare des cas inventés, éventuellement générés par le modèle Lab.
Chaque cas utilise la version courante du processus à son lancement. Lors d’une
exécution réelle, chaque sous-processus enregistré utilise la version courante au
moment de l’appel. Le Lab affiche la révision utilisée par chaque cas. **Simulation**
parcourt les étapes et les décisions avec les
résultats saisis dans le champ `responses` de chaque cas, sans créer de travail,
contacter de participant ni appeler de Service. Les résultats sont un objet JSON indexé par
identifiant d’étape, avec la forme `appel/étape` dans un sous-processus. La simulation
couvre les parcours séquentiels et les décisions, et signale les structures qu’elle ne
peut pas simuler. **Exécutions réelles** utilise les Services autorisés et conserve les
exécutions et leurs mesures. Les deux modes acceptent un contrôle exact des sorties.
Pour qualifier une campagne, renseignez la sortie attendue de chaque cas et relevez
son identifiant dans le Lab pour produire le [rapport de qualification](../dev/testing.md).

Les secrets restent dans les Connections. Les nœuds Service appellent des opérations MCP
déclarées. L'activité API REST utilise la connexion de son agent et une requête relative
à l'API configurée ; un refus HTTP arrête l'activité. Les calculs isolés ont des limites de temps et de mémoire.
Les programmes
documentaires nécessitent leur exécuteur qualifié séparé ; son absence est signalée.
Les conventions sont détaillées dans le [profil du moteur Galaris](../dev/native-processes.md).

Chaque document, jeu de données et définition de processus conserve un partage indépendant. Modifier les droits d’une ressource ne modifie pas ceux d’une autre ressource liée. La mise à jour conserve les partages existants, y compris les accès par groupe. Voir le [mécanisme de partage](../dev/sharing.md).

## Citer un processus dans un document

Dans la barre d'outils du document, **Insérer un lien ou un fichier** puis
**Ajouter une PJ interne** ouvre le sélecteur de ressources file_share. Son arborescence,
ses fichiers compacts et sa recherche dans l'emplacement permettent de sélectionner
plusieurs ressources, y compris des définitions internes et des runs. Les cases et
Maj permettent la sélection multiple ; un double-clic ouvre un dossier.
La commande **Insérer un lien ou un fichier** de la barre d'outils regroupe les liens
web, les ressources internes et le téléversement. Les ressources sélectionnées sont citées
dans le texte sans rejoindre les PJ. Sous le document, **Téléverser** ajoute uniquement
des fichiers ; les références existantes n'y sont pas listées.
La miniature représente le processus ;
un badge de lecture distingue ses exécutions. Ouvrir une définition affiche sa modale
en lecture seule ; ouvrir un run affiche sa modale de suivi.

Dans l'éditeur, l'action de présentation du lien permet de passer du lien au
diagramme et de revenir au lien. Survoler le cadre du diagramme, ou y déplacer le
focus au clavier, affiche les commandes de zoom et de plein écran en haut à droite.
Ces commandes restent accessibles sur écran tactile. Le diagramme d'un run correspond
à la définition figée lors de son lancement.

Citer une ressource ne donne aucun droit sur le processus. Chaque lecteur doit y
avoir accès indépendamment du document. Retirer sa citation du texte ne supprime
ni le processus ni son exécution.
