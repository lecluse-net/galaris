# Plan de mise en œuvre de l’architecture événementielle

Statut `partial` · 17 décembre 2026 · [Périmètre du pilote](execution-evenements.md#pilote-actuel) · [Décision 0341](../decisions/0341-dream-event-delivery.md)

Le [plan d’exécution](execution-evenements.md) regroupe les neuf lots en huit jalons de livraison. Les garanties ci-dessous restent les critères de réception.

[Catalogue des 763 candidats](catalogue-evenements.md) · [Inventaire CSV](catalogue-evenements.csv) · [Contrat de livraison et d’actualisation](evenements-application.md) · [Règles et historique Dream](declencheurs-evenementiels-et-dream.md)

## Résultat attendu

Un fait confirmé peut déclencher plusieurs actions. Chaque lancement reçoit exactement un niveau. Les droits restent immédiatement applicables même si Dream est arrêté.

**Démonstration cible du lot 4.** Alice partage avec Bob un projet contenant un PDF. L’obtention du premier droit de lecture sur le fichier (`file.access_gained`) déclenche un signal `immediate` de relecture pour les deux onglets de Bob et deux actions `normal` exécutées en son nom. Le classement réussit, le résumé échoue temporairement. Alice retire le dernier accès avant la reprise. Le serveur refuse aussitôt tout nouveau téléchargement. Le signal `file.access_lost` demande une nouvelle lecture. Les onglets ferment l’aperçu à la revalidation. Dream abandonne le résumé faute de droits et conserve le reçu du classement. Un redémarrage ne relance aucune des deux actions.

## Charge et risque de régression

Estimation de planification pour une personne expérimentée sur Galaris à temps plein, développement et tests compris. Les lignes sont **additionnelles**. Les lots 0 et 3 servent à réestimer les suivants sur des parcours mesurés.

| Étape | Charge indicative | Exposition de l’existant |
|---|---:|---|
| Lot 0 et premier essai isolé du lot 1 | 3 à 5 jours | Faible. Registre en mémoire et traitements synthétiques, aucun changement de parcours |
| Reste du lot 1 et lots 2 à 3 | 17 à 25 jours | Première migration SQL et pilote Fichiers. Risques de transaction ralentie, d’accès périmé et d’actualisation perdue |
| Lots 4 à 6 | 20 à 35 jours | Règles, Dream et administration. Risques de doubles effets, de droits retirés et de traitements bloqués |
| Lot 7 | 40 à 120 jours | Hypothèse de 5 à 15 jours par vague pour raccorder les capacités existantes et les vérifier |
| Lot 8 | 5 à 15 jours | Charge, restauration, retour arrière et retrait des anciens chemins |

Compter **4 à 6 semaines jusqu’au pilote Fichiers**, puis **8 à 13 semaines cumulées jusqu’à l’administration**. L’ensemble représente environ **85 à 200 jours de travail**. Cette fourchette ne couvre ni le développement des fonctionnalités absentes du catalogue ni la mise en service systématique des 763 candidats. Le nombre de producteurs distincts, les capacités des fournisseurs et les résultats des essais de charge détermineront la durée réelle.

**Point de décision après le lot 3.** Conserver l’ancien chemin tant qu’un refus d’accès injustifié, un accès indu, un doublon, une perte de livraison différée ou un dépassement du budget de latence reste inexpliqué. Le pilote peut s’arrêter à ce stade sans migrer Chat, Mail, Work ou Process.

## Quatre niveaux de lancement

| Niveau | Départ des actions | Persistance du lancement |
|---|---|---|
| `immediate` | Appel direct dès confirmation du fait, même si Dream est suspendu ou occupé | Aucune lecture ni écriture en base pour le routage ou le lancement. Aucun passage par Dream |
| `high` | Première priorité parmi les actions éligibles de la file Dream | File et reçus Dream |
| `normal` | Après les actions éligibles `high` | File et reçus Dream |
| `low` | Après les actions éligibles `high` et `normal` | File et reçus Dream |

**Portée proposée.** Une règle publiée associe un type de fait, un filtre, un niveau explicite et une ou plusieurs actions. Pour combiner des niveaux sur un même fait, créer plusieurs règles. Un dépôt de PDF peut ainsi actualiser les vues en `immediate`, demander une analyse en `high`, un classement en `normal` et une miniature en `low`. Refuser un niveau inconnu ou une action incompatible à la publication. Le niveau appartient à la règle, pas au type du catalogue.

### Du fait à l’action

1. **Préparer.** Valider les règles hors du chemin de lancement. Charger sur chaque instance une version complète du registre en mémoire et la remplacer atomiquement à la publication. Ne confirmer l’activation ou la suspension qu’après prise en compte par toutes les instances en service. Revérifier en mémoire les suspensions juste avant un appel direct. En cas de registre manquant ou périmé, signaler le défaut et écarter l’instance du trafic concerné jusqu’à resynchronisation. Aucun chargement SQL à la demande dans `immediate`.
2. **Résoudre une seule fois.** Le domaine établit le fait à partir des données métier disponibles. Pour une mutation, attendre l’état final de la transaction avant de déterminer les changements nets. Utiliser une même version des règles pour toutes les branches du fait. Garder les appels directs en mémoire dans la portée de la transaction. Écrire en une seule transaction la mutation, le fait différé éventuel et une entrée de file Dream par action différée. Sans destination différée, aucune écriture événementielle.
3. **Confirmer.** Un rollback abandonne les appels directs et annule les entrées Dream. Un échec d’admission durable annule la mutation locale concernée. Distinguer ce cas d’un scheduler arrêté, qui laisse la file accepter des entrées. Une révocation annulée conserve les droits précédents. Ne jamais l’afficher comme réussie. En cas de résultat de commit inconnu, ne jamais relancer aveuglément la commande. Réconcilier la mutation par sa clé métier. Pour une source externe, n’acquitter le reçu qu’après validation de l’admission durable requise.
4. **Lancer.** Dès confirmation du commit, invoquer directement chaque action `immediate`, indépendamment de Dream. Pour un signal autonome sans mutation, invoquer les actions directes dès son constat. Pour un signal autonome mixte, lancer les appels directs sans attendre l’admission des autres actions et rendre compte séparément de tout échec d’admission. Après commit, un échec d’action directe ne transforme jamais la commande déjà validée en échec à réessayer.
5. **Exécuter le différé.** Le scheduler Dream retrouve les actions validées dans sa file, même si le réveil se perd. Il ne recalcule jamais les destinataires à partir des règles courantes. Les contrôles de suspension et de droits restent applicables. Aucune reprise Dream ne peut relancer une action directe.

### Garanties du chemin immédiat

- Zéro accès à la base pour décider, router, lancer et notifier. Le code de lancement n’a ni connexion SQL ni accès à la file. Aucun `pg_notify`, journal, reçu, bail, reprise automatique ou bascule de secours vers Dream. Les écritures de la commande métier initiale et les relectures ultérieures par le client sont indépendantes.
- N’autoriser que des traitements compatibles avec ce contrat. Si une permission ne peut pas être établie en mémoire, refuser l’action. Garder les vérifications métier obligatoires. Un traitement nécessitant une réservation SQL doit être demandé par un simple réveil en mémoire ou configuré explicitement en différé selon sa nature.
- Isoler les erreurs de chaque action et compter les échecs en mémoire. Un arrêt après commit peut perdre un appel. Une seconde émission peut le répéter. Réserver ce niveau aux actions tolérant ces deux situations. Aucune promesse de reprise ou de déduplication après redémarrage.
- Le [transport WebSocket actuel](../../back/core/websocket.rs) utilise `pg_notify` et interroge la base pour les autorisations. Prévoir un signal local de revalidation sans contenu ni identifiant de ressource, limité aux sessions déjà identifiées en mémoire. Ne pas réutiliser cette voie pour diffuser des données protégées. Les clients relisent les API avec leurs droits courants. Une autre instance ne reçoit pas un appel local. La revalidation à la reconnexion, à la réouverture et périodiquement assure le rattrapage. Mesurer le délai maximal pour les onglets distants.

### Garanties de la file Dream

- **Une seule sélection.** Étendre le [scheduler autonome](../../back/app/dream/scheduler.rs). Il arbitre aujourd’hui entre deux mécanismes et traite les reprises avant les nouveaux sujets. Conserver son verrou transactionnel et la limite d’une réservation autonome active, y compris face à plusieurs workers. Faire passer candidats existants, reprises et nouvelles actions par le même arbitrage. Affecter explicitement un niveau aux mécanismes existants avant leur bascule. Garder la [voie interactive](../../back/app/dream/live/scheduler.rs) distincte.
- **Éligibilité avant priorité.** Vérifier l’activation de Dream, l’absence d’[appel](../../back/app/voice/mod.rs) et de [travail bloquant](../../back/app/work/mod.rs), la disponibilité du créneau, l’échéance, les quotas, les suspensions et les dépendances. `high` attend aussi ces conditions. Ne jamais placer en attente de Dream l’opération indispensable pour débloquer le travail qui empêche Dream de démarrer.
- **Ordre de réservation.** À chaque créneau, réserver une seule action éligible selon `high` puis `normal` puis `low`, avec ordre d’entrée stable à priorité égale parmi les entrées validées et visibles. Conserver le niveau lors des reprises. Un `low` en reprise ne passe pas devant un nouveau `high`. Ne pas préempter une action en cours ni réserver des lots d’avance. Une dépendance métier antérieure sur la même ressource reste prioritaire sur le tri. Surveiller les attentes prolongées de `low`.
- **Pause.** Suspendre le scheduler maintient les admissions et bloque les nouveaux départs des trois priorités. Suspendre une règle coupe ses nouvelles admissions et gèle ses branches en attente. Les appels directs des autres règles restent actifs.

## Architecture proposée

```mermaid
flowchart TD
    P[Fait du domaine] --> D[Résolution en mémoire]
    C[Règles validées et versionnées] --> D
    D -->|immediate| I[Appels conservés en mémoire]
    I -->|Fait confirmé| X[Actions directes]
    I -->|Annulation| A[Abandon]
    X --> V[Signal de revalidation ou réveil local]
    D -->|Branches différées uniquement| TX[Fait et entrées Dream dans la transaction du producteur]
    TX -->|Commit| T[File unique Dream]
    TX -->|Rollback| A
    T --> W[Une réservation éligible par créneau]
    W --> Y[Action autorisée du domaine]
    Y --> H[Reçu de la branche différée]
```

| Responsable proposé | Périmètre | Limite |
|---|---|---|
| Domaines Rust et passerelles | Déclarer les types, confirmer les faits dans la façade commune aux entrées HTTP, MCP, agents, imports et workers. Dédupliquer les reçus externes par fournisseur et compte | Aucun déclenchement métier depuis un clic ou la réception WebSocket |
| `core.events` | Contrats génériques, registre en mémoire, appels directs et port d’admission différée | Aucune dépendance vers `app` ou `bridge` |
| Composition dans [modules.rs](../../back/modules.rs) et [main.rs](../../back/main.rs) | Assembler les déclarations, injecter les ports de résolution et d’exécution, superviser les workers, gérer l’arrêt | Éviter les imports réciproques entre producteurs et consommateurs |
| `app.dream` | Catalogue, règles versionnées, simulation, journal différé, file unique, scheduler, baux, reprises et reçus | La disponibilité de Dream conditionne les trois niveaux différés uniquement |
| Work, Goal, Process, Agenda, Chat et Mail | Conserver leurs transitions, calendriers, approbations, reçus externes et délais interactifs | Le gestionnaire demande une opération à la façade compétente. Une seule autorité programme chaque échéance |
| [Temps réel](../../back/app/realtime.rs) et stores propriétaires | Projeter des invalidations minimales et relire les API autorisées | Le journal interne reste côté serveur |

Utiliser d’abord PostgreSQL et les workers Rust existants. Évaluer un autre transport seulement si les mesures de charge le justifient. À l’acceptation, consigner la répartition des responsabilités dans une décision d’architecture. La future administration est prévue au lot 6. Ce plan ne crée aucune IHM.

## Contrats à figer avant les migrations

| Élément logique | Données et invariant |
|---|---|
| Type d’événement et type d’action | Clé stable, version, domaine, libellés FR/EN, schéma minimal, périmètres, filtres typés autorisés, compatibilités, privilèges et politique de conservation. Refuser les doublons à l’enregistrement |
| Occurrence différée immuable | UUID, type et version, producteur, clé d’opération, référence opaque, révision, acteur, périmètre, date du fait, origine, cause et corrélation. Unicité par producteur, périmètre, opération et fait distinct. Aucune charge contenant un secret, corps de mail ou fichier |
| Règle publiée | Niveau obligatoire, identité d’exécution explicite, périmètre, filtre validé, version immuable et liste d’actions avec identifiants stables. Capturer la génération de configuration visible lors de l’écriture du fait. Conserver les versions encore référencées |
| Admission Dream | Un fait différé et une ligne par couple règle et action dans la même transaction. Une clé de fait déjà admise retrouve ses branches initiales, même après modification des règles. Unicité par occurrence, règle et identifiant stable de branche. Deux actions volontaires du même type conservent des identifiants distincts |
| Livraison et tentative | État, priorité, date au plus tôt, clé de sérialisation, jeton et fin de bail, compteur, motif expurgé, reçu de l’effet ou référence du travail admis. Une tentative supplémentaire conserve la même clé d’effet |
| Échéance | Propriétaire, occurrence logique, version, instant UTC, fuseau d’origine, politique de retard et d’annulation. Invalider les anciennes versions après déplacement. Conserver les timers métier dans leur domaine |
| Rattrapage des vues | Après déconnexion ou signal immédiat perdu, relire les API autorisées à la reconnexion, à la réouverture et lors de la revalidation périodique. Aucun curseur persistant pour `immediate` |

### Règles d’exécution

- **Effets distants.** Préparer une clé d’idempotence stable par effet et conserver l’intention avant l’appel. Si le fournisseur ne garantit pas la déduplication et que le résultat est inconnu, isoler la livraison en `uncertain`, y compris si le worker disparaît après l’envoi. Réconcilier avant toute réémission. Distinguer envoi accepté, livraison et lecture.
- **Triggers SQL.** Garder les [droits synchrones](../decisions/0339-effective-sharing-access.md). Ne jamais exécuter une action dans un trigger. Pour les écritures indirectes, exploiter les changements que la mutation métier fournit déjà. Si le détail manque pour `immediate`, préférer une revalidation générique autorisée ou déclarer le type incompatible. Pour les branches différées, consolider les clés touchées avant le commit. Exclure les reconstructions DbAdmin des règles métier.
- **Reçus.** Les [reçus actuels](../../back/app/dream/models.rs) sont uniques par mécanisme et sujet. Ils acceptent seulement `running`, `retry`, `success` et `error`. Porter l’état de livraison sur l’entrée de file, avec un lien vers le reçu métier éventuel. Préserver les historiques et les contraintes existantes. Ne pas confondre deux occurrences successives sur le même sujet, ni l’admission d’un travail avec sa fin.
- **Réservation.** Utiliser un réveil après validation pour les seules entrées différées et un balayage borné au démarrage puis à échéance. Sous le verrou de sélection commun, réserver la ligne choisie avec un jeton de bail et une expiration. Libérer la transaction avant tout effet lent. Revérifier la validité du bail et l’autorisation avant l’effet. Valider un effet local et son reçu ensemble.
- **Reprise.** La file Dream garantit une livraison au moins une fois pour les branches admises et actives. Passer de `pending` à `leased`, puis à `succeeded`, `skipped`, `retry_wait`, `uncertain` ou `dead_letter`. Une erreur temporaire ou un bail expiré sans effet incertain permet une nouvelle tentative à échéance, avec délai croissant, aléatoire et borné. À épuisement, isoler la livraison. Refuser les résultats tardifs. Un droit perdu ou un sujet obsolète termine la branche en `skipped` avec un motif expurgé.
- **Reprise manuelle.** Une action en échec avéré peut être retentée avec la même clé d’effet et une nouvelle tentative tracée. Ne jamais rouvrir un succès acquis. À la réactivation d’une règle, reprendre ou abandonner explicitement ses anciennes branches gelées. Toute branche reste liée à sa configuration initiale et aux droits courants. Une modification ne vaut que pour les nouvelles occurrences.
- **Sécurité.** Séparer consultation, configuration, publication et reprise. Vérifier l’acteur d’exécution, l’accès courant, l’agent, le compte, la délégation, la politique du service et les approbations avant l’effet. Une règle ne confère aucun privilège. Limiter les filtres à des champs autorisés, sans expressions exécutables libres. Journaliser les changements de configuration et les reprises.
- **Boucles.** Propager la cause racine et la chaîne des branches. Bloquer les cycles directs connus à la publication. À l’exécution, limiter profondeur, coût et nombre d’effets par chaîne. Regrouper les observations d’une même action logique à la source. Pour `immediate`, limiter cette déduplication à l’émission courante en mémoire. Une relance volontaire créant un nouvel effet exige un droit et une trace distincts.

## Lots de réalisation et critères de sortie

Chaque lot est livrable séparément. Les lots 0 à 4 constituent le chemin critique. Le lot 5 peut ensuite avancer en parallèle du lot 6. La généralisation dépend des preuves des pilotes.

### 0 — Qualifier les sources et les consommateurs

- [x] Pour chaque famille du CSV, relever le propriétaire, la commande qui confirme le fait, les voies indirectes, le consommateur actuel et les tests existants. Distinguer signal déjà observable et nouvelle instrumentation dans la [matrice des dix familles](execution-evenements.md#autorites).
- [x] Inventorier les réveils, balayages et reçus Dream, les notifications WebSocket, les timers, les triggers et les callbacks. Mesurer les coûts sur les mêmes données synthétiques avant migration. Voir la [comparaison avec le registre vide](execution-evenements.md#comparaison-et-reprise-du-16-décembre-2026).
- [x] Fixer les [seuils de recette locale](execution-evenements.md#budgets) à partir des mesures. Définir la conservation et les responsabilités d’exploitation. Les budgets du site restent à établir avant généralisation.

**Sortie** — Chaque pilote a une source d’autorité, un scénario reproductible, une mesure de référence et un ancien chemin identifié.

### 1 — Registre, lancement immédiat et admission différée

- [x] Déclarer les contrats Rust versionnés et le registre assemblé au démarrage. Tester la publication atomique, une instance en retard et l’invalidation d’une règle suspendue. Une instance ne doit pas confirmer la suspension avec une ancienne configuration.
- [x] Tester `immediate` sans pool SQL ni worker Dream, avec un signal autonome et deux actions dont une échoue. Pour une mutation, comparer les requêtes à la même opération sans règle. Vérifier zéro requête ajoutée, y compris pendant la notification et après erreur.
- [x] Ajouter via DbAdmin le journal différé, les entrées de file, les contraintes d’unicité et les index de sélection. Préserver les reçus Dream. Tester installation neuve, mise à niveau et absence de déclenchement historique.
- [x] Brancher un dépôt de fichier en observation seule. Conserver les notifications actuelles. Comparer les coûts transactionnels et le nombre d’actions attendues.

**Sortie** — Aucun appel ni ajout en file sur rollback. Aucun enregistrement événementiel en mode direct seul. Une erreur directe après commit ne fait pas réessayer la mutation. Deux faits différés validés en ordre inverse sont retrouvés, et une répétition de la même clé ne recrée aucune branche.

### 2 — File Dream, scheduler et exploitation minimale

- [x] Étendre le [scénario de pause et de reprise](../../back/app/dream/scheduler/tests.rs) avec deux workers concurrents et une capacité d’un traitement. Inclure les deux mécanismes existants dans les contrôles de bail et tester qu’une instance ancienne ne peut pas réserver en parallèle pendant la bascule.
- [x] Suspendre le scheduler, admettre `low`, `normal`, `high A`, `high B` puis lancer `immediate`. Vérifier l’appel direct pendant la pause, puis les départs A, B, `normal`, `low`. Tester un `high` futur, un `low` en reprise, l’arrivée d’un `high` pendant un `low` et la réactivation après appel vocal.
- [x] Tester perte de réveil, arrêt après réservation, expiration du bail, résultat tardif, commande locale déjà validée et interruption entre envoi externe et reçu. Vérifier qu’aucun envoi incertain n’est automatiquement répété.
- [x] Ajouter compteurs, suivi de corrélation, inspection et reprise ciblée des échecs. Prévoir une [alerte sur l’âge des attentes par priorité](../../docs/fr/architecture/flows/dream.md#event-operations) avec des seuils choisis par le site.

**Sortie** — Un seul bail autonome valide à la fois. Chaque action différée conserve son historique indépendant. La reprise d’une branche laisse les autres résultats acquis. Les actions incertaines restent isolées jusqu’à réconciliation.

### 3 — Premier parcours réel Fichiers et partage

- [x] Instrumenter dépôt, renommage, rattachement, retrait, suppression et droits sur les commandes HTTP du pilote. Vérifier la [nouvelle version distante](../../back/app/file_share/indexing/repair/tests.rs) et les changements indirects via [les triggers existants](../../back/app/share/grants_changed.sql). Les octets locaux sont immuables. Le [remplacement sur place](execution-evenements.md#e70-index) reste conditionnel à une commande qui le confirme.
- [x] Simuler une erreur d’écriture de file au moment d’une révocation. Vérifier le rollback complet et le retour d’erreur. Prévoir la désactivation ciblée des nouvelles règles différées défaillantes pour les futures commandes, puis vérifier qu’une nouvelle révocation aboutit. Aucun rejet silencieux ni rejeu des effets passés.
- [x] Comparer les résultats aux accès effectifs, y compris deux chemins d’accès, une équipe, un agent et une mutation nette nulle. Élargir le [scénario de droits](../../back/tests/dbadmin/file-access.sql).
- [x] Tester le signal de revalidation en mémoire avec deux onglets locaux et une session sur une autre instance. Préserver les [contrôles WebSocket](../../back/core/websocket/tests.rs). Vérifier que l’ancien bénéficiaire ne reçoit aucune donnée révoquée. Regrouper les relectures et rejeter les réponses devenues obsolètes.

**Sortie** — Deux utilisateurs, un agent, plusieurs onglets et une reconnexion convergent dans le délai fixé au lot 0, même si le signal direct est perdu. Le dernier retrait interdit immédiatement toute nouvelle lecture serveur, file arrêtée comprise. Une reconstruction du cache ne recrée aucune invitation.

### 4 — Règles configurables et actions multiples

- [x] Exposer pour le pilote le catalogue, la simulation sans effet d’un brouillon fourni à l’appel, la publication, la suspension, l’historique différé et la reprise par les API Rust autorisées.
- [x] Piloter la règle `normal` à deux actions sur le PDF partagé. Vérifier la simulation, la reprise du seul résumé et la suspension indépendante de la miniature `low`.
- [x] Piloter la règle `high` limitée à un compte Mail après `mail.inbound.admitted`. Distinguer réception, autorisation et admission. Ne jamais dupliquer le travail déjà admis par Mail. Comparer les simulations aux décisions attendues.
- [x] Tester une modification des règles après admission, l’approbation retirée, la révocation avant exécution, l’échec partiel, la récursion et une réponse SMTP incertaine.
- [x] Sur une occurrence mixte, provoquer la rediffusion Dream. Vérifier que seules les destinations différées sont persistées et qu’aucune action `immediate` ne repart.

**Sortie** — Réussir la première démonstration complète. Aucun envoi en double, aucune action sur un autre compte et aucun rattrapage historique implicite à la publication.

### 5 — Dream comme émetteur et consommateur

- [x] Utiliser `immediate` pour réveiller en mémoire le scheduler à l’ouverture du créneau `dream.slot_available`. Émettre sur transition, y compris au premier démarrage déjà libre. Si un sujet arrive ensuite, réveiller par `dream.candidate_ready` ou `dream.retry_due`. Le scheduler conserve son contrôle métier des réservations et son balayage de secours.
- [x] Relier la règle à une demande de sélection et à l’actualisation de l’indicateur. Dans le [scheduler Dream](../../back/app/dream/scheduler.rs), revérifier sous verrou l’activation, la voix, les travaux, les baux et l’éligibilité. Maintenir le traitement interactif des messages dans sa voie dédiée.
- [x] Distinguer `dream.run.claimed`, `dream.run.started` et le résultat. Vérifier [la reprise d’un bail expiré](../../back/tests/events.mjs) et les [liens vers le reçu Dream](../../back/app/dream/receipts/tests/event_rules.rs) à chaque tentative. Le créneau d’Agenda reste une extension distincte qui demandera une preuve de disponibilité.

**Sortie** — Fin d’appel et fin de travail simultanées, réveil redoublé et redémarrage ne peuvent ni créer deux réservations concurrentes ni reproduire un effet déjà validé. Un nouveau créneau peut servir le candidat suivant. Aucun réveil en boucle à vide. Un travail revenu entre signal et sélection est respecté.

### 6 — Administration et supervision

- [x] Lister tous les types avec domaine, disponibilité réelle, source, filtres et nombre de règles. Expliquer les types indisponibles. Permettre plusieurs actions par règle, avec paramètres et identité explicites. Afficher les quatre niveaux et signaler l’absence de reprise et d’historique individuel pour `immediate`.
- [x] Prévisualiser sur des données autorisées, afficher les branches différées indépendamment, relier événement, version de règle, tentative et résultat. Permettre suspension et reprise ciblées. Le graphe Dream et la liste utilisent la même API.
- [x] Tester les droits distincts d’observation et d’administration, les configurations concurrentes, la navigation clavier, le mobile, les traductions et la réouverture après erreur.

**Sortie** — Un administrateur configure les pilotes sans code, identifie la branche en échec et la reprend seule. Un utilisateur non habilité ne voit ni contenu ni historique interdit.

<a id="vagues"></a>

### 7 — Généraliser à toutes les familles

Les pilotes précédents font partie des volumes ci-dessous. Le découpage utilise le premier segment de chaque identifiant du CSV. Chaque candidat appartient à une seule vague, même si plusieurs modules le consomment.

| Vague | Préfixes du catalogue | Candidats | Parcours à prouver |
|---|---|---:|---|
| A | `file`, `attachment`, `share`, `access`, `resource` | 43 | Étendre le pilote aux fournisseurs distants, pertes d’accès, restaurations et purges. Une recherche partielle ne prouve aucune suppression |
| B | `document`, `folder`, `topic`, `project`, `team` | 116 | Révisions Texte et Données, droits hérités, CRUD et archivage des tâches, équipe modifiée, 100 destinataires |
| C | `service`, `connection`, `mail`, `calendar` | 122 | Connexion modifiée ou révoquée, mail entrant et sortant, récurrence déplacée, changement d’heure et rappel unique |
| D | `chat`, `conversation`, `message`, `messenger`, `voice` | 90 | Chat autonome et intégré, réception et envoi multicanal, doublon de passerelle, fin d’appel, aucun double tour |
| E | `dream`, `work`, `goal`, `process` | 155 | Un `goal.cycle.started` par nouveau cycle, reprise distincte, attente BPMN et timer concurrents, résultat terminal immuable |
| F | `agent`, `skill`, `memory`, `llm`, `harness`, `lab`, `media` | 121 | CRUD, archivage logique, apprentissage, mémoire privée, budget et résultat multimédia unique |
| G | `user`, `invitation`, `role`, `session`, `contact`, `settings`, `platform`, `incident` | 61 | Retrait de rôle, session révoquée, invitation, changement de paramètre sans secret et incident sans boucle d’alerte |
| H | `plugin`, `mcp`, `webhook`, `console`, `code`, `browser`, `dashboard`, `documentation`, `onboarding` | 55 | Vérifier les capacités installées, les appels d’outils, les extensions absentes et l’isolation des espaces |

- [x] Pour chaque vague, rapprocher le registre et l’[inventaire par identifiant](couverture-evenements.csv). Suivre séparément le statut du producteur, des consommateurs, des droits et des tests avec liens vers les [preuves des parcours](execution-evenements.md#suivi-des-vagues).
- [x] Utiliser les états « candidat », « en observation », « actif », « conditionnel », « extension à développer » ou « écarté avec motif ». Les lectures d’audit restent optionnelles. Les événements dépendant d’un fournisseur ne deviennent activables qu’avec sa capacité.
- [x] Vérifier la concordance des types, des producteurs référencés et des actions compatibles dans le périmètre raccordé. Le contrôle HTTP rapproche aussi les motifs d’indisponibilité à chaque essai du catalogue.
- [x] Vérifier le [rejeu des commandes et le retour arrière](execution-evenements.md#qualification-locale-du-17-décembre-2026) sur les parcours raccordés. Aucun producteur d’effet externe n’a changé de propriétaire. Toute future bascule doit répéter ces contrôles et mettre l’inventaire à jour.

**Sortie** — Les 763 candidats ont une décision documentée. Chaque type activé dispose d’une preuve d’émission et de consommation, chaque manque reste visible. La couverture du catalogue et le taux d’activation sont publiés séparément.

### 8 — Exploitation durable et retrait des anciens chemins

- [x] Suivre le débit, l’âge maximal, les délais médian et p95, les reprises, les baux expirés et les erreurs par branche et priorité. Mesurer le disque pour les quatre tables, les doublons à l’admission et les délais et erreurs des appels directs en mémoire. [Comparer les trois états de charge](execution-evenements.md#qualification-locale-du-17-décembre-2026). Un envoi incertain reste visible dans le journal Mail, seul habilité à le réconcilier.
- [x] Purger par lots les données expirées en préservant les reçus nécessaires à la déduplication et les versions encore utilisées. Tester restauration, saturation, redémarrage et coexistence de versions pendant mise à jour.
- [x] Documenter les procédures d’arrêt, reprise, réconciliation externe et reconstruction des projections. Retirer les anciens déclencheurs seulement après comparaison et essai de retour arrière.

**Sortie** — Les budgets du lot 0 sont tenus. Un opérateur peut expliquer et reprendre un échec différé depuis sa corrélation sans exposer de contenu privé. Les parcours critiques restent utilisables pendant la remise en route.

## Bascule et retour arrière pour chaque lot

1. **Observer.** Calculer les actions attendues sans les exécuter. Ne jamais rendre les résultats d’observation éligibles au traitement, même après activation. L’ancien chemin reste seul responsable de l’effet. Tester le nouveau schéma sur une copie synthétique avant de l’activer.
2. **Basculer par branche.** Déployer les changements additifs avec les nouvelles règles désactivées. Retirer les anciens workers de la sélection avant d’activer l’arbitrage commun. Laisser finir ou réconcilier leurs baux. Basculer l’ancien et le nouveau producteur d’effet selon une même version de configuration et un seul propriétaire par périmètre. Comparer les résultats, les temps de réponse et les droits.
3. **Arrêter en cas d’écart.** Pour `immediate`, remplacer la règle en mémoire pour les prochains appels, sans rejeu. Pour Dream, geler la branche concernée, conserver le journal et les reçus. Réconcilier les actions en cours ou incertaines. Rendre à l’ancien chemin les nouvelles occurrences seulement. Traiter explicitement le retard sans double envoi.
4. **Clore.** Vérifier les tests PostgreSQL isolés, les parcours réels multi-session, le contrôle d’architecture et les mesures de charge. Actualiser les parcours FR/EN, les contrats et la cartographie lors de l’implémentation.

## Périmètre après le pilote

Le [bilan des huit vagues](execution-evenements.md#état-du-catalogue) distingue
les types configurables des règles effectivement activées. Le registre démarre
vide. Avant toute extension, reprendre le parcours indiqué pour la vague, qualifier
la capacité sur l’environnement visé et vérifier la bascule inverse. Une nouvelle
commande ou un nouveau fournisseur doit apporter sa propre preuve de confirmation.
