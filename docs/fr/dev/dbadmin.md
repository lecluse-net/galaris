<p align="right"><strong>Français</strong> · <a href="../../en/dev/dbadmin.md">English</a></p>

# `core.dbadmin` — évolutions de la base de données

Ce document décrit le contrat développeur de `core.dbadmin`, l’unique chemin Galaris pour faire
évoluer le schéma PostgreSQL `public` et les données permanentes. Les
[contrats et tests](../../../back/core/dbadmin/) restent l’autorité si ce document diverge du code.

## Principes

- Le SQL déclaratif de `back/core/dbadmin/schema/` est l’unique cible du schéma `public`.
  Il est embarqué dans `galaris-runtime`. Les mappings SQLAlchemy sont des consommateurs du
  schéma, pas une source de DDL.
- DbAdmin utilise Atlas comme détail privé pour faire converger la base vers cette cible.
- Rust crée le schéma de comparaison et y applique le DDL déclaré dans une transaction
  SQLx. Atlas démarre après confirmation du commit. Un échec du DDL annule la
  création du schéma de comparaison.
- Le pilote Rust enchaîne directement la préparation, le plan Atlas, le contrôle du
  périmètre, l’application et le nettoyage du schéma de comparaison. Il conserve le
  code de sortie et interrompt Atlas en cas d’annulation ou de dépassement du délai.
- DbAdmin prépare `vector` et `pg_trgm` avant les index déclarés : les trigrammes accélèrent
  les recherches littérales Memory sans changer les droits ni les résultats.
- Galaris n’utilise ni Alembic, ni migrations numérotées, ni historique linéaire de versions.
- Chaque synchronisation compare la base présente à la cible de la branche courante.
- Les transformations particulières sont des actions idempotentes déclenchées par le delta
  courant, pas par un numéro de révision déjà appliqué.
- Rust attend PostgreSQL, inspecte le schéma, vérifie puis applique les conversions d’ENUM
  et contrôle les colonnes obligatoires. Il décide aussi de l’ordre des phases, du droit de
  contracter et du verdict. Le même pilote exécute les actions de migration, jeux de données
  permanents et réconciliations. Le point d’entrée de synchronisation ne lance pas Python.
  Le pilote historique reste accessible aux essais de compatibilité. La convergence n’est
  pas dupliquée dans le lifespan FastAPI.

Cette architecture est volontairement **a-versionnée**. Passer d’une branche à une autre produit
un nouveau delta entre la base locale et le catalogue livré sur cette branche, sans imposer une chaîne
globale `v1 → v2 → v3`.

## Commandes et environnements

Une modification de la cible SQL exige une reconstruction de l’image, par exemple avec
`APP_ENV=dev make update`. Le rechargement Python ne change pas le catalogue Rust embarqué.
Pour une modification de données permanentes sans changement du catalogue en développement :

```bash
make sync-db
```

Cette cible est réservée à `APP_ENV=dev` et appelle `galaris-runtime dbadmin-synchronize` dans le
conteneur backend. En production, `make update` redémarre le backend et
`galaris-runtime serve` exécute DbAdmin avant Uvicorn.

Exécuter `galaris-runtime dbadmin-release-obligations` dans le conteneur pour
vérifier le catalogue de la version, sans connexion à PostgreSQL. Pour examiner
une base, `dbadmin-upgrade-preflight` reçoit les paramètres de connexion sur son
entrée standard. Il ne valide ni DDL, ni journal, ni contribution de données.
`dbadmin-latest-summary` lit le dernier résumé du journal sans le modifier.

## Ce que DbAdmin compare

Rust inspecte le schéma `public` et matérialise le catalogue embarqué dans un schéma de
comparaison. Les deux côtés sont lus depuis PostgreSQL avec le même relevé, puis la transaction
de ce relevé est annulée. Le `SchemaTransitionSet` résultant expose :

| Signal | Contenu |
|---|---|
| `added_tables` | tables présentes dans la cible mais absentes de la base |
| `removed_tables` | tables présentes dans la base mais absentes de la cible |
| `added_columns` | clés `table.colonne` ajoutées à une table existante |
| `removed_columns` | clés `table.colonne` retirées d’une table existante |
| `required_columns` | colonnes nouvelles ou existantes qui doivent devenir `NOT NULL` |
| `enums` | ENUM dont les valeurs ou leur ordre diffèrent |
| `definitions` | définitions avant/après des types, défauts, colonnes générées, index, clés étrangères et contraintes CHECK/exclusion |

Les helpers `table_added()` et `column_added()` couvrent les deux cas les plus fréquents. Les
autres ensembles sont directement consultables par un prédicat d’action.

Les définitions d'index comprennent aussi méthode d'accès, expressions, tri observé,
colonnes incluses, classes d'opérateurs, options de stockage et `NULLS NOT DISTINCT`.
Ces différences sont des observations, pas une preuve de conversion sans perte.
Atlas conserve la responsabilité d’appliquer et de vérifier les changements. Le relevé n’autorise
pas une transformation destructive à lui seul.

Rust et SQLx lisent dans un même instantané PostgreSQL les colonnes visibles, leurs types,
leur nullabilité, leurs valeurs par défaut, les valeurs ordonnées des enums et les contraintes
du schéma sélectionné, sous le rôle DbAdmin.
Les clés étrangères sont relevées avec l’ordre de leurs colonnes et leurs options.
Les index sont relevés dans ce même instantané. Le relevé distingue les index
indépendants de ceux qui matérialisent déjà une contrainte.

DbAdmin vérifie aussi le catalogue via Rust avant le DDL et après sa vérification
finale. Une routine, un déclencheur utilisateur, une relation ou une
politique hors cible dans `public` empêche le verdict `converged`. Les membres
d’extensions et les déclencheurs internes aux contraintes sont traités par leur propriétaire.

## Cycle d’une synchronisation

Une synchronisation non sèche suit cet ordre :

1. construire les catalogues compilés et vérifier les propriétaires de la version ;
2. attendre PostgreSQL et faire acquérir le verrou consultatif global par le processus Rust ;
3. inspecter `public`, calculer le delta vers la cible canonique et vérifier les changements d’ENUM ;
4. valider le graphe des datasets et reconcilers, puis créer les tables de journal
   DbAdmin manquantes dans une transaction PostgreSQL pilotée
   par Rust, à partir des définitions du journal incluses dans le catalogue canonique ;
5. vérifier les actions inachevées et les successions explicitement compatibles, puis
   journaliser toutes les obligations du delta avant tout DDL ;
6. exécuter les actions `BEFORE_EXPAND` ;
7. préparer les changements d’ENUM ;
8. appliquer avec Atlas une cible où les nouvelles colonnes obligatoires sont temporairement
   nullables, puis vérifier que l’expansion a convergé ;
9. exécuter les actions `AFTER_EXPAND` ;
10. faire converger les datasets, puis les reconcilers ;
11. exécuter les actions `AFTER_DATASET` ;
12. rendre `NOT NULL` les colonnes dont le backfill est complet et réappliquer la cible Atlas ;
13. exécuter les actions `AFTER_CONTRACT`, puis vérifier la cible canonique et le périmètre public ;
14. calculer le verdict en Rust, libérer le verrou et persister un résumé borné.

Le pilote Rust exécute lui-même les opérations PostgreSQL et Atlas du schéma. Il prépare
les obligations durables avant l’expansion, puis exécute les actions compilées dans
l’ordre des phases et des clés. Il exécute aussi les datasets et reconcilers compilés
dans le même processus, sans sous-processus par contribution. Les variables de
déploiement nécessaires restent dans l’environnement du pilote et ne passent pas à Atlas.
La perte du pilote ou du verrou annule l’étape active,
bloque le démarrage et laisse les opérations déjà validées reprenables. Une réponse manquante ou invalide au
protocole n’autorise jamais une nouvelle étape.

Toutes les phases reçoivent le même `SchemaTransitionSet`, calculé avant la première application
Atlas. Une action `AFTER_EXPAND` peut se déclencher sur la suppression prévue d’une ancienne
colonne : celle-ci est conservée pendant l’expansion pour permettre le transfert des données.

### Les phases d’action

| Phase | Moment | Usage typique |
|---|---|---|
| `BEFORE_EXPAND` | avant toute intervention Atlas | sauvegarder une donnée menacée ou préparer une transformation |
| `AFTER_EXPAND` | après création de la nouvelle structure | backfiller ou réinjecter dans le nouveau modèle |
| `AFTER_DATASET` | après les datasets et reconcilers | utiliser des références permanentes fraîchement convergées |
| `AFTER_CONTRACT` | après le dernier passage Atlas | vérifier ou nettoyer un état transitoire |

Le premier passage Atlas interdit les suppressions de tables et de colonnes et garde les
colonnes obligatoires concernées temporairement nullables. Ce garde ne transforme pas un
changement de type en conversion sans perte : ces transformations exigent toujours une action
adaptée. Une action indispensable en échec avant l’expansion arrête le DDL. Une contribution
différée conserve les sources et permet les ajouts. La contraction destructive et les actions
`AFTER_CONTRACT` attendent la fin des préparations et du remplissage des colonnes obligatoires.

Les modifications de clés étrangères existantes attendent également la contraction. Une
référence redirigée vers une nouvelle table conserve ainsi sa cible source jusqu'à la copie
des données par les actions. Cela évite aussi qu'Atlas tente de remplacer la contrainte avant
de créer sa nouvelle table lorsque le delta contient des dépendances cycliques. Les clés
étrangères des nouvelles tables sont créées pendant l'expansion.

Une colonne retirée du modèle peut rester présente pendant cette phase et bloquer les nouvelles
écritures si elle est encore `NOT NULL` sans défaut. La transition Memory/Document traite ce cas
par une action `BEFORE_EXPAND` : après vérification de l'archive, les anciens `share_id` et
`share_kind` deviennent nullables jusqu'à leur retrait par Atlas. Les tests d'upgrade conservent
les contraintes historiques et font créer un contact par le vrai reconciler avant la contraction.

## Modifier le schéma

Pour une évolution ordinaire :

1. modifier la définition SQL dans `back/core/dbadmin/schema/` sans qualifier les tables par `public` ;
2. maintenir les mappings SQLAlchemy compatibles si le domaine consomme encore le schéma en Python ;
3. ajouter une action seulement si les données existantes exigent une transformation particulière ;
4. reconstruire l’image backend et exercer la convergence, par exemple avec `APP_ENV=dev make update` ;
5. inspecter le résultat et tester le contrat modifié.

Ne jamais :

- lancer Atlas directement ;
- créer une migration Alembic ;
- exécuter du DDL `public` dans le démarrage FastAPI ;
- définir une table applicative hors `public` dans les métadonnées `Base` ;
- conserver dans `public` une table technique absente du catalogue SQL déclaré.

### Nouvelle colonne obligatoire

Une nouvelle colonne `NOT NULL` sans défaut serveur est d’abord créée nullable. Une action
`AFTER_EXPAND` remplit les lignes existantes. DbAdmin ne resserre la colonne que lorsqu’aucune
valeur `NULL` ne subsiste.

Un backfill incomplet conserve la colonne nullable pour permettre la reprise, mais le verdict
`STAGED` retourne un code non nul et interdit le démarrage. Le backfill doit être réalisé par
l'action DbAdmin avant le service. Une contraction en échec est fatale. Aucun schéma incomplet
ne constitue une mise à jour réussie.

DbAdmin vérifie les valeurs `NULL` avec le client PostgreSQL Rust, en lecture seule et sous
le verrou consultatif de la synchronisation. Une vérification incomplète bloque la contraction.

```python
from typing import cast

from sqlalchemy import Table, func, select, update
from sqlalchemy.ext.asyncio import AsyncSession

from core.dbadmin import (
    DbAdminAction,
    DbAdminPhase,
    DbAdminRegistry,
    SchemaTransitionSet,
)


def _needs_backfill(transitions: SchemaTransitionSet) -> bool:
    return any(item.key == "widgets.owner_id" for item in transitions.required_columns)


async def _backfill(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> None:
    widgets = cast(Table, Widget.__table__)
    await session.execute(
        update(widgets)
        .where(widgets.c.owner_id.is_(None))
        .values(owner_id=widgets.c.created_by)
    )


async def _is_complete(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> bool:
    widgets = cast(Table, Widget.__table__)
    missing = await session.scalar(
        select(func.count()).select_from(widgets).where(widgets.c.owner_id.is_(None))
    )
    return int(missing or 0) == 0


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_action(
        DbAdminAction(
            key="app.widget.backfill_owners",
            phase=DbAdminPhase.AFTER_EXPAND,
            checksum="v1-created-by",
            predicate=_needs_backfill,
            handler=_backfill,
            postcondition=_is_complete,
        )
    )
```

Le checksum est une empreinte développeur stable du comportement attendu. Ce n’est ni un numéro
de migration, ni un ordre global.

### ENUM

Ajouter une valeur d’ENUM est automatique. Pour retirer, renommer ou réordonner des valeurs,
déclarer dans `back/core/dbadmin/schema/enum_mappings.json` une destination pour chaque
ancienne valeur qui ne reste pas valide. DbAdmin embarque ce mapping dans Rust, prépare la
conversion avant Atlas et refuse une transformation destructive incomplète.

Avant toute action, même en simulation, DbAdmin vérifie que le rôle PostgreSQL courant peut
modifier chacun des enums concernés. La propriété directe, les droits immédiatement hérités
du propriétaire et un superutilisateur sont acceptés ; un simple `USAGE` sur le type ou une
adhésion permettant seulement `SET ROLE` ne suffit pas. Un refus indique le type, son propriétaire
et le rôle courant, puis arrête la synchronisation avant les nettoyages et transformations de
données. Le diagnostic peut être enregistré dans le journal DbAdmin existant.
Un administrateur PostgreSQL doit corriger la propriété ou les droits hérités avant de relancer
`make update` en production. DbAdmin ne change pas les propriétaires et n'élève pas ses privilèges.
Les droits sont revérifiés sur la connexion DDL juste avant la conversion ; cette vérification
ne remplace pas les contrôles PostgreSQL si un administrateur les modifie pendant l'opération.

Le contrôle préalable inspecte aussi les propriétaires des tables, les droits nécessaires pour
recréer le type et restaurer son propriétaire, et les dépendances PostgreSQL. Il ne lance aucun
défaut calculé pour en deviner le résultat. Un remplacement automatique prend en charge les
colonnes scalaires des tables ordinaires de `public`, leurs défauts constants ou `NULL`, et les
index simples. Un index unique exige un mapping injectif : deux anciennes valeurs ne peuvent
pas devenir la même valeur. Les enums utilisés uniquement dans des tableaux sont également
détectés dans PostgreSQL ; un ajout de valeur reste possible, un remplacement est refusé.

Les vues, fonctions, domaines, tableaux, clés étrangères, contraintes CHECK, index partiels ou
d'expression, colonnes générées, tables héritées/partitionnées et dépendances hors de `public`
ne sont pas reconstruits automatiquement. Un diagnostic identifie la dépendance bloquante avant
les actions métier. Les droits accordés par le propriétaire sont conservés, y compris les options
de délégation et un `PUBLIC` révoqué ; les chaînes de droits accordés par d'autres rôles sont
refusées explicitement. Ces cas nécessitent une évolution en plusieurs livraisons, ou une
extension de DbAdmin accompagnée d'un test PostgreSQL de leur contrat, jamais un `DROP CASCADE`.

La conversion restaure les défauts constants (avec le même mapping que les lignes), le propriétaire,
les droits et le commentaire du type **dans la transaction des enums**, avant Atlas. Tous les noms
DDL ciblent explicitement `public`. Les noms temporaires restent sous la limite PostgreSQL même
si le nom d'origine l'atteint ; guillemets, deux-points et antislashs des valeurs restent littéraux.

Rust possède la transaction PostgreSQL du lot. Une erreur ou une interruption avant le commit
annule aussi les enums déjà convertis dans ce lot. Les tables sont verrouillées dans un ordre
stable et les contrôles sont refaits après acquisition ; les limites existantes `DB_LOCK_TIMEOUT_MS` et
`DB_STATEMENT_TIMEOUT_MS` s'appliquent. Un état différent de l'état inspecté est refusé, un état
déjà égal à la cible est ignoré au rejeu. Une valeur imprévue n'est jamais remplacée implicitement
par `NULL`. Aucun type temporaire n'est validé si la conversion échoue.

Cette garantie porte sur le lot d'enums, pas sur toute la mise à jour : les actions précédemment
validées et les phases Atlas ont leurs transactions propres. Une modification concurrente par un
administrateur, un verrou apparu après le contrôle préalable, ou un échec Atlas ultérieur reste
possible. Les transformations destructives doivent conserver la stratégie de préparation et de
reprise décrite plus bas. Le retrait complet d'un type absent du catalogue reste géré par Atlas.

## Actions conditionnelles

Une `DbAdminAction` déclare :

| Champ | Contrat |
|---|---|
| `key` | identité globale stable, généralement préfixée par le module |
| `phase` | unique phase d’exécution |
| `checksum` | identité du comportement tant que l’action reste inachevée |
| `predicate` | décision pure basée sur le delta courant |
| `handler` | transformation async recevant une `AsyncSession` |
| `postcondition` | preuve async que l’état désiré est atteint |
| `required` | une exception rend-elle le verdict fatal ; vrai par défaut |
| `compatible_checksums` | anciens comportements que le handler et la postcondition courants peuvent reprendre sans perte ; vide par défaut |

Le journal des actions est géré par Rust avec SQLx. Les obligations déclenchées sont
enregistrées dans une seule transaction avant le DDL applicatif. Une obligation encore
ouverte reste prioritaire sur le delta courant. Rust décide de son admissibilité à partir
du checksum et des révisions enregistrées, et vérifie les prérequis de schéma avant
d’appeler la contribution Python. Une nouvelle déclaration ne modifie pas la criticité
enregistrée d’une révision.

Avant le handler, DbAdmin évalue la postcondition. Si elle est déjà vraie, l’action devient
`already_satisfied`. Sinon, le handler et la seconde vérification de postcondition s’exécutent dans
la même transaction : succès validé par commit, exception annulée par rollback. Un crash après le
commit mais avant l’écriture du statut d’une action Python est récupérable grâce à la
postcondition au prochain run.

Pour une action native, le module Rust enregistre sa clé, sa phase, son checksum,
ses prérequis, ses déclencheurs, son traitement et sa postcondition. Rust évalue
le delta et le journal avant de préparer ou relancer l’action. Pendant la transition,
le pont Python active les groupes compilés des modules, mais ne distribue pas
leurs actions. SQLx valide la modification métier et le reçu du journal dans une seule transaction. Une
erreur du traitement annule ses effets et laisse un reçu d’échec. Si l’écriture du reçu
échoue, les effets sont eux aussi annulés. Une postcondition encore fausse laisse
une obligation différée avec les progrès validés. Les révisions publiées restent
reconnues lors du portage.

Les actions Agent de civilités, d’appartenance aux équipes, d’identité de l’assistant
et de rattachement à un responsable utilisent ce chemin. Documents y transfère aussi
l’ancien format et les capacités de rôle, en conservant l’archive entre les phases.
Authorize y traite les deux anciennes séparations de privilèges. Une mise à niveau
directe peut appliquer les deux projections dans la même transaction, sans rétablir
les droits révoqués après un transfert déjà terminé.

Connection migre les anciens réglages booléens des fonctions et retire le réglage
historique d’approbation Mail avec des actions Rust. Le transfert conserve les refus
et l’archive des valeurs d’origine. Lorsque la conversion a déjà été validée mais
que l’archivage Mail doit reprendre, les choix plus récents restent inchangés.

Le bridge Mail restaure l’agent et l’autorisation des envois historiques avec deux
actions Rust. Services déchiffre les reçus par pages et ne transmet au bridge que
les identifiants nécessaires. Le rattachement exige le même agent et la même
connexion, préserve une décision plus récente et ne rouvre aucun envoi terminé.

Documents exécute en Rust le recalcul du partage hérité, puis celui des accès
effectifs. Le retrait du classement automatique des Objectifs utilise une action
Rust séparée et ne touche ni aux dossiers personnels ni à leurs affectations.
Process restaure les participants manquants à partir du graphe conservé au lancement,
sans consulter la définition courante. Une page invalide annule la réconciliation,
y compris les pages déjà traitées.

Rust retire les anciens workflows techniques d’avatar et d’actualisation de
catalogue. Le règlement des autorisations, la résolution des tâches encore
en attente et la suppression des anciens runs partagent une transaction.
Une fois la transaction validée, le scheduler retrouve les tâches prêtes au
prochain passage. Un reçu existant est conservé, et une issue incertaine
n’est pas tranchée sans nouvelle preuve.

Rust transfère également les anciennes analyses documentaires de Process
vers leur stockage LLM. Le transfert conserve les identifiants, les reçus
facturés et les résultats. Pour la suite du travail, il reprend l’autorité
de l’inférence épinglée au checkpoint si elle appartient au même Process,
ou celle de la première inférence persistée dans l’ordre de création.
Les autorisations d’inférences différentes ne sont jamais fusionnées.
Un checkpoint lié à un autre Process bloque le transfert sans écriture.
Le transfert et la résolution de l’attente de Task se valident ensemble.

Les actions compilées convertissent les objectifs historiques des Tâches et
les profils des Agents, y compris les lignes historisées. Une Tâche convertie
conserve sa source exacte. Une source invalide reste intacte et garde l’action
ouverte, tandis que les objectifs valides du lot peuvent avancer. Pour les
Agents, un profil non convertible annule tout le lot et empêche Atlas de
supprimer les anciens champs. Le rendu conserve les liens historiques
reconnus, les retraits sous tabulation et la limite de remplissage des tableaux,
sans changer la politique d’édition du HTML courant.

L’Agenda initialise ses quatre réglages de fonctions en Rust après la création
du Service intégré. Cette contribution ajoute les réglages absents et ne
réécrit pas les choix existants, y compris les refus et les demandes d’accord.

Le registre courant ne charge plus de jeu de données permanent Python. Rust
complète les descriptions vides des Services de bridge et remplace les anciennes
descriptions courtes fournies par le produit. L’API de création des Services
utilise le même catalogue. DbAdmin ne réécrit pas les descriptions personnalisées.

Rust transfère l’ancien registre de coûts LLM vers les appels physiques avant
sa suppression par Atlas. Une référence contradictoire empêche le transfert
et laisse aussi l’attribution à reprendre. Après correction, le même passage
préserve les traces existantes, reconstitue les coûts orphelins et impute les
appels d’après leur provenance, sans écraser d’attribution existante.

Rust exécute aussi l’amorçage LLM avant les jeux de données permanents lorsque
les trois tables LLM sont ajoutées ensemble. Le catalogue embarque neuf modèles
de référence, sans clé ni tarif. Une reprise complète le profil initial vide
mais ne remplace pas un profil personnalisé. Sur une ancienne base, seuls les
codes de profil absents sont générés, avant que la colonne soit rendue obligatoire.

Rust rétablit le mode OAuth d’un Service MCP distant lorsqu’une autorisation
MCP existe et qu’aucun mode explicite ne s’y oppose. L’action ne lit pas le
contenu des autorisations, ne contacte aucun serveur et n’utilise pas les
autorisations d’agenda comme indice. Le remplissage de la colonne des capacités
préserve la configuration, les protocoles déjà sélectionnés et les extensions.
Un réglage historique illisible suspend ce remplissage jusqu’à sa correction.

Rust adapte également les anciens Services Mail et Agenda lors de l’ajout
des colonnes de protocole. Les connexions, paramètres chiffrés, règles de
fonction et traces historiques restent attachés aux mêmes identifiants. Le
catalogue des paramètres est commun à l’API et à DbAdmin. Une reprise ne
remplace pas une configuration de protocole déjà enregistrée.

Rust réconcilie ensuite les définitions de connexion et complète uniquement
les réglages globaux absents. Les valeurs forcées, les paramètres chiffrés
encore référencés et les choix d’indexation historiques restent intacts.
Les limites d’indexation des bridges intégrés proviennent du même catalogue
que l’API. Une modification concurrente du même Service fait échouer la
réconciliation sans écraser la modification. Les lignes déjà à jour ne
sont pas réécrites au rejeu.

Rust rattache les politiques des anciens outils Galaris et Conversation à leurs
Services de destination. Les refus et les demandes d’approbation sont conservés.
Un conflit de droits ou une autorisation encore en cours annule le transfert.
L’historique terminé conserve sa décision et son reçu. Si une connexion doit
être créée pour un agent archivé, elle reste inactive.

Rust retire les anciens Services Audio, Image et Recherche sans rendre
accessibles d’autres outils de Multimédia ou du Navigateur. La présence
d’un réglage non transférable, d’une autorisation ouverte ou d’une clé
étrangère encore utilisée bloque la suppression, y compris si PostgreSQL
autoriserait une suppression en cascade. Les autorisations transférées
conservent leur décision et leur reçu. Les agents archivés restent inactifs.

Rust retire aussi les anciens Services Administration et Voix. Les
délégations de gestion sont rattachées à Services sans remplacer une
délégation différente ou la rendre active par erreur. Les réglages de
réponse automatique et les décisions déjà prises suivent leur connexion
de destination. Un conflit ou une autorisation ouverte annule le lot.
Le démarrage Rust autonome peut suivre toute la chaîne des fusions et
renommages des Services dans l’ordre de ses dépendances.

Avant qu’Atlas retire l’ancien type de mémoire, une action Rust nettoie
uniquement les champs machine des instantanés concernés. Les contenus
rédigés, les exemples des schémas, les nombres JSON exacts et les expériences
Lab d’autres mécanismes restent intacts. Un échec annule la normalisation et
laisse la source disponible pour la reprise.

Lorsqu’Atlas installe ou change une contrainte d’URL ou de référence de tâche
de Mémoire, Rust rattache les observations à l’URL canonique et archive les
anciennes références vers des tâches absentes. Une identité d’audit
contradictoire arrête la mise à niveau. Après l’ajout des colonnes de fichier,
Rust complète les métadonnées manquantes sans remplacer les valeurs déjà
enregistrées ni modifier le contenu éditorial.

Le transfert des anciens textes vers leurs lignes PostgreSQL est aussi
compilé. DbAdmin vérifie le SHA-256, l’encodage UTF-8 et l’absence de NUL avant
de publier les octets et leur copie d’audit dans une seule transaction. Les
fichiers sources ne sont jamais retirés par cette action. Si l’expansion
Atlas a déjà installé les colonnes, l’action peut reprendre sur ce schéma
à partir de son obligation journalisée.

L’archive historique du passage de Mémoire à Documents est constituée en
Rust avant l’expansion Atlas. Elle conserve les lignes, révisions et droits
d’origine, ainsi que les pointeurs des pièces jointes courantes et anciennes.
Une relance vérifie les empreintes et le manifeste sans réécrire l’archive.
Si elle a été perdue ou endommagée, DbAdmin refuse de la recréer à partir
de l’état courant.
Après expansion, le transfert Rust rattache les documents, leurs résumés,
leurs révisions, leurs URL et leurs accès aux identifiants d’origine. Un
changement de la source depuis l’archivage annule le transfert. Une fois la
migration validée, le rejeu ne rétablit pas les droits révoqués et ne
remplace pas les corrections apportées aux documents.
Après contraction, Rust retire les anciennes lignes uniquement après
vérification du transfert. Un travail d’automatisation non archivé ou dont
la copie ne correspond pas à l’original bloque le retrait.

Rust promeut aussi les anciens documents JSON en documents Data après
l’expansion. Il préserve leurs identifiants, les octets et les empreintes des
révisions, les pièces jointes, le partage et les autorisations applicatives.
Le transfert et son reçu sont atomiques. Une relance ne remplace pas un
document Data déjà promu.

Hermes transfère en Rust les anciens réglages Agent, y compris ceux des agents
archivés, avant le retrait des colonnes par Atlas. Il conserve les configurations
plus récentes et le choix d’utiliser ou non les modèles Galaris. La réconciliation
chiffre les anciennes valeurs d’environnement lisibles sans modifier un jeton
déjà chiffré. Une erreur de transfert laisse les colonnes d’origine en place.
Les liaisons de session sont aussi réparées en Rust. Un salon historique ne
devient propre à une connexion que si les tâches ou le journal Messenger
désignent une connexion unique pour le même agent et la même plateforme.
Les routes ambiguës restent inchangées. Un alias ne remplace pas un pointeur
canonique, et les identifiants de transcript partagés ou dérivés du salon
sont remplacés par des valeurs opaques.

Le dataset Rust des rubriques de privilèges initialise chaque rubrique dans la même
transaction que ses affectations et son reçu. Une rubrique renommée ou supprimée, ou
une affectation modifiée après ce reçu, n’est pas reproduite au rejeu.

Le dataset des privilèges lit le catalogue [embarqué dans Rust](../../../back/core/authorize/privileges.catalog).
Il gère les codes et leurs clés de traduction, pas le classement choisi par les administrateurs.
Retirer un code retire aussi ses attributions obsolètes, sans supprimer les rôles ou rubriques.
`APP_ENV=dev make privileges-prepare` régénère séparément les fichiers d’accès à partir du
même catalogue source, sans session PostgreSQL.

Le handler doit donc :

- être idempotent ;
- traiter un volume borné ou employer une stratégie de reprise explicite ;
- ne jamais dépendre du statut journalisé comme source métier ;
- ne pas écrire de secret dans les logs ou erreurs ;
- laisser la postcondition vérifier l’état réel, pas seulement le passage du code ;
- utiliser uniquement la surface publique `core.dbadmin`, jamais `core.dbadmin._internal`.

Une action appartient à une seule phase. Pour encadrer Atlas, enregistrer deux actions distinctes
avec des clés et postconditions propres.

Lorsqu'un transfert initialise un état ensuite éditable (texte, appartenance ou droit),
sa postcondition doit distinguer la preuve du transfert de la valeur métier courante.
Une copie vérifiée et son marqueur sont validés atomiquement ; une reprise ne doit ni
annuler une édition ni rétablir un droit révoqué. Pour reprendre un import d'un binaire
publié sans marqueurs par ligne, `action_previously_completed(key)` expose
la réussite historique conservée dans le journal, y compris après remise en attente.
Cette information ne prouve pas à elle seule la validité des données courantes et ne
remplace pas la vérification du transfert. Le retrait de `agents.group_id` illustre
cette transition vers une archive par ligne.

## Sauvegarde provisoire et réinjection

Une transformation complexe peut nécessiter de préserver l’ancienne représentation avant de
construire la nouvelle :

```text
BEFORE_EXPAND
  ancienne structure
        ↓ copie idempotente
  galaris_migration.widget_backup

première application Atlas
        ↓
AFTER_EXPAND
  lecture du backup
        ↓ transformation
  écriture dans le nouveau modèle public

dernier passage Atlas
        ↓
AFTER_CONTRACT
  validation finale ou nettoyage explicite
```

Deux sessions différentes exécutent les actions avant et après Atlas. Une table PostgreSQL `TEMP`
ne peut donc pas transporter les données entre phases. Une table provisoire non déclarée dans
`public` serait par ailleurs supprimée par Atlas.

Pour une sauvegarde durable entre phases :

- utiliser un schéma hors cible comme `galaris_migration` ;
- créer la table et copier les données de manière idempotente ;
- ne pas l’ajouter aux métadonnées SQLAlchemy `Base`, qui n’acceptent que `public` ;
- définir une clé permettant de reprendre sans doublons ;
- vérifier la complétude et l’intégrité dans la postcondition ;
- décider explicitement si la sauvegarde est conservée pour audit ou supprimée après validation.

Les deux actions peuvent partager un prédicat fondé sur le delta initial :

```python
def _moves_legacy_payload(transitions: SchemaTransitionSet) -> bool:
    return (
        "records.payload" in transitions.removed_columns
        and "records.document_id" in transitions.added_columns
    )
```

### Barrières effectives et limites

Une exception d’action `required=True` en `BEFORE_EXPAND` arrête le pipeline avant Atlas.
Une postcondition encore fausse produit un état différé : l’expansion peut créer
les nouveaux objets, mais les tables et colonnes sources restent présentes. Après expansion
ou datasets, une erreur indispensable interdit la contraction ; un écart non fatal conserve
les sources pour la reprise, sans autoriser le démarrage. `AFTER_CONTRACT` attend la convergence.

Ces protections et la reprise sont testées sur PostgreSQL. Elles ne constituent pas une
transaction globale : une expansion déjà réussie reste appliquée si une phase ultérieure échoue.
Un changement de type peut lui aussi perdre des données ; la protection des suppressions de
tables/colonnes ne suffit pas à le rendre sûr. Pour ces transformations, conserver l’ancienne
représentation, sauvegarder et backfiller avant son retrait lors d’une livraison ultérieure.

## Datasets, reconcilers ou actions ?

| Besoin | Contrat |
|---|---|
| jeu de lignes permanent décrit par clé naturelle | `DbAdminDataset` |
| jeu de lignes permanent fourni et appliqué par un module Rust | `DbAdminNativeDataset` |
| projection dérivée entièrement reconstruisible | `DbAdminReconciler` |
| projection dérivée exécutée directement par un module Rust | référence de réconciliation compilée |
| transformation conditionnée par un changement de schéma | `DbAdminAction` |
| changement de table, colonne, index ou contrainte | catalogue SQL embarqué dans Rust, appliqué par Atlas |

Rust calcule un graphe commun pour les contributions natives et Python. Les datasets sont
ordonnés par `depends_on`. Les reconcilers s’exécutent ensuite et peuvent dépendre de datasets
ou d’autres reconcilers. Les clés manquantes, doublons et cycles bloquent la synchronisation
avant l’expansion. Pour une contribution native, la clé, la criticité et les dépendances
viennent du binaire. Le registre transitoire Python active le groupe concerné et peut
rafraîchir un cache Python après le reçu d’un dataset, sans rejouer son effet en base.
Les actions n’ont pas de graphe de dépendance : leur
ordre principal est leur phase, puis leur clé triée dans le registre. Si deux transformations
doivent être atomiquement ordonnées dans une même phase, les réunir dans un handler cohérent au
lieu de dépendre artificiellement du tri lexical.

Rust fusionne les datasets statiques de `public` qui n’ont ni fournisseur ni callback
Python. PostgreSQL définit les colonnes et le type des clés. Les clés ambiguës sont
refusées avant l’écriture, les valeurs absentes laissent agir les défauts de la base,
et les lignes convergées ne sont pas réécrites. Chaque fusion forme une transaction,
y compris la restauration ou le retrait demandé. Le rôle administrateur et ses
attributions résolvent aussi leurs lignes en Rust, dans cette même transaction.
Les autres fournisseurs, fusions personnalisées et callbacks Python conservent leur
transaction partagée jusqu’à leur portage. La réconciliation des délais des autorisations
de service est exécutée en Rust. Elle conserve atomiquement les autorisations encore ouvertes,
les choix Chat et les droits de tâche admissibles, sans rouvrir les autorisations closes.

Le Stockage enregistre deux reconcilers Rust dans le même catalogue. Le contrôle
obligatoire du volume compare son marqueur à l’identité en base. La reprise des
purges traite uniquement des fichiers retirés et validés, par pages de 500 lignes.
Chaque page validée signale sa progression. Les refus par fichier sont consignés
à mesure que la purge avance. Un fichier encore référencé ou dont l’intégrité
n’est pas vérifiée conserve ses octets et ses dérivés.

Le catalogue Rust répare le titre des documents de suivi rattachés à un objectif
non archivé, sans modifier leur contenu, leur classement, leurs révisions ni
leurs droits. La rétention des projections mémoire s’exécute après cette
réconciliation dans le démarrage autonome.

Deux réconciliations Mémoire sont aussi compilées. La première reconstruit le
texte de recherche et son empreinte sans toucher aux corps ni aux révisions.
Elle ignore les références documentaires qui ne possèdent pas de contenu.
La seconde retire uniquement l’ancien descripteur généré des fiches de
fichiers. Les notes, les URL et la révision source restent disponibles, y
compris si les octets historiques sont encore sur disque. Un marqueur
transactionnel empêche une relance de retirer une note qui a la même
structure JSON que le descripteur. Ces deux contributions restent ordonnées
après les projections Mémoire dont elles dépendent.

### Données initiales laissées à l’administrateur

Le reconciler Rust `app.agent.initial_galaris` propose une seule fois l'agent **Galaris**,
rattaché au premier administrateur actif, avec son avatar dédié fourni dans le backend,
le harnais interne et le profil courant par défaut. À sa création, l'assistant reçoit
les connexions intégrées provisionnées par le catalogue avec leurs fonctions activées,
ainsi que Sujets. Services, Agent et Compétences reçoivent la portée `all`. Chat reçoit
la portée inter-agents `all` et active la réponse automatique. Agenda, Contact, Documents,
Objectifs, Processus et Tâches gardent leur portée personnelle. Les compétences
`galaris-lab`, `galaris-knowledge` et `galaris-plugin-development` sont autorisées
individuellement et restent désactivées globalement par défaut.

DbAdmin propose l’agent après le transfert des anciens Services. Ses permissions initiales
s’appliquent au catalogue consolidé. Si un Service à transférer est encore présent, la
proposition attend la prochaine synchronisation. La création de l’agent, le
marqueur d’installation, les connexions, les compétences et l’accès aux
documents partagés globalement sont validés dans une seule transaction. Une
erreur annule la proposition entière et la synchronisation suivante peut la reprendre.

Le renommage des services intégrés conserve leurs identifiants et les références depuis les
connexions. DbAdmin transfère les réglages de fonction et l'historique des autorisations avec
les outils déplacés, notamment lors des fusions vers Chat, Galaris, Multimédia et Navigateur
et des transferts vers Documents, Tâches et Processus. Deux réglages différents sur le même outil
font échouer la transaction de transfert en conservant les deux valeurs.
S'il n'y a pas encore d'administrateur, la première inscription déclenche la
même proposition. Le processus HTTP autonome utilise la même transaction Rust que DbAdmin.
Le paramètre global interne `galaris.agent_id` conserve l'identifiant de cet agent après
renommage et suppression : les synchronisations suivantes ne recréent pas cet agent et
ne rétablissent ni ses réglages ni les droits révoqués. Ce comportement s'applique
aussi aux installations existantes. Voir la [décision 0135](../../../project/decisions/0135-default-galaris-agent.md).

Les datasets `app.skill.galaris_category` et `app.skill.galaris_category_assignments`
créent la catégorie **Galaris** et y classent les compétences système Galaris sans catégorie.
L’affectation utilise `update_only_null=True` : un classement personnalisé est conservé.
Les autorisations globales et individuelles sont conservées ; les règles d’une catégorie
Galaris déjà configurée s’appliquent aux compétences qui la rejoignent.

`app.skill.assignments` ajoute l’autorisation initiale de `galaris-plugin-development` à
l’assistant enregistré quand l’affectation est absente. Une synchronisation conserve
l’état d’une affectation existante, y compris une désactivation.

Les civilités des agents (`titles`) sont initialisées avec les clés i18n
`agent_titles.mr` (`M`) et `agent_titles.ms` (`F`) dans le champ `label` existant,
par l’action `app.agent.initial_titles`, en phase `AFTER_EXPAND`, uniquement lorsque la table
vient d’être créée. Ce n’est pas un dataset permanent : `update_columns=()` préserverait les
valeurs, mais recréerait des lignes supprimées ou renommées lors d’une synchronisation suivante.
Les démarrages et mises à jour ultérieurs ne modifient donc plus ce référentiel, même s’il est
entièrement vidé. Une base possédant déjà la table n’est pas peuplée rétroactivement.
Les identifiants sont attribués par PostgreSQL ; aucun identifiant de civilité n’est imposé.
L’interface affiche **Mr/Ms**, **Monsieur/Madame** ou **先生/女士** selon la langue.
Enregistrer sans modifier le libellé préserve la clé ; le renommer la remplace par le texte
personnalisé, affiché tel quel dans toutes les langues. La traduction appartient exclusivement
au frontend ; le backend conserve et expose les valeurs brutes.

## Journal, reprise et changement de branche

DbAdmin conserve :

- un résumé de chaque run dans `dbadmin_runs` ;
- jusqu’à cent problèmes bornés dans `dbadmin_issues` ;
- le dernier état de chaque action dans `dbadmin_actions`.

Rust enregistre le bilan du run et ses problèmes dans la même transaction PostgreSQL.
Le résumé comptabilise tous les problèmes, et les cent premiers sont conservés avec
leurs messages bornés. `status --latest` lit en SQLx le run dont l’heure de début est la
plus récente, avec le même format pour les bilans historiques. Un échec du journal
est signalé avec son étape et le verdict de synchronisation reste celui du run.

Les statuts d’action sont `running`, `deferred`, `failed`, `applied` et `already_satisfied`.
Les actions applicables sont d'abord journalisées `deferred` avant Atlas, même si leur
phase est ultérieure. Un arrêt entre l'expansion validée et le premier handler ne peut
donc pas faire disparaître leur obligation avec le delta initial.
Lorsqu’une action est `running`, `deferred` ou `failed` :

- son code doit rester enregistré ;
- un changement de checksum exige de déclarer l’ancien dans `compatible_checksums` ;
- sa postcondition doit permettre une reprise idempotente.
- elle reste applicable aux synchronisations suivantes même lorsque le delta de schéma initial a
  disparu ; le journal durable porte alors l’obligation jusqu’à validation de la postcondition.

La disparition ou la modification incompatible d’une action indispensable arrête la synchronisation.
Pour une action facultative, DbAdmin signale un écart non bloquant, conserve le journal ancien et
les sources, et permet l’expansion sans exécuter le handler incompatible. Une succession déclarée
compatible réévalue la postcondition ; si elle est déjà vraie, aucun handler n’est exécuté.
`dbadmin_action_revisions` conserve la criticité des comportements admis. Pour un ancien journal
sans cette information, la déclaration présente fait foi ; une action disparue de criticité
inconnue reste bloquante. La compatibilité est une garantie développeur sur les données partielles,
pas une manière de sauter une transformation destructive. Une action
terminée n’est pas une révision globale interdisant toute réexécution future : le delta courant et
la postcondition restent les autorités. C’est ce qui permet le travail sur plusieurs branches.

Le processus Rust conserve le verrou consultatif sur une même session SQLx jusqu’à la fin des
phases de synchronisation. La clé PostgreSQL reste compatible avec les anciennes images.
Si le parent s’arrête, la fermeture du canal entraîne la libération de la session. Si la session
ou le processus Rust est perdu pendant une mise à jour, DbAdmin interrompt la phase active et ne
reprend pas les phases suivantes sous un nouveau verrou. Il ne valide pas non plus une mise à jour
dont la libération du verrou n’a pas été confirmée.

Chaque action, dataset et reconciler conserve sa propre transaction. L’interruption d’une phase
n’annule pas les phases déjà committées, et le verrou ne crée pas de transaction globale avec Atlas.

Le candidat Rust autonome propose `dbadmin-upgrade-preflight` pour examiner une base
sans Python. Sous le même verrou, il compare le schéma à la cible embarquée, vérifie
les transitions ENUM et signale les actions inachevées, même si le journal ancien
n’a pas de table de révisions. Il ne valide ni le schéma temporaire ni une modification
du journal, et ne restitue pas les anciens messages d’erreur. Un résultat
`preflight_only` couvre les catalogues compilés et ne vaut pas autorisation de mise à jour.
Tant que le catalogue de la version est incomplet, le plan `standalone_bootstrap`
exclut les réconciliations Rust déclarées mixtes parce qu'elles suivent encore un
prérequis historique. Le plan hybride conserve ces dépendances. Une contribution
autonome qui dépend d'une réconciliation exclue fait échouer le plan autonome.
Une fois tous les propriétaires et dépendances compilés, le démarrage et le
précontrôle utilisent le graphe complet, y compris les anciennes contributions
mixtes.
Le champ `release_obligations` compare tous les effets connus de la version au
catalogue utilisé par le point d'entrée natif. Il distingue les actions et
contributions non portées des dépendances incomplètes. Les déclarations et
actions déclenchées du précontrôle restent celles du catalogue de compatibilité
lorsqu'elles servent à préparer une expansion hybride. Cela évite de planifier
deux propriétaires pour la même action. Le rapport ne valide ni une préparation
fournie par l'appelant, ni un verdict de mise à jour.
`dbadmin-prepare-native-upgrade` construit la préparation version 2 directement
depuis les catalogues Rust et les empreintes observées sous verrou. Elle refuse
les obligations manquantes avant l'accès à PostgreSQL et les reçus incompatibles
avant de produire la preuve. Elle n'exécute ni expansion ni contraction.
La commande de qualification `dbadmin-stage-compiled-upgrade` journalise en une
transaction les actions compilées déclenchées. Un reçu inachevé et incompatible
bloque cette écriture. La commande ne lance ni Atlas ni les actions et n'émet
aucun verdict de convergence. Le démarrage autonome refuse un journal inachevé,
même si le schéma est déjà à jour.
Sur un schéma existant dont Atlas confirme la conformité, le candidat
`dbadmin-resume-compiled-actions` reprend les actions `after_expand` explicitement
déclarées indépendantes des sources historiques retirées. Il contrôle tous les reçus
en attente avant le premier effet. L'initialisation des civilités est admise.
Une action qui dépend d'une ancienne colonne ne l'est pas, même si sa table cible existe.
Cette reprise ne crée pas de schéma, ne lance pas les datasets et ne déclare pas de convergence.

L'expansion seule se qualifie avec deux exécutables de la même version. Le runtime
hybride émet les déclarations historiques et leurs déclenchements avec
`python -m core.dbadmin prepare-expansion`. Cette lecture ne contient pas les
identifiants de connexion. Le binaire Rust reçoit cette preuve dans `preparation`
et les paramètres PostgreSQL et délais DbAdmin dans `connection`, sur son entrée
standard avec `dbadmin-expand-prepared-upgrade`, dans un objet JSON sur une seule ligne.
Il refuse une preuve périmée d'après les empreintes des schémas source et cible
et le catalogue d'actions compilées. Une action historique `before_expand`
applicable ou un reçu incompatible interdit l'expansion. Les autres obligations
sont journalisées avant les actions compilées préalables et le passage Atlas.
Les échecs de cette phase produisent un diagnostic sous `/data/update-diagnostics`.
Le résultat `expanded_only` ne lance ni les actions ultérieures, ni les datasets,
ni la contraction. Il ne rend pas le serveur prêt et ne remplace pas
`make update`.

Avec `run_compiled_after_expand: true`, ce même candidat vérifie avant la
première écriture qu'aucune action `after_expand` nécessaire ne dépend encore
du runtime historique. Après la vérification Atlas, il enregistre l'empreinte
de l'expansion effective et les actions admises dans un run `staged`. Il exécute
ensuite ces actions Rust. Pour reprendre après un échec d'action, soumettre
la même préparation. Une preuve remplacée par un run ultérieur, un schéma
modifié ou un reçu d'action perdu bloque la reprise. Un reçu terminal n'est
pas rejoué, même si les données ont changé depuis le succès. Ce passage ne
lance aucun dataset par défaut et ne contracte pas le schéma.

Le mode de qualification `run_compiled_data: true` exige aussi
`run_compiled_after_expand: true` et la preuve de version 2 produite par
`python -m core.dbadmin prepare-expansion --include-data`. Elle contient le
graphe effectif des datasets et reconcilers, sans leurs secrets. Une
contribution Python restante, un catalogue différent ou un graphe incomplet
bloque ce mode avant toute écriture. Si toutes les contributions sont compilées,
Rust les exécute après les actions `after_expand`, dans l'ordre de leurs
dépendances et sous le même verrou. Un échec laisse la phase reprenable avec la
même preuve et les mêmes règles idempotentes, sans rejouer les actions terminées.
Le reçu de données évite de relancer le graphe après sa réussite. Le résultat
`expanded_with_compiled_data` reste `staged`, sans actions `after_dataset`,
sans contraction et sans autorisation de démarrer le serveur.

L'option `run_compiled_after_dataset: true` prolonge ce mode. Avant toute
écriture, elle vérifie que les actions `after_dataset` sélectionnées sont
compilées. L'ensemble admis est conservé dans le reçu d'expansion d'origine et
seules les actions encore ouvertes sont exécutées après la preuve durable des
datasets. Un reçu ancien sans cet ensemble ne peut pas être promu à cette
phase. Le résultat `expanded_with_compiled_after_dataset` reste `staged`.

`run_compiled_contraction: true` demande la mise à niveau complète. L’option
nécessite toutes les phases précédentes et un catalogue de version entièrement
compilé. Elle refuse les déclarations historiques et doit être choisie avant
l’expansion. DbAdmin enregistre la préparation sans identifiants de connexion
et scelle les actions à partir du delta initial. Chaque action préalable et
le lot ENUM publient leur empreinte de reprise dans la transaction de leurs
effets. Pour l’expansion, Atlas fournit le plan structuré de préservation.
Rust applique ses instructions et enregistre le reçu dans une seule transaction
PostgreSQL. Un second plan Atlas doit être vide avant les actions suivantes.

DbAdmin vérifie ensuite les reçus précédents et les colonnes obligatoires,
puis persiste l’intention avant le passage Atlas complet. Après contraction, seules les
actions `after_contract` encore ouvertes sont exécutées. Le journal enregistre
`converged` après un dernier plan Atlas sans différence.

Après une interruption, `dbadmin-resume-native-upgrade` reçoit le même objet
de connexion que le précontrôle, sans préparation ni options de phase. Sous
verrou, il retrouve le plan d’origine et vérifie son empreinte dans le journal.
Un plan recalculé ne peut remplacer une mise à niveau native ouverte. La reprise
repart du dernier point validé, sans relancer les données déjà validées.
Si Atlas a déjà contracté, une intention persistée et la conformité à
la cible sont nécessaires pour reprendre. Un état intermédiaire non reconnu,
un reçu manquant ou une nouvelle obligation empêchent le succès. Le rejeu d’un
reçu final intact vérifie la cible sans réécrire les données ni ce reçu.

`dbadmin-synchronize-native --environment` réunit ces parcours sous le même
verrou. La commande lit les paramètres de déploiement sans passer les secrets
sur la ligne de commande. Sans `--environment`, elle reçoit l’objet de
connexion du précontrôle sur son entrée standard. Elle reprend d’abord tout
plan natif ouvert, puis distingue une installation vierge, un schéma historique
et un schéma déjà conforme. Sur un schéma conforme, elle exécute encore les
datasets et réconciliations, sans ouvrir de migration ni réécrire une action
déjà satisfaite avec le même checksum. Une installation garde son reçu
jusqu’au dernier contrôle d’Atlas. Le catalogue complet est exigé avant toute
connexion. La synchronisation de développement et le démarrage du
backend lors d’une mise à jour appellent tous deux
`galaris-runtime dbadmin-synchronize`. Un propriétaire ou une dépendance
manquante bloque la commande avant toute connexion. Une erreur de
synchronisation ne relance jamais l’opération avec le pilote historique.

`app.skill.personal_learning` vérifie les archives en Rust avant toute publication.
Il transfère par lots les compétences, leur propriétaire, l’état de suspension et les
preuves. Il ne remplace jamais un fichier existant. Une archive renommée déjà publiée
peut être réutilisée si son corps et ses métadonnées correspondent, y compris si un
ensemble YAML a été sérialisé dans un ordre différent. Un conflit laisse les sources
historiques disponibles pour la reprise.

Le rejeu Rust des contacts Mail retrouve la même identité privée pour une adresse
historique avec nom affiché, une adresse Unicode et sa forme IDNA ASCII. Il ne consulte
pas le DNS. Il compare cette identité aux comptes locaux et hérités du Service
avant de produire un contact humain. Il conserve l’écriture d’origine dans le
journal. Pour une projection existante, le rejeu conserve le nom choisi manuellement
ainsi que les téléphones et les adresses postales utilisés dans la recherche.
Les anciens libellés de contacts stockés comme valeurs JSON gardent leur rendu
historique. Seuls les champs de métadonnées appartenant à la projection sont
réécrits. PostgreSQL conserve la précision des autres valeurs, y compris dans
les révisions et la provenance.

`app.memory.editorial_html` conserve le reçu historique de conversion. Rust
lit la source native et conserve sa révision avant de publier le HTML.
Lorsqu’une fiche Memory référence un Document, la révision est écrite
dans Document, sans recopier son contenu ni modifier ses droits de partage.
Les fragments non convertibles restent intacts et le reçu reste à reprendre.

`make tests-dbadmin-native` qualifie le coordinateur et le recalcul d’index
sémantique de Memory avec l’Atlas empaqueté et PostgreSQL 17 jetable, sans
interpréteur Python ni accès réseau externe. Le recalcul publie les
empreintes et les travaux manquants par lots dans PostgreSQL. Il ne lit pas
les identifiants du fournisseur et n’effectue aucune inférence. Le test exige
un catalogue complet, l’installe avec la commande empaquetée et rejoue
le démarrage sans Python. Le scénario éditorial ajoute un
échec de publication injecté, une reprise et un rejeu sans réécriture.
Le scénario Process vérifie aussi le transfert d’une définition et de son
historique encore stockés sur disque. Un écart avec l’empreinte enregistrée
annule le transfert. Le test vérifie les révisions, les droits et les fichiers
d’origine après reprise. Cette vérification ne couvre pas encore tous les
graphes BPMN que le compilateur historique accepte.

## Verdicts

| Verdict | Signification |
|---|---|
| `converged` | aucune anomalie et aucune colonne obligatoire en attente |
| `staged` | aucune anomalie, mais une colonne reste nullable faute de backfill complet |
| `degraded` | au moins une anomalie non fatale |
| `fatal` | au moins une anomalie fatale ; la commande retourne un code non nul |

Le verdict décrit le résultat final du run. Un verdict fatal après expansion n’annule pas les
modifications intermédiaires déjà réussies ; voir les barrières et limites ci-dessus.

Seul `converged` retourne zéro. `staged`, `degraded` et `fatal` bloquent tous Uvicorn et
font échouer la mise à jour. Atlas vérifie l'expansion avant les actions suivantes, puis
compare à nouveau le schéma réel à la cible canonique après `AFTER_CONTRACT`, sans filtres
de préservation. Un delta restant interdit le succès.

Une action déclare les tables et colonnes indispensables à son handler **et** sa postcondition
dans `requires_schema`, par exemple `frozenset({"documents.summary_generated"})`. DbAdmin
contrôle leur présence avant toute invocation. Une archive historique doit rester indépendante
des colonnes de destination : celles-ci ne sont utilisées qu'après expansion. Les tests
d'upgrade doivent créer leurs données avec le véritable ancien binaire ; une reconstruction
partielle conservant des colonnes récentes peut masquer un mauvais placement de phase.

La cible actuelle décrit les tables applicatives, leurs colonnes, contraintes et index. Les
fonctions, triggers et autres objets SQL utilisateur non représentés provoquent un refus
explicite ; ils ne sont jamais ignorés dans une affirmation de convergence complète. Les
objets appartenant aux extensions sont distingués des objets applicatifs. La gestion
déclarative des fonctions et triggers exige une décision d'outillage distincte.

## Tests et validation

Une évolution doit au minimum tester :

- le prédicat sur un `SchemaTransitionSet` applicable et non applicable ;
- l’idempotence du handler ;
- la postcondition avant et après transformation ;
- le rollback en cas d’exception ;
- le scénario PostgreSQL réel pour toute expansion/contraction sensible ;
- la conservation des données lors d’un aller-retour pertinent entre états de schéma.

Exécuter ensuite :

```bash
make tests ARGS='core/dbadmin/tests app/<module>/tests/test_dbadmin.py'
make typecheck
make architecture-check
git diff --check
```

Les tests backend passent toujours par `make tests` et sa base PostgreSQL éphémère. Ne jamais
lancer `pytest` dans le conteneur de développement.

## Références dans le code

- [contrats publics](../../../back/core/dbadmin/contracts.py) ;
- [registre des actions et reconcilers](../../../back/core/dbadmin/registry.py) ;
- [calcul du delta](../../../back/core/dbadmin/schema_plan.rs) ;
- [orchestrateur Rust](../../../back/core/dbadmin/orchestration.rs) ;
- [adaptateur des étapes Python](../../../back/core/dbadmin/orchestrator.py) ;
- [exécution et suivi des actions](../../../back/core/dbadmin/actions.py) ;
- [transaction des actions et reçus Rust](../../../back/core/dbadmin/native_action.rs) ;
- [datasets](../../../back/core/dbadmin/dataset.py) ;
- [matérialisation de la cible SQL](../../../back/core/dbadmin/atlas_target.rs) ;
- [cycle complet d’un passage Atlas](../../../back/core/dbadmin/atlas_sync.rs) ;
- [tests PostgreSQL](../../../back/core/dbadmin/tests/test_postgresql_transitions.py).

## Définitions observées

`SchemaTransitionSet.definitions` décrit les différences observées de types de colonnes,
défauts serveur, index et clés étrangères, avec définition avant/après. Ces preuves sont
informatives : la comparaison textuelle peut signaler une différence de représentation SQL,
et ne garantit pas l'équivalence sémantique de deux expressions SQL. Elle ne donne aucune autorisation
supplémentaire de conversion ou de suppression ; Atlas et les barrières de préservation restent
responsables de l'application. Les checkpoints JSON multimédia utilisent séparément un schéma
versionné ; une version future non comprise échoue sur le run concerné, pas au démarrage global.
