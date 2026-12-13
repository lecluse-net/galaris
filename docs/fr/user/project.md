<p align="right"><strong>Français</strong> · <a href="../../en/user/project.md">English</a></p>

# Gestion de projet

Dans **Agir → Gestion de projet**, les cartes présentent les projets accessibles,
leur description et leurs partages. Cliquez sur **Nouveau projet** pour en créer un
ou sur une carte pour ouvrir ses tâches.

Le sélecteur à gauche des onglets **Liste**, **Kanban** et **Gantt** permet de changer de projet.
Sur mobile, il se trouve au-dessus des onglets. Votre choix reste actif dans cet onglet
après un rechargement. Une nouvelle connexion ou la perte d’accès au projet ramène aux cartes.
**Projets** ouvre les cartes sans effacer votre choix. **Tous les projets**
affiche les tâches de tous les projets accessibles. Le crayon ouvre la fiche du projet courant.

Toute tâche doit appartenir à un projet. Cliquez sur **Nouvelle tâche**, vérifiez le projet proposé puis saisissez **Préparer un atelier**.
Une sous-tâche reprend par défaut le projet de son parent. Vous pouvez choisir un autre
projet accessible en écriture. Changer le projet d’une tâche laisse ses sous-tâches dans leur projet.
Par défaut, la fiche vous est assignée avec la priorité normale et l’état Nouveau.
Vous pouvez choisir une personne ou un agent dans **Assigné à**. Sur une tâche existante,
le responsable peut transférer cette affectation. Le transfert s’applique immédiatement. Utilisez son numéro
pour la rouvrir depuis **Mes tâches** sur l’accueil ou par son adresse, par exemple
`/project/4517`. Une sous-tâche utilise la même fiche et conserve son numéro après déplacement.

Choisissez l’onglet **Liste**, **Kanban** ou **Gantt**. La tâche s’ouvre dans une grande
fenêtre, en plein écran sur mobile. Si vous avez les droits d’écriture, modifiez directement
le titre, les propriétés et la description puis cliquez sur **Enregistrer**.
Ouvrez une sous-tâche puis fermez-la pour retrouver la fiche parente. Fermez la fiche
pour revenir à la vue filtrée.

## Collaborer sur une tâche

Le propriétaire ouvre le **Partage** dans la fiche du projet pour donner accès à une personne,
un agent ou une équipe. Le droit porte sur toutes les tâches du projet. Assigner une tâche
ou lui donner un parent ne donne aucun accès.

Dans la barre de titre, recherchez une tâche par son titre ou saisissez son numéro
avec ou sans `#`, puis appuyez sur Entrée. La tâche choisie remplace la fiche ouverte.

Dans **Notes**, saisissez votre commentaire puis cliquez sur **Publier**.
Les lecteurs de la fiche voient les messages avec leur auteur et leur date.

Le panneau de droite regroupe **Notes**, **Historique**, **Exécution** et **Conversation**.
**Notes** s’ouvre par défaut. Sur mobile, ouvrez **Activité de la tâche** dans la barre de titre pour accéder aux onglets.

Pour échanger avec un agent, sélectionnez **Conversation**.
La liste et le bouton **+** proposent uniquement les agents qui peuvent lire la tâche.
À chaque ouverture, vous retrouvez votre dernière conversation pour cette tâche si elle
est encore accessible. Enregistrez vos modifications avant de
demander à l’agent de les examiner. Le message indique la référence de la tâche ouverte.
L’agent ne peut lire la tâche que si elle lui est accessible. Avec les droits nécessaires,
il peut par exemple actualiser la description ou publier un commentaire
avec les outils autorisés. Les demandes d’approbation restent applicables.
Seuls les commentaires publiés sur la tâche apparaissent dans **Notes**.

Le privilège de commentaire permet à un lecteur de répondre. Dans **Pièces jointes**,
déposez un fichier ou cliquez sur **Téléverser**. Le fichier est accessible aux lecteurs
de la tâche. Dans **Notes**, les fichiers sont envoyés avec le commentaire lors de sa
publication. Les liens vers des ressources existantes conservent les droits du service d’origine.

Pour ajouter une durée, cliquez sur **Temps passé** au-dessus de la description.
Saisissez des heures par défaut, ou choisissez des minutes ou des jours. Un jour vaut 8 heures.
Vérifiez la conversion en minutes, la date et le commentaire avant de valider.
La première ligne du tableau permet de saisir une durée. Les entrées sont classées de la date de travail la plus récente à la plus ancienne.
Dans **Historique**, dépliez une ligne pour consulter le détail de la création ou d’une modification.
Le journal indique les changements de description sans conserver les textes précédents.
En cas de conflit, relisez la fiche avant de reprendre la modification.

## Configurer les nomenclatures

Dans **Préférences → Gestion de projet**, choisissez **Types**, **Catégories** ou **États**.
Cliquez sur **Ajouter une valeur**, saisissez le code et le libellé dans la fenêtre puis cliquez sur **Enregistrer**.
Vous pouvez aussi choisir **Nouvelle catégorie** dans la liste des catégories d’une tâche.
Saisissez un libellé et cliquez sur le dossier pour choisir une icône. Vous pouvez ajuster
le code proposé avant l’enregistrement. La catégorie créée est sélectionnée dans la fiche.
Les nouvelles valeurs apparaissent en fin de liste. Cliquez sur une ligne pour la modifier.
Pour changer l’ordre, faites glisser la poignée à gauche de la ligne ou sélectionnez-la au clavier
et utilisez les flèches haut et bas. L’ordre est enregistré dès le déplacement.
Cette page nécessite le droit de configuration du projet et l’accès aux tâches.

## Suivre une branche

Sur une tâche sans sous-tâche, choisissez un **État** ou déplacez le curseur **Avancement**.
Ces changements sont enregistrés immédiatement. À 100 %, la tâche passe à **Terminé**.
Un état personnalisé, par exemple **En relecture**, garde son libellé dans toutes les langues.
Sur une feuille, il apparaît dans la colonne **En cours** du Kanban.
La progression autorisée va de 0 à 99 %. Une valeur archivée reste lisible sur une fiche existante.

Sélectionnez une branche puis passez de la liste au Kanban ou au Gantt. Dans le Kanban,
utilisez le menu de la carte au clavier pour changer l’état d’une feuille. Depuis ce menu
ou la fiche, le propriétaire peut passer directement de **Nouveau** à **Clôturé** (100 %)
et revenir à **Nouveau** (0 %). Le bouton **Rouvrir** ramène la feuille à **Terminé**. Les parents suivent
les états de leurs enfants actifs et chaque feuille a le même poids dans le pourcentage.
Deux feuilles terminées et une à 40 % donnent 80 %, même à des profondeurs différentes.

Utilisez **Bloque** pour signaler un obstacle et **Précède** pour indiquer un ordre.
Dans le Gantt, une échéance seule donne un repère. Si la tâche suivante commence trop tôt,
corrigez ses dates depuis la fiche. Une relation ne modifie aucune date.

## Retrouver la fiche et consulter le bilan

Dans **Fichiers → Galaris**, ouvrez **Projets** ou **Tâches**. Une tâche est
affichée avec le nom de son projet, puis son titre. Copiez le lien de la carte
du projet (`galaris://project/12`) ou de la fiche de la tâche (`galaris://task/4517`).
Vous pouvez aussi sélectionner l’objet dans le sélecteur de pièces jointes pour
insérer sa carte dans un document, une discussion ou une tâche.

Les liens web `/project?project_id=12` et `/project/4517` ouvrent respectivement
le projet et la tâche. Une référence ne donne aucun droit. Si l’accès est retiré,
la carte indique que l’objet est indisponible.

L’onglet **Exécution** permet de consulter les [travaux](work.md)
rattachés, le temps déclaré, la durée mesurée et le coût d’inférence. Vérifiez les indications de preuves incomplètes ou estimées. Les
résultats dépendent aussi de votre accès aux travaux. Le succès d’un agent ne clôture
jamais la tâche. Les Objectifs conservent leurs propres cycles.
