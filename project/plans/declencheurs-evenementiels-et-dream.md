# Dream et graphe des traitements événementiels

Statut `partial` · 21 novembre 2026, actualisé le 17 décembre 2026.

Le [parcours d’administration](../../docs/fr/admin/README.md) et le
[contrat installé](../decisions/0341-dream-event-delivery.md) font référence pour
la version actuelle. Les exemples ci-dessous décrivent aussi des extensions,
notamment les preuves attendues par les Travaux.

Le [plan de mise en œuvre](architecture-evenementielle.md#quatre-niveaux-de-lancement) distingue quatre niveaux. `immediate` appelle les actions directement en mémoire sans accès à la base pour le lancement, sans file, reçu ou reprise. `high`, `normal` et `low` passent par la file unique de Dream dans cet ordre de priorité parmi les actions éligibles. Suspendre Dream laisse les lancements immédiats actifs.

Le [catalogue transversal et le contrat de livraison](evenements-application.md) détaillent le périmètre, la frontière des triggers SQL, la file durable, le scheduler et les critères de réception. Le parcours Fichiers et partage ouvre la qualification du socle avant le pilote des règles configurables.

Dream devient le **gestionnaire des règles et des traitements différés**. Les domaines sources confirment les faits, par exemple un mail admis, un Document révisé ou un fichier déposé. Dans Dream, un graphe configure les branchements entre ces événements et les traitements disponibles. Le tableau de bord et l’historique existants devront être étendus pour suivre le traitement associé à chaque branchement différé. Les Travaux pourront consommer les faits qui concernent leurs attentes. [Plan Travaux](travaux-et-fusion-des-objectifs.md)

## Ordre proposé

Le premier pilote de règles configurables vient après la qualification Fichiers et partage. Un mail admis et un PDF partagé déclenchent des règles ciblées dont les résultats différés sont consultables. Vérifier ce parcours avant d’utiliser les événements pour ouvrir ou reprendre des Travaux.

Commencer par inventorier les mécanismes Dream existants. Pour chacun, relever ce qui le rend éligible, son périmètre, son traitement, ses dépendances, son reçu et son comportement en reprise. Identifier les événements qui peuvent le déclencher et les balayages qui servent à découvrir ou réconcilier des données. Mail dispose de reçus d’entrée et d’une admission de travail. Dream expose des compteurs de catalogue et de miniatures. Vérifier séparément les traitements exécutés. Documents publie des notifications vers l’interface. Exploiter le registre Dream, ses reçus et ses reprises pour introduire les premiers branchements. Une entrée interactive ou une reprise urgente garde un chemin adapté à son délai. [Module Dream](../../back/app/dream/mod.rs), [Réception Mail](../../back/bridge/mail/journal.rs), [Catalogue de fichiers Dream](../../back/app/dream/scheduler/publisher/files.rs), [Ordonnancement Dream](../../back/app/dream/scheduler.rs)

## Catalogue des événements

| Source | Faits candidats et preuve d’origine |
|---|---|
| Conversation | Un round admis donne le contexte au dispatcher. Un round terminé peut alimenter une action différée telle qu’une projection. Chaque usage se fonde sur le round ou le message canonique et le périmètre de son interlocuteur. [Admission](../../docs/fr/architecture/flows/messaging.md#admission-des-conversations-humaines) |
| Mail | Distinguer « réception journalisée » et « contenu autorisé pour traitement ». Le premier peut fournir le reçu et les métadonnées permises. Les actions sur le corps et les pièces jointes exigent l’autorisation du compte et du reçu. [Réception Mail](../../back/bridge/mail/journal.rs) |
| Document | Distinguer création, révision de contenu et suppression confirmées. Préciser si un changement de classement, d’accès ou de métadonnées justifie son propre type. Galaris émet déjà des notifications UI sur les mutations documentaires. La conception doit qualifier la capture durable au point de mutation. [Notifications documentaires](../../back/app/document/realtime.rs), [Mutations Document](../../back/app/document/mod.rs) |
| Fichier | Distinguer dépôt géré, nouvelle version, suppression confirmée et première observation depuis un fournisseur externe. Exploiter une notification fiable du fournisseur ou la réconciliation d’un catalogue selon ses capacités. Une découverte initiale indique la première observation. Une suppression externe exige une preuve distincte, par exemple un inventaire complet dans le même périmètre. Une panne, un refus d’accès ou une page manquante laisse l’état indéterminé. [Catalogue Dream](../../back/app/dream/scheduler/publisher/files.rs) |
| Travail | Identifier les fins d’exécution susceptibles de déclencher une extraction ou une rétrospective. Qualifier les dépendances avec le classement par Sujet avant de migrer les traitements Dream existants. [Machine d’état Dream](../../docs/fr/architecture/state-machines.md#dream) |
| Process et échéances | Une transition ou un résultat persistant de run peut fournir un fait aux abonnés. Une échéance issue de l’Agenda ou du suivi d’un Travail identifie son occurrence. [Process et Agenda](../../docs/fr/architecture/flows/process.md#déclencheurs-de-calendrier) |

Pour chaque type exposé dans Dream, le catalogue décrit le fait exact, le domaine qui le confirme, les filtres disponibles et les traitements compatibles. Chaque occurrence différée porte une identité stable, la référence de ressource, une version ou une échéance si pertinente et le périmètre d’origine. Écrire ensemble la mutation et ses éventuelles destinations différées. Une action directe ne laisse aucune ligne événementielle. Pour une suppression, conserver au plus un marqueur avec les références et métadonnées autorisées requises pour réconcilier les liens. Une pièce jointe reçue, son dépôt et son import comme Document peuvent être trois faits distincts. La provenance commune permet à une règle visant l’arrivée de la pièce de choisir le fait pertinent ou de reconnaître les observations redondantes.

## Graphe de branchement dans Dream

Le graphe et la liste d’administration présentent les mêmes règles. Chaque règle publiée relie un type d’événement et un filtre à une ou plusieurs actions avec un même niveau de lancement. Pour un autre niveau, créer une seconde règle sur ce type. Autoriser les brouillons sans action. À la publication, vérifier les types, les permissions, la compatibilité des actions avec le niveau choisi et les cycles directs.

```mermaid
flowchart LR
    mail[Mail admis] -->|high, compte achats| resume[Résumer en arrière-plan]
    fichier[Droit de lecture obtenu sur le PDF] -->|immediate| vue[Demander une relecture]
    fichier -->|normal| resume
    fichier -->|normal| classe[Proposer un classement]
    fichier -->|low| apercu[Préparer une miniature]
```

Le tableau de bord Dream prolonge le graphe avec l’état des traitements. Pour `immediate`, afficher la configuration et les compteurs volatils uniquement. Depuis une liaison différée, on retrouve les occurrences reçues et les traitements lancés, en cours, terminés ou en erreur. Depuis un reçu, on remonte à l’événement, au traitement et à la configuration qui a servi. Étendre l’historique existant avec ces liens. Les résultats de plusieurs branches restent inspectables individuellement, y compris lorsqu’une branche échoue. [API Dream pour le tableau de bord et les reçus](../../back/app/dream/monitoring.rs)

## Exécution et reprise des branchements

Les branchements peuvent appeler une action déterministe, demander une analyse différée ou admettre un travail ordinaire si l’action nécessite un agent. Dream fournit déjà un modèle de mécanismes d’arrière-plan avec disponibilité, réclamation, préparation, application, reçus, leases et reprises bornées. Étudier le réemploi de cette exécution pour l’enrichissement, l’analyse ou la proposition. Qualifier séparément la voie de traitement des entrées interactives et des attentes sensibles au délai. Le Chat garde son dispatcher et l’admission des actions métier passe par les façades qui portent leurs autorisations. [Contrat Dream](../../back/app/dream/models.rs), [Machine d’état Dream](../../docs/fr/architecture/state-machines.md#dream)

Chaque branche différée retrouve à la reprise la version de règle et la clé d’effet d’origine. Consulter les [garanties de la file Dream](architecture-evenementielle.md#garanties-de-la-file-dream) pour la sélection, la suspension et les reprises. Vérifier avant l’effet les droits courants et la version de la ressource. Une action de résumé ne doit pas relancer sa propre règle. Un envoi dont le résultat est incertain attend une réconciliation.

## Qualification progressive

1. **Pilote Mail et Fichier géré.** Configurer une règle `high` sur `mail.inbound.admitted` pour un seul compte, sans créer un second travail. Pour le PDF, qualifier d’abord la relecture `immediate` et la règle `normal` à deux actions. Ajouter une règle `low` distincte pour la miniature. Suspendre cette règle et vérifier que les autres continuent. Retrouver les seuls résultats différés après redémarrage.
2. **Révisions et suppressions locales.** Qualifier sur un Document la création, la nouvelle version et la suppression confirmée. Un échec de transaction laisse la règle sans fait à traiter. Une analyse portant sur une ancienne révision ne peut écraser le résultat courant. Une suppression déclenche uniquement l’action prévue pour le marqueur restant.
3. **Observation de fichiers externes.** Qualifier un fournisseur surveillé. Vérifier la nouvelle version, l’import, le déplacement, la perte d’accès, la reprise d’un inventaire interrompu et la suppression confirmée. Un même dépôt observé plusieurs fois produit un seul traitement attendu.
4. **Premier consommateur Travail.** Un reçu et sa pièce autorisée peuvent fournir une preuve. Deux chemins d’observation de la même pièce convergent vers une seule action. Le pilote voit le fait arrivé pendant une pause du scheduler Dream, règle toujours active, et choisit quand reprendre.

À partir du pilote, migrer les mécanismes Dream par groupes en préservant leurs réglages, leurs dépendances et leurs reçus historiques. Chaque traitement bascule avec une seule voie de déclenchement pour une même occurrence. L’inventaire indique quels mécanismes sont déjà visibles dans le graphe et lesquels restent à qualifier.

## Points à qualifier avant la bascule

- Valider les faits et les filtres du [catalogue](catalogue-evenements.md) avec chaque domaine source.
- Déterminer pour chaque action les privilèges, l’identité d’exécution, les approbations et les niveaux compatibles.
- Affecter une priorité explicite aux mécanismes autonomes actuels et mesurer leur délai sous charge. Ne pas déplacer la classification interactive dans la file autonome.
- Vérifier la déduplication, la reprise après interruption, l’ordre des révisions et les limites de récursion sur les pilotes.
