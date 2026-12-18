# Événements de l’application et actualisation des vues

Statut `partial` · 17 décembre 2026. Complément au [graphe de traitements Dream](declencheurs-evenementiels-et-dream.md).

La [qualification du pilote](execution-evenements.md#qualification-locale-du-17-décembre-2026)
couvre notamment la relecture des fichiers partagés dans deux onglets, à la
reconnexion et sur un second serveur. Les autres vues conservent leurs propres
notifications. Le [contrat installé](../decisions/0341-dream-event-delivery.md)
précise les garanties disponibles et les limites des transactions empruntées.

Le [plan de mise en œuvre](architecture-evenementielle.md) organise ces garanties en lots, avec leurs dépendances, les preuves attendues et la procédure de retour arrière.

Consulter le [catalogue par domaine](catalogue-evenements.md) et le [CSV des déclencheurs, filtres, actions et sources](catalogue-evenements.csv). Le catalogue recense les possibilités au-delà du premier parcours décrit ici.

## Résultat attendu

Après un changement confirmé, chaque vue ouverte converge vers l’état autorisé, même sur un autre appareil. Chaque traitement différé dispose de son propre reçu. En cas de panne, l’application retrouve les effets différés encore à exécuter. Une révocation s’applique dès la validation de la transaction, même si les traitements de fond sont arrêtés.

Exemple de réception. Une personne partage un projet contenant une pièce jointe. Le destinataire voit apparaître le projet et le fichier. Un second accès via un document laisse le fichier visible après retrait du projet. Retirer le dernier accès interdit aussitôt tout nouveau téléchargement. À la revalidation, le fichier disparaît et son aperçu se ferme. Le propriétaire conserve sa vue. Un onglet déconnecté se remet à jour au retour.

## Points d’appui vérifiés dans Rust

| Surface existante | Responsabilité à conserver | Extension à prévoir |
|---|---|---|
| [Share](../../back/app/share/cache.rs) et [File Share](../../back/app/file_share/file_access.rs) | Droits effectifs et visibilité contextuelle dans la transaction | Collecter les changements réels par lot, avec leur cause |
| [Stockage](../../back/core/storage/lifecycle.rs) | Références, retrait et purge de contenu immuable | Identifier séparément la mutation logique et la purge physique |
| [WebSocket](../../back/core/websocket.rs) et [politiques](../../back/app/realtime.rs) | Transport, filtrage, déconnexion et reprise des clients | Invalidation ciblée et rattrapage après perte de messages |
| [Dream](../../back/app/dream/scheduler.rs), [reçus](../../back/app/dream/models.rs), [suivi](../../back/app/dream/monitoring.rs) | Tentatives, bail, échéance, résultat, supervision | Associer chaque exécution à une occurrence et à une branche |
| [Ordonnancement des messages](../../back/app/dream/live/scheduler.rs) | Éligibilité, priorité et sérialisation par conversation | Conserver les contraintes de délai et le contrôle de l’admission |
| [Process](../decisions/0307-native-process-events.md) | Attentes, corrélation et reçus propres au processus | Une liaison autorisée peut adresser un signal à une attente précise |
| [Démarrage](../../back/main.rs) | Supervision et arrêt des workers existants | Étendre la supervision du scheduler Dream avec contrôle de santé et arrêt propre |

Le scheduler autonome Dream réserve actuellement `memory.document_structure` et `memory.project_process`. La classification des messages possède une voie dédiée. Un compteur affiché dans Dream ne suffit pas à démontrer qu’un mécanisme est exécuté. Les notifications PostgreSQL actuelles réveillent des clients connectés. Elles ne constituent pas une file persistante.

## Catalogue proposé

Le [registre actif](../../back/modules.rs) délimite l’inventaire. Les lignes ci-dessous regroupent les faits par propriétaire et les premières réactions à vérifier. Les noms sont des propositions. Avant le branchement, chaque domaine déclare les mutations qu’il permet réellement, leurs points d’écriture HTTP, MCP, import, worker et bridge, et un test avec et sans accès. Une même opération réalisée par plusieurs entrées garde un seul producteur canonique.

### Fichiers et partage

| Fait | Autorité et condition | Réactions |
|---|---|---|
| `file.created` | Premier dépôt géré confirmé, référence durable disponible | Catalogue, recherche, miniature et vues du déposant |
| `file.content_replaced` | La ressource logique pointe vers une nouvelle version immuable | Réindexer la version courante, invalider les anciens aperçus, conserver les révisions autorisées |
| `file.metadata_changed`, `file.moved` | Nom, métadonnées ou emplacement réellement modifiés | Rafraîchir ancienne et nouvelle collections, liens et recherche |
| `attachment.linked`, `attachment.unlinked` | Association créée ou retirée dans le parent canonique | Parent, compteur et provenance, réévaluation des accès |
| `file.deleted`, `file.restored`, `file.purged` | Retrait logique, restauration autorisée, purge physique confirmée | Fermer les aperçus concernés, actualiser les listes, nettoyer les dérivés à la purge |
| `file.observed`, `file.external_change_confirmed` | Observation ou nouvelle version confirmée par le fournisseur | Réconcilier le catalogue du compte. Une erreur ou une page absente ne prouve aucune suppression |
| `share.granted`, `share.changed`, `share.revoked` | Modification d’une attribution explicite à un humain, agent ou groupe | Panneau de partage et journal du gestionnaire |
| `share.policy_changed`, `resource.owner_changed` | Visibilité publique, groupes hérités ou transfert de propriété | Recalcul synchrone puis invalidation des périmètres concernés |
| `access.gained`, `access.changed`, `access.lost` | Comparaison avant et après pour une ressource, un bénéficiaire typé et un contexte | Listes, détails, sélecteurs, recherche et abonnements du bénéficiaire |
| `file.access_gained`, `file.access_changed`, `file.access_lost` | Premier chemin autorisé, changement de provenance ou dernier chemin perdu | Actualiser les vues Fichiers et chaque parent affecté, sans ouvrir de droit de repartage |

Un fichier brut peut rester identique après un renommage ou un nouvel attachement. Une révision historique ou une pièce jointe consultable dans un run ne donne pas systématiquement accès au catalogue général. Un passage d’écriture à lecture conserve la visibilité et retire les actions d’édition. Une appartenance commune à deux équipes ne produit qu’un seul gain effectif. Un retrait suivi d’un ajout identique dans la même transaction ne doit pas produire de fausse alerte.

### Autres domaines

| Producteur | Faits à couvrir | Premiers consommateurs |
|---|---|---|
| Utilisateurs, autorisations, équipes | Invitation, activation, suspension, restauration, profil ou avatar, session révoquée, rôle attribué ou retiré, privilèges modifiés, équipe créée, renommée ou archivée, membre ajouté ou retiré | Session, menus, annuaires, vues partagées, délégations |
| Agents, harnais | Création, modification, changement de responsable, profil, modèle ou harnais, rattachement, archivage, restauration, disponibilité | Sélecteurs, capacités, supervision et planification |
| Documents Texte et Données, compatibilité Dataset | Création, import, contenu révisé, métadonnées, lecture seule, validité, révision restaurée, suppression, restauration, consentement retiré | Bibliothèques, éditeur, usages, index, résumés, références et liens |
| Dossiers, classements, sujets | Création, renommage, déplacement, changement de parent, classement ajouté ou retiré, ordre, fusion, suppression | Arbres, compteurs, facettes, anciennes et nouvelles branches |
| Projets et tâches | Création, édition, changement de projet ou de parent, responsable, état, progression, échéance, relation, commentaire, temps saisi, archivage, suppression | Arbre, progression des parents, activités, échéances et pièces jointes |
| Travaux | Admission, planification, démarrage, tentative, délégation, attente, reprise, amendement, annulation et fin | Suivi, Chat, tâches liées et traitements Dream |
| Objectifs | Création, priorité, calendrier, activation, pause, cycle ouvert ou jugé, progression, fin, archivage | Tableau de bord, Agenda et Travaux |
| Process | Définition créée, révisée, publiée ou retirée, exécution admise, étape, attente, signal reçu, incident, reprise et fin | Catalogue, suivi des runs, historique et projections |
| Agenda | Source ajoutée ou désactivée, synchronisation, événement créé ou modifié, occurrence déplacée, exception, annulation, rappel arrivé à échéance | Calendriers, rappels, objectifs et déclencheurs Process |
| Contacts | Création, changement de fiche ou d’identité, rapprochement, fusion, oubli, suppression | Carnets, suggestions, références et réconciliation |
| Messenger, Chat, conversations et voix | Salon ou participant modifié, réception, admission, envoi, livraison, échec, édition, retrait, lecture, round terminé, session vocale et transcription | Toutes les vues Chat intégrées, compteurs, historique et notifications |
| Mail | Réception journalisée, admission autorisée, pièce reçue, classement, déplacement, envoi confirmé ou incertain | Vues du compte et règles Dream autorisées |
| Mémoire, graphe et Dream | Candidat, décision, révision, lien, oubli, extraction, indexation, traitement réservé, repris, terminé ou épuisé | Projections privées de l’agent et supervision habilitée |
| Services, connexions, MCP, webhooks | Activation, portée ou fonction modifiée, autorisation demandée, accordée, refusée ou expirée, réception et livraison | Capacités, annuaires, approbations et diagnostics |
| Console, Code, navigateur | Session démarrée, interrompue ou fermée, espace modifié, résultat disponible | État de session et vues de l’espace autorisé |
| Image, audio, multimédia | Génération, conversion, analyse ou transcription admise, terminée, annulée ou en échec | Prévisualisations, ressources dérivées et historique |
| LLM, fournisseurs et Lab | Catalogue, disponibilité, budget, crédit, appel, analyse, expérience ou campagne, changement d’état et résultat final | Sélecteurs, quotas, coûts, supervision et rapports |
| Documentation, Skill et Plugin | Version, installation, activation, retrait, contenu ou index modifié | Recherche, catalogue et capacités. Respecter les cycles de vie propres à chaque module |
| Paramètres, DbAdmin, incidents | Paramètre modifié, convergence terminée ou en erreur, incident ouvert, regroupé ou résolu | Administration, santé et alertes expurgées |
| Tableau de bord et onboarding | Préférence, étape validée ou invalidée, indicateur recalculé | Widgets, compteurs, aide et parcours utilisateur |

Les bridges Mail, agenda, stockage, messagerie, modèles et exécution traduisent les signaux externes vers le domaine canonique. Les connecteurs ne republient pas le même fait sous un autre nom. Les flux de jetons, frappes, états de présence et compteurs intermédiaires restent éphémères sauf nécessité métier explicite.

## Quatre niveaux de lancement

Suivre le [contrat des quatre niveaux](architecture-evenementielle.md#quatre-niveaux-de-lancement). En `immediate`, les règles en mémoire lancent les actions directement dès confirmation, sans lecture ni écriture SQL pour le lancement, sans file, reçu ou rejeu. Une mutation annulée ne déclenche rien. Pour un même fait, le journal et la reprise concernent uniquement les actions `high`, `normal` et `low` de la file Dream.

## Frontière transactionnelle et triggers

1. Le domaine valide l’action, persiste la mutation et, si une règle différée correspond, inscrit le fait et ses seules destinations différées dans un journal PostgreSQL au sein de la même transaction. Une annulation ne laisse aucune livraison. Une ingestion distante déduplique d’abord le reçu externe dans son compte.
2. Les triggers de la [décision 0339](../decisions/0339-effective-sharing-access.md) maintiennent les droits synchrones. Aucun appel réseau, envoi, indexage lourd ou lancement d’agent dans un trigger. Pour les écritures indirectes, exploiter les clés des tables de transition dans la transaction métier. Un trigger SQL seul ne peut pas appeler le chemin immédiat en mémoire du serveur Rust.
3. Corréler les deltas par ressource, bénéficiaire typé et contexte avant le commit. Éliminer les changements nets nuls entre premier et dernier état. Pour `immediate`, utiliser les données dont le domaine dispose déjà. Ne pas ajouter de collecte SQL pour ce niveau. Si le détail manque, signaler une revalidation générique autorisée ou déclarer le lancement direct incompatible. Ne jamais déduire une invitation du seul ajout d’une ligne dans un cache.
4. Distinguer une mutation métier, un import, une reprise et une reconstruction DbAdmin. Une reconstruction peut demander une resynchronisation technique. Elle ne réinvite personne et ne relance aucun traitement métier historique. Prévoir un rattrapage explicite pour les nouvelles projections.
5. Les contrôles RBAC, les délégations, les connexions et les accès directs restent vérifiés lors de chaque lecture ou action. Un reçu, un événement ou une ancienne autorisation ne suffit jamais.

## File durable et scheduler Dream pour les trois niveaux différés

- **Journal.** Une occurrence immuable contient un UUID, le type et sa version de contrat, l’instant, le domaine, la clé logique de la ressource, la révision ou séquence locale, le périmètre, la cause et la corrélation. Conserver une référence opaque minimale pour les suppressions. Exclure corps, secrets, jetons et données binaires. Dédupliquer par clé d’opération du producteur, en distinguant deux modifications légitimes successives.
- **Routage.** Un registre typé associe faits et traitements compatibles. Les abonnements techniques sont enregistrés au démarrage. Dream expose les règles configurables, leurs filtres et leurs reçus. Enregistrer la version de règle applicable et sa fenêtre d’activation. Une règle créée après le fait ne récupère pas l’historique sans demande explicite.
- **File.** Écrire le fait et une entrée par règle et action différées dans la transaction métier, avec contrainte d’unicité. Une répétition conserve les branches d’origine. La file est directement consommable après commit. Ne pas dépendre d’un second distributeur ni d’un curseur global susceptible de manquer un commit tardif.
- **Ordonnancement.** Un réveil après validation réduit l’attente. Le balayage borné du scheduler Dream retrouve aussi les entrées en attente et les baux expirés. Conserver un seul bail autonome valide. Parmi les actions éligibles, réserver une ligne par créneau sous verrou commun, par priorité `high`, `normal`, `low` puis par ordre d’entrée. Les reprises respectent le même tri. Relâcher la transaction avant tout effet lent. L’actualisation `immediate` fonctionne même si Dream est suspendu.
- **Reprise.** Livraison au moins une fois. Le traitement vérifie le jeton, l’accès courant, le numéro de version et l’état de la règle. Un effet local et son reçu sont validés ensemble. Un fournisseur externe reçoit une clé d’idempotence si disponible. Si le résultat d’un envoi reste inconnu, réconcilier avant toute nouvelle émission. Les erreurs temporaires sont réessayées avec délai croissant et aléatoire. Les erreurs épuisées restent consultables et rejouables par un opérateur habilité.
- **Ordre.** Sérialiser les transitions irréversibles par ressource et branche. Les vues peuvent regrouper les invalidations et ignorer une révision déjà dépassée. Ne jamais fusionner deux décisions métier distinctes. Une cause et une limite de profondeur empêchent un résumé de déclencher indéfiniment son propre recalcul.
- **Exploitation.** Mesurer volume, âge de la plus ancienne livraison, délai de propagation, tentatives, abandons, baux expirés et doublons évités. Borner la conservation par type, conserver les reçus utiles à la déduplication et purger les références personnelles devenues inutiles. Le tableau de bord filtre les événements selon les droits actuels de l’opérateur.

## Côté application

Le [relais WebSocket actuel](../../back/core/websocket.rs) utilise PostgreSQL. Pour `immediate`, ajouter une invalidation locale en mémoire sans donnée métier, ciblée sur les sessions identifiées. Une session d’une autre instance se resynchronise à la revalidation. Préserver les [politiques WebSocket](../../back/app/realtime.rs) pour les projections protégées. Ne transmettre ni nom, ni identifiant de ressource, ni contenu révoqué. Les [stores propriétaires](actualisation-nomenclatures-frontend.md) relisent les données autorisées.

Chaque store regroupe les rafraîchissements en cours, invalide listes, pages, détails et compteurs concernés et rejette les réponses d’une génération de session ou de contexte antérieure. Préserver filtres, pagination et saisies locales encore autorisées. Après un signal `immediate` perdu, revalider périodiquement et à chaque reconnexion ou réouverture depuis les API autorisées. Les onglets d’un même profil peuvent se transmettre une invalidation limitée.

## Scénarios de qualification

Les références reprennent les lots et vagues du [plan de mise en œuvre](architecture-evenementielle.md).

| Périmètre | Preuve exigée avant généralisation |
|---|---|
| Lots 1 et 2 · Appel direct et file Dream | Zéro accès SQL pour lancer `immediate`, ordre des trois priorités, transaction annulée, redémarrage entre commit et réveil, concurrence de deux workers, bail expiré et reprise ciblée |
| Lot 3 et vague A · Fichiers et partage | Dépôt, remplacement, renommage, rattachement, retrait, dernier accès révoqué, accès partiel, suppression et restauration entre deux utilisateurs et un agent. Même résultat après reconstruction DbAdmin |
| Lots 4 à 6 · Règles et Dream | Une branche échoue, l’autre réussit. La suspension de Dream conserve les appels directs. L’administration distingue les compteurs volatils de l’historique différé |
| Vague B · Documents, Projets et équipes | Dossiers, révisions et sous-tâches, changement de propriétaire, groupe masqué, deux équipes communes, désactivation puis réactivation. Mesurer aussi le coût de la transaction sur 100 destinataires |
| Vagues C et D · Connexions, conversations, Mail et Agenda | Changement de compte, session déconnectée, événement externe dupliqué, notification sans fuite, autorisation retirée entre planification et exécution |
| Vague E · Travaux, Objectifs, Process et Dream | Une échéance, une attente et une rediffusion simultanées donnent un seul effet. Les états terminaux restent immuables |
| Vagues F à H et lot 8 · Autres domaines et exploitation | Vérifier les lignes du catalogue avec leur propriétaire. Pour chaque branche, comparer délai, coût SQL et résultat fonctionnel avant de retirer l’ancien chemin |

La réception transversale exige deux sessions, plusieurs onglets et une reconnexion. Vérifier également l’absence de propagation entre utilisateurs non autorisés, entre agents et entre comptes d’un même fournisseur. Les tests de performance comparent des charges identiques avec file vide, en retard puis en reprise.
