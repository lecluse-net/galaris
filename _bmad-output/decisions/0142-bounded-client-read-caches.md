# 0142 — Caches de lecture client bornés et séparés par autorisation

Statut : accepté. Date : 2026-09-27.

## Garantie

Réduire les lectures répétées entre composants et écrans sans mélanger les réponses
d’endpoints dont les autorisations diffèrent. Une session révoquée, une mutation connue
ou une réponse tardive ne doit pas repeupler le cache d’un nouveau contexte.

## Décision

`core.util.sessionReadCache`, exposé par la façade légère de `core.util`, conserve en mémoire
des lectures avec des limites définies pour chaque usage. Il mutualise les requêtes concurrentes et
isole l’annulation de chaque lecteur. La dernière annulation abandonne le transport. Les erreurs
de transport restent réessayables. Un changement de session ou de rôle vide les caches et invalide
les requêtes en cours. Le renouvellement du jeton dans une même session conserve les lectures,
y compris celle qui déclenche ce renouvellement. Chaque lecture vérifie aussi la génération
de session, notamment après un changement dans un autre onglet. Le signal et la génération
sont injectés par les services : cet utilitaire ne dépend pas du client API.
Les groupes d’invalidation relient les mutations aux caches concernés.

Les avatars Chat et administration conservent des entrées distinctes par endpoint et génération
de session. Les images reçues sont réutilisées pendant la session, même après un rechargement,
grâce à IndexedDB. Chaque cache mémoire reste limité à 64 entrées et 16 Mio. Le stockage
partagé est limité à 512 entrées et 64 Mio. Une réponse 404 reste en mémoire pendant 60 secondes.
Une mutation locale d’agent ou d’avatar invalide les deux endpoints. Une révision connue
différente, fournie par `updated_at`, déclenche une nouvelle lecture. Un changement externe
devient visible lorsque le consommateur reçoit la nouvelle révision ou à la session suivante.
Seuls les accès réseau passent par la file secondaire des aperçus.

Le cache contient des blobs, pas les URL objets appartenant aux vues : chaque ancien
appelant de `getAvatarBlobUrl` conserve la responsabilité de sa propre URL. La discussion
peut partager une URL tant que plusieurs bulles restent montées. Les composants d’avatar
réagissent aux invalidations et aux changements de session.

Les photos des utilisateurs utilisent les URL opaques et immuables émises par le serveur.
Le navigateur réutilise les octets et un remplacement change l'URL. Pour le compte connecté,
les composants préfèrent la photo du profil Pinia, y compris son absence après suppression,
à l'URL ancienne fournie par une liste ou un message. Pour les autres utilisateurs, ils gardent
l'URL de la projection autorisée qui les affiche. Le Chat interne projette la photo actuelle
des auteurs visibles par lot, sans charger les fichiers ni l'annuaire des utilisateurs.
Après un remplacement ou une suppression validés, le WebSocket émet un signal sans
identifiant ni URL d'image. Les vues abonnées relisent leur propre projection autorisée.
Le signal du profil connecté est limité aux sessions de ce compte. Les événements rapprochés
sont regroupés et une réponse d'une session ou d'une vue remplacée est ignorée. Dans le Chat,
la récupération reste bornée aux pages déjà chargées et ne modifie que les photos des auteurs.

Les icônes de Services embarquées suivent leur catalogue Pinia. Les icônes intégrées et
les logos statiques conservent le cache HTTP. Les miniatures de contenu restent soumises
aux autorisations du document ou de la ressource et à leur propre cycle de rendu.

### Catalogues de référence

Chaque catalogue a un store Pinia propriétaire. Les composants lisent ses projections
réactives et n'enregistrent pas une deuxième liste. Le service ne conserve pas de copie.
`loadStoreCatalogue` suit uniquement l'état de la lecture dans le store. Il mutualise les appels
concurrents et considère une liste vide comme chargée. Les lectures paginées publient la liste
complète en une fois. Les écrans conservent leurs brouillons et sélections localement.

La première utilisation charge le catalogue. Le changement de page et la réouverture d'un
sélecteur réutilisent son état en mémoire, sans TTL ni persistance disque. Une mutation réussie
applique la réponse du serveur au store ou relit la projection que la mutation peut modifier.
Un rafraîchissement explicite et le rechargement de la page relisent également le serveur.
Les modifications d'une autre session sont visibles lors de cette relecture, sauf si un
événement d'invalidation les signale déjà. Une erreur de lecture peut être réessayée.

Les agents, civilités, équipes et habilitations ont des projections séparées lorsque les
endpoints n'exposent pas les mêmes droits ou le même contenu. Les options de connexion, les
préférences LLM personnelles et les ressources d'un agent conservent aussi leurs périmètres.
Un changement de compte ou de rôle efface les catalogues. Une réponse supplantée par une
mutation, un rafraîchissement ou un changement de session n'est pas appliquée au store.
Les réponses d'un sélecteur d'agents ne persistent pas au-delà de la page chargée et de sa session.

Relèvent aussi de ces catalogues les catégories d'objectifs, les skills et leurs catégories,
les paramètres, les Services et leurs projections, les modèles LLM configurés et leurs profils
et fournisseurs, les harnais et leurs configurations, les configurations Hermes, les plugins,
les formats documentaires, les ressources calendrier et fichiers par agent et la configuration du Lab.
Les tags, dossiers personnels, sujets, contacts, personnes et processus ne sont pas migrés
vers ce modèle. Les recherches, listes opérationnelles et détails ne sont pas chargés en bloc.

## Validation

Tests unitaires d’expiration, éviction, poids, échecs, annulation et invalidation ; parcours
navigateur des avatars et sélecteurs, puis agents, équipes, tableau de bord, tâches et Chat.
Parcours d'ouverture et de réouverture du sélecteur d'agents, avec décompte des requêtes,
renommage visible sans le refermer, et contrôles sur les erreurs. Tests des stores pour les
listes vides, les mutations, les réponses tardives et le changement de session.
