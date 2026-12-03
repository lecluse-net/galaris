# ADR 0044 — DbAdmin idempotent comme autorité de synchronisation PostgreSQL

- Statut : Accepted
- Date : 2026-08-21
- Remplace partiellement : ADR 0004 pour l’orchestration opérateur

## Contexte

Atlas comparait déjà la cible SQLAlchemy à PostgreSQL, mais son shell et les réconciliations de
données étaient appelés séparément. Une nouvelle colonne `NOT NULL` sans défaut sur une table
peuplée et certaines évolutions d’ENUM pouvaient donc faire échouer une montée en version avant
qu’un traitement de données ait préparé la base. Atlas exposait aussi directement son cycle aux
commandes opérateur.

Une mise à jour de Galaris doit rester non interactive : l’administrateur qui déploie ne connaît
pas les décisions métier nécessaires pour approuver ou refuser une suppression. Les décisions
doivent être codées, testées et rejouables. En revanche, un échec total ne doit jamais être
masqué : il doit empêcher le backend de servir du trafic et fournir un diagnostic explicite.

## Décision

`core.dbadmin` devient l’unique autorité de synchronisation. Le reste du dépôt appelle seulement
`python -m core.dbadmin` : Atlas, ses fichiers cibles, son schéma de travail et ses options restent
des détails privés sous `core.dbadmin._internal`.

Le périmètre DDL est volontairement simple : Galaris possède entièrement le schéma PostgreSQL
`public`. Une table, colonne, contrainte, index ou type absent de la cible SQLAlchemy y est donc
retiré automatiquement, sans confirmation. Tous les autres schémas sont hors périmètre ; le
schéma `vectors`, les extensions et le schéma de travail Atlas ne sont pas une seconde cible
applicative.

DbAdmin :

- compare l’état réel à une copie isolée des métadonnées SQLAlchemy ;
- ajoute d’abord comme nullable une nouvelle colonne requise sans défaut, exécute les actions et
  datasets, puis pose `NOT NULL` dès que la colonne ne contient plus de `NULL` ;
- prépare les ajouts d’ENUM et remplace transactionnellement un ENUM destructif seulement lorsque
  le développeur a fourni un mapping total des anciennes valeurs ;
- permet aux modules de contribuer des actions conditionnées par le delta et dotées d’une
  postcondition, ainsi que des sources de données et des réconciliateurs d’état dérivé ;
- découvre les `DbAdminDataSource` dans `<module>.dbadmin`, compile les datasets qu’elles
  produisent, refuse collisions et cycles, puis isole leur transaction et leur diagnostic ;
- compose les traitements Hermès existants depuis `back/dbadmin_composition.py`, sans modifier le
  bridge en cours de développement ;
- sérialise les exécutions avec un verrou PostgreSQL et journalise un bilan borné ;
- ne pose aucune question. Un résultat `fatal` produit des logs `ERROR`, un code non nul, bloque
  Uvicorn et fait échouer `make update`. Un résultat `degraded` reste visible mais peut autoriser
  le démarrage ; une expansion inachevée connue produit `staged`.

Depuis le 12 septembre 2026, `make update` prend aussi en charge le développement : les images
dev sont reconstruites avec cache, puis la stack redémarre et attend un backend sain. La commande
de démarrage dev appelle DbAdmin avant Uvicorn, comme l’entrypoint de production.
Depuis le 16 septembre 2026, les mises à jour ordinaires de production réutilisent également
le cache Docker, tout en vérifiant les images de base avec `--pull`. Le build frontend produit
le manifeste de précache PWA. Depuis le 2 décembre 2026, ses entrées suivent les URL hachées ou
les révisions de contenu, et non un identifiant aléatoire de compilation. Cette invalidation
n’exige pas de reconstruire les dépendances et les exécuteurs inchangés. Le chemin `RELEASE_DIR`
conserve ses images qualifiées sans reconstruction.
`make sync-db` rejoue le même orchestrateur dans le conteneur de développement sans redémarrage.
Les tests utilisent également ce chemin sur leur PostgreSQL éphémère.

## Conséquences

### Autorité du catalogue — 2 décembre 2026

Les métadonnées SQLAlchemy ne définissent plus la cible. Le catalogue SQL embarqué
dans Rust définit `public`. SQLx relève les deux côtés de la comparaison à partir
de PostgreSQL et Atlas applique la cible comme auparavant. Les mappings ORM Python
suivent le catalogue sans le produire. Voir la [décision 0332](0332-modular-rust-backend.md).

Rust et SQLx possèdent aussi l’écriture du journal des actions, l’admission des reprises
et leurs prérequis publics. Les contributions Python restent transactionnelles. Le journal
enregistre leurs résultats séparément, ce qui conserve la reprise par postcondition après
une interruption entre le commit métier et le reçu.

L’automate Rust décide de l’ordre des étapes, des barrières de contraction et du verdict.
Le pilote exécute les opérations de schéma SQLx et les passages Atlas directement. Il
valide et prépare les obligations de migration avant l’expansion et exécute les actions
compilées dans l’ordre des clés de chaque phase. Pendant la transition, Python ne reçoit
que la contribution historique effectivement admise et, au besoin, le reçu du
dataset après commit pour rafraîchir un cache. Le pilote Rust valide le graphe
des datasets et reconcilers avant l’expansion, puis exécute les contributions
compilées dans le même processus. Les réglages de déploiement ne sont pas transmis
au sous-processus Atlas.
La perte de l’automate ou du verrou annule l’étape active et interdit de poursuivre le cycle.

Le moteur SQLx fusionne les datasets statiques sans callback sur le catalogue
PostgreSQL. Un module Rust peut résoudre ses lignes dans la même transaction avant
la fusion, comme le fait Authorize pour le rôle administrateur et ses attributions.
Authorize initialise aussi les rubriques de privilèges en Rust dans la transaction
du dataset. La création ou la reprise de la rubrique, les affectations et le reçu
se valident ensemble, sans repasser sur l’organisation définie ensuite par un administrateur.
Le catalogue des codes RBAC est embarqué dans le binaire Rust, avec le module propriétaire
de chaque code. Le merge ne découvre plus de déclarations Python et n’écrit pas de fichiers
de développement. La génération explicite des accès d’application lit le même fichier source.
Rust calcule aussi l’ordre commun des datasets et reconcilers et rejette un graphe
incomplet, ambigu ou cyclique avant l’expansion. Pour les contributions portées,
les clés, la criticité, les dépendances et les traitements sont compilés. Le pont
Python sélectionne ces contributions par référence et n’en redéclare pas les dépendances.
Un fournisseur Python qui prend des verrous ou écrit avec un callback conserve sa
transaction avant d’être remplacé par un programme natif.

Les actions natives SQLx valident les effets et le reçu dans une transaction.
Un point de sauvegarde laisse inscrire le diagnostic primaire après l’annulation
d’un traitement en échec. Un reçu impossible à inscrire annule aussi les effets.
La clé et le checksum publiés restent reconnus, y compris les compatibilités
historiques des transferts Agent.
Le binaire compose les contributions de leurs crates. Leur déclaration compilée
fait autorité pour le delta, l’admission et la reprise. Python n’enregistre que
les groupes des modules actifs, sans redéclarer les révisions ni les déclencheurs.

`make sync-db` et le démarrage du conteneur utilisent la même commande
`galaris-runtime dbadmin-synchronize`. Le catalogue de la version décide
du chemin avant toute connexion. Le pilote historique reste utilisable
tant qu’un propriétaire manque. Lorsque toutes les obligations et leurs
dépendances sont compilées, le coordinateur Rust prend seul le verrou et
choisit entre installation, reprise, mise à niveau et réconciliation.
Une fois un chemin lancé, un échec ne permet pas de passer à l’autre.

### Durcissement des conversions d'ENUM — 27 septembre 2026

Une modification d'ENUM existant passe un contrôle de droits, d'état et de dépendances avant
les actions métier, également en simulation. Les dépendances dont la sémantique ne peut pas
être préservée sont refusées explicitement ; elles ne sont jamais supprimées par cascade.
Le remplacement conserve propriétaire, droits accordés par celui-ci, commentaire et défauts
constants avec le mapping des lignes. Le lot complet d'enums est atomique, y compris si une
conversion échoue ou est annulée après une première conversion réussie. Le contrôle est répété
sous les verrous de tables avant le DDL, avec les limites de durée existantes.

Cette frontière ne crée pas de transaction globale avec les actions ou Atlas et n'autorise
aucune réparation automatique des droits d'une installation. Les tests utilisent de vrais rôles
PostgreSQL, des données synthétiques, des dépendances bloquantes, un verrou concurrent et des
interruptions, en plus du parcours complet orchestrateur–Atlas et de son rejeu. Une base neuve
possédée par le superutilisateur ne suffit plus à qualifier les conversions d'enums.

### Effets de la décision

- une suppression dans `public` est une décision déclarative du code et non une question posée au
  déploiement ;
- un modèle qui cible un autre schéma est refusé avant l’appel à Atlas ;
- l’idempotence est vérifiable par une seconde synchronisation sans DDL ;
- les transformations nécessitant une décision métier restent impossibles sans mapping ou
  postcondition explicite, et échouent alors avant la transformation destructive ;
- `HistoryMixin` ne change pas. Les tables techniques du journal DbAdmin ne l’utilisent pas ;
- le bridge Hermès et ses migrations en cours ne sont pas modifiés par cette décision ;
- le lifespan FastAPI ne synchronise plus de données persistantes : il charge seulement en
  mémoire les paramètres déjà réconciliés par DbAdmin.
- un dataset est toujours un merge tabulaire par clé naturelle. Une projection ou une réparation
  procédurale est explicitement un `DbAdminReconciler`, jamais un dataset à handler opaque.

## Preuves dans le code

`back/core/dbadmin/`, `back/modules.py`, `back/core/server.rs`, `bin/test-back.sh`, les cibles
`make update` / `make sync-db` et les tests de `core.dbadmin`.
