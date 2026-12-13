<p align="right"><strong>Français</strong> · <a href="../../en/user/project.md">English</a></p>

# Gestion de projet

Dans **Agir → Gestion de projet**, ouvrez **Gérer les projets** avec le dossier à droite
des onglets. Cliquez sur **Nouveau projet**, donnez-lui un nom et enregistrez-le.
Cliquez sur sa ligne pour voir ses tâches. Le sélecteur conserve votre choix dans
**Liste**, **Kanban** et **Gantt** et à la prochaine connexion. **Tous les projets**
affiche les tâches de tous les projets accessibles. Le crayon ouvre la fiche du projet courant.

Toute tâche doit appartenir à un projet. Cliquez sur **Nouvelle tâche**, vérifiez le projet proposé puis saisissez **Préparer un atelier**.
Une sous-tâche reprend par défaut le projet de son parent. Vous pouvez choisir un autre
projet accessible en écriture. Changer le projet d’une tâche laisse ses sous-tâches dans leur projet.
La fiche vous est assignée avec la priorité normale et l’état Nouveau. Utilisez son numéro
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

Dans **Discussion**, saisissez votre commentaire puis cliquez sur **Publier**.
Les lecteurs de la fiche voient les messages avec leur auteur et leur date.

Pour échanger avec un agent, cliquez sur **Conversation** dans la barre de titre.
Choisissez une conversation ou créez-en une. Enregistrez vos modifications avant de
demander à l’agent de les examiner. Chaque message envoyé depuis le panneau indique
la tâche ouverte. Vous et l’agent devez pouvoir la lire. Si vous avez tous deux accès
en écriture, l’agent peut par exemple actualiser la description ou publier un commentaire
avec les outils autorisés. Les demandes d’approbation restent applicables.
Seuls les commentaires publiés sur la tâche rejoignent **Discussion**.

Le privilège de commentaire permet à un lecteur de répondre. Les pièces jointes restent
soumises aux droits du service d’origine. Un éditeur peut saisir ses minutes à la date du travail.
Le journal indique les changements de description sans conserver les textes précédents.
En cas de conflit, relisez la fiche avant de reprendre la modification.

## Configurer les nomenclatures

Dans **Préférences → Gestion de projet**, choisissez **Types**, **Catégories** ou **États**.
Cliquez sur **Ajouter une valeur**, saisissez le code et le libellé dans la fenêtre puis cliquez sur **Enregistrer**.
Les nouvelles valeurs apparaissent en fin de liste. Cliquez sur une ligne pour la modifier.
Pour changer l’ordre, faites glisser la poignée à gauche de la ligne ou sélectionnez-la au clavier
et utilisez les flèches haut et bas. L’ordre est enregistré dès le déplacement.
Cette page nécessite le droit de configuration du projet et l’accès aux tâches.

## Suivre une branche

Un état personnalisé, par exemple **En relecture**, garde son libellé dans toutes les langues.
Sur une feuille, il apparaît dans la colonne **En cours** du Kanban.
La progression autorisée va de 0 à 99 %. Une valeur archivée reste lisible sur une fiche existante.

Sélectionnez une branche puis passez de la liste au Kanban ou au Gantt. Dans le Kanban,
utilisez le menu de la carte au clavier pour terminer une feuille. Son propriétaire peut
ensuite la clôturer. Rouvrir une feuille la remet à l’état Terminé. Les parents suivent
les états de leurs enfants actifs et chaque feuille a le même poids dans le pourcentage.
Deux feuilles terminées et une à 40 % donnent 80 %, même à des profondeurs différentes.

Utilisez **Bloque** pour signaler un obstacle et **Précède** pour indiquer un ordre.
Dans le Gantt, une échéance seule donne un repère. Si la tâche suivante commence trop tôt,
corrigez ses dates depuis la fiche. Une relation ne modifie aucune date.

## Retrouver la fiche et consulter le bilan

Associez un sujet ou insérez une référence comme `galaris://project_task/4517` dans une
discussion ou un document. La référence ne donne aucun droit. Lorsque la lecture est refusée,
le libellé générique remplace les métadonnées de la tâche.

L’onglet **Exécutions d’agents et bilan** permet de consulter les [travaux](work.md)
rattachés, le temps déclaré, la durée mesurée et le coût d’inférence. Vérifiez les indications de preuves incomplètes ou estimées. Les
résultats dépendent aussi de votre accès aux travaux. Le succès d’un agent ne clôture
jamais la tâche. Les Objectifs conservent leurs propres cycles.
