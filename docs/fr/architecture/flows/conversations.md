<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/flows/conversations.md">English</a></p>

# Conversations intégrées

## Contrat commun

La vue hôte donne à `EmbeddedConversationPanel` l’URL Galaris de l’objet courant
(`objectUri`) et, si nécessaire, du texte complémentaire (`contextText`). Ce texte
peut être calculé à l’envoi pour reprendre la dernière sélection. Le composant
ignore les règles métier de la vue. Une conversation sans objet garde son catalogue habituel.

Le chat interne et le panneau intégré montent tous deux `ConversationMessages`.
Cette zone possède le défilement, le chargement de l’historique et les accusés
de lecture. Elle rend les bulles avec `MessageTimeline`, qui utilise
`InteractionChoice` pour les décisions et `DeepExecutionTrace` pour les
demandes Deep. Toute évolution de cet affichage se fait à cet endroit.
Les deux vues utilisent aussi le même champ de saisie `Composer`.

| Objet | URL | Service |
|---|---|---|
| Tâche | `galaris://project_task/<id>` | `project` |
| Document | `document://<uuid>` | `document` |
| Processus | `galaris://processes/<code>` | `process` |

## Ouverture et reprise

Le serveur résout l’URL dans `back/app/chat/context.rs`. Le sélecteur de conversations
et le bouton **+** utilisent les mêmes lecteurs autorisés. Le domaine vérifie les
privilèges de l’appelant et consulte `share_effective_access` pour les droits de partage.
Une ligne absente refuse l’accès. Une tâche du projet utilise le partage du projet.
Le module Share actualise le cache dans la transaction qui change les droits.

La dernière conversation affichée est mémorisée par utilisateur et par objet.
Au retour, le serveur écarte une sélection devenue inaccessible. Une réponse
tardive concernant l’objet précédent ne doit pas remplacer la sélection courante.

## Envoi et outils

Le serveur ajoute la référence et le texte complémentaire au prompt. Il conserve
le texte saisi pour l’affichage et lie les tentatives de renvoi au même contexte.
L’envoi ne crée aucun partage et ne demande aucune confirmation de partage.
Une erreur d’envoi apparaît dans un toast. Le brouillon reste disponible.

Dans un échange texte natif standard, le dernier message entrant détermine
le service. Le serveur lit cette information dans les métadonnées du message.
Écrire une URL ou une instruction dans le texte ne sélectionne aucun service.

**Le catalogue inclut les outils du service associé que cette conversation peut
exécuter, y compris ceux réglés sur « Demander ».** Le serveur exclut les outils
désactivés. La déclaration du service fait foi. Les vues ne maintiennent aucune
liste d’outils.

Dans une tâche, l’agent peut par exemple lire la version avec `project_get`, puis
proposer un changement de description avec `project_edit`. En mode « Demander »,
le serveur enregistre la proposition dans `service_action_authorizations`.
Le responsable de l’agent reçoit les boutons habituels dans la conversation
d’origine s’il en est le demandeur, sinon dans son propre chat privé.
L’accord vaut pour un seul appel avec les arguments proposés. Un refus ou
l’expiration après cinq minutes laisse la tâche intacte. Une interruption
du tour ne transfère aucun accord au tour suivant.

Le compte de l’agent, les privilèges, les droits sur la cible et les règles
d’approbation restent applicables à chaque opération. Une référence ne vaut
jamais autorisation. Le serveur vérifie de nouveau le contexte à l’exécution
et à la restitution du résultat, sans rejouer les écritures.

Les actions nécessitant une approbation réservée à Work restent dans Work.
Le mode Deep conserve son propre périmètre. Les associations de sujets et de
travaux aux tâches sont réservées à l’automatisation par [Dream](dream.md).
Le retrait des trois outils manuels ne programme aucun traitement.

## Ajouter un type d’objet

1. Déclarer son préfixe d’URL, son service et son résolveur de lecteurs dans Chat.
2. Réutiliser le cache de partage du domaine et déclarer ses outils dans le catalogue du service.
3. Fournir l’URL et le texte facultatif au panneau commun.
4. Tester le filtrage, la révocation, la réouverture et le changement de contexte
   dans la même conversation. Vérifier la découverte et l’exécution des outils.

Voir aussi [Messagerie](messaging.md) et [Exécution agentique](agent-execution.md).
