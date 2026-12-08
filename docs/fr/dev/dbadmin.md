<p align="right"><strong>Français</strong> · <a href="../../en/dev/dbadmin.md">English</a></p>

# `core.dbadmin` — évolutions de la base de données

Ce document décrit le contrat développeur de `core.dbadmin`, l’unique chemin Galaris pour faire
évoluer le schéma PostgreSQL `public` et les données permanentes. Les
[contrats et tests](../../../back/core/dbadmin/) restent l’autorité si ce document diverge du code.

## Principes

- Les modèles SQLAlchemy actifs décrivent entièrement la cible du schéma `public`.
- DbAdmin utilise Atlas comme détail privé pour faire converger la base vers cette cible.
- DbAdmin prépare `vector` et `pg_trgm` avant les index déclarés : les trigrammes accélèrent
  les recherches littérales Memory sans changer les droits ni les résultats.
- Galaris n’utilise ni Alembic, ni migrations numérotées, ni historique linéaire de versions.
- Chaque synchronisation compare la base présente à la cible de la branche courante.
- Les transformations particulières sont des actions idempotentes déclenchées par le delta
  courant, pas par un numéro de révision déjà appliqué.
- Les datasets et reconcilers font converger les données après le schéma ; ils ne doivent pas être
  dupliqués dans le lifespan FastAPI.

Cette architecture est volontairement **a-versionnée**. Passer d’une branche à une autre produit
un nouveau delta entre la base locale et les modèles de cette branche, sans imposer une chaîne
globale `v1 → v2 → v3`.

## Commandes et environnements

Après une modification de modèle ou de données permanentes en développement :

```bash
make sync-db
```

Cette cible est réservée à `APP_ENV=dev` et appelle `python -m core.dbadmin synchronize` dans le
conteneur backend. En production, ne pas l’appeler séparément : `make update` redémarre le backend,
dont l’entrypoint exécute DbAdmin avant Uvicorn.

Les commandes internes utiles sont :

```bash
python -m core.dbadmin synchronize --dry-run
python -m core.dbadmin status --latest
```

Elles doivent également être exécutées dans le conteneur. Le dry-run affiche le plan Atlas, mais
n’exécute ni actions, ni datasets, ni reconcilers et ne persiste pas de run.

## Ce que DbAdmin compare

DbAdmin inspecte les tables, colonnes, nullabilités et ENUM du schéma PostgreSQL `public`, puis les
compare aux métadonnées SQLAlchemy. Le `SchemaTransitionSet` résultant expose :

| Signal | Contenu |
|---|---|
| `added_tables` | tables présentes dans la cible mais absentes de la base |
| `removed_tables` | tables présentes dans la base mais absentes de la cible |
| `added_columns` | clés `table.colonne` ajoutées à une table existante |
| `removed_columns` | clés `table.colonne` retirées d’une table existante |
| `required_columns` | colonnes nouvelles ou existantes qui doivent devenir `NOT NULL` |
| `enums` | ENUM dont les valeurs ou leur ordre diffèrent |
| `definitions` | définitions avant/après des types, défauts, index et clés étrangères |

Les helpers `table_added()` et `column_added()` couvrent les deux cas les plus fréquents. Les
autres ensembles sont directement consultables par un prédicat d’action.

Les définitions d'index comprennent aussi méthode d'accès, expressions, tri observé,
colonnes incluses, classes d'opérateurs, options de stockage et `NULLS NOT DISTINCT`.
Ces différences sont des observations, pas une preuve de conversion sans perte.
Les contraintes CHECK, exclusions et autres constructions non représentées dans ce contrat
restent dans le plan Atlas ; aucune nouvelle transformation automatique ne repose sur elles.

## Cycle d’une synchronisation

Une synchronisation non sèche suit cet ordre :

1. charger les contributions `<module>.dbadmin` des modules actifs ;
2. attendre PostgreSQL et acquérir un verrou consultatif global ;
3. inspecter `public`, calculer le delta vers la cible canonique et vérifier les changements d’ENUM ;
4. créer si nécessaire les tables de journal DbAdmin ;
5. vérifier les actions inachevées et les successions explicitement compatibles, puis
   journaliser toutes les obligations du delta avant tout DDL ;
6. exécuter les actions `BEFORE_EXPAND` ;
7. préparer les changements d’ENUM ;
8. appliquer avec Atlas une cible où les nouvelles colonnes obligatoires sont temporairement
   nullables ;
9. exécuter les actions `AFTER_EXPAND` ;
10. faire converger les datasets, puis les reconcilers ;
11. exécuter les actions `AFTER_DATASET` ;
12. rendre `NOT NULL` les colonnes dont le backfill est complet et réappliquer la cible Atlas ;
13. exécuter les actions `AFTER_CONTRACT` ;
14. libérer le verrou, calculer le verdict et persister un résumé borné.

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

1. modifier le modèle SQLAlchemy sous `back/core`, `back/app` ou `back/bridge` ;
2. vérifier que le module est actif dans `back/modules.py` et que son modèle est importé ;
3. ajouter une action seulement si les données existantes exigent une transformation particulière ;
4. lancer `make sync-db` ;
5. inspecter le résultat et tester le contrat modifié.

Ne jamais :

- lancer Atlas directement ;
- créer une migration Alembic ;
- exécuter du DDL `public` dans le démarrage FastAPI ;
- définir une table applicative hors `public` dans les métadonnées `Base` ;
- conserver dans `public` une table technique absente de la cible SQLAlchemy.

### Nouvelle colonne obligatoire

Une nouvelle colonne `NOT NULL` sans défaut serveur est d’abord créée nullable. Une action
`AFTER_EXPAND` remplit les lignes existantes. DbAdmin ne resserre la colonne que lorsqu’aucune
valeur `NULL` ne subsiste.

Un backfill incomplet conserve la colonne nullable pour permettre la reprise, mais le verdict
`STAGED` retourne un code non nul et interdit le démarrage. Le backfill doit être réalisé par
l'action DbAdmin avant le service. Une contraction en échec est fatale. Aucun schéma incomplet
ne constitue une mise à jour réussie.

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

Ajouter une valeur d’ENUM est automatique. Retirer, renommer ou réordonner des valeurs exige un
`DbAdminEnumMapping` total pour chaque ancienne valeur qui ne reste pas valide. DbAdmin prépare la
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
détectés dans les modèles ; un ajout de valeur reste possible, un remplacement est refusé.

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

Le lot d'enums est protégé par un savepoint : une erreur ou annulation annule aussi les enums déjà
convertis dans ce lot. Les tables sont verrouillées dans un ordre stable et les contrôles sont
refaits après acquisition ; les limites existantes `DB_LOCK_TIMEOUT_MS` et
`DB_STATEMENT_TIMEOUT_MS` s'appliquent. Un état différent de l'état inspecté est refusé, un état
déjà égal à la cible est ignoré au rejeu. Une valeur imprévue n'est jamais remplacée implicitement
par `NULL`. Aucun type temporaire n'est validé si la conversion échoue.

Cette garantie porte sur le lot d'enums, pas sur toute la mise à jour : les actions précédemment
validées et les phases Atlas ont leurs transactions propres. Une modification concurrente par un
administrateur, un verrou apparu après le contrôle préalable, ou un échec Atlas ultérieur reste
possible. Les transformations destructives doivent conserver la stratégie de préparation et de
reprise décrite plus bas. Le retrait complet d'un type absent des modèles reste géré par Atlas.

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

Avant le handler, DbAdmin évalue la postcondition. Si elle est déjà vraie, l’action devient
`already_satisfied`. Sinon, le handler et la seconde vérification de postcondition s’exécutent dans
la même transaction : succès validé par commit, exception annulée par rollback. Un crash après le
commit mais avant l’écriture du statut est récupérable grâce à la postcondition au prochain run.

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
publié sans marqueurs par ligne, `action_previously_completed(session, key)` expose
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
| projection dérivée entièrement reconstruisible | `DbAdminReconciler` |
| transformation conditionnée par un changement de schéma | `DbAdminAction` |
| changement de table, colonne, index ou contrainte | modèle SQLAlchemy, appliqué par Atlas |

Les datasets sont ordonnés par `depends_on`. Les reconcilers s’exécutent ensuite et peuvent aussi
dépendre de datasets ou d’autres reconcilers. Les actions n’ont pas de graphe de dépendance : leur
ordre principal est leur phase, puis leur clé triée dans le registre. Si deux transformations
doivent être atomiquement ordonnées dans une même phase, les réunir dans un handler cohérent au
lieu de dépendre artificiellement du tri lexical.

### Données initiales laissées à l’administrateur

Le dataset `app.agent.initial_galaris` propose une seule fois l'agent **Galaris**,
rattaché au premier administrateur actif, avec son avatar dédié fourni dans le backend,
le harnais interne et le profil courant par défaut. À sa création, l'assistant reçoit
les connexions intégrées provisionnées par le catalogue avec leurs fonctions activées,
ainsi que Sujets. Services, Agent et Compétences reçoivent la portée `all`. Chat reçoit
la portée inter-agents `all` et active la réponse automatique. Agenda, Contact, Documents,
Objectifs, Processus et Travaux gardent leur portée personnelle. Les compétences
`galaris-lab`, `galaris-knowledge` et `galaris-plugin-development` sont autorisées
individuellement et restent désactivées globalement par défaut.

DbAdmin propose l’agent après le transfert des anciens Services. Ses permissions initiales
s’appliquent au catalogue consolidé. Si un Service à transférer est encore présent, la
proposition attend la prochaine synchronisation.

Le renommage des services intégrés conserve leurs identifiants et les références depuis les
connexions. DbAdmin transfère les réglages de fonction et l'historique des autorisations avec
les outils déplacés, notamment lors des fusions vers Chat, Galaris, Multimédia et Navigateur
et des transferts vers Documents, Travaux et Processus. Deux réglages différents sur le même outil
font échouer la transaction de transfert en conservant les deux valeurs.
S'il n'y a pas encore d'administrateur, la première inscription rejoue ce même dataset.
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

Le verrou consultatif PostgreSQL empêche deux synchronisations DbAdmin concurrentes. Chaque action,
dataset et reconciler utilise sa propre transaction ; ils ne forment pas une transaction globale
avec Atlas.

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

La cible actuelle décrit les tables SQLAlchemy, leurs colonnes, contraintes et index. Les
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
- [calcul du delta](../../../back/core/dbadmin/snapshot.py) ;
- [orchestrateur](../../../back/core/dbadmin/orchestrator.py) ;
- [exécution et suivi des actions](../../../back/core/dbadmin/actions.py) ;
- [datasets](../../../back/core/dbadmin/dataset.py) ;
- [cible SQLAlchemy adaptée](../../../back/core/dbadmin/_internal/target.py) ;
- [tests PostgreSQL](../../../back/core/dbadmin/tests/test_postgresql_transitions.py).

## Définitions observées

`SchemaTransitionSet.definitions` décrit les différences observées de types de colonnes,
défauts serveur, index et clés étrangères, avec définition avant/après. Ces preuves sont
informatives : la comparaison textuelle peut signaler une différence de représentation SQL,
et ne garantit pas l'équivalence sémantique de deux expressions SQL. Elle ne donne aucune autorisation
supplémentaire de conversion ou de suppression ; Atlas et les barrières de préservation restent
responsables de l'application. Les checkpoints JSON multimédia utilisent séparément un schéma
versionné ; une version future non comprise échoue sur le run concerné, pas au démarrage global.

## DbAdmin Rust

Le pilote PostgreSQL se trouve dans `back-rust/src/core/dbadmin/driver/postgresql/`.
Il gère la connexion SQLx, les requêtes de catalogue, le format des lignes et
l’échappement SQL. Les managers de tables, de données et de DDL l’utilisent.
PostgreSQL est le seul pilote livré.

Dans une instance isolée avec `BACK_MODE=rust`, `make sync-db` génère sa cible depuis
les modèles Rust des modules activés. Le moteur compare les catalogues PostgreSQL et
préserve les tables hors catalogue. Les commandes ci-dessous s’exécutent dans le
conteneur Rust sous la forme `galaris-backend dbadmin COMMANDE`.

Avec `BACK_MODE=rust`, `make update` applique ce même DbAdmin, sans Atlas, après
l’arrêt de l’ancien backend et de son frontend. Le nouveau frontend et le serveur
Rust ne démarrent que si la synchronisation du candidat réussit. La sonde de santé
vérifie ensuite la connectivité PostgreSQL. Une fois le serveur disponible, le CLI
Rust vérifie que les guides embarqués correspondent à la révision préparée et
actualise leur index. Une divergence laisse l’index précédent intact et la mise à
jour échoue. Un échec de synchronisation laisse les services applicatifs arrêtés
et conserve les diagnostics assainis dans `artifacts/updates/`. Une synchronisation
réussie ne valide pas à elle seule la parité du catalogue ni des API.

Avant une bascule expérimentale depuis Python, conservez une sauvegarde validée, les
réglages de chiffrement correspondants et le stockage de fichiers d’origine.
En cas de retour, restaurez la sauvegarde et le montage correspondant avant de
relancer Python. Ne pointez pas un ancien binaire sur le schéma déjà migré,
notamment après le renommage Task → Work. Pour exercer la recette de
mise à jour et de récupération sur un PostgreSQL jetable, utilisez
`make tests-rust-deployment RUST_DBADMIN_LEGACY_IMAGE=<image-python-locale> RUST_DEPLOYMENT_TEST_IMAGE=<image-rust-locale>`.
Cette recette réutilise deux images locales exactes et un frontend de test. Elle ne
qualifie pas le proxy ni les données de fichiers.

`synchronize --dry-run` calcule le plan sur le catalogue projeté par les
modules. Pour la montée depuis Python 0.3.1, il simule les préparations des
Services, des connexions, des agendas et du domaine Work dans une transaction annulée. La
sortie `schema_projections` indique les préparations simulées. Les actions
métier, la fusion des données et la mise à jour du journal appartiennent à
l’application réelle. Un agenda dont les données bloquent la migration peut
donc passer la prévisualisation de structure. Si le rôle PostgreSQL peut modifier
`event_triggers`, DbAdmin désactive les triggers d’événements pour la simulation.
Sinon, un trigger DDL actif entraîne un refus.
Les verrous pris pour la simulation sont libérés à l’annulation de la transaction.

Le renommage Work conserve les identifiants PostgreSQL des tables, des index renommés
et de l’énumération d’état. La synchronisation réelle adapte les références structurées et
les privilèges installés. Si le nom cible est déjà occupé, DbAdmin arrête la mise à niveau
sans fusionner les tables. Voir la [décision Work](../../../project/decisions/0336-work-domain.md).

Le registre `back-rust/src/modules.rs` reprend les modules déclarés côté Python.
Chaque module déclare ses tables, ses ENUM et ses codes de privilèges lorsqu’il
en possède. DbAdmin enregistre ces codes et les associe au rôle administrateur.
Les modèles applicatifs et les bridges peuvent ainsi préparer leur stockage avant
le portage de leurs API et de leurs données de référence.

Un module peut aussi déclarer ses collations, séquences, domaines, types
composites, vues, vues matérialisées, fonctions, procédures et triggers dans
`Module.objects`. PostgreSQL compile les collations avant les types qui
les utilisent, puis les séquences et les types avant les tables.
La déclaration d’une vue matérialisée fixe son état de population. Les filtres
de `ddl models` incluent l’identité de chaque objet déclaré, y compris la
signature des routines surchargées.

`Object::sequence` accepte le type entier, l’incrément, les bornes, le départ,
le cache et le cycle. Une colonne peut utiliser la séquence dans son défaut.
`owned_by` rattache la séquence à une colonne du catalogue de modèles. Le
rapprochement conserve l’identité et le compteur courant de la séquence lorsqu’il
modifie les options compatibles. Une séquence déjà rattachée à une colonne
hors du catalogue bloque le rapprochement.

`Object::collation` prend en charge les fournisseurs PostgreSQL `builtin`,
`libc` et `icu`. Les domaines, les attributs composites et les colonnes peuvent
référencer ces collations. Les DDL issues de `ddl models` portent
`preserve_unspecified_comments` pour conserver les commentaires que les
modèles omettent. Un fichier JSON sans ce marqueur garde sa sémantique
historique de remplacement des commentaires.

`Object::trigger` rattache un trigger à sa table et fixe son mode PostgreSQL.
Le compilateur le crée après la table et la routine appelée. Pour les
triggers et politiques, `ddl models` sélectionne exclusivement les identités
déclarées. Les objets ajoutés directement à la même table sont préservés,
y compris lorsque la liste des déclencheurs déclarés est vide.

La compilation des modèles et la simulation des renommages JSON utilisent
la même protection des triggers d’événements. L’application réelle utilise
le réglage de la session PostgreSQL pour les opérations qu’elle applique.

`repair-sequences` gère aussi les séquences historiques non possédées nommées
`<table>_id_seq` dans le même schéma qu’une table dotée d’un `id` entier. Si
le défaut d’une autre colonne référence cette séquence, la convention de
nommage ne suffit pas pour l’ajuster.

| Commande | Effet |
| --- | --- |
| `ddl models` | Produit la DDL JSON de référence à partir des modèles Rust des modules actifs, avec le périmètre des tables gérées. |
| `ddl filters FICHIER` | Dérive un filtre explicite couvrant les objets d’un instantané JSON. |
| `ddl positions DDL` | Extrait les positions de colonnes sous la forme schéma → table → liste de noms. |
| `ddl reorder DDL POSITIONS` | Applique un ordre de colonnes à un instantané JSON et écrit la DDL résultat. |
| `ddl split FICHIER RÉPERTOIRE [--update]` et `ddl assemble RÉPERTOIRE` | Découpent la DDL en fragments JSON puis reconstituent l’instantané. Sur Linux, `--update` actualise atomiquement un export complet existant. Un fichier étranger ou un fragment manquant bloque l’actualisation. |
| `ddl export [SCHÉMA...] [--filters FICHIER] [--column-positions FICHIER]` | Produit la DDL JSON depuis un instantané cohérent du catalogue PostgreSQL, avec le filtre et l’ordre de colonnes éventuels. Sans schéma, exporte les schémas utilisateur accessibles. |
| `ddl filter DDL FILTRES` | Filtre hors connexion une DDL JSON ou un répertoire DDL. La sortie fixe les identités retenues à l’intérieur du périmètre initial. Lors d’un rejeu avec `--prune`, les autres objets restent hors du périmètre. |
| `ddl compare FICHIER [--prune] [--sql]` | Compare deux instantanés hors connexion. Le fichier contient les clés `source` et `target`. `--sql` produit un script transactionnel PostgreSQL pour les plans pris en charge. |
| `ddl suggest-renames FICHIER` | Lit les mêmes clés et propose les renommages de tables ordinaires simples dont l’identité correspond sans ambiguïté. La commande fonctionne hors connexion et produit une liste JSON pour `renames`. Les instantanés filtrés ou contenant des formes dont les dépendances ne sont pas reconnues donnent une liste vide. |
| `ddl diff FICHIER` | Affiche les opérations et les blocages. Les renommages déclarés sont simulés dans une transaction annulée. Accepte aussi un répertoire DDL. |
| `ddl apply FICHIER` | Applique les opérations en transaction et contrôle la convergence. `--prune` autorise les suppressions déclarées et les changements de type pris en charge. Accepte aussi un répertoire DDL. |
| `ddl clear SCHÉMA... --filters FICHIER [--drop-schemas] [--apply]` | Répète une suppression ciblée en transaction et annule par défaut. `--apply` la confirme. `--drop-schemas` retire aussi les espaces de noms sélectionnés et vides, sauf `public`. |
| `dataset export SCHÉMA TABLE CLÉ... [--options FICHIER]` | Produit un jeu de données JSON. Les options peuvent exclure des colonnes et des lignes historisées, filtrer les lignes et transformer les valeurs exportées. |
| `dataset diff FICHIER` et `dataset apply FICHIER` | Prévisualisent et effectuent la fusion, avec filtres, colonnes écrites et règles d’historisation. |
| `dataset make MANIFESTE [--output-dir RÉPERTOIRE]` | Génère une source JSON pour plusieurs tables dans un même instantané PostgreSQL. |
| `table select SCHÉMA TABLE [FICHIER] [FORMAT]` | Lit les lignes avec un filtre typé, un tri, une limite et un décalage facultatifs. |
| `table load SCHÉMA TABLE FICHIER` | Ajoute les lignes NDJSON à une table existante dans une transaction. |
| `table copy-from SCHÉMA TABLE [FICHIER]` et `table copy-to SCHÉMA TABLE [FICHIER]` | Copient les lignes sélectionnées dans une table existante entre la connexion courante et `DBADMIN_PEER_DATABASE_URL`. |
| `table insert`, `table update` et `table delete` | Prennent `SCHÉMA TABLE FICHIER` et retournent les lignes insérées, modifiées ou supprimées. |
| `table truncate SCHÉMA TABLE [--restart-identity]` | Vide la table et peut redémarrer ses séquences. PostgreSQL contrôle les clés étrangères. |
| `migration inspect NOM DDL` et `migration rehearse NOM DDL` | Vérifient si une migration nommée s’applique. La répétition exécute la DDL et les hooks de cette migration puis annule la transaction. |
| `migration test NOM PHASE DDL` | Teste `utile`, `before`, `after` ou `after-dataset` pour une seule migration dans la base courante. |
| `sequence next SCHÉMA NOM` | Réserve la valeur suivante d’une séquence et l’écrit sous forme d’entier signé 64 bits. PostgreSQL contrôle le droit `USAGE` ou `UPDATE`. |
| `triggers enable\|disable SCHÉMA... [--filters FICHIER] [--dry-run]` | Active ou désactive en transaction les triggers utilisateur sélectionnés. Les triggers de clés étrangères restent actifs. |
| `repair-sequences SCHÉMA... [--filters FICHIER]` | Avance les séquences de colonnes qui risquent de réutiliser une valeur existante. Le filtre peut cibler les tables ou les séquences. |
| `refresh-views SCHÉMA... [--filters FICHIER]` | Rafraîchit les vues matérialisées sélectionnées et respecte leurs dépendances mutuelles. |
| `backup save SCHÉMA... [--filters FICHIER]` et `backup restore FICHIER [--filters FICHIER]` | Sauvegardent la DDL, les lignes et l’état des séquences dans un JSON. La restauration exige des schémas absents ou vides. |
| `backup copy-to SCHÉMA... [--filters FICHIER]` et `backup copy-from SCHÉMA... [--filters FICHIER]` | Copient les schémas entre la connexion courante et la base désignée par `DBADMIN_PEER_DATABASE_URL`. La destination doit être absente ou vide. |
| `roles export RÔLE...` | Exporte les attributs des rôles nommés et leurs appartenances directes, avec le rôle qui a accordé chacune d’elles. |
| `roles diff FICHIER` et `roles apply FICHIER` | Prévisualisent et appliquent le manifeste des rôles de l’instance PostgreSQL. |

Utilisez `-` comme nom de fichier pour lire l’entrée standard. Les exports de données
et sauvegardes peuvent contenir des valeurs sensibles. Les commandes DDL et de restauration
attendent des documents de confiance approuvés par l’administrateur.

`ddl filter` applique d’abord le périmètre déjà enregistré dans la DDL.
`ddl filters` conserve ensuite le périmètre exact de l’instantané filtré.
Un filtre supplémentaire exige un instantané de schéma sans actions
comme des renommages, des migrations ou des datasets.

Exécutez le script de `ddl compare --sql` sur une base dont le catalogue
correspond à l’instantané `source`.

```bash
galaris-backend dbadmin ddl compare comparaison.json --sql > script.sql
psql -X -v ON_ERROR_STOP=1 -f script.sql
```

Le script exécute les étapes dans un ordre fixe, dans une transaction qui
prend le verrou DbAdmin. Une dépendance indisponible annule la transaction.
Un changement de table récursif est refusé si la table a des descendants.
Les renommages, migrations, fusions de données, réparations de séquences et
changements nécessitant les contrôles natifs du catalogue passent par
`ddl apply`, qui réessaie aussi les dépendances.

`ddl clear` exige des schémas nommés et un filtre JSON avec `explicit: true`.
Pour retirer une table, sélectionnez aussi ses objets attachés, par exemple
avec `table_dependencies: true`. La prévisualisation prend les verrous de
la suppression réelle, rejoue les opérations sans déclencheur d’événement
et annule la transaction.

La commande couvre les tables ordinaires, vues,
séquences, fonctions, procédures, agrégats, ENUM, domaines, composites,
types SQL incomplets, collations, conversions, index, contraintes,
déclencheurs, règles, politiques, statistiques étendues et objets de
recherche textuelle. Elle protège les extensions, les types de base et
d’intervalle, les opérateurs, les vues matérialisées et les familles globales. Les tables
étrangères, typées, héritées ou partitionnées sont hors de ce périmètre.
Une dépendance PostgreSQL, une publication ou un objet attaché hors de
la sélection bloque la suppression sans cascade.

Les deux commandes de maintenance lisent les mêmes filtres JSON que `ddl export`.
Un filtre explicite `{"explicit":true,"materialized-view":"reporting.daily"}` cible
une vue matérialisée. Ses dépendances hors sélection conservent leur contenu.
Si un rafraîchissement échoue, PostgreSQL annule les rafraîchissements de la
même commande.

Les commandes `table` interprètent les valeurs JSON selon le type de
chaque colonne. Pour `select`, le document peut contenir `where`,
`order_by`, `limit` et `offset`. Chaque entrée de `order_by` indique
`column` et, facultativement, `descending`. Pour `insert`, le document
contient les valeurs de la ligne. Les colonnes omises reçoivent leurs défauts
PostgreSQL. `update` attend `values` et `where`, tandis que `delete`
attend `where`. Un filtre `where` vide couvre toutes les lignes de la table.
Les trois commandes `select`, `update` et `delete` peuvent combiner
`where` avec une `condition` typée utilisant `compare`, `in`, `all`,
`any` ou `not`. Pour transformer une valeur de `where`, le champ
`filter_transformers` associe la colonne à un `SELECT` scalaire. Par exemple,
`{"where":{"status_id":"active"},"filter_transformers":{"status_id":"SELECT id FROM statuses WHERE code = input.value"}}`
résout le code avant de comparer l’identifiant. Un résultat SQL NULL ne
sélectionne aucune ligne. `select` accepte aussi un `custom_select` en lecture seule
qui renvoie chaque colonne de la table. Le JSON de `query_parameters` est
accessible dans `parameters.data`.
Avec `--ndjson`, la commande émet une ligne JSON par enregistrement, au fur
et à mesure de la lecture. Le tableau JSON reste le format par défaut. Une
erreur en cours de lecture produit un statut de sortie non nul, même si
des lignes ont déjà été émises.
`--one` renvoie la première ligne après le filtre, le tri et le décalage,
ou `null` si la sélection est vide. Une limite explicite de zéro est conservée.
`--key COLONNE...` renvoie un objet JSON indexé par les colonnes indiquées.
Le nom de chaque entrée est l’encodage JSON de la valeur pour une colonne
ou celui du tableau des valeurs pour plusieurs colonnes, dans l’ordre
indiqué. Un identifiant numérique `42` donne ainsi la clé `"42"`, et le
couple `["A",2]` la clé `"[\"A\",2]"`. En cas de doublon, la commande échoue
avant d’émettre l’objet. Une sélection vide donne `{}`.

`table load` applique les défauts PostgreSQL aux champs omis et recalcule
les colonnes générées sur la table cible. Une erreur de lecture ou
d’insertion annule le chargement. Pour transférer un export complet,
vérifiez le succès de l’export avant de charger le fichier. Un pipe fermé
après une erreur du producteur peut livrer un préfixe valide au chargeur.
Pour copier directement entre deux bases, `table copy-from` et
`table copy-to` utilisent les mêmes champs JSON de sélection que
`table select`. La source est lue
ligne par ligne en lecture seule. La destination confirme ses insertions
après la réussite de la lecture complète. Un échec de la source ou de la
destination annule les insertions du transfert.
`table select --ndjson`, `table load`, `table copy-from` et `table copy-to` acceptent
`--row-transform FICHIER`. Le document JSON contient `row_transform`,
un `SELECT` scalaire qui reçoit chaque ligne dans `input.row`. Il renvoie
un objet JSON à exporter ou insérer, ou `NULL` pour ignorer la ligne. La
sélection et la copie transforment leurs résultats dans la base source. Le chargement
évalue le `SELECT` dans une connexion en lecture seule à la base cible.
Une erreur de transformation annule les insertions de l’opération.

`insert`, `update`, `table load`, `table copy-from` et `table copy-to`
peuvent lire les métadonnées d’écriture depuis `--metadata FICHIER`.
Lors d’un chargement ou d’une copie, DbAdmin applique ces métadonnées à
chaque ligne dans la transaction de destination, après un éventuel
`--row-transform`. Une seule entrée peut provenir de l’entrée standard par
commande, qu’il s’agisse du flux NDJSON, de la sélection ou d’un document d’options.
Le champ `audit` fixe l’acteur et les colonnes
d’historique à renseigner, avec les noms historiques par défaut. Les
valeurs explicites restent prioritaires. Le champ `import` affecte la
source à l’insertion si la ligne omet cette valeur ou contient `null`.

Dans ces métadonnées, `transformers` associe un nom de colonne à un
`SELECT` scalaire. La requête reçoit la valeur liée comme texte dans
`input.value`. Par exemple, `{"transformers":{"status_id":"SELECT id FROM statuses WHERE code = input.value"}}`
résout un code avant de l’écrire dans une colonne entière. Une valeur
`null` est transmise comme NULL SQL. Les champs absents gardent leur
comportement habituel. PostgreSQL convertit le résultat au type de la
colonne et annule l’écriture si la requête renvoie plusieurs lignes ou si
une contrainte échoue.

Sur une table historique dont l’identifiant est dépourvu de défaut
PostgreSQL, `{"legacy_sequence":{}}` réserve à l’insertion le prochain
identifiant dans la séquence dédiée `<table>_id_seq` du même schéma.
Cette option s’applique si l’identifiant est omis ou nul, avant l’éventuel
transformateur de la colonne. Le champ `column` permet de choisir une autre
colonne que `id`. Les valeurs explicites et les défauts natifs de PostgreSQL
gardent leur comportement.

Dans un dataset, `history.timestamp` fixe l’horodatage des insertions,
modifications et archivages. Par défaut, DbAdmin utilise l’heure de début de
la transaction. Une ligne insérée conserve les valeurs historiques fournies,
y compris les `null` explicites. Pour une ligne existante, DbAdmin compare les
colonnes métier et renseigne lui-même l’audit d’une modification ou d’un
archivage. Une ligne source qui porte une date d’archivage reste archivée
au rejeu. `history.restore: false` désactive la restauration automatique
pour tout le dataset.

Le manifeste de `dataset make` contient une liste `tables`. Chaque entrée
nomme le `schema` et la `table` et peut fournir `key` et les mêmes
`options` que `dataset export`. La clé primaire sert de clé par défaut.
La sortie JSON, indexée par schéma puis table, est lisible par une source
`file` ou `inline` du manifeste de fusion. Avec `--output-dir`, la sortie
devient un répertoire compatible avec une source `directory`, contenant
`<schéma>/<table>.json`. Le répertoire de destination doit être absent.
`options.row_transform` accepte un `SELECT` scalaire qui reçoit la ligne
dans `input.row`, après les transformations de colonnes. Il peut renvoyer
un objet JSON ou `NULL` pour écarter la ligne. DbAdmin vérifie ensuite
l’unicité des clés et le périmètre du filtre.

L’option d’export `"bddadmin_projection": true` reproduit la projection
des jeux de données BddAdmin. Si les six colonnes conventionnelles
`histo_*` sont présentes, DbAdmin les omet et exporte uniquement les
lignes dont `histo_destruction` est nul. Un `archived_at` explicite est
prioritaire. Pour d’autres conventions d’historique, renseignez
`archived_at` et `omit_columns`. Après les transformations configurées,
DbAdmin omet les champs nuls et retire les espaces périphériques des
valeurs textuelles PostgreSQL natives. Les clés et les valeurs
d’identifiant, de filtre et de comparaison sont conservées à l’identique
pour permettre la réimportation. Les structures et chaînes JSON, les
tableaux et les horodatages typés gardent leur représentation PostgreSQL.
Sans cette option, la projection habituelle s’applique.

En mode BddAdmin, les transformations scalaires sautent les valeurs
sources vides. Un résultat vide sur une colonne obligatoire écarte la
ligne, y compris si l’obligation vient d’un domaine PostgreSQL. DbAdmin
fait ce contrôle avant le nettoyage des espaces et `row_transform`.
Un NULL SQL, la valeur booléenne fausse, une chaîne vide et un scalaire
représenté par `0` comptent comme vides. Une colonne nullable peut devenir
vide. Les transformations conservent le type de leur résultat. Pour
préserver la réimportation, les clés, identifiants, filtres et colonnes
de comparaison ne peuvent pas recevoir de transformation scalaire dans
ce mode.

Une migration peut déclarer des copies intermédiaires dans `snapshots`.
Chaque entrée indique la `table` du schéma de la migration et le `name`
de la copie. DbAdmin crée la copie avant le hook `before`. Les hooks
accèdent à la copie via `pg_temp.nom`. La transaction supprime les copies
à sa fin. Une répétition exécute les hooks de la migration nommée. Un appel
externe ou une avancée explicite de séquence peut survivre au rollback.
La condition `exists` vérifie la présence d’un objet dans le catalogue
`before` ou l’état cible `after`. `not` inverse le résultat d’une
condition.

`migration test NOM PHASE DDL` sélectionne le nom exact ou, à défaut, une
sous-chaîne unique sensible à la casse. `utile` évalue la condition `when`
en lecture seule. Les autres phases exécutent une fois les hooks sélectionnés
dans l’état courant de la base, même si `when` ou `after_dataset_when` les
écarterait lors de l’application. Pour ces phases, DbAdmin prépare les
`snapshots` à partir des tables présentes, respecte les écouteurs de la
migration et annule la transaction. Le rapport indique la phase, le nombre
d’instructions exécutées et `rolled_back`. La commande ignore les autres
phases, la DDL à appliquer et les jeux de données. Elle neutralise les
event triggers PostgreSQL le temps de l’essai ou refuse l’exécution si un
event trigger actif ne peut pas être neutralisé. Les effets externes ou
non transactionnels du SQL des hooks peuvent survivre à l’essai.

Si un hook `before` s’applique, `ddl apply` relit le catalogue après le hook
puis recalcule la DDL dans la même transaction. `ddl diff` et
`migration inspect` laissent les hooks intacts. Le champ `provisional_schema`
signale alors un plan structurel préparé avant le hook. Les écarts qui
pourraient disparaître après celui-ci figurent dans `provisional_blockers`.

Dans une DDL, `repair_sequences: true` recale les séquences liées aux
tables locales sélectionnées, après la DDL et avant les datasets. La
réparation respecte les filtres et suit la même transaction. Le résultat
d’application liste les séquences vraiment recalées dans `repaired_sequences`.
Un échec de la migration annule le recalage.
Les écouteurs utilisent le type `sequence` et l’action `alter`. Un
`no-exec` bloque le `RESTART` et annule la migration. Les événements
observés par `record` figurent dans `sequence_repair_events`.

Le manifeste des rôles contient un objet `roles` indexé par nom et une liste
facultative `memberships`. Chaque appartenance indique `role`, `member`, `grantor`
et les options booléennes `admin`, `inherit` et `set`. Le membre doit figurer dans
`roles`. Les autres rôles référencés peuvent déjà exister sur l’instance cible.
Les attributs omis d’un rôle prennent les valeurs initiales de PostgreSQL. Les
champs facultatifs `settings` et `database_settings` enregistrent respectivement
les paramètres globaux du rôle et ceux de chaque base nommée. Un objet vide
réinitialise le périmètre indiqué. Une base ou un champ omis conserve ses
paramètres. Le manifeste exclut les mots de passe. Un rôle créé avec `login` peut
recevoir ses identifiants par le mécanisme de provisionnement de l’instance.
Le champ facultatif `rename_roles` associe l’ancien nom au nouveau. Le nouveau
nom doit figurer dans `roles`. PostgreSQL conserve l’identité du rôle et ses
appartenances. DbAdmin refuse une collision et un renommage qui effacerait
un mot de passe MD5.

Avec `--prune`, DbAdmin révoque les appartenances absentes pour les membres
figurant dans `roles` et supprime les rôles explicitement nommés dans
`remove_roles`. PostgreSQL bloque les suppressions de rôles qui possèdent encore
des objets et les révocations qui supprimeraient en cascade des appartenances
hors périmètre. L’application du manifeste s’effectue dans une transaction. Les
rôles et leurs appartenances sont communs à toutes les bases de l’instance.

Une DDL JSON contient une clé `schemas`. Chaque schéma contient les tables, les
colonnes et les autres objets gérés. Les contraintes primaires, d’unicité, de
référence, de vérification et d’exclusion sont représentées séparément des tables.
Les séquences, vues, vues matérialisées, fonctions, procédures, index et triggers
ont leur propre type d’objet. Les fonctions surchargées sont identifiées par leur
signature. Le catalogue prend également en charge les extensions, les types
ENUM, les domaines, les types composites, les ranges et les hiérarchies de
partitions. Un changement de parent ou de bornes d’une partition existante exige
une migration explicite.

Un index partitionné encore incomplet est exporté avec ses attachements
réels. Le rejeu recrée les index des feuilles rattachées, puis les attache
à leurs parents. Les feuilles sans index gardent leur état, et les parents
incomplets restent invalides. La modification d’une topologie existante
exige une migration explicite. La restauration annule une sélection filtrée
si PostgreSQL rendrait valide un parent que l’archive décrit comme invalide.

Un changement de définition d’un trigger ordinaire utilise `CREATE OR
REPLACE TRIGGER`. Le trigger conserve son identité et ses commentaires. DbAdmin
rétablit le mode demandé après le remplacement. Modifier le mode d’un trigger
existant cible sa relation et conserve le mode propre à chaque clone. Une
définition de trigger sur une table partitionnée peut évoluer en gardant la
même granularité. Un trigger par ligne exige que toutes les partitions et
leurs clones soient couverts par la sélection. DbAdmin conserve leur identité,
leur mode et leur commentaire. Un passage entre trigger par ligne et trigger
par instruction exige une migration explicite.
[CREATE TRIGGER dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-createtrigger.html)

L’export DDL et les sauvegardes de schémas enregistrent le mode et le commentaire
des clones dans `partition_trigger_clones`. Le trigger racine et la table
physique du clone doivent figurer dans le périmètre. DbAdmin vérifie leur
rattachement avant de rejouer les réglages du clone. Une restauration charge
les lignes avant de créer les triggers, puis rétablit les réglages archivés.
Les anciennes archives restent lisibles et leurs nouveaux clones reçoivent les
réglages issus de la création et du mode du trigger racine.

Un fichier de positions place en premier les colonnes nommées qui existent sur
la table. Les autres colonnes suivent dans leur ordre d’origine. La création
reprend l’ordre du JSON. L’application sur une table existante conserve ses
positions physiques et ajoute ses nouvelles colonnes dans l’ordre demandé.
La propriété `persistence` permet de basculer une table ordinaire entre
`LOGGED` et `UNLOGGED`. PostgreSQL contrôle les dépendances et adapte les
séquences liées. Une action conditionnelle `change-persistence` peut encadrer
la transition. [ALTER TABLE dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-altertable.html)

Une colonne générée stockée peut changer d’expression. PostgreSQL recalcule
les lignes et reconstruit les index concernés dans la transaction.
La suppression de l’expression conserve les valeurs stockées et permet de
déclarer un défaut ordinaire. Dans un arbre partitionné ou hérité, cette
suppression exige que chaque descendant touché soit dans le périmètre et
déclare lui aussi la suppression. Les parents d’un même enfant hérité
doivent également viser le même état. Convertir une colonne ordinaire en
colonne générée exige une migration explicite.

La DDL enregistre les collations `builtin`, `libc` et `icu` et les statistiques
étendues, y compris les expressions, la cible de collecte, les commentaires et
les propriétaires. Les statistiques peuvent appartenir à un autre schéma que
leur table. PostgreSQL établit la version de collation sur la base de
destination et recalcule les statistiques collectées avec `ANALYZE`. Un
changement de définition d’une collation existante exige une migration
explicite de ses dépendances.
[Collations dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-createcollation.html)
[Statistiques étendues dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-createstatistics.html)

Les agrégats personnalisés figurent parmi les objets `aggregate`. Le catalogue
conserve la signature PostgreSQL, les fonctions d’état et de résultat, les
paramètres de fenêtre glissante et de parallélisme, ainsi que les variantes
ordonnées et hypothétiques. Il traite aussi les agrégats variadiques et sans
argument. Les modifications que PostgreSQL accepte conservent l’objet existant
avec `CREATE OR REPLACE AGGREGATE`. Les fonctions de fenêtre conservent leur
attribut `WINDOW` dans les définitions de fonction.

La sauvegarde enregistre le propriétaire, le commentaire et les privilèges
`EXECUTE`, y compris les délégations. Elle restaure les privilèges des schémas
avant les délégations des agrégats. Les rôles cités doivent exister à la
destination et le rôle de restauration doit pouvoir prendre les rôles qui
accordent les droits.
[CREATE AGGREGATE dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-createaggregate.html)

Le champ facultatif `routine_access` d’une fonction, d’une fonction de fenêtre
ou d’une procédure enregistre son propriétaire, son commentaire et les droits
`EXECUTE` accordés à chaque rôle ou à `PUBLIC`, y compris les délégations.
Les filtres sélectionnent les droits avec la signature de chaque surcharge.
Une DDL qui omet ce champ conserve les droits existants. La condition de
migration `change-routine-access` accepte un sélecteur d’objet avec
`identity_arguments`. Son traitement `after` voit les droits appliqués.
[GRANT dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-grant.html)

Pour un domaine, un composite ou un range, `type_access` conserve le
propriétaire, les commentaires et les droits `USAGE`, y compris les
délégations. Les tableaux et multiranges générés héritent des droits du type
principal et conservent leurs propres commentaires. La condition
`change-type-access` exécute le traitement `after` une fois les droits
appliqués.

Une DDL peut modifier en place le défaut, `NOT NULL` et les contraintes
`CHECK` nommées d’un domaine existant. Le domaine conserve son identité et
les colonnes qui l’utilisent restent en place. La DDL et les sauvegardes
conservent l’état de validation des contraintes `CHECK NOT VALID`. Changer
le type de base ou la collation exige une migration explicite.

Pour un type composite, DbAdmin ajoute ou retire les attributs avec
`ALTER TYPE`, en conservant l’identité du type. Un retrait exige
`--prune`. Un renommage se déclare dans `renames` avec `kind: "composite-attribute"`
et les champs `schema`, `composite`, `from` et `to`. Ce renommage
conserve la valeur de l’attribut. Les réordonnancements et les modifications
incompatibles avec les dépendances bloquent la convergence.

Un type incomplet créé avec `CREATE TYPE nom` apparaît comme `shell-type`.
L’export et la restauration conservent son propriétaire et son commentaire.
Lorsqu’une DDL complète sa définition, PostgreSQL réutilise son identité et
les routines qui la référencent. Le renommage du schéma préserve cette
identité. PostgreSQL refuse le renommage direct d’un type incomplet.

Un range peut référencer des fonctions `CANONICAL` et `SUBTYPE_DIFF` dans
d’autres schémas. La sauvegarde sélectionne les bonnes surcharges avec le
range. La restauration prépare le type incomplet et les fonctions avant de
le définir. PostgreSQL crée les constructeurs de range et de multirange, dont
DbAdmin restaure les commentaires et les droits. Une suppression laissant
des dépendances actives est refusée.

La DDL prend en charge les parseurs, modèles de dictionnaires, dictionnaires
et configurations de recherche plein texte. Les types des filtres sont
`text-search-parser`, `text-search-template`, `text-search-dictionary` et
`text-search-configuration`. DbAdmin conserve l’ordre dans lequel PostgreSQL
consulte les dictionnaires pour chaque type de mot. Il peut modifier les
options d’un dictionnaire et les correspondances d’une configuration en place.
Les dictionnaires qui utilisent des fichiers sur le serveur exigent les mêmes
fichiers à la destination.
[Configuration de recherche plein texte dans PostgreSQL 17](https://www.postgresql.org/docs/17/textsearch-configuration.html)

`casts` enregistre les conversions explicites, d’affectation ou implicites
par type source et type cible. La DDL conserve la méthode PostgreSQL
(`function`, `inout` ou `binary`) et les commentaires. Le filtre `cast`
sélectionne les conversions. Une sauvegarde de schéma garde celles dont les
dépendances figurent dans son périmètre, y compris les types PostgreSQL
intégrés utilisés par ces conversions.

Les objets `conversion` décrivent les conversions d’encodage PostgreSQL.
Le filtre `conversion` sélectionne ces objets par nom. La DDL conserve les
encodages source et cible, la fonction, l’option `DEFAULT`, le propriétaire et
le commentaire.

`event_triggers` couvre les triggers d’événements de la base, leurs
fonctions, tags, modes d’activation, propriétaires et commentaires. Le
filtre `event-trigger` les sélectionne dans l’export de la base. Les
sauvegardes de schémas laissent ces triggers à la base de destination.
Les suppressions explicites utilisent `remove_event_triggers` avec
`--prune`. Les nouveaux triggers sont activés après le rejeu de la DDL.

Le champ `storage_options` décrit les réglages d’une table, d’une partition
feuille ou d’une vue matérialisée. Il associe chaque nom à une chaîne, par
exemple `{"fillfactor":"75","toast.autovacuum_enabled":"off"}`. Quand le
champ est omis, la DDL préserve les options existantes. Un objet vide les
réinitialise. Les modèles Rust laissent en place les options ajoutées par
l’administrateur.

Les vues ordinaires exportent `view_metadata` avec `security_barrier`,
`security_invoker`, `check_option` (`local` ou `cascaded`), `comment` et
`column_comments`, une carte indexée par nom de colonne. Omettre un champ
conserve sa valeur, y compris au remplacement de la requête. Utilisez `null`
pour réinitialiser une option ou retirer un commentaire. Les booléens
`true` et `false` fixent une valeur explicite.
[ALTER VIEW dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-alterview.html)

Chaque colonne peut définir `options` avec `storage`, `compression`,
`statistics_target` et `planner_options`. Un réglage omis préserve la
valeur existante. Pour réinitialiser un réglage, utilisez `"default"` pour
le stockage ou la compression, `-1` pour la cible de statistiques et
`null` pour la clé concernée dans `planner_options`. DbAdmin applique
les réglages à la relation nommée, y compris à une feuille partitionnée.
PostgreSQL ne propose pas de compression de colonne sur une table étrangère.
Un module peut déclarer ces réglages avec les méthodes `storage`,
`compression`, `statistics_target` et `planner_options` de `model::Column`.
Les valeurs déclarées figurent dans `ddl models`, y compris les demandes
explicites de réinitialisation.
Lors d’une réécriture de colonne par un remplacement d’ENUM, DbAdmin
rétablit les réglages de stockage et de compression de la colonne.
Lors de la reconstruction d’un arbre dont la clé utilise cet ENUM,
DbAdmin conserve les réglages de table et de colonne omis et applique
les réglages explicitement déclarés pour chaque relation.

Le champ `access` d’un schéma décrit son propriétaire, son commentaire et les
droits PostgreSQL `USAGE` et `CREATE`, avec leur rôle d’origine et leur option de
délégation. Le champ `default_privileges` d’un schéma contient les droits par
défaut pour les futurs objets créés dans ce schéma. Le même champ à la racine
de la DDL contient les règles à l’échelle de la base. Ces champs sont
facultatifs. Une liste de règles vide rétablit les valeurs PostgreSQL
par défaut dans le périmètre correspondant. Les règles s’appliquent aux
futurs objets dès la fin de la transaction.

L’export intégral sans filtre inclut les règles à l’échelle de la base.
L’export et la sauvegarde par schéma incluent les droits et règles de ce
schéma. Un filtre limité aux tables laisse les droits et règles des schémas
hors de son périmètre. Une ancienne DDL ou sauvegarde qui omet ces champs
préserve les droits et règles de la destination.
[Privilèges par défaut dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-alterdefaultprivileges.html)

Pour une table utilisant `INHERITS`, le champ `inherits` donne les parents
directs dans leur ordre PostgreSQL. Chaque colonne héritée indique le nombre
de parents qui la déclarent et si elle possède également une déclaration locale.
Une sauvegarde ne lit que les lignes propres à chaque table. Pour restaurer un
enfant seul, ses parents hors sauvegarde doivent déjà exister. Une modification
récursive exige que les descendants touchés figurent dans le périmètre et
le détachement d’un parent exige `--prune`.
Un jeu de données porte sur les lignes propres à la table nommée. S’il désigne
une table partitionnée, il couvre les lignes de ses partitions.
[Héritage dans PostgreSQL 17](https://www.postgresql.org/docs/17/ddl-inherit.html)

La DDL gère aussi les règles de réécriture, les politiques par ligne et
l’activation de la RLS. Une sauvegarde échoue si le rôle employé ne peut lire
toutes les lignes protégées.

Un module peut déclarer une politique avec `Object::policy` et le mode de
sa table avec `Module.row_security`. Les modes `Disabled`, `Enabled` et
`Forced` sont explicites. Quand le module omet le mode, le JSON de
`ddl models` marque `row_security.preserve` pour conserver les réglages
actifs lors du filtrage et du rejeu. Les instantanés historiques gardent
leur comportement pour les valeurs omises.
DbAdmin modifie les rôles et les expressions `USING` ou `WITH CHECK` avec
`ALTER POLICY`. La politique conserve son identité, et la table conserve ses
droits. Un changement de commande, de permissivité ou le retrait d’une expression
exige une recréation dans la même transaction. Une DDL JSON doit l’autoriser
avec `--prune` et un module peut recréer les politiques qu’il déclare. Les
commentaires sont exportés avec les politiques. Une DDL qui omet un commentaire
conserve celui qui est déjà présent.
[ALTER POLICY dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-alterpolicy.html)

Chaque schéma exporte dans `relation_access` le propriétaire et les droits
des tables ordinaires, partitionnées et étrangères, des vues, des vues
matérialisées et des séquences, y compris les séquences liées à `SERIAL` et
`IDENTITY`. Le champ `columns` contient les droits accordés par colonne.
Les droits conservent le rôle qui les a accordés, l’option de délégation et
l’accès éventuel de `PUBLIC`. Les filtres appliqués aux objets limitent aussi
les accès exportés et modifiés. Une DDL qui omet l’entrée d’une relation
conserve ses accès existants.

La condition de migration `change-relation-access` prend le `name` de la
relation dans son schéma. Son traitement `after` s’exécute après les
changements de propriétaires et de droits. Une sauvegarde rétablit ces accès
après le chargement des lignes.

La restauration rafraîchit les vues matérialisées qui étaient peuplées
après avoir rétabli leurs propriétaires, les droits et les politiques de
leurs sources. PostgreSQL exécute chaque requête avec les droits du
propriétaire de la vue. Les vues archivées sans données restent dans cet
état. Un échec du rafraîchissement annule la restauration entière.

Les tables étrangères décrivent leur serveur, leur wrapper et les options de
colonnes. Un export ciblé inclut les serveurs et mappings utilisés par les tables
sélectionnées. Sans schéma ni filtre, il inclut aussi les serveurs détachés.
Le champ `foreign_data` permet de déclarer ces objets et leurs suppressions
explicites avec `--prune`. PostgreSQL bloque la suppression d’un serveur qui
porte encore une table étrangère. [Tables étrangères PostgreSQL 17](https://www.postgresql.org/docs/17/ddl-foreign-data.html)

`foreign-data-wrapper`, `foreign-server` et `user-mapping` sélectionnent
indépendamment les objets SQL/MED pour l’export et le rapprochement. Un filtre
de serveur ou de wrapper prend le nom PostgreSQL. Un filtre de correspondance
prend une identité telle que `FOR PUBLIC SERVER "annuaire"` ou
`FOR "lecteur" SERVER "annuaire"`. Le motif `FOR % SERVER "annuaire"`
sélectionne les correspondances de ce serveur. `ddl filters` peut aussi
produire les identités exactes depuis un instantané.

Les dépendances des tables étrangères sélectionnées restent incluses par
défaut dans un export ciblé. Si la famille possède son propre filtre,
`table_dependencies: true` conserve ces dépendances avec priorité aux
exclusions. Lors de l’application, une table ou une correspondance peut
référencer un serveur existant hors du périmètre des modifications.
PostgreSQL bloque la suppression d’un serveur si une correspondance
hors périmètre l’utilise encore.

L’export et les sauvegardes incluent le champ `access` des wrappers et des
serveurs qu’ils contiennent. Il porte le propriétaire, le commentaire et les
droits `USAGE`, avec le rôle qui les a accordés, l’option de délégation et
l’accès éventuel de `PUBLIC`. Une déclaration peut omettre `access` pour
conserver les réglages de l’objet existant. Les rôles référencés doivent
exister sur la base de destination. Les conditions
`change-foreign-data-wrapper-access` et `change-foreign-server-access` prennent
le `name` de l’objet et exécutent leur traitement `after` une fois les droits
et propriétaires appliqués. Un échec de cette phase interrompt la migration
avant les traitements `after`.

Les valeurs d’options protégées apparaissent comme `null` dans le JSON. Elles
sont conservées lors d’une application sur une base configurée et doivent être
provisionnées dans PostgreSQL avant une restauration sur une autre base.
La sauvegarde exporte uniquement la définition des tables étrangères. Elle refuse
de restaurer des vues matérialisées peuplées dont le catalogue identifie une
dépendance sur des données distantes.

Les publications de réplication logique figurent dans `publications`. Le JSON
conserve les tables et schémas publiés, les listes de colonnes, les filtres de
lignes, les opérations et l’option de publication via la racine des partitions.
Il conserve aussi le propriétaire et le commentaire. La propriété
`replica_identity` de la table accepte `"default"`, `"nothing"`, `"full"` ou
`{"index":"nom_index"}`. Une déclaration sans `replica_identity` conserve le
réglage d’une table existante. Un export limité à des schémas ou tables inclut les
publications entièrement dans le périmètre, y compris leurs partitions implicites.
Un export à l’échelle de la base peut inclure les publications `FOR ALL TABLES`.
Le filtre `publication` sélectionne leurs noms.

Une sauvegarde par schéma restaure les publications de son périmètre après les
données. Elle refuse de modifier une publication de même nom qui possède des
tables ou des schémas hors de la sauvegarde. `remove_publications` et la modification de
`FOR ALL TABLES` exigent `--prune`. Les conditions de migration
`add-publication`, `change-publication` et `remove-publication` permettent de
déclencher des instructions avant ou après une évolution de publication.
[Publications dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-createpublication.html)

Les abonnements figurent dans `subscriptions` pour les exports à l’échelle de
la base. Le filtre `subscription` sélectionne leurs noms. Les sauvegardes par
schéma les laissent dans la base. Le champ `service` désigne un alias libpq
configuré sur le serveur abonné. DbAdmin exporte uniquement cet alias lorsqu’il
peut le lire. Pour les connexions existantes exprimées autrement ou masquées par
PostgreSQL, `service` vaut `null`.

Le parcours d’installation répartit les opérations entre les deux bases.

1. Sur l’éditeur, créer le slot logique avec `dbadmin replication create-slot NOM`.
   Les options `--two-phase` et `--failover` configurent le slot à sa création.
2. Sur l’abonné, appliquer la DDL avec `enabled: false`, le service, le slot et
   les publications. Cette étape se déroule sans connexion à l’éditeur.
3. Appliquer la DDL avec `enabled: true`, puis exécuter
   `dbadmin replication refresh NOM`. Ajouter `--copy-data` pour demander la
   copie initiale des nouvelles tables abonnées.

Le changement de basculement s’exécute avec `dbadmin replication failover NOM on`
ou `off`. Le réglage `two_phase` d’un abonnement existant exige sa recréation
sous PostgreSQL 17. `dbadmin replication slots` liste les slots logiques de la
base courante. `remove_subscriptions` avec `--prune` retire un abonnement dont
la synchronisation initiale est terminée et conserve son slot éditeur.
`dbadmin replication drop-slot NOM` retire explicitement le slot sur l’éditeur.
[Création d’abonnements PostgreSQL 17](https://www.postgresql.org/docs/17/sql-createsubscription.html)
[Modification d’abonnements PostgreSQL 17](https://www.postgresql.org/docs/17/sql-altersubscription.html)

`ddl models` utilise le même générateur de cible que `make sync-db`. PostgreSQL
normalise les définitions dans un schéma de comparaison créé dans une transaction
annulée. L’export est indépendant du contenu des tables installées. L’application
de ce JSON synchronise le schéma et installe au besoin les extensions `vector`
et `pg_trgm` dans `public`. `make sync-db` exécute aussi les contributions de
données déclarées dans les modules.

Le remplacement d’une contrainte `CHECK` existante valide le nouveau contrôle
sur les lignes avant de retirer l’ancien. Si une ligne enfreint le nouveau
contrôle, la transaction conserve la contrainte et les données précédentes.

Les champs facultatifs de la DDL permettent de préciser une évolution.

- `filters` sélectionne des schémas, tables, ENUM et autres objets via `includes`
  et `excludes`. `%` correspond à une suite de caractères, `_` à un caractère et
  l’antislash échappe ces caractères. Avec
  `explicit: true`, seuls les types dont le filtre sélectionne des objets sont
  retenus. Un filtre de famille peut être une chaîne, une liste, un objet ou
  `null` pour un filtre vide. L’option
  `table_dependencies: true` inclut les objets attachés aux tables sélectionnées,
  comme leurs index, contraintes, triggers et séquences possédées. Les
  exclusions explicites restent prioritaires.
- La sauvegarde, la copie et la restauration acceptent le même fichier de
  filtres que l’export DDL. Les objets attachés aux tables écartées dans les
  schémas sélectionnés sont exclus de l’opération. Le filtre s’applique aussi
  aux lignes propres à chaque table ou partition et à l’état des séquences.
  Une dépendance écartée, comme un type d’argument ou une table référencée,
  doit être disponible à la destination.
- `backup save --large-objects` sauvegarde les objets volumineux PostgreSQL
  seuls. La même option avec des schémas ou une commande de copie les ajoute
  au transfert. La restauration sans filtre les rejoue quand ils figurent dans
  l’archive. Avec `--filters`, ajouter `--large-objects` pour les inclure.
  L’archive conserve leurs OID, le contenu binaire et les zones creuses, le
  propriétaire, le commentaire et les droits. Un OID déjà occupé par un contenu
  ou des droits différents annule la restauration. Le rôle d’export doit
  pouvoir lire `pg_catalog.pg_largeobject`.
  [Stockage des large objects dans PostgreSQL 17](https://www.postgresql.org/docs/17/catalog-pg-largeobject.html)
- L’option `--transforms FICHIER` s’applique à la sauvegarde, à la copie et à
  la restauration. Le JSON associe un `SELECT` scalaire à chaque table dans
  son schéma. Ce `SELECT` reçoit le JSON de la ligne dans `input.row` et
  renvoie un objet JSON à charger ou `NULL` pour écarter la ligne. Les champs
  omis reçoivent leur valeur par défaut PostgreSQL. DbAdmin ajuste les
  séquences possédées si les identifiants transformés le nécessitent. Les
  transformations de sauvegarde et de copie s’exécutent en lecture seule
  sur la source. À la restauration elles s’exécutent dans la transaction
  qui charge les lignes. Une seule entrée parmi l’archive, les filtres et
  les transformations peut utiliser `-` pour lire depuis l’entrée standard.
- `database_filters` ajoute des inclusions et exclusions au périmètre commun de
  `ddl compare`, `ddl diff` et `ddl apply`. L’export prend les filtres fournis
  par `--filters`. Les filtres produits par `ddl filters` enregistrent des
  identités exactes, y compris les signatures de routines et les noms avec un point.
- `scope_from_target: true` limite par défaut le rapprochement aux objets décrits
  dans la cible et aux objets attachés à ses tables. Les filtres peuvent étendre
  ce périmètre ou en exclure des objets. Un objet présent en base et absent de la
  cible peut être retiré dans ce périmètre avec `--prune`.
- `renames` décrit les renommages de schémas, tables, colonnes ou objets.
- `remove_schemas` énumère les schémas à retirer. Cette option exige `--prune`
  et protège le schéma `public`.
- `migrations` déclenche des instructions SQL avant ou après une évolution de
  table, de colonne, d’ENUM ou d’un autre objet. Les conditions peuvent être combinées.
  Les traitements `before` voient les anciens noms. Pour un ajout de colonne
  obligatoire, le moteur crée la colonne nullable, exécute le traitement de remplissage et fixe ensuite
  `NOT NULL`. Les conditions de changement de droits, comme `change-schema-access`
  et `change-routine-access`,
  exécutent le traitement `after` une fois les droits et propriétaires
  appliqués.
  Une erreur annule la transaction.
- `datasets` applique les jeux de données dans l’ordre déclaré, dans la même
  transaction que la DDL. La prévisualisation indique les tables concernées.
  Un traitement de migration `after_dataset` voit les données chargées et le
  schéma final. Il peut encore lire les copies déclarées dans `snapshots`.
  Son échec annule la DDL et les écritures de données.
- `after_dataset_when` ajoute une condition à la phase `after_dataset` d’une
  migration. La condition `when` s’évalue toujours sur le schéma initial et la
  cible. Une fois les données fusionnées, DbAdmin exécute `after_dataset_when`
  dans le schéma de la migration, juste avant le premier de ses traitements
  `after_dataset`. La condition est un `SELECT` scalaire sans point-virgule
  terminal qui renvoie un booléen non nul. `true` déclenche tous les traitements
  de cette phase. `false` les écarte ainsi que les événements correspondants.
  Le plan affiche la requête en prévisualisation. L’application et la répétition
  indiquent la décision dans `after_dataset_decisions.<nom>.applied` et, si un
  écouteur `record` a correspondu, l’événement dans `event`. Un veto `no-exec`
  dans cette phase s’applique quand la condition est vraie et annule la
  transaction. Une erreur de requête annule également la transaction.
- `ddl diff`, `ddl apply`, `migration inspect` et `migration rehearse` acceptent
  `--datasets ACTION MANIFESTE`. Le manifeste de `dataset run` choisit les
  données d’installation ou de mise à jour. Ses fichiers et répertoires
  relatifs sont résolus depuis le manifeste. La prévisualisation indique les
  tables sans charger les sources. L’application fusionne les lignes avant
  `after_dataset` et renvoie le bilan de chaque source retenue. Les tables du
  manifeste doivent être locales et dans le périmètre de la DDL. La même table
  ne peut pas figurer dans le manifeste et les datasets intégrés à la DDL.
- `listeners` observe les opérations DDL en sélectionnant l’émetteur, l’action,
  le schéma, l’objet ou sa table parente. L’effet `record` associe le nom de
  l’écouteur à l’opération dans le plan. L’effet `no-exec` bloque la transaction.

Les jeux de données peuvent déclarer des `transformers` par colonne. Chaque
transformateur est un `SELECT` scalaire approuvé par l’administrateur. Il reçoit la
valeur d’origine sous forme de texte dans `$1`. À l’import, le résultat est converti
vers le type PostgreSQL avant de comparer les clés et valeurs. À l’export, il est
écrit dans le JSON. Une requête qui trouve plusieurs lignes provoque une erreur.
L’export et l’aperçu du merge s’exécutent en lecture seule.

L’option `custom_select` accepte un `SELECT` PostgreSQL approuvé par
l’administrateur, avec une colonne nommée pour chaque composante de la clé
naturelle. La sélection définit les lignes existantes du périmètre, en
intersection avec `filter`. Par défaut, la comparaison lit les valeurs stockées.
Avec `compare_columns`, les valeurs calculées par `custom_select` pour ces
colonnes sont converties à leur type PostgreSQL et servent à la comparaison
et à l’export. Des projections différentes pour une même clé interrompent
l’opération. Les clés, les filtres, l’historisation et le contrôle
`update_only_null` reposent sur les valeurs stockées. Si une ligne du dataset
correspond à une clé existante que la
sélection exclut, DbAdmin arrête le merge. Les nouvelles lignes doivent
satisfaire `filter`. L’export peut utiliser le même `custom_select` et le
conserve avec `compare_columns` dans le JSON produit.

Un dataset peut activer `"bddadmin_float_tolerance": true` pour écarter
une mise à jour lorsque l’écart absolu entre deux valeurs finies ne dépasse
pas `1e-10`. Cette règle s’applique aux types PostgreSQL `real`,
`double precision` et à leurs domaines, que PDO PostgreSQL fournit comme
flottants en PHP 8.4. DbAdmin compare les valeurs sources et projetées
après leur conversion vers le type de la colonne. Les clés, les filtres,
les décimaux exacts `numeric`, les entiers, les tableaux et le JSON
gardent leurs règles de comparaison habituelles, de même que les valeurs
nulles, les infinis et `NaN`. Un écart dans cette tolérance laisse la
valeur stockée intacte. Lorsque la ligne n’a aucun autre changement, son
horodatage de mise à jour reste identique. DbAdmin utilise par défaut sa
comparaison exacte pour tous les types.

Lorsqu’une ligne correspond à une clé métier existante, le merge conserve
son identifiant, même si la source renseigne cette colonne. La colonne
protégée est `id` par défaut. `id_column` permet d’en choisir une autre.
Une insertion peut fournir son identifiant ou utiliser le défaut PostgreSQL.

L’option `import`, par exemple `{"id":42}`, attribue cette source aux lignes
insérées dont `source_id` est omis ou nul, si la table possède à la fois
`source_id` et `source_code`. Elle préserve une source explicite et ne
remplit pas le code. `column` et `code_column` permettent de déclarer
d’autres noms dans `import`.

Avec `return_insert_data: true`, `dataset apply` retourne `insert_data`,
une liste des clés naturelles et des clés primaires effectivement insérées,
y compris les identifiants générés par PostgreSQL. `dataset diff` retourne
les compteurs prévus.

L’option `events` permet d’observer le merge appliqué. Avec `report: true`,
`dataset apply` et `dataset run` incluent les événements dans leur réponse.
`channel` publie les mêmes événements aux sessions PostgreSQL qui écoutent
ce canal au moment du commit, y compris pour un dataset exécuté par `ddl apply`.
Un événement contient le schéma, la table, la clé naturelle, l’identifiant du
merge et sa position parmi les événements. Ses `actions` distinguent
`insert`, `update`, `delete`, `archive` et `restore`. Une écriture qui met
à jour et restaure une ligne émet un seul événement avec les deux actions.

`include_unchanged: true` ajoute les événements `same`. `include_data: true`
ajoute la ligne retournée par PostgreSQL, avec les valeurs calculées par
les déclencheurs. Pour une suppression, il s’agit de la ligne supprimée.
Utiliser l’option de données du canal uniquement lorsque le contenu peut être
lu par les sessions connectées à la base. PostgreSQL impose sa limite de
taille aux messages du canal. Un échec de publication annule le merge.

`dbadmin dataset plan ACTION MANIFESTE` prévisualise un lot et
`dbadmin dataset run ACTION MANIFESTE` l’applique dans une transaction. Ajouter
`SCHÉMA TABLE` limite l’action à une table. La configuration contient les
`tables` dans l’ordre d’application, chacune avec ses `actions` et un
`dataset` sans champ `rows`. La clé primaire sert de clé si le dataset
omet `key`. Les actions par défaut sont `install` et `update`.

Chaque table prend les lignes de la première entrée applicable de `sources`.
Un tableau vide est une source complète. Une valeur JSON `null` ou l’absence
de la table permet de passer à la source suivante. Le résultat indique le numéro de
la source retenue, en commençant par 1. Les chemins relatifs sont résolus
depuis le répertoire du manifeste, ou depuis le répertoire courant si le
manifeste arrive sur l’entrée standard.

| `kind` | Contenu |
| --- | --- |
| `inline` | `tables` contient un objet schéma → table → tableau de lignes. |
| `file` | `path` désigne un fichier JSON au même format que `tables`. |
| `directory` | `path` contient les fichiers `SCHÉMA/TABLE.json`, chacun avec un tableau de lignes. |
| `query` | `tables` associe une table à un `SELECT` qui retourne un tableau JSON. Le paramètre facultatif `$1::text` reçoit le nom de l’action. Un résultat `NULL` laisse la place à la source suivante. |

Une source invalide ou une table sans source annule le lot. Une requête de
source peut lire les écritures des tables précédentes pendant `run`.
`plan` lit l’état enregistré dans un instantané en lecture seule.

Les tableaux PostgreSQL dont une borne inférieure diffère de 1 sont exportés
en chaînes, par exemple `"[0:1]={ready,closed}"`. Les tableaux à bornes
ordinaires utilisent les tableaux JSON. L’import conserve les bornes, y
compris pour les clés, les filtres et les tableaux produits par un
transformateur. Deux tableaux de mêmes éléments et de bornes différentes
constituent des valeurs distinctes. Lors du rejeu de la DDL et des données,
DbAdmin interprète les éléments `NULL` selon le format PostgreSQL standard.

L’ajout à un ENUM existant conserve le type et ses dépendances. Pour renommer une
valeur, fournir `enum_mappings` sous la forme schéma → type → ancienne valeur →
nouvelle valeur. Un retrait ou un réordonnancement s’applique par remplacement
transactionnel et exige un mapping explicite, vide si toutes les valeurs restent
valides. Un remplacement prend en charge les colonnes scalaires et les tableaux
des tables ordinaires et partitionnées qui utilisent le type, y compris dans
d’autres schémas. Il verrouille les tables pendant la conversion et conserve
les défauts locaux à chaque niveau de partitionnement et les index simples.
PostgreSQL réanalyse les défauts calculés avec le nouvel ENUM et les évalue
lors des écritures suivantes. Si une expression utilise une valeur retirée,
la même DDL peut modifier le champ `default` de la colonne dans le périmètre
géré. La comparaison utilise la forme SQL qu’exporte PostgreSQL. La valeur
JSON `null` retire le défaut.
Le mapping des tableaux préserve les dimensions, les bornes, les valeurs `NULL`
et les tableaux vides. Un renommage natif de valeur conserve le type et met à
jour les bornes existantes. Pour remplacer un ENUM utilisé dans une clé directe
`LIST`, `RANGE` ou `HASH`, fournir l’arbre entier et les bornes cibles dans la DDL. DbAdmin
reconstruit l’arbre dans la transaction et réinsère les lignes via sa racine pour
que PostgreSQL les route. Chaque feuille recalcule ses colonnes générées
selon ses propres expressions, y compris si une ligne change de partition.
Le rejeu rétablit les index, les valeurs d’identité,
les droits, les politiques et les triggers pris en charge. Il rattache les clés
étrangères prises en charge, y compris les références `NOT VALID` vers la racine.
Plusieurs clés étrangères entre les mêmes tables gardent leurs actions et
leurs commentaires. Les noms personnalisés de leurs contraintes de partition
sont rétablis, y compris lorsque deux noms ont été permutés.
Une référence `NOT VALID` vers une branche dont les lignes pourraient changer de
partition, une vue dépendante ou un arbre publié bloque la reconstruction.
Quand les colonnes d’une vue ordinaire gardent leurs types, DbAdmin remplace
temporairement sa requête dans la transaction, puis rétablit sa définition
et ses options. Cela conserve l’identité de la vue, son propriétaire et ses
droits. Une vue qui expose l’ENUM, son tableau ou le type ligne d’une vue
recréée reçoit une nouvelle identité PostgreSQL. DbAdmin reconstruit ces vues
dans l’ordre de leurs dépendances et rétablit les options, défauts de
colonnes, commentaires, propriétaires, droits, règles et triggers. Les défauts
littéraux typés suivent le mapping de l’ENUM. DbAdmin reconstruit aussi les
vues matérialisées et leurs index. Une vue matérialisée peuplée est recalculée
avec les droits de son propriétaire, tandis qu’une vue créée sans données
reste dans cet état. Les recalculs sur une table étrangère et les dépendances
incompatibles, comme une fonction dont la signature contient le type ligne
d’une vue recréée, bloquent l’opération. Une erreur annule la transaction.
[CREATE VIEW dans PostgreSQL 17](https://www.postgresql.org/docs/17/sql-createview.html)
Le champ facultatif `access` contient le propriétaire,
les droits directs, les délégations `USAGE` et l’éventuelle révocation de
`PUBLIC`. Il se rejoue lors de l’application de la DDL et de la restauration
d’une sauvegarde. Une DDL qui omet ce champ conserve les droits de l’ENUM en
place. Le rôle qui applique la DDL doit pouvoir prendre les rôles qui accordent
les droits.
PostgreSQL rend une valeur ajoutée à un ENUM
existant accessible après validation de la transaction. Un mapping vide demande un
remplacement si la même transaction doit déjà utiliser la valeur ajoutée.

La sauvegarde encode les colonnes de tableaux dont une borne inférieure diffère
de 1 avec la syntaxe PostgreSQL, par exemple `[0:1]={ready,closed}`. La
restauration conserve ces bornes, y compris pour un domaine sur un tableau.
Elle accepte aussi les tableaux JSON des sauvegardes précédentes.

La sauvegarde JSON inclut les lignes et l’état des séquences déclarées comme
configuration d’une extension PostgreSQL. Les filtres suivent le schéma physique
des tables et séquences. La restauration vérifie la version et la condition
dans le catalogue cible, charge les tables dans l’ordre des clés étrangères
et laisse en place les lignes fournies par l’extension hors de la condition.
Les tables liées par un cycle sont chargées dans une seule instruction, ce qui
permet à PostgreSQL de vérifier aussi les clés étrangères immédiates. DbAdmin
contrôle la conservation des lignes préexistantes et vérifie que le filtre
final admet chaque ligne importée, même si sa sélection dépend d’une autre
table. Une archive de configuration seule exige la même extension et les relations
dépendantes sur la cible. Une divergence du catalogue ou une référence
manquante annule la restauration.

Cette sauvegarde JSON tient les données en mémoire. Les objets hors catalogue
nécessitent le chemin de sauvegarde PostgreSQL habituel. La qualification de
la reprise des actions historiques de Galaris et des API Rust suit le plan de
[migration progressive](../../../project/plans/migration-progressive-rust.md).

`make tests-rust-dbadmin` lance les tests du moteur DbAdmin et ses scénarios
d’intégration sur le backend Rust et un PostgreSQL jetable, sans frontend. Avec
`RUST_DBADMIN_LEGACY_IMAGE` défini sur une image Python locale, la suite crée aussi
une base avec cette image, prévisualise la montée si elle retrouve le catalogue
historique des Services, puis synchronise deux fois avec Rust. Elle contrôle le
catalogue après prévisualisation et après le rejeu, la contention sur le verrou
partagé avec Python, les réglages, la clé de signature et la conservation d’un
Travail avec sa tentative et son bail.
Pour rejouer uniquement cette montée, lancer
`make tests-rust-upgrade RUST_DBADMIN_LEGACY_IMAGE=<image-python-locale>`.
Cette cible exige une image Python existante, la sélectionne par son identité
immuable et exécute les deux binaires sur un réseau Docker interne. Elle qualifie
la convergence de DbAdmin, sans remplacer le parcours `make update`.
