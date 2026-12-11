# Migration progressive du backend vers Rust

- Statut : `in-progress`
- La [décision 0334](../decisions/0334-standalone-rust-backend.md) engage un serveur
  indépendant dans `back-rust/`. La première tranche porte sur la configuration,
  l’accès PostgreSQL, les sondes de santé et les tests isolés.

## Cible de réception

Le travail se poursuit dans l’artefact `dbadmin-rust2`. Le résultat attendu est le
remplacement du backend Python. Les mêmes fonctionnalités doivent être accessibles
aux mêmes consommateurs et avec les mêmes droits, données et effets durables. Deux
écarts sont intentionnels : DbAdmin Rust élargit la couverture et travaille directement
sur PostgreSQL sans Atlas, et l’exécution agentique peut être remaniée autour de Rig
Core selon la [décision 0335](../decisions/0335-unified-rust-agent-inference.md).
Le backend Python reste la référence de comparaison, pas le moteur de repli final.

### Modules reçus à 100 %

Inscrire un module dès que les fonctionnalités de référence, ou les remaniements
explicites ci-dessus, sont qualifiés sur l’artefact. Pour chaque entrée, noter la
révision ou empreinte du code, les parcours et commandes effectivement réussis et
la preuve de conservation des droits, données et effets quand elle s’applique.
Un succès sur un sous-ensemble, la seule présence de sources ou une preuve issue
d’un autre checkout ne vaut pas réception. Un module reçu n’est pas réattribué
sauf régression confirmée ou changement qui invalide la preuve.

- **`app.dashboard` — reçu à 100 % le 8 décembre 2026.** Le seul contrat du
  module Python est `GET /api/dashboard?month=…`, une lecture sans autre effet.
  Les quatre tests du module passent sur PostgreSQL 17 convergé avec DbAdmin
  (`cargo test --release --locked --offline app::dashboard:: -- --include-ignored --test-threads=1`,
  instantané `051ee4f9…`, sources du module et verrou Cargo `8b06bd3e…`). Ils
  qualifient les compteurs et usages persistés, les mois courants et précédents,
  le calendrier local, la forme des réponses et erreurs et les droits propres,
  globaux et révoqués. La lecture a également été exercée sur le serveur Rust
  assemblé, sur l’instantané `12176e2e…`. Le widget distinct d’activité en direct
  dépend de Work, Agent, LLM et WebSocket ; la réception de cette route ne
  valide pas ces contrats ni la page complète.
- **`bridge.cerebras` — reçu à 100 % le 8 décembre 2026.** Le profil de
  catalogue et la politique Chat du bridge Python sont portés sur Rig Core.
  Les deux tests ciblés (`cargo test --release --locked --offline --config profile.release.package.galaris-backend.opt-level=0 cerebras`,
  sources testées `2a8c3aa7…`) couvrent 48 combinaisons modèle–effort comparées
  au SDK Python épinglé, puis quatre requêtes HTTP de bout en bout avec
  une seule soumission, le streaming et la comptabilité des tokens. Les options
  Chat conservées ou ignorées suivent la politique du bridge. Le proxy OpenAI
  historique et sa surface de paramètres bruts restent à qualifier dans
  `app.llm`, sans réattribuer le bridge.
- **`app.webhook` — reçu à 100 % le 8 décembre 2026.** Le contrat actif du
  module Python est le retrait du webhook générique. Sur le serveur Rust
  assemblé `0ff21e82…`, après convergence PostgreSQL 17, les trois requêtes
  de référence renvoient 404 et ne créent aucun Work, même avec le jeton
  partagé obsolète (`run-frozen-webhook-retired.sh`, sortie 0). Le test de
  non-régression est branché dans la porte Rust. Le traducteur Python dormant
  n’a aucun consommateur de production et n’est pas réactivé. Les webhooks
  dédiés restent à la charge de leurs modules respectifs.
- **`app.onboarding` — reçu à 100 % le 8 décembre 2026.** Sur `0ff21e82…`
  (manifeste des quatorze sources `2f8073b7…`), le `GET /api/onboarding/overview`
  restitue la langue, les six statuts et leurs deux alias selon les droits
  courants. Neuf tests ciblés couvrent notamment les profils LLM signés par
  code, URL ou alias, la clé requise, l’ambiguïté et le retrait. Le rejeu Chromium
  contre le même serveur confirme les vraies lectures, la persistance de la
  langue et la confirmation de Welcome après rechargement. L’exécution de la
  première mission et la compatibilité des anciens plugins restent à la charge
  des modules qui les fournissent.
- **`bridge.models_dev` — reçu à 100 % le 8 décembre 2026.** Les quatre
  contrats historiques sont reliés aux consommateurs Rust de découverte,
  de métadonnées et de rafraîchissement nocturne. Six requêtes de référence
  Python et neuf tests Rust ciblés passent, dont deux sur PostgreSQL (sources
  du bridge et de ses consommateurs `e3f20713…`). La découverte préserve
  identifiants, valeurs explicitement fournies et variante Codex `:fast`,
  complète les modalités inconnues et récupère après panne. Le lot nocturne
  ne persiste ni tarif d’alias ni tarif de cache périmé. L’invalidation empêche
  une réponse ancienne de repeupler le cache. Le repli d’inférence hors
  catalogue Rig reste à la charge d’`app.llm`.
- **`bridge.groq` — reçu à 100 % le 8 décembre 2026.** Les tests de bridge
  couvrent le profil, Chat et Responses, l’effort par modèle, la vision, la
  reprise sans identifiants distants et la transcription Whisper multipart.
  Les douze cas supplémentaires sur les options brutes concordent avec
  le SDK Python (`b6205b92…`), et les tests Rig du manifeste `a9c94da5…`
  rejouent les chemins Chat et Responses concernés. Le test HTTP PostgreSQL
  du proxy confirmant le transport Chat avec la connexion Groq enregistrée
  passe également. Les autres entrées du proxy générique restent dans `app.llm`.
- **`bridge.perplexity` — reçu à 100 % le 8 décembre 2026.** Vingt cas de
  référence Python et le lot Rust (`a9c94da5…`) couvrent le profil et l’alias,
  l’ajout de `/v1` pour un code explicite, les options Chat et Responses,
  les instructions inline et la reprise avec identifiants d’outils portables.
  Le rejeu comprend 43 tests Rig, la découverte et deux scénarios PostgreSQL.
  Le repli 400/404/422 donne deux appels journalisés, sans nouvelle soumission
  après ouverture du flux. Le proxy Chat atteint aussi le chemin Perplexity
  avec la clé correcte. Les autres entrées OpenAI partagées restent dans `app.llm`.
- **`bridge.mistral` — reçu à 100 % le 8 décembre 2026.** Quatre tests
  ciblés (`9192865c…` pour le bridge) comparent la politique d’effort et les
  contrôles Chat, le streaming, la vision Pixtral et les embeddings au
  comportement Python. Le lot Rig ultérieur rejoue les trois scénarios
  Mistral, et le test HTTP PostgreSQL du proxy confirme les contrôles du
  profil Mistral sans donner ces capacités à une connexion générique.
  Les entrées multimodales et outils du proxy partagé restent ouvertes dans `app.llm`.
- **`bridge.cohere` — reçu à 100 % le 8 décembre 2026.** Les contrats
  Python actifs sont le catalogue de modèles, Chat et embeddings, sans
  rerank. L’oracle Python épinglé à Pydantic AI 2.61.0 vérifie onze cas
  d’effort, le rejet avant envoi d’un effort invalide pour un modèle de
  raisonnement et les échanges HTTP de ces trois contrats. Le lot Rust
  (bridge `f4c50747…`, intégration Rig testée `20c70a11…`) passe les
  45 tests Rig, le catalogue et deux parcours HTTP sur PostgreSQL. Chat
  conserve les options admises et la comptabilité en JSON comme en flux.
  Les embeddings appellent `/compatibility/v1/embeddings` et vérifient
  dimensions, ordre et usage. Les deux parcours refusent l’accès hors
  périmètre. Les entrées génériques multimodales et outils restent dans
  `app.llm`.
- **`bridge.together` — reçu à 100 % le 8 décembre 2026.** Le contrat
  propre au bridge couvre le catalogue `togetherai` et Chat par clé API.
  L’oracle Python épinglé à Pydantic AI 2.61.0 vérifie dix adaptations,
  deux refus, la découverte et les transports JSON et SSE. Les 47 tests
  Rig et le parcours HTTP sur PostgreSQL passent sur un overlay de
  `f28a7308…` (bridge `28857254…`, intégration Rig testée `d6177ce8…`).
  Le chemin enregistré `/together/V1/chat/completions` est conservé sans
  suffixe ajouté, ainsi que l’effort, les options acceptées, le journal
  et le refus hors périmètre. Le bridge ne déclare pas de transport
  Responses natif. Les extensions du proxy générique restent dans `app.llm`.
- **`core.websocket` — reçu à 100 % le 8 décembre 2026.** Sur
  `f28a7308…` complété par le transport `9b36d583…` et ses fixtures, le
  vrai client Socket.IO et les tests Rust et Python passent. Le préflight,
  le passage polling vers WebSocket, la reconnexion après interruption
  PostgreSQL, le filtrage des salles et la révocation active sont vérifiés.
  Le polling transmet 520 adhésions et récupère les avis après la 128e.
  Une projection de plus de 48 ko est remise seulement à un abonné
  autorisé, après commit. L’avis PostgreSQL ne transporte que sa référence
  et un avis trop grand est explicitement refusé. Les producteurs métier
  restent dans leurs modules, et le format des identifiants historiques
  est qualifié séparément dans `core.user`.
- **`bridge.fireworks` — reçu à 100 % le 8 décembre 2026.** Les contrats
  du bridge couvrent catalogue `fireworks-ai`, Chat, Responses sans
  références distantes, vision, embeddings et diffusion des cinq modèles
  SDXL. L’oracle Python avec Pydantic AI 2.61.0 vérifie les contrôles par
  protocole, le rejeu Responses et 25 choix de taille. Sur l’overlay final
  de `f28a7308…` (bridge `e21c0d13…`, adaptateur image `3028a578…`), 46
  tests Rig/Catalogue, 5 tests Image et 2 parcours PostgreSQL passent.
  Les deux parcours couvrent Chat JSON/SSE et vision sous droits vivants,
  puis embeddings avec dimensions, ordre et coût associés au reçu. La
  publication des fichiers et les contrats génériques du proxy restent à
  leurs propriétaires.

## Premier parcours utilisable sous Rust

Le [pilote local de dbadmin-rust2](../../pilot-rust/README.md) assemble le
frontal existant et le backend Rust sur son propre volume PostgreSQL géré
par DbAdmin, sans Atlas. Le 8 décembre 2026, la recette Chromium réussit
contre le runtime `ef3ac4bb…` (`pilot-rust/pilot.sh check`, sortie 0).
Elle confirme la connexion, le tableau de bord, l’envoi et la relecture
de messages Chat, ainsi que la création, l’autosauvegarde et la
réouverture d’un document Texte. La réponse Chat est produite par Rig
avec un fournisseur simulé. Le compte lecteur ouvre bien la bibliothèque
mais n’y voit pas le document privé, et sa lecture directe renvoie 403.
Le sélecteur de propriétaires répond aux éditeurs sans exposer son catalogue
aux lecteurs. Sur `5986b54d…`, la même recette confirme aussi le classement
à la racine par le frontal (`PUT /api/documents/{id}/tags`, 204). La porte
`make tests-rust-document` passe sur PostgreSQL 17 et vérifie le catalogue
privé, la racine explicite, le déplacement en dossier, la révocation
immédiate d’un accès hérité et la conservation du contenu et des
classements personnels d’un autre compte.

Sur ce même runtime, la recette du 8 décembre 2026 ouvre aussi le carnet
Contacts du frontal. Elle crée un correspondant synthétique pour l’agent,
modifie son nom et retrouve le nom et l’adresse après rechargement. Le
compte de contrôle, sans privilège Contact, reçoit un 403 sur la fiche.
Ce parcours valide la gestion courante via le frontal, pas le module Contact
complet. Les écritures agentiques `contact_create` et `contact_update`
restent à porter avec leurs droits et modes d’approbation.

Ce jalon d’assemblage complète le suivi des lots. Il ne valide pas
un module à 100 % ni la bascule de `dev`.

## Relevé reproductible

`make rust-migration-status` génère un tableau du checkout courant, modifications locales
et sources non ignorées incluses. Les composants appelés directement
au démarrage sans déclaration dans `back/modules.py`, comme
`core.websocket`, restent recensés et peuvent être reçus. Ils ne gonflent
pas le nombre de modules déclarés côté Python. Le relevé sépare trois mesures :

- **Empreinte de code** : fichiers Rust/Python et part Rust = Rust ÷ (Rust + Python).
  Les fichiers de test et le SQL Rust sont comptés séparément. Les déclarations
  (`mod.rs`, `lib.rs`, `models.rs`, `privileges.rs`, `schemas.rs`, `contracts.rs`) sont
  signalées au sein du total Rust. Un test Rust intégré ne crée pas un fichier de test.
  Le périmètre couvre `core/app/bridge` et les sources à la racine des deux backends,
  hors scripts et suites Python transversales, exécutables annexes et images
  `default-agent`. Aucun rapport un-à-un entre fichiers ni retrait de Python
  n’est déduit de ces comptes.
- **Branché** : contrats recensés dont le parcours décrit est accessible dans le
  candidat autonome ÷ contrats recensés pour le module. Un contrat absent, partiel
  ou non relié ne compte pas au numérateur. Les dénominateurs restent visibles pour
  distinguer l’arrivée d’un contrat et l’avancement à périmètre constant.
- **Vérifié** : parmi ces mêmes contrats, seuls les contrats couverts par une porte
  réussie dans le relevé comptent. `0/N` indique l’absence de preuve positive dans ce
  relevé et `N/D` l’absence de périmètre recensé. Aucune des deux valeurs ne signifie
  que le module est complet. Même `N/N` sur un pilote ne remplace pas la réception du
  module ni la recette de bascule ci-dessus.

Le registre `tooling/rust-migration/contracts.txt` associe des identifiants stables à
des contrats observables, aux sources candidates et aux portes qui les exercent
effectivement. Lors d’un portage, compléter le périmètre avec les consommateurs et
leurs garanties, garder les identifiants existants, puis changer un état après revue
du point d’entrée et des assertions. Ne pas porter dans ce registre les résultats
d’une autre branche ou d’un autre binaire.

```bash
make rust-migration-status
bash bin/rust-migration-status.sh --verify document --verify inference
```

Sans option, le relevé est statique et ne démarre rien. Avec `--verify`, les portes
choisies utilisent leurs bases jetables habituelles et leurs journaux restent sur
stderr. Un échec est visible dans le tableau et dans le code de sortie. L’empreinte
des entrées est contrôlée avant et après le relevé. Les portes disponibles sont
`inference`, `dbadmin`, `work`, `document`, `calendar`, `auth` et `console-admin`.
Pour conserver un historique, enregistrer la sortie et comparer les contrats par
leur identifiant, pas uniquement les pourcentages.

## Portage du socle

- Le registre Rust couvre les modules déclarés dans `back/modules.py`. Les schémas
  et privilèges sont déclarés dans leur module `core`, `app` ou `bridge`. DbAdmin
  génère la cible PostgreSQL, prend le verrou partagé et compare les catalogues.
  Les tables hors catalogue restent sous la responsabilité de leur propriétaire actuel.
  `ddl models` exporte la cible canonique et le filtre des tables gérées. Le
  catalogue réel s’exporte séparément avec `ddl export` et ses filtres optionnels.
  La comparaison PostgreSQL vérifie 224 tables, 144 codes de privilège, 2 682
  colonnes, 1 197 contraintes, 1 089 index et 635 valeurs par défaut, expressions
  calculées ou modes d’identité.
- La commande de synchronisation et la suite Docker exercent la convergence du
  périmètre activé. Les datasets préservent les valeurs administrées. La clé de
  signature reste dans Params et utilise le même format Fernet et la même dérivation
  de la clé maître que Python.
- Le portage HTTP couvre des lectures de profils et de rôles, la révocation et la
  rotation des sessions existantes, et plusieurs réglages du cœur. La suite à compléter
  couvre la connexion initiale, les inscriptions, les invitations, MFA, les mutations
  des comptes et droits, et les paramètres propres aux autres domaines.
- La sonde Rust distingue l’état PostgreSQL, du moniteur et des workers
  effectivement lancés. Deux tests ciblés vérifient la dégradation sur arrêt
  d’un worker optionnel, l’indisponibilité sur panne critique et une sonde
  `/live` qui reste disponible sans PostgreSQL. Le serveur assemblé
  `4a41bf73…` passe de 200 à 503 puis à 200 à la reconnexion de PostgreSQL,
  sans redémarrage du processus HTTP. Cinq tests ciblés couvrent désormais
  le redémarrage contrôlé d’une racine, ses délais, l’exclusion de générations
  concurrentes et l’arrêt sans reprise tardive. La purge des sessions est
  la première racine raccordée. Son assemblage et les autres racines restent
  à qualifier.
- Le driver PostgreSQL de BddAdmin sert de référence au moteur Rust. Le moteur couvre
  l'export, le diff et l'application de DDL JSON sur les objets catalogués ainsi que
  la fusion de données JSON. La mise en service attend la parité des routes et de
  l'administration, les actions et reconcilers historiques de DbAdmin, et le rejeu
  intégral sur une base Python peuplée. Python reste le mode par défaut.
- Montée directe de DbAdmin rejouée le 8 décembre 2026 avec `make tests-rust-upgrade`
  sur une base synthétique produite par l’image de qualification Python 0.3.1
  (`sha256:d33e66ac…`). Rust n’a ouvert aucun journal de convergence tant que Python
  détenait le verrou partagé. Le dry-run a laissé le catalogue intact. L’application
  puis son rejeu sans delta ont conservé identités, droits, réglages, clé de signature,
  UUID et URI Work, lien causal, bail, tentative réservée et quota. Ce parcours
  ne passe pas par `make update`. Son rejeu sur `4a41bf73…` sort à 0 et
  confirme aussi la conservation des identifiants SMTP chiffrés.
- Le scénario distinct `make tests-rust-deployment` a passé le vrai `make update`
  en développement sur une pile jetable avec Python `d33e66ac…` et Rust `2919c781…`
  épinglés par identifiant Docker. Un verrou PostgreSQL a bloqué la convergence et
  le démarrage des deux services. Le journal a gardé le code `55P03`. Après
  libération, le schéma a convergé, la sonde Rust a répondu et le second passage
  n’a apporté aucun delta. L’ancienne base a été restaurée dans une base distincte
  et acceptée par le vrai DbAdmin Python. Les tests de commande simulés exercent
  l’ordre et la préservation des diagnostics en développement et en production.
  Cette preuve ne couvre ni le proxy et les fichiers utilisateur réels, ni la
  bascule du corpus complet sur cette image. Sur un nouvel instantané
  `06fa9d4b…` (image Rust `743efe…`), le scénario réel a signalé l’indexation
  native des 555 pages et 4 678 passages, le rejeu, la restauration Python et
  le rejet d’une révision attendue volontairement différente. L’ancien index
  est resté intact. Le scénario a imprimé `PASS` et nettoyé la pile. L’enveloppe
  de lancement a néanmoins renvoyé 1. Le même scénario a ensuite passé de bout
  en bout, avec sortie 0, sur l’instantané `4a41bf73…` et l’image `7e80027a…`
  en vérifiant aussi la révision du corpus embarqué et le nettoyage de la pile.
  Sur `a58b8b7f…`, la suite intégrée DbAdmin dépasse les scénarios SQL/MED,
  RLS et réplication,
  puis s’arrête sur la vérification du rejeu après révocation d’un droit
  dans `module-actions.sh`. Le rejeu ciblé conserve le droit révoqué sans
  réécrire les lignes. Le test rejetait l’action Skill indépendante signalée
  `already_satisfied` alors qu’elle ne modifiait rien. Les fixtures RBAC et Mail
  passent après correction sur le même binaire. Elles vérifient l’absence de
  réapplication et la conservation des données. La suite complète corrigée
  `make tests-rust-dbadmin` sort à 0 sur `628edcb0…`, y compris les deux tests
  terminaux de convergence et de contraction. Cette capture précède le
  provisionnement des huit services obligatoires. La montée depuis Python
  sur `ee3075ed…` a reproduit le blocage explicite sur le service historique
  `conversation` avant son transfert vers Chat. La recette passe ensuite de
  bout en bout sur `0ff21e82…` avec la seule correction SQL du seed Voice
  `ddd1f438…`. Le vrai `AfterExpand` contribue avant le dataset, et le verrou,
  la conservation des données et la répétition de la montée sont vérifiés.
  `make tests-rust-upgrade` repasse ensuite sur le gel `12e34959…` sans
  overlay, depuis l’image Python peuplée `d33e66ac…`. Les identités et droits,
  la configuration, les secrets chiffrés et la tentative Work restent lisibles.
  Le rejeu passe aussi sur `f28a7308…` avec le nouveau comportement des
  datasets et le verrou historique, sans overlay.
- Un second contrôle du catalogue géré en fin de transaction empêche désormais
  une contribution de valider une dérive introduite après l’expansion. Un test
  PostgreSQL ciblé reproduit l’ancien faux succès, puis vérifie que le correctif
  annule le DDL, le dataset et les actions, conserve le diagnostic et permet un
  nouveau passage. Le statut CLI d’un journal vide a aussi été vérifié avec un
  code 1. `make tests-rust-dbadmin` passe ensuite sur `0ff21e82…`, y compris
  cette vérification finale, le renommage Work et les trois scénarios PostgreSQL
  dédiés. Le moteur des datasets à dépendances nommées passe son test dédié
  sur PostgreSQL jetable, avec cycle et dépendance inconnue refusés avant
  écriture, branche facultative isolée, dépendants bloqués et rollback global
  si un dataset obligatoire échoue. Les 16 tests unitaires DbAdmin passent
  aussi sur cet overlay. Un second test PostgreSQL prouve
  que le dataset indépendant et le reconciler continuent après l’échec
  obligatoire lorsque le point de sauvegarde est restauré. Le descendant est
  bloqué, le rollback global efface les écritures et le SQLSTATE reste dans
  le journal. Un test dédié valide aussi l’occultation des secrets dans
  l’événement immédiat, le JSON CLI et `dbadmin_issues`, sans perdre phase,
  clé, SQLSTATE et fin du diagnostic borné. Les 17 tests unitaires associés
  passent. Sur la même base, un autre scénario reproduit la dégradation,
  durcit uniquement la colonne du dataset indépendant réussi, puis converge
  après retrait du défaut. Les lignes indépendantes et le rejeu sont vérifiés
  sans réécriture. `make tests-rust-dbadmin` sort à 0 sur `f28a7308…`, avec
  les 17 tests unitaires, les scénarios CLI et les cinq tests PostgreSQL
  requis, dont la reprise de dataset dégradé. Ce gel précède la correction
  des traces d’actions historiques ouvertes en cas d’échec avant rejeu.
  Avec l’exécutable ciblé `0bdcaa5…`, les deux tests d’occultation et la
  fixture PostgreSQL `module-actions.sh` passent. La cause est conservée
  avant l’effacement d’un reçu compatible, et les deux actions encore
  ouvertes sont signalées avant un refus, sans restituer les secrets.
  Un audit de parité a ensuite reproduit un autre écart. Une colonne
  déjà présente, encore nullable et avec `DEFAULT`, échoue en `23502`
  avant la contribution de reprise des lignes. Le test PostgreSQL et les
  18 tests unitaires passent après correction. Sans reprise, la colonne
  existante reste nullable et son `NULL` est conservé. Une contribution
  `AfterExpand` ou un dataset déclaré peut la remplir avant le durcissement.
  Une nouvelle colonne obligatoire avec `DEFAULT` reste non nullable dès
  l’expansion, comme dans la référence Python. Une première tentative de
  qualification commune `de3c4fb7…` a réutilisé par erreur le binaire
  Cargo de la base malgré l’overlay des sources. Le succès de la montée
  et l’échec du diagnostic historique sur ce binaire ne qualifient donc
  pas la combinaison. Sur le binaire réellement recompilé `df7de984…`
  (`c106804c…`), le scénario de `module-actions.sh` passe avec les causes
  historiques préservées et occultées. `make tests-rust-upgrade` sort à 0
  avec le même binaire. Il respecte le verrou Python et conserve l’accès,
  la configuration, les secrets SMTP chiffrés, la clé de signature et le
  Work en attente. La porte moteur sur cette paire sort aussi à 0, avec
  18 tests unitaires, cinq scénarios PostgreSQL dédiés, le rejeu des reçus
  et l’arrêt brutal. Cela qualifie la montée et le moteur de ce gel.
  La transition PostgreSQL `NOT VALID` vers validé est auditée en dehors
  de cette preuve. La référence `df7de984…` exigeait une reconstruction
  qui changeait les identités et perdait les commentaires des contraintes.
  Le rejeu ciblé `fd627d95…` valide désormais CHECK et FK en place. Il
  vérifie la portée, le rollback des lignes invalides, les identités et
  commentaires préservés et la seconde application sans réécriture. La
  suite intégrée ne contient pas encore ce scénario dédié.
- Sur `f28a7308…`, le
  vrai processus CLI est tué après expansion DDL et écriture de dataset
  constatées par PostgreSQL. La sortie 137 ne publie aucun succès, la
  transaction est annulée, le verrou est libéré et `status --latest`
  conserve le reçu valide. Le rejeu converge sur la même base sans
  réécrire les lignes indépendantes. Cette preuve est intégrée à la suite
  DbAdmin pour les prochaines captures.
- Sur le runtime assemblé `12e34959…`, la contribution Memory `BeforeExpand`
  refuse une archive contradictoire sans perdre les lignes Task. Après
  correction de la fixture, elle normalise les références et le renommage
  Task vers Work conserve les contraintes, les liens et l’audit. Le second
  passage ne rejoue pas l’action. Le même runtime qualifie le seed Agent
  des titres et le transfert du pointeur historique `galaris.agent_id` avant
  contraction, avec rollback en cas de conflit. Cela ne qualifie pas encore
  le provisionnement avec les autorisations Services réelles.
- La porte DbAdmin intégrée `12e34959…` refuse un état de test qui mélange
  la table `tasks` et la colonne native `memory_usages.work_id`. Les fixtures
  Agenda et Work reconstruisent désormais aussi la colonne et l’index du
  schéma Python. Chacune repasse sur le même binaire avec une base neuve.
  Agenda conserve le lien d’usage Memory vers la tâche migrée et ne la
  redéclenche pas. Work conserve également l’identité de l’index, le compte
  Service, sa portée et les tentatives. La garde Memory reste inchangée.
  La porte intégrée repasse sur `f28a7308…` avec ces fixtures.

## Inférence agentique native

Le [socle de l’architecture agentique dans Galaris](https://galaris.lecluse.net/documents?document_id=a98c2f28-d01e-4715-a300-abd245836f1e)
fixe un principe de base pour le chantier Rust : **The show must go on.**
On exige du LLM le minimum et on ne rejette jamais une sortie pour sa seule
forme. Un HTML mal formé est accepté comme contenu, quitte à le reparser ou
à le normaliser sans rappeler le modèle. On poursuit avec la partie
exploitable, sans inventer ce qui manque ni autoriser un effet indéterminé.

La [décision 0335](../decisions/0335-unified-rust-agent-inference.md) fixe le contrat
commun de prompts, d’historique, de paramètres et de résultats côté Rust. Le portage
priorise les tours de conversation ordinaires sur Rig Core et le harnais Claude Agent
embarqué pour les soumissions Deep et les tentatives de Task. Chaque domaine conserve
son autorité sur l’exécution et applique le résultat à son propre état.

La cible `make tests-rust-agent` exécute les tests unitaires Rust, les tests
d’intégration de l’inférence dans PostgreSQL et les scénarios avec le CLI Claude
épinglé, sur une pile Docker jetable.

L’activité en direct lit les appels LLM en cours et se rafraîchit après une
invalidation Socket.IO native. Sur `4a41bf73…`, la lecture HTTP et les deux
transports Socket.IO relisent la même autorité. La notification n’embarque ni
prompt ni résultat, ne part qu’après commit et est refusée hors portée, même
après révocation sur une session déjà connectée. Cinq scénarios Chromium
ciblés couvrent le rafraîchissement du composant. Cette preuve ne qualifie pas
les autres événements WebSocket ni les autres vues du journal LLM.

Le [test différentiel](../../bin/test-agent-inference-parity.sh) démarre les deux
backends et un fournisseur synthétique sur un réseau Docker isolé. L’option
`--reference-only` exécute la référence Python seule.

Le corpus comparatif a rejoué 92 appels fournisseur simulés entre les deux
backends. Trente appels couvrent quinze routes texte par backend, dont Ollama
sans clé. Les autres couvrent le texte, les sorties structurées, les décisions
par profil et le Chat. Le corpus vérifie aussi quatre refus de schéma avant tout
appel fournisseur. Deux images PNG et JPEG déjà publiées passent chez
le même fournisseur synthétique pour les deux backends. Le test compare les octets,
le texte, la réponse et l’usage, et vérifie que le rôle sans accès au fichier
ne provoque aucun appel. Le scénario texte direct crée et ouvre un salon, lit
la réponse partielle dans l’activité, puis retrouve les deux messages du tour
dans l’historique. Le scénario de secours rejoue un refus `429` puis une réponse
du modèle secondaire avec un quota d’une seule requête logique. Les deux appels
physiques du tour conservent leurs reçus et leur coût.
Six appels d’embeddings supplémentaires comparent le protocole OpenAI-compatible
et Ollama, l’ordre des vecteurs, les formats JSON et base64 et la comptabilité.
Il vérifie la reprise SSE au curseur, les droits d’accès, la comptabilisation et
les corrections en modes JSON et outil avec différents plafonds de requêtes.
Les décisions par profil couvrent le résultat OpenRouter, le secours texte et
les refus sans secours. Les 273 tests Python ciblés couvrent aussi
le harnais Claude et le cycle de vie des inférences. Le test Anthropic natif côté
Rust fait partie du corpus synthétique. Le CLI Claude Agent 2.1.328 est exercé
via la passerelle locale et PostgreSQL pour une tentative Task et pour la reprise
d’un échange Deep contenant un appel gouverné à `team_list`. Pour une demande
d’approbation de cet outil, le scénario Web vérifie l’accord, le refus et le
rejeu de la décision. Le CLI reprend la soumission et sa session initiales. Le
test vérifie un seul reçu d’exécution après accord et aucune lecture de
l’annuaire après refus.

Le scénario HTTP `@steer` interrompt un vrai flux du CLI Claude, traite la
réorientation avant le message déjà en file, puis ouvre une branche au niveau
de la réponse réorientée. La branche contient la demande interrompue et la
réorientation. Le scénario vérifie aussi le retrait d’une ancienne entrée et
la révocation du droit du rôle qui avait demandé la réorientation. Un ancien
tour avec `team_list` autorisé précède aussi les tests d’approbation de
`team_list` et `team_members`, sans rejouer son reçu.
Avec la fonction `agent_list` active sur la connexion Agent, le CLI Claude
consulte également l’annuaire. Une révocation d’appartenance après la lecture
bloque le reçu avant l’appel modèle suivant.
Dans Permissions, l’annulation de `team_list` ou `team_members` avant
consommation ferme la soumission en attente. Le test avec le CLI épinglé
vérifie l’absence d’appel et de lecture supplémentaires, ainsi que la
conservation d’une règle précédemment mémorisée.

Un plan texte plat peut partir du mode `PLAN` forcé. Le test HTTP vérifie la
tentative de décision à coût nul, deux feuilles, leur synthèse et l’absence
d’appel au modèle de dispatch. La référence Python confirme les mêmes phases.
Le mode `EXEC` forcé vérifie également `CREATE` à coût nul, puis l’inférence
d’exécution sous un nouveau bail avec le modèle de profil figé.

Le Chat standard traite les demandes de tâche texte explicites pour un agent interne,
`@task @exec @standard` et `@task @exec @high`. Le parcours HTTP vérifie la même
admission pour un marqueur écrit dans le message et pour l’option structurée du
Chat. L’inférence de préparation et l’exécution ont des reçus distincts. Un
rejeu retrouve le message d’origine et conserve un seul accusé de création et
une seule notification finale dans le salon.
L’arrêt pendant la préparation ferme la tentative sans créer de tâche. La
reprise peut consommer un résultat validé et enregistré avant l’échéance du
bail, en vérifiant que le rôle, la demande et le tour sont toujours autorisés.
Avec un dispatcher configuré, `@task` seul laisse le modèle choisir l’exécution
standard, l’exécution haute ou un plan texte plat. Le parcours du plan vérifie
les appels de préparation, de dispatch, de planification, d’exécution d’une feuille
et de synthèse. La tâche parente publie la notification finale dans le salon.
Si le scheduler est saturé, le Chat enregistre la tâche et son accusé de
réception. Le test PostgreSQL vérifie une seule reprise de la même tâche
quand une place se libère. Une annulation via l’API Task pendant l’attente
clôt la tâche avant la première tentative.

| Parcours | Qualification attendue |
| --- | --- |
| Inférence textuelle et structurée | Comparer les requêtes sémantiques, le flux `AIMessage`, le résultat `AIResult`, les compteurs d’usage et les erreurs avec les scénarios Python [texte](../../back/tests/test_text_inference.py) et [structuré](../../back/tests/test_structured_inference.py). Vérifier que la validation locale refuse une sortie hors schéma. |
| Fournisseurs | Rejouer les mêmes réponses synthétiques avec Pydantic AI et Rig Core. Qualifier chaque protocole et capacité avec son propre corpus, y compris les refus, les flux incomplets et les différences de paramètres et d’authentification. |
| Conversation | Vérifier les messages entrelacés, le résultat final, l’interruption et la confidentialité des métadonnées de runtime depuis le parcours ordinaire. Les [tests du flux conversationnel Python](../../back/app/conversation/tests/test_runtime_stream.py) servent de référence. |
| Claude Agent | Exercer le CLI épinglé, le gateway Anthropic local et un fournisseur synthétique. Vérifier la filiation et le refus d’un appel tardif après perte du lease, la reprise Deep, l’arrêt et la préservation des reçus. Réutiliser les scénarios Python de [filiation et reprise après interruption](../../back/tests/test_embedded_claude_lineage.py), de [continuité Deep](../../back/tests/test_embedded_claude_deep.py) et de [continuité du Chat après réaffectation du harnais](../../back/tests/test_embedded_claude_rollback.py). |
| Journal durable | Rejouer préparations, commandes idempotentes, pauses, arrêts, échéances et reprises en PostgreSQL. Vérifier le curseur SSE, l’unicité du résultat terminal, l’immuabilité des tentatives terminées et l’attribution des coûts aux appels physiques. Référence [cycle de vie Python](../../back/tests/test_inference_lifecycle.py). |
| Effets d’outil | Injecter un arrêt entre la réservation et l’effet, puis entre l’effet et son reçu. Vérifier les droits de l’appel repris, le reçu durable et le nombre d’effets externes. Référence [tests du relais MCP Claude](../../back/app/harness/tests/test_claude_mcp.py). |

## Parité du domaine Travaux

La lecture Rust ne dépend plus de l’identité du scheduler qui a exécuté le
travail. Le parcours à rejouer part d’une base précédemment peuplée par Python,
ouvre la liste, un travail et ses enfants, puis lit sa dernière tentative et ses
coûts. Un rôle détenteur du privilège mais hors périmètre agent ne lit ni le
travail, ni ses descendants, ni leurs appels. `make tests-rust-work` cible les
scénarios HTTP et d’exécution propres au domaine. La suppression logique d’un
sous-arbre terminé conserve ses tentatives et exclut les descendants d’un autre
agent. La restauration concerne le travail sélectionné. Une exécution ou une
livraison encore engagée empêche la suppression. Un brouillon natif peut être
enregistré en pause. Sa reprise enlève la pause et réserve sa première tentative
dans la même transaction.

Les plafonds d’admission Rust comptabilisent les appels physiques de la lignée,
y compris ceux des travaux archivés, et réservent de la capacité pour les baux
encore ouverts. Une décision de dispatch acquise attend la capacité sans garder
son bail ni rejouer le modèle. La purge définitive ne vise que les succès dans
le périmètre autorisé. Elle préserve les résultats retenus, les reçus de plan et
la comptabilité nécessaire aux lignées encore ouvertes.

Le suivi de démarrage relit les jalons historiques et les intervalles réels du
journal LLM, sans charger leurs prompts ni les messages. Une mesure non observée
reste inconnue. Les intervalles qui se chevauchent ne sont comptés qu’une fois.

La commande HTTP `force-terminate` révoque le bail et ferme la tentative en
cours même depuis une vue périmée. Elle ne modifie ni une tentative déjà
terminée ni le résultat déjà enregistré. Les tests PostgreSQL exercent les
refus de droits, une trace qui conserve ses verrous de référence, une requête
Claude en attente et le rejet d'un résultat fournisseur tardif. Le suivi causal
des cycles Goal est branché après le commit Work et contrôlé par révision.
Quatre scénarios ciblés passent sur PostgreSQL jetable (`57bf1d6c…` avec
corrections de compilation Services seulement). Ils couvrent l’arrêt Work par
HTTP, la contention Topic–Work, la reprise de l’arrêt Goal après interruption
ou révision périmée et la conservation d’un objectif en pause ou terminé.
La reprise des autres effets durables reste à qualifier.

La route `retry` reprend un échec stabilisé du Work texte natif avec un reçu
physique exact. Trois essais ciblés sur PostgreSQL vérifient notamment qu’un
double POST ne crée qu’une admission, que la file attend un slot, que
l’ancienne tentative reste intacte et que seul le nouvel essai appelle le
fournisseur. Le rejeu des autres types de travaux et des effets distants,
`recover-call` et les outils MCP Work restent à porter.
La suspension sous bail, la suppression active et l’adoption des checkpoints
Python demandent une recette avec appel ou effet engagé, réponse tardive et
reprise sans rejouer l’effet déjà acquis. Il reste à enregistrer tous les
jalons natifs et à restituer le journal d’amendement et les attentes liées aux
autres travaux.
Le frontend reste partagé avec le backend Python de cette branche et
sélectionne le contrat à partir du mode de l’instance.
Dans le Chat, les 15 tests ciblés du client ont vérifié le choix de `@work` et
`work_requested` en mode Rust, et le maintien de `@task` et `task_requested` en
mode Python. TypeScript et la parité des catalogues i18n sont passés sur cette
copie. Les 27 scénarios Chromium ciblés de brouillon et d’accueil Chat passent
aussi avec le banc de composants. Ils ne qualifient pas le parcours Chat de
l’application assemblée. Sur l’instantané Rust `4bb178512623…`, les 268 tests
unitaires et cinq scénarios CLI passent. Sur PostgreSQL, 106 scénarios passent et
trois échouent dans Chat, Conversation et Services. Leurs trois scénarios
ciblés passent après correction des fixtures. Pour Conversation, le transport
simulé vérifie que l’effort explicite atteint la préparation et l’exécution du
Work. Le rejeu intégré `4f156bfd…` s’est arrêté avant les tests sur une erreur
de compilation Topic depuis corrigée. Le rejeu `8ce7df30…` a compilé le
backend et fini avec 318 tests unitaires et cinq scénarios CLI réussis. Sur
PostgreSQL, 141 scénarios ont réussi dont les trois régressions ci-dessus. Deux
ont échoué, dans l’annuaire Mail et dans la fixture des équipes. L’annuaire
repasse sur sa fixture corrigée (5 tests Mail réussis au total avec le statut
et le journal entrant). Après correction de la fixture Team, trois filtres
HTTP passent sur les binaires de l’instantané `a58b8b7f…`, chacun sur une base
PostgreSQL neuve. Ils couvrent l’administration des équipes, l’appartenance des
agents avec révocation des droits Document et rollback, et la lecture privée
des appels LLM en cours. Aucun de ces résultats ciblés ne vaut réussite d’un
nouveau rejeu intégré complet ni réception de ces modules.

Le rejeu `4a41bf73…` a terminé avec 323 tests unitaires, cinq scénarios CLI
et 149 scénarios PostgreSQL réussis sur 152. Mail et Team repassent dans ce
lot. Les trois échecs concernent le transfert de gestionnaire Agent, le suivi
Multimédia et un scénario Work. La fixture Agent a été corrigée après
reproduction isolée. La fixture Work et le correctif de l’identifiant du jeton
Multimédia passent séparément sur PostgreSQL jetable. Le test du worker
Multimédia confirme zéro appel fournisseur sur un montage en lecture seule,
puis une seule livraison et un reçu durable sur son équivalent inscriptible.
Le volume partagé reste en lecture seule et l’admission MCP publique de ce
worker n’est pas branchée.

Le rejeu `0ff21e82…` termine avec 342 tests unitaires, cinq scénarios CLI et
175 scénarios PostgreSQL réussis sur 177. Les parcours Agent, LLM et Contact
précédemment rouges passent. Les deux échecs restants concernent les fixtures :
le rôle supplémentaire du test Goal ne renseignait pas `is_default`, et le
filtre Agent sélectionnait un test de définition DbAdmin qui exige sa base
dédiée. Sur le même code de production, les trois tests ciblés de `run-now`
repassent après correction des fixtures Goal. Ils vérifient le refus et la
reprise après rollback, l’admission concurrente sans double création de cycle
et l’exécution Work unique avec un fournisseur de test. Le scénario DbAdmin
passe dans sa porte dédiée. La suite intégrée complète reste à rejouer.

La cadence Goal est désormais projetée dans Agenda et matérialisée par le
worker supervisé. Sept tests ciblés couvrent l’heure locale et les transitions
DST, les UUID de passage, les refus sous droits révoqués, la concurrence,
la reprise et la non-régression de `run-now`. Le port Work terminal est
aussi éprouvé via le vrai worker. Il transmet l’essai, la révision, le coût
et le contexte du cycle exact après libération du bail, sans rouvrir l’issue.
La clôture applique le résultat au cycle et à la révision exacts, préserve
la pause et le contexte, et continue sans appel uniquement si aucun modèle
Decision n’est configuré. Cinq tests ciblés passent. Six autres tests
PostgreSQL sur un overlay de `f28a7308…` qualifient le modèle Decision
configuré. Il reçoit le texte entier du document de preuve et produit un
verdict `CONTINUE` ou `STOP` journalisé. Un changement de révision, de
portée ou de pause invalide le verdict. Le même jeu de preuves payé n’est
pas resoumis. Un fournisseur synthétique qui renvoie 503 laisse Goal en
`CONTINUE` sans repli texte. Work et les droits de lecture LLM sont rejoués.

Le gel suivant `f834ff41…` s’arrête à la compilation et n’exécute aucun
test. Le builder omettait le portrait incorporé de l’agent intégré, et le
fichier qui expose la politique d’effort Groq n’était pas encore dans la
capture. Le builder corrigé embarque exactement les octets du portrait de
référence (`f4b53553…`, vérifié dans l’image sans réseau). L’export Groq est
présent dans les sources, mais le prochain gel doit encore compiler et rejouer
le proxy et Rig avant la réception du bridge.

Le gel `12e34959…` compile et passe 357 tests unitaires, cinq scénarios CLI
et 183 scénarios PostgreSQL sur 184. Les deux échecs du gel précédent sont
résolus. L’unique échec actuel survient avant l’appel HTTP du proxy LLM : la
fixture ne renseigne pas `llm_profiles.created_at`. Corrigés et recompilés,
ce scénario et le nouveau scénario Mistral atteignent la route mais renvoient
502. Un rejeu loopback sur le runtime assemblé isole la cause. Le fournisseur
répond 200, Rig comptabilise l’usage et rend la raison `length`, puis la
façade agentique stricte rejette le texte. Avec le correctif, les deux tests
HTTP PostgreSQL passent, proxy générique et Mistral. Le proxy conserve le
texte, l’usage et la raison de fin sur le trajet autonome. Un test dédié
confirme que la sortie agentique et la sortie structurée restent strictes.
Le test unitaire de
sélection et d’effort Groq passe sur ce gel. Un banc fournisseur ciblé plus récent
confirme séparément les douze cas Chat/Responses, dont l’omission de `null`
et le rejet avant réseau pour un modèle à raisonnement. Le test PostgreSQL
suivant confirme que le proxy appelle le transport Chat pour les connexions
API-key OpenAI, Groq, Perplexity et Anthropic, conserve la limitation Codex
et ne modifie pas le repli Perplexity du pilote natif. Le trajet catalogue
vers `/api/profile/openai/chat/completions` passe aussi sur PostgreSQL. Il
applique le modèle, la clé et l’effort exacts du sélecteur publié, vérifie
le budget et retire le choix à la désactivation. Le chemin texte JSON
Responses est maintenant distinct du proxy Chat. Cinq tests proxy sur
PostgreSQL, deux tests unitaires proxy et trois tests de non-régression
Agent, Codex et Perplexity passent sur un overlay de `f28a7308…`. Le
fournisseur reçoit le vrai `/v1/responses`, la clé et le plafond admis.
Identifiants et usage natifs sont conservés dans le JSON et le journal,
et les réponses incomplètes et le budget sont vérifiés. Le flux public
SSE texte Responses par clé API passe ensuite sur un overlay de
`f28a7308…`. Le vrai point d’entrée conserve les identifiants de réponse et
d’item et transmet un fragment déjà journalisé avant le terminal. Il ne
réémet ni terminal doublonné ni réponse tronquée comme un succès. Le
test couvre aussi l’annulation de la connexion, la réponse 429 et le refus
de rejeu après soumission. Le lot proxy PostgreSQL passe sept scénarios.
Sur `df7de984…` complété par un aiguillage réseau de test uniquement, le
vrai parcours Codex OAuth SSE passe aussi avec un émetteur synthétique.
Le propriétaire, le compte, le jeton et la variante rapide atteignent
le fil. Le second compte et le jeton révoqué sont refusés, sans soumission
supplémentaire. Les outils de Responses, Compact, l’entrée Anthropic
externe et les charges multimodales ou outils de Chat restent à qualifier.
Les deux routes Compact ont un port unary et un test écrit, mais aucun
rejeu fonctionnel positif n’est acquis à l’arrêt.

Le gel assemblé `f28a7308…` passe 376 tests unitaires, cinq scénarios CLI
et 203 scénarios PostgreSQL sur 209. Les six échecs se répartissent entre
l’isolation du compte Catalogue dans le test Documentation, la fixture
antérieure à la correction du sélecteur de profil, et quatre collisions
de fixture sur le code fournisseur `openai-codex`. Les deux tests de repli
repassent avec le même binaire sur une base neuve. Sur ce gel complété par
les corrections ciblées, le test Documentation réussit en présence d’un
autre compte Catalogue actif et le lot du sélecteur de profil réussit ses
neuf tests. Les cinq scénarios tarif → repli → OAuth passent consécutivement
sur la même base sans laisser de connexion Codex active. La contrainte SQL
reste inchangée. Le gel suivant `6c2f9b5a…` n’a pas lancé les tests, car le
worker et sa façade Agent appelaient des noms différents pour le même port.
Le gel `34e17be2…` a passé les deux contrôles Cargo sur les sources alignées,
mais le transfert Compose a réintroduit un fichier Rust périmé. Le runner
local envoie désormais une archive Rust nommée par son empreinte et vérifie
les fichiers dans chaque image avant compilation. Sur `40c7500e…`, le
binaire normal passe le contrôle, mais le nouveau test SSE Responses
s’arrête à la compilation. `efcb398e…` inclut les corrections du test, mais
pas encore la seconde moitié du nouveau raccord au driver. Ces instantanés
n’ont pas exécuté les tests intégrés et ne remplacent pas la preuve `f28a7308…`.
Le gel `df7de984…` compile les images runtime et de tests. La suite intégrée
passe 386 tests unitaires puis s’arrête sur les trois tests rouges Fireworks
introduits pour reproduire des écarts de transport. Les correctifs ne sont
pas dans ce gel. Le rejeu indépendant sur les mêmes images sort à 0 avec
les cinq scénarios CLI et les 231 scénarios PostgreSQL. Il ne rend pas les
trois unitaires Fireworks verts. Le correctif Fireworks passe ensuite ses
tests ciblés. Le nouvel assemblage `17285b63…` n’a pas lancé ses tests
car le reconciler du nouveau journal Memory ne compilait pas. Son
callback est corrigé. Le gel `6feb16db…` dépasse ce point, mais n’exécute
pas encore les tests intégrés. Il a capturé les raccords incomplets du
port documentaire MCP et de l’admission Conversation externe. Ces deux
raccords sont à vérifier ensemble avant le prochain assemblage. Le port
documentaire passe ses deux tests PostgreSQL ciblés après correction,
dont le refus après révocation pendant une réponse fournisseur 502.

Le transport natif Mistral a été comparé au bridge Python. Quatre tests
ciblés valident Chat, la vision Pixtral, la comptabilité et les embeddings
sur fournisseur HTTP synthétique. Les lots Rig (38) et embedding (3) passent
sur le même overlay. Le test de la façade OpenAI externe couvre maintenant
les contrôles de génération Mistral, mais pas les entrées vision/outils du
proxy partagé.

### Reprise des travaux et erreurs d’outils — chantier différé

Deux cas de production à reproduire sur données synthétiques lors de la
refonte Rust. La campagne et les correctifs sont reportés.

- **Refus de validation MCP pris pour un effet incertain — cause confirmée.**
  Claude Agent a appelé `file_create` avec une URI de dossier au lieu de
  `document://`. Le serveur a refusé la création avant l’écriture, mais le
  journal a classé le refus en `outcome_unknown`. Le modèle n’a pas pu corriger
  l’appel. La reprise Claude n’a pas pu réconcilier cet effet inexistant, puis
  le changement de harnais a rendu le checkpoint incompatible. Le contrat Rust
  doit rendre au modèle le refus corrigible, préserver le brouillon et les
  reçus acquis, et bloquer le rejeu seulement si l’issue de l’effet est
  réellement incertaine. Un checkpoint incompatible ne doit être ni écarté
  silencieusement ni transmis à un autre harnais comme s’il était portable.
- **`work_resume` depuis le Chat sans relance observable — incident signalé,
  cause à établir.** Tracer du round à la tentative réelle : appel MCP, reçu
  (`resumed`, `retried` ou `unchanged`), état persisté, prise en charge par le
  scheduler et résultat visible. Un reçu de relance ne suffit pas à prouver
  que le travail a redémarré. Si la reprise n’est pas possible, le motif doit
  être visible depuis le Chat.

La campagne devra rejouer ces parcours de bout en bout sur PostgreSQL jetable,
avec Claude Agent et le harnais interne. Vérifier le refus sans effet suivi
d’une création valide unique, puis la perte réelle d’un reçu sans doublon,
avec et sans changement de harnais. Depuis le Chat, couvrir un travail en
pause, un échec relançable et une attente non relançable. Vérifier qu’un double
appel ou un redémarrage après acceptation ne perd ni ne duplique la tentative
et que l’ancienne tentative reste intacte. La preuve attendue est l’exécution
et son résultat persisté, ou une non-reprise motivée, pas le seul reçu MCP.

## Parité du domaine Documents

### Suivi des routes HTTP

La référence contient **75 couples méthode/chemin** sur le routeur Python
`/api/documents`. Ce décompte ne comprend pas le relais `/api/datasets`, les
outils MCP ni les routes d’autres domaines. Le raccord d’une route Rust ne
signifie pas encore la parité de tous ses formats ou de l’ensemble de ses
branches d’erreur.

Sur `c40e9be4…`, **27 couples sont raccordés**, dont 12 ajoutés pour la
bibliothèque. `make tests-rust-document` passe sur PostgreSQL 17 jetable. Le
lot couvre création, renommage, déplacement et suppression confirmée des
dossiers, affectations unitaires, sous-documents, icônes privées et choix de
dossiers et mots-clés sous les droits de l’agent. Il vérifie les cycles, les
droits d’un autre compte, la révocation d’un accès hérité, le refus d’image
invalide et la préservation des sources. Dans Chromium, un dossier créé et
renommé depuis la bibliothèque est toujours visible après rechargement.

Sur `6604af14…`, **31 couples sont raccordés sur 75**. Les quatre lectures
supplémentaires exposent le partage d’un document ou d’un dossier, la
liste des pièces jointes et leur fiche. La même porte passe et vérifie que
le lecteur n’obtient pas les options d’administration du propriétaire,
que l’accès disparaît après révocation et que la liste n’inclut pas les
pièces jointes conservées uniquement pour l’historique. Elle exerce aussi
les métadonnées des pièces jointes Données et refuse un identifiant
appartenant à un autre document. Ce résultat porte sur les lectures, pas
sur la modification des partages ou des fichiers.

Sur `af09b142…`, **32 couples sont raccordés sur 75**.
`PUT /api/documents/{id}/summary` enregistre un résumé manuel indépendant
avec le profil éditorial 1. `make tests-rust-document` passe et vérifie le
refus des clients non compatibles, des versions périmées et des lecteurs,
le contenu UTF-8 ou base64, les mots-clés, la recherche, la temporisation
et l’absence de nouvelle révision du contenu principal. Chromium confirme
la saisie, l’enregistrement et la réouverture depuis l’éditeur Texte. Sur
ce même pilote, deux requêtes de bout en bout passent aussi pour Données et
Carte mentale sans créer de nouvelle révision. Les formats non raccordés
à la projection de résumé ne sont pas qualifiés par ce lot.

Sur le runtime `72b55b8e…`, **33 couples sont raccordés sur 75**.
`PATCH /api/documents/{id}/folder` modifie ou retire le chemin logique
`metadata.document_path` sans toucher au contenu, aux autres métadonnées,
aux droits ni au classement personnel. La porte `make tests-rust-document`
passe sur ce même binaire avec le banc corrigé (`baf058e8…`, contexte Rust
identique). Elle vérifie l’accès via un agent géré, le refus en lecture
seule, la réapparition du chemin dans les choix de l’agent et les éditions
concurrentes sur une même version. Elle couvre Texte, Données et Carte
mentale. La recette Chromium confirme par API le déplacement et la
conservation du classement à la racine.

Les familles qui restent à fermer incluent le tri et les actions en lot,
les mutations des partages et de la propriété, la suppression d’un document,
les révisions, le catalogue des formats et les imports
et exports, les opérations et aperçus de pièces jointes, les collections
partagées et les permissions des applications intégrées. Aucun de ces lots
ne doit être clos sur la seule présence des routeurs.

**`POST /api/documents/library/keywords` est porté.** Sur l’image
`130494555c50…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie le remplacement et le retrait
en lot pour Texte et Données, la casse Unicode, les droits humains et Agent
en vigueur, l’atomicité face aux refus et aux conflits, et un seul succès
entre deux requêtes concurrentes. Le contenu, les révisions et le classement
personnel restent inchangés. La bibliothèque et l’index PostgreSQL relisent
le résultat canonique. La projection secondaire du graphe reste à traiter
dans `app.memory`.

**`POST /api/documents/order/batch` est porté.** Sur l’image
`6751feb72f49…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie l’ordre de sélection sur
210 documents, le déplacement en dossier, sous un document ou à la
racine, le tri sans déplacement, et le rejet d’un lot entier en cas
d’ancre périmée, de cycle ou de document inaccessible. Les droits hérités
sont accordés puis révoqués au déplacement du propriétaire. La position
personnelle du lecteur, le contenu et les révisions restent intacts.

**`PUT /api/documents/order` est porté.** Sur l’image
`68c262108c61…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours HTTP vérifie le glisser-déposer
unitaire de dossiers et documents, la conservation de l’ordre des éléments
masqués par les filtres, les dossiers avant les documents, les ancres périmées
et le rejet des cycles. Le tri de liste préserve le classement personnel et
les documents. Le déplacement d’un dossier accorde puis retire les droits
hérités à ses descendants sans effacer le classement du lecteur.
Le déplacement en lot repasse sur la même image.

**`PUT /api/documents/order/sort` est porté.** Sur l’image
`bf8e5d12fdd2…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie les deux sens du tri, les
accents, les graphies Unicode équivalentes et l’ordre des éléments à la
réouverture. Les dossiers restent en tête et les documents en lecture
seule participent au tri. Le tri de la racine ne modifie ni les
sous-dossiers ni la liste personnelle. Le contenu, les versions et le
classement d’un autre compte restent intacts. Les déplacements unitaire et
en lot repassent sur la même image.

**`PUT /api/documents/{id}/sharing-level` est porté.** Sur l’image
`669741ca8c5b…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie la réouverture du partage,
les droits privés, publics et d’équipe, un gérant d’agent sans privilège
administrateur et le refus d’un rédacteur qui ne gère pas le partage.
Un enregistrement à l’identique ne transforme pas les droits hérités en
droits directs. La révocation retire immédiatement les droits hérités sur
les descendants sans retirer le droit direct de lecture. Deux modifications
sur une même version donnent un succès et un conflit. Les sources et
révisions des documents restent inchangées.

**`PUT /api/documents/{id}/sharing` est porté.** Sur l’image
`fed33b888b66…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie la modification et le retrait
d’un droit individuel pour un utilisateur, un agent ou une équipe. Seul un
`null` explicite demande le retrait. Le retrait d’un droit direct ne retire
pas celui qui reste hérité et laisse intacts les autres destinataires,
le niveau public et la règle historique de groupe. Un changement sur une
version périmée est refusé. Les sources et les révisions restent inchangées.
Le remplacement complet du partage repasse sur la même image.

**`PUT /api/documents/tags/{id}/sharing` est porté.** Sur l’image
`d78dcaaf6d8e…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le partage se propage aux sous-dossiers et
aux documents du propriétaire, même sous un document reçu qu’il ne
republie pas. Une révocation retire l’héritage sans effacer les droits
directs. Une erreur injectée sur un descendant annule toute l’opération.
Le test vérifie aussi le conflit de version, l’accès du seul propriétaire
à la gestion du dossier et l’absence de modification du contenu.
Les routes de partage des documents repassent sur la même image.

**`PATCH /api/documents/{id}/owner` est porté.** Sur l’image
`d9230dc1044c…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie les transferts entre
utilisateur et agent autorisés, le maintien du droit d’écriture de
l’éditeur réel et le retrait du droit direct redondant du nouveau
propriétaire. Les droits hérités suivent le nouveau propriétaire et les
placements personnels restent intacts. Les mots-clés modifiés sont
normalisés et recherchables sans nouvelle révision. Une erreur injectée
dans la projection annule le transfert. Le test vérifie les versions
périmées et le refus du transfert d’un document contrôlé par un Goal.

**`POST /api/documents/library/owners` est porté.** Sur l’image
`dfcda2d054cc…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie le transfert à la limite du
contrat de 5000 documents, les refus d’accès, les versions périmées, la
protection des documents de Goal et l’annulation de tout le lot si la
projection échoue. Le cas parent et descendant sélectionnés recalcule
leurs droits à partir des propriétaires finaux, sans modifier les
placements ni les sources. Un changement de mots-clés dans le même lot
ne force pas de transfert. Le transfert unitaire repasse sur la même image.

**`PATCH /api/documents/{id}/global-access` est porté.** Sur l’image
`7d3a176a1124…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours reprend les requêtes versionnées de
la sauvegarde automatique de l’éditeur et vérifie les niveaux privé, lecture
et écriture. Un agent créé après l’ouverture reçoit le droit en vigueur.
La révocation retire immédiatement l’accès global, y compris aux
descendants, et préserve le droit direct de lecture. Le réglage local d’un
descendant reste distinct du droit hérité. Une mise à jour concurrente
fondée sur la même version est refusée. Les sources, les révisions et le
classement personnel restent inchangés.

**`PUT /api/documents/{id}/collaborators/{agent_id}` est porté.** Sur l’image
`bea65eac5104…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours vérifie l’octroi et la modification
du droit provenant de l’éditeur, pour un document détenu par un utilisateur
ou un agent. Un agent hors périmètre, un rédacteur non gestionnaire,
un droit redondant sur l’agent propriétaire et une version périmée sont
refusés. La sauvegarde en tant qu’agent réussit en écriture et est refusée
en lecture seule. La modification atteint les descendants autorisés et
laisse les autres droits, les placements, le contenu et les révisions intacts.

**`DELETE /api/documents/{id}/collaborators/{agent_id}` est porté.** Sur l’image
`92ee0678c171…` de `dbadmin-rust2`, `make tests-rust-document` sort à 0
sur PostgreSQL 17 jetable. Le parcours retire le droit direct sur un enfant
sans annuler sa lecture héritée, puis retire le droit sur le parent et vérifie
la révocation sur les deux documents. Un retrait répété ne change pas la
version. Deux retraits concurrents avec la même version donnent un succès
et un conflit. Les autres droits et l’accès implicite du propriétaire
restent intacts. Un administrateur qui retire son seul accès ne reçoit pas
la fiche devenue inaccessible. L’octroi d’un droit repasse sur la même image.

**Point de reprise (2026-12-08) — migration en pause sur `dbadmin-rust2`,
branche `rust2`.** Le retrait d’un collaborateur ci-dessus est acquis. La
prochaine route, **`DELETE /api/documents/{id}`**, a été analysée côté Python
mais n’est ni implémentée ni testée en Rust. Reprendre par l’autorisation du
propriétaire ou de l’acteur explicitement sélectionné, la protection des
documents gérés et le recalcul des droits hérités chez les descendants. Le
contrat distingue la suppression logique d’un document Données par son
acteur et l’effacement du contenu et des références dans le cas général.
Vérifier que les fichiers encore référencés ne sont pas supprimés, puis
qualifier la route avec `make tests-rust-document` avant de l’inscrire parmi
les contrats validés.

La collecte Python de `back/app/document/tests` donne 476 cas, variantes
paramétrées comprises. Les consommateurs hors de ce répertoire, notamment le
relais Dataset, les outils de fichiers, Chat et Process, font partie de la
recette de bascule lorsqu’ils utilisent les façades Document. Chaque lot doit
associer ses scénarios Rust aux garanties de la suite Python correspondante.

La première tranche Rust ouvre un document existant, liste ses révisions
de contenu et lit une révision scellée. La récupération native renvoie les octets d’une source courante
ou historique, même si son format n’est plus enregistré. Le scénario
`make tests-rust-document` vérifie les droits directs et hérités, la révocation
malgré une projection obsolète, l’intégrité du contenu courant et l’exclusion
des brouillons de l’historique. Il s’inspire des scénarios de récupération de
`test_formats.py`, des restrictions de `test_document_grants.py` et de la
visibilité des révisions de `test_revision_batching.py`. Il ne remplace pas ces
suites complètes.

La deuxième tranche crée et rouvre les Documents vierges Texte, Données et
Carte mentale. Le scénario vérifie la première révision, la propriété humaine
ou d’agent, l’absence de droit implicite pour un agent désigné sur un document
humain et le rollback du document et de sa configuration de partage si la
première révision échoue. La création à partir d’une source reste à porter.

Les routes de lecture et de régénération du résumé sont branchées. Un scénario
HTTP sur PostgreSQL jetable et Rig relié à un fournisseur synthétique vérifie
la conservation du contenu, de la révision et des mots-clés, ainsi que l’absence
d’écriture après modification concurrente, révocation ou sortie rejetée.
Huit tests unitaires Document passent sur le même lot ciblé. L’édition manuelle
du résumé et les formats spécifiques aux plugins n’en font pas partie.

L’éditeur commun sauvegarde désormais un Document Données par
`PATCH /api/documents/{id}`. Deux scénarios HTTP ciblés sur PostgreSQL passent
pour le nouveau chemin et le relais historique Dataset. Ils vérifient les
octets JSON, les conflits, les droits vivants et la publication de la révision
par le worker existant. La restauration native d’une révision Données scellée
passe aussi sur PostgreSQL. Une seule des deux restaurations concurrentes
écrit, la révision restaurée est publiée à l’octet près, et les versions
antérieures, métadonnées et droits restent intacts. Le Texte riche et le
parcours complet de la bibliothèque restent ouverts. La route des branches
par agent est désormais branchée et vérifiée sur PostgreSQL. Elle calcule
comptes et mots-clés sous les droits actuels sans charger les corps. Les
retraits d’équipe et droits s’appliquent même si la projection est périmée.
Le `POST /api/documents/library` du frontend passe aussi sur PostgreSQL.
Il porte les filtres et facettes, le tri et les pages de 50 à 500 sans lire
les corps. Les métadonnées sont retirées dès révocation, même avec une
projection périmée. Pour le Texte riche, un test HTTP sur PostgreSQL et
disque, superposé à `f28a7308…`, reproduit le 404 de l’image intégrée
puis passe après raccord du GET de pièce jointe. Il qualifie les octets
exacts du SVG, sa CSP, le code servi en texte inerte, le périmètre du
document et l’accès historique révoqué. Deux contrôles File Share sur le
même binaire restent verts. Le PATCH de l’éditeur Texte passe ensuite sur
HTTP et PostgreSQL. Il conserve les images et les versions scellées,
normalise le HTML comme la référence sur 49 cas, refuse une annexe
étrangère et protège contre une écriture concurrente ou une révocation
en attente de publication. Les deux tests Données du même binaire sont
verts. La restauration Texte, son rendu navigateur, le seuil de
réindexation du résumé et les aperçus convertis restent ouverts.

La tranche suivante doit terminer l’édition et la restauration des Documents
Texte et Données par l’API native, y compris les conflits de versions et la séparation
des droits. Restent aussi la bibliothèque et ses actions,
l’administration des partages, les formats et conversions, les pièces jointes,
les applications Document, les intégrations MCP et fichiers, les automatismes
et la reprise complète des migrations historiques. La présence des modèles,
des privilèges et de tests DbAdmin ne démontre pas la parité applicative.

## Parité fonctionnelle d’Agenda, Services et Connexions

Le parcours d’un rappel lié à un processus doit aller de l’enregistrement de
l’événement à un résultat consultable, sans créer de Work. Pour le profil BPMN
local déterministe, Agenda relie le rappel au run dans la même transaction que
l’admission. Process fige la révision, avance les nœuds et journalise le résultat.
L’autorisation du processus est vérifiée à l’admission puis au démarrage. Un
rappel créé par un agent exige en plus un état permanent `enabled` pour
`process_start` sur sa connexion Process. Sur PostgreSQL jetable,
`make tests-rust-calendar` relit le résultat par l’API Process, vérifie que le
rejeu ne réserve qu’un run et un job, puis contrôle qu’une révocation avant
démarrage empêche l’exécution. Ce parcours n’appelle aucun fournisseur distant.

Ce profil n’exécute pas le BPMN général ni les processus n8n. Il ne remplace pas
non plus la découverte et l’exécution MCP. Avant la bascule, reprendre les
scénarios de `back/app/calendar/tests` pour les outils d’agent, l’agenda Mémoire,
les délégations et les fournisseurs distants. La parité de Services et
Connexions demande encore le catalogue administrable complet, la découverte et
le diagnostic MCP externes, et OAuth pour les connexions non Agenda.
Le prochain parcours de bascule doit faire découvrir puis lire le même agenda
par un agent via MCP, et vérifier qu’une révocation retire à la fois l’outil et
les occurrences fournies automatiquement. Les contrats de référence sont
`back/app/calendar/tests/test_context.py` et
`back/app/services/tests/test_agent_registry.py`. Pour l’administration, suivre
notamment les scénarios de `test_service_catalog.py`,
`test_service_deletion_http.py` et `back/app/connection/tests/test_mcp_oauth.py`.

Le provisionnement des huit comptes obligatoires passe sur PostgreSQL jetable.
Il est appelé dans la transaction de création Agent et respecte les choix
explicites existants. La preuve ciblée couvre le cas du renommage Task–Work et
la conservation d’un canal Chat historiquement inactif. Sur le serveur assemblé
`ee3075ed…`, `POST /api/agents` refuse l’anonyme puis crée l’agent et les huit
comptes, sa rétrospective, le document de suivi privé et le plan futur. Le rejeu
du test HTTP ciblé couvre aussi le rollback des effets, les droits et la course
sur le code. Sur `0ff21e82…`, les trois filtres HTTP de préparation, édition
et archivage passent avec les projections Document et Skills. Édition et
archivage sont raccordés depuis ce rejeu. Le smoke HTTP sur le serveur assemblé
`12e34959…` confirme création et relecture, quatre catalogues, édition puis
archivage masqué en 404, en conservant l’ancienne identité après recréation du
même code. L’écran et le bootstrap de l’agent intégré restent à qualifier.
Le routeur d’ajout et suppression manuels d’avatar est également monté
après trois tests ciblés. Ces tests vérifient quatre formats, l’orientation,
la lecture du JPEG enregistré et les refus sous droits révoqués. Sur le
serveur assemblé `df7de984…`, le parcours HTTP confirme ajout, JPEG
enregistré et relu à l’identique, effacement et refus après révocation.
Le port de génération passe un test HTTP ciblé sur `f28a7308…` complété
par ses sources, ainsi que la non-régression de l’ajout manuel. Le modèle
image, le budget et la portée sont vérifiés avant soumission. Le fournisseur
synthétique observe le permis et l’appel durable avant de répondre. Le JPEG
est ensuite relu sous les droits habituels. Une révocation ou une édition
en vol préserve l’ancien portrait, sans effacer l’usage du fournisseur.
L’assemblage de ce nouveau trajet et les autres fournisseurs ou entrées MCP
restent à qualifier.
La montée depuis la base Python de référence transfère Voice et Conversation vers Chat sans
écraser les politiques. Les combinaisons historiques conflictuelles sont
refusées plutôt que supprimées.

### Suivi des routes Auth

| Route | État dans `dbadmin-rust2` | Preuve et suite |
|---|---|---|
| `POST /api/auth/register` | Assistant initial raccordé et exercé sur installation neuve | Image Rust `d8f688260577` et PostgreSQL 17 jetable. Le 201 donne accès à l’assistant géré et à son JPEG, avec 17 connexions actives et trois compétences spécialisées. Un échec injecté dans un droit laisse le compte créé, annule l’assistant et permet à DbAdmin de reprendre. Une modification du compte ne recrée pas l’assistant historisé. Le transfert des éventuels Services historiques et le provisionnement Console automatique ne sont pas qualifiés par ce test. |
| `GET /api/agents/{id}` et `GET /api/agents/{id}/avatar` | Cas de l’assistant après inscription exercé | Rejoués avec le jeton du premier administrateur sur cette image. Ce résultat ne remplace pas la qualification des autres rôles et agents. |
| `POST /api/auth/login`, `POST /api/auth/login-json`, `POST /api/auth/refresh`, `POST /api/auth/logout`, MFA et profil | Présents, avec preuves Auth historiques ci-dessous | Conserver ces implémentations et les preuves déjà consignées. Si le rejeu courant échoue, traiter uniquement l’écart reproduit. |

Sur l’image `d8f688260577` de ce checkout, les scénarios de `make tests-rust-auth`
sont arrivés au bout, y compris les refus de renouvellement invalides, la
révocation et la bascule Python → Rust des identifiants. La capture secondaire
du journal a renvoyé un code non nul faute de droits d’écriture dans son
dossier de destination, sans interrompre les scénarios ni leur nettoyage.

Le test HTTP ciblé de l’observateur `core.user` passe sur PostgreSQL jetable
avec un refus déclenché au `COMMIT`. L’observateur ne reçoit que l’état validé
(inscription, activation, langue et acceptation d’invitation), et sa propre
erreur ne change pas la réponse. Ce test existait avant son raccordement au
bootstrap de production décrit ci-dessus. La porte complète `make tests-rust-auth`
passe sur `12e34959…`. Elle vérifie les modes SMTP et les invitations, les
droits de salon Socket.IO et la bascule d’une session Python vers Rust, avec
préservation de la clé de signature, du MFA et de l’avatar, puis rotation et
révocation des identifiants migrés. Un rejeu ciblé sur le même runtime couvre
aussi l’expiration et le renouvellement des invitations, les anciens liens
invalidés après changement d’adresse et le 204/400 de deux acceptations
concurrentes. Seul le mot de passe de la demande gagnante est enregistré.
La même fixture de sécurité passe sur Rust et sur le code Python User de
référence. Le changement de mot de passe par l’utilisateur révoque les deux
familles de session existantes. Les cinq mutations MFA refusent les jetons API
et la rotation invalide même un ancien code jamais consommé. La forme exacte
des erreurs `PasswordValue` est alignée sur cinq routes avec la même fixture
Python/Rust. La valeur n’apparaît ni dans `detail` ni dans les journaux.
72 octets UTF‑8 sont conservés sans troncature et 73 sont rejetés. Les
jetons historiques qui portent l’identifiant signé et les cinq variantes
invalides de renouvellement sont vérifiés dans les deux transports. Le repli
Socket.IO Python sur la seule adresse n’est pas branché. Aucun émetteur de
production vérifié ne produit ce format et il ne prouve pas l’identité après
réattribution de l’adresse.
Sur `f28a7308…`, les scénarios HTTP Rust, SMTP, invitations, MFA et le
contrôle des salons Socket.IO passent, mais la porte Auth s’arrête sur un
avis LLM inattendu. Le rejeu forcé a identifié une invalidation publique
du worker Chat émise pendant le test négatif, sans diffusion de la notice
privée. Le test négatif est maintenant joué avant le premier appel Chat,
sans modifier les droits ni retirer d’assertion. La fixture Socket.IO
complète passe sur la même image et échoue toujours si la notice de test
est rendue publique. La porte Auth entière sort ensuite à 0 sur l’image
de la même empreinte, sans recompilation Rust, avec la fixture réordonnée.
Ce rejeu vérifie également la clé de signature, la session navigateur,
le jeton API, le MFA et l’avatar migrés, puis rotation et révocation.
Un overlay de transport sur ce runtime corrige ensuite deux écarts
reproduits avec le vrai client Socket.IO. Le préflight autorisé est accepté
et le réabonnement après interruption PostgreSQL attend que le relais
soit prêt. Le test JavaScript du transport et la fixture complète passent.
La qualification suivante vérifie les limites de taille des avis et le
nombre de salles du contrat actif. Elle confirme les 520 adhésions, le
découpage des paquets par le client et la remise d’une longue projection
après réautorisation. Le transport est reçu au registre.

Le parcours Welcome a été rejoué dans Chromium contre le serveur Rust assemblé
`0ff21e82…` et PostgreSQL 17 jetable. Le statut reflète la clé requise et la
sélection effective d’un fournisseur signé natif par code, URL ou alias sans
appeler de fournisseur. La compatibilité des autres familles de plugins est
hors du périmètre Onboarding et reste ouverte dans Plugin/LLM.

Les outils MCP natifs lisent le catalogue et les résultats lexicaux du corpus
local. Deux scénarios HTTP sur PostgreSQL jetable vérifient le parcours de la
recherche à la lecture par URI, l’identité de la révision, la pagination en
caractères et le refus immédiat après révocation. Lire la source exige les droits
de catalogue et de lecture File Share sur leurs comptes exacts, indépendamment
du droit de recherche. Cette preuve ne couvre ni les autres schémas File Share
ni la recherche sémantique ou hybride.
Un second test ciblé couvre la recherche documentaire hybride. Il trouve
une source sans correspondance lexicale via un fournisseur HTTP synthétique,
revient à la recherche lexicale en cas d’indisponibilité et ne restitue pas
de résultat après révocation pendant l’appel fournisseur. Le réindexeur
vectoriel traite au plus huit passages, n’empêche pas les recherches,
libère le verrou après interruption et reprend le même lot après une panne.
Deux tests ciblés sur PostgreSQL passent. Le réindexeur est monté comme
worker supervisé non critique. Sur le serveur `f28a7308…`, la readiness
confirme son état sain. Le rafraîchissement indexe les 4 681 passages du
corpus embarqué, et une révision divergente est refusée sans toucher à
l’index. Deux autres preuves ciblées valident le dédoublonnage des traductions
sans masquer un plan distinct et le rollback/rejeu du rafraîchissement sous
vrai verrou PostgreSQL. Les sources sont montées en lecture seule en dev
Rust seulement. Le test ciblé du cache détecte un changement sans
redémarrage, invalide l’ancien curseur et conserve un corpus immuable en
production. Un scénario sur le serveur dev assemblé `f28a7308…` reproduit
le corpus figé après le remplacement d’une source montée en lecture seule.
Le témoin sur la même image hors développement vérifie cette immutabilité.
Le banc HTTP PostgreSQL de navigation `file_info` et `file_list` passe
sur un overlay du même gel. La racine masque le corpus sans son droit et
l’ancien curseur est invalidé après changement de contenu. Trois tests
`file_read` passent sur ce même binaire. Le serveur assemblé `df7de984…`
relit ensuite la source montée sans redémarrage en dev. Catalogue,
Recherche et lecture directe présentent la nouvelle révision, l’ancien
curseur est refusé et le nouveau est accepté. Hors dev, le même test
conserve la révision, la lecture et le curseur. Les autres URI File Share
restent à qualifier. Un test PostgreSQL et
HTTP SSE prouve sur un overlay `f28a7308…` que Rig reçoit effectivement
`galaris-knowledge` pour un tour Chat texte quand la compétence est
attribuée et le Catalogue autorisé. Il vérifie le retrait avant l’appel
après révocation postérieure à la mise en file, et conserve la requête
durable d’origine. La boucle d’outils documentaires du harnais et les
parcours Deep et Work ne sont pas prouvés par cette injection du guide.
Sur `df7de984…`, le même agent utilise avec succès catalogue, recherche
et lecture par MCP, mais la requête physique Chat à Rig contient le
guide et aucun outil. La prochaine preuve doit porter l’appel et la
continuation sous le même bail et le même budget, pas la seule annonce
du schéma.

Les outils natifs `contact_list` et `contact_get` sont aussi vérifiés sur
`0ff21e82…`. Ils distinguent la permission d’utiliser l’outil des droits sur
le carnet et recalculent la portée après une sortie d’équipe. La suite couvre
les lectures MCP et la non-régression des routes Contact. Elle ne qualifie
ni l’oubli des contacts ni les autres écritures MCP.
Le `POST` Contact normalise maintenant les équivalences email Unicode,
Punycode et NFC, comme le validateur Python. Le test HTTP vérifie le refus
du doublon et l’absence de projection résiduelle. Les deux tests ciblés
du port Memory valident la purge des seuls fichiers natifs historiques
après commit, le rejeu sans doublon, la préservation des références et le
refus des liens symboliques. La normalisation téléphonique concorde avec
1 425 valeurs synthétiques de la référence Python 9.0.42 sur 245 régions.
Un test PostgreSQL sur `f28a7308…` complété par le port Contact synchronise
un worker avec le verrou de la transaction d’oubli. Il vérifie le rollback,
le refus du résultat tardif après commit et la préservation des contenus
Messenger, Conversation, Work et Agenda et des liens d’autres contacts.
L’oracle HTTP Python démontre aussi que l’oubli conserve un fichier géré
encore partagé, purge les octets d’un fichier géré retiré et compte la
purge avec les fichiers natifs historiques. Un seul DELETE concurrent
réussit. Le port Rust FileStore passe deux tests sur un overlay
`f28a7308…`. Ils vérifient les références vivantes et archivées, le
verrouillage d’un retrait concurrent, l’identité et les octets du bon
volume et la reprise après effacement physique sans validation SQL.
Le vrai CLI Rust qualifie ensuite la liaison du magasin. Il reconnaît un
volume peuplé par Python, refuse un marqueur absent ou incompatible et
adopte le même UUID après un arrêt brutal entre l’écriture du marqueur
et sa validation PostgreSQL. Il ne purge aucun fichier pendant cette
phase transactionnelle. Trois tests PostgreSQL ciblés vérifient ensuite
le balayage des seuls tombstones orphelins. Il attend le commit de
l’intention Memory, protège son fichier et reprend après l’erreur d’un
objet indépendant. Ce balayage n’est pas branché automatiquement et le
journal Memory de reprise lors d’un retour à Python reste à qualifier.
Quatre tests PostgreSQL Rust de ce journal passent. Après convergence avec
le vrai CLI Python, le consommateur Python traite son intention propre
sans prendre le reçu Rust ni supprimer ses octets. L’aller-retour complet
reste non validé. La dernière phase a renvoyé `ENOENT` lors d’un scénario
dont le nettoyage attendait le dossier déjà retiré par Python. La fixture
accepte désormais ce cas, sans affaiblir les assertions de reprise, mais
n’a pas été relancée à l’arrêt.
Sur Python réel, les avis `memory.delete` de cet oubli sont émis vers
zéro client autorisé, même avec des abonnés actifs. Le port ne crée donc
pas de nouvelle diffusion. L’API Rust reste non montée tant que le worker
Memory, l’identité du magasin et son montage inscriptible ne sont pas
qualifiés ensemble. Un banc HTTP Contact sur PostgreSQL confirme déjà
les droits, la concurrence et les effacements legacy sur de vrais
fichiers. Il refuse explicitement le manifeste FileStore non encore relié,
sans supprimer la fiche ni les octets. Ce banc ne monte pas la route
dans le serveur utilisé par les opérateurs.

Le lecteur MCP `service_list` passe dans un banc HTTP sur PostgreSQL jetable
avec les surfaces Services, Connexions et transport exactes. Seuls une
connexion active, le permis de cette fonction et une portée locale accordée
donnent accès aux métadonnées publiques des Services. Une révocation est
prise en compte à l’appel suivant. La définition intégrée Services reste
facultative et ne crée ni compte supplémentaire ni droit d’administration.
Le lecteur `service_connection_list` passe dans le même banc. La portée
actuelle filtre la page et son total, et seuls code, agent, état et éventuelle
adresse Mail publique sont renvoyés. Une valeur historique mal typée qui
correspond à un mot de passe n’apparaît pas dans la réponse.
Le troisième test HTTP qualifie `service_get`. La projection omet secrets,
identifiants d’URL et commande stdio. Le reçu opaque change après mutation
privée sans révéler sa valeur. Ce reçu de lecture n’est pas compatible avec
le jeton Python et n’autorise pas encore de mutation Rust.

Le cycle d’abonnement Web Push de Chat est vérifié sur le gel `12e34959…`
en montant son routeur dans le banc HTTP. VAPID reste stable et chiffré, le
propriétaire seul désactive son abonnement et la réinscription concurrente
ne crée pas de doublon.
La file d’envoi passe séparément un test PostgreSQL de rollback et rejeu,
de concurrence entre réplicas et de reprise après expiration d’un bail.
Elle revérifie droits, lecture et propriétaire de l’abonnement avant envoi.
Le port transactionnel Messenger passe depuis la publication canonique
d’une réponse native. Le rollback annule message et livraison, le reçu
rejoué n’ajoute pas de notification et une publication sans ancre est refusée.
Le codec d’enveloppe reproduit le vecteur RFC 8291 et un déchiffreur Python
ouvre les deux enveloppes de test. La signature VAPID est vérifiée sans
requête externe. Le transport vérifie la destination HTTPS et refuse les
redirections. Huit tests ciblés couvrent Inbox, la file, la présence réelle
Socket.IO et le comportement si l’identité VAPID est absente ou corrompue.
Inbox reste disponible, les abonnements demeurent intacts et le worker
reprend avec le même secret restauré, sans épuiser le compteur de tentatives
pendant l’incident. Routes, observateur et worker facultatif sont raccordés
dans `main.rs`. Sur `df7de984…`, Chromium ouvre les non-lus après
authentification, inscrit un appareil synthétique et le retrouve après
rechargement. PostgreSQL conserve un unique abonnement chiffré. Le
test substitue le fournisseur Push, sans expédition réseau réelle.
Deux tests HTTP sur PostgreSQL vérifient les préférences personnelles
et le marqueur de lecture sur un overlay de `f28a7308…`. Le mute empêche
l’envoi d’un Push déjà réservé et la restauration conserve le compteur
non lu. Renommer, masquer les aperçus et archiver n’altèrent pas les
préférences de l’autre membre.

L’admission Calendar et le worker Process notifient désormais `process_run`
après commit. Un test Socket.IO réel sur PostgreSQL confirme l’absence
d’avis après rollback ou rejeu, la révocation d’un partage sur un socket
déjà ouvert et l’absence de données privées dans l’avis. Ce parcours
qualifie le rafraîchissement du run natif, pas les commandes métier Process
ni les callbacks des moteurs externes.
Pause et reprise disposent maintenant d’un contrat HTTP ciblé. Le reçu
assure le rejeu, la révision survit à la prise en charge par le worker,
et une commande ne modifie pas un run terminal. Le panneau peut désormais
les proposer avec les points d’arrêt du plan figé. Trois scénarios PostgreSQL
prouvent l’arrêt avant la bonne occurrence, la reprise qui franchit ce seul
point, le 200/409 concurrent, la révocation et la non-régression Socket.IO.
Le pas à pas ne fait avancer qu’une occurrence sous concurrence et conserve
le point d’arrêt suivant. Le panneau peut également annuler le profil local
Agenda. Le commit empêche le démarrage ou l’occurrence prête, conserve les
résultats acquis et émet une seule invalidation Socket.IO. Cinq tests ciblés
passent. La route générique d’annulation et les moteurs externes restent ouverts.

L’historique Voice porte les trois lectures natives de liste, de conversation
avec transcription et de détail d’un tour. Le banc Axum/PostgreSQL vérifie
le filtrage et les refus 401/403/404, l’isolation par agent et la révocation
sur la prochaine lecture. Le routeur est monté dans la racine du serveur
depuis cette preuve. Les trois lectures et le `PUT` de changement de sujet
passent sur le serveur assemblé `f28a7308…`. Le rejeu couvre le 401 sans
identité, le refus d’écriture avec le seul droit de lecture, l’affectation,
le rejeu, le filtre par sujet, l’effacement et le 403 après révocation,
sans modifier le résultat persistant. L’export HTTP sur PostgreSQL passe
sur un overlay de ce gel, avec 503 appels dont une trace de 9 Mio, sans
troncature. Le flux conserve les quatre blocs du contrat Python. L’export
et le compteur excluent les traces privées, archivées ou de lignée
incohérente. La lecture LLM en cours reste verte. Le panneau des appels
LLM, le raccrochage, la suppression et la voix en direct restent ouverts.
Le noyau du raccrochage passe un scénario PostgreSQL multi-connexion sur
un overlay de `f28a7308…`. Le verrou propriétaire est calculé comme dans
la référence Python. Le commit ferme la session et ses tours actifs,
révoque les deux clés Services, annule les appels de cette lignée et libère
leurs permis. Il ne confirme l’arrêt audio qu’après libération du
propriétaire. La route et le rafraîchissement destiné aux autres clients
sont maintenant raccordés. Le POST passe le test HTTP et Socket.IO ciblé
sur PostgreSQL. Il couvre deux opérateurs concurrents, le rollback sans
avis, la révocation d’un abonné et le rejeu sans doublon. Le nouveau
raccord au registre est présent, mais l’image assemblée n’a pas été rejouée
pour ce parcours.

Un échec terminal de `@deep` crée un incident agentique après la transition
durable, sans copier prompt, historique ou jeton de bail. Le rejeu est
dédupliqué et l’indisponibilité du journal ne modifie pas le tour. Neuf tests
ciblés couvrent ce chemin et les non-régressions Deep/Incident. Trois tests
PostgreSQL qualifient aussi un incident unique pour l’exécution Work acceptée,
sans classer les annulations ou refus ni changer l’issue si le journal échoue.
Les terminaux hors de ce périmètre et les erreurs des outils restent à porter.
Les lecteurs MCP Incident exigent leur approbation propre avant exposition.

## Qualification de DbAdmin PostgreSQL

Le périmètre de référence est le driver PostgreSQL de BddAdmin et les parcours que
ses managers exposent. Le protocole PostgreSQL et les tests des filtres de la
référence locale `refs/unicaen-bddadmin` à la révision `25e8d6b` servent à
identifier ces parcours. Chaque compatibilité doit être attestée sur PostgreSQL
par un aller-retour du JSON, une seconde application sans changement et, lorsque
l'opération touche des données, une vérification des lignes et du rollback.

| Parcours | Preuve ou travail restant |
| --- | --- |
| Catalogue et filtres | `make tests-rust-dbadmin` exerce les familles du driver PostgreSQL de BddAdmin, les identités d’un instantané, les filtres cumulés de mise à jour, les dépendances des tables et les exclusions prioritaires. Un filtre de famille peut être `null`, comme dans BddAdmin. Un test de concurrence vérifie que l’export lit un état unique du catalogue lorsqu’une autre session valide une DDL en cours de lecture. Les filtres SQL/MED sélectionnent séparément wrappers, serveurs et correspondances. |
| Cycle de vie des objets de BddAdmin | Rejeu isolé des renommages des schémas, tables, routines, vues, séquences, index et triggers, avec bascule d’un trigger et effacement contrôlé d’un schéma. Le fichier JSON de positions se rejoue à la création. Les transitions LOGGED et UNLOGGED couvrent les dépendances, les séquences et les migrations conditionnelles. Les autres transitions des managers restent à qualifier. |
| ENUM | Création, ajout, renommage, réordonnancement et retrait mappé sur des tables peuplées. La reconstruction traverse les schémas et les partitions et conserve les défauts locaux et les index. Les défauts calculés sont réanalysés sans être évalués pendant la migration. Les vues ordinaires aux types de sortie inchangés conservent leur identité. Les vues et vues matérialisées qui exposent l’ENUM sont reconstruites avec leurs métadonnées et leurs index. Les scénarios PostgreSQL 17 couvrent le remplacement groupé et la reconstruction d’un arbre `LIST`/`HASH` complet avec clés étrangères entrantes et sortantes. Ils vérifient les hooks, le veto d’un écouteur, le routage, la reprise des identités, les cascades et le rollback après violation de contrainte. Les arbres publiés, les vues liées aux anciens OID et les références `NOT VALID` vers une branche restent des cas protégés. |
| Objets PostgreSQL supplémentaires | Partitions, domaines, composites, ranges, collations, statistiques étendues, agrégats personnalisés, extensions, règles, politiques RLS et objets SQL/MED testés sur PostgreSQL. L’héritage couvre les parents multiples, les colonnes et contraintes fusionnées, la sauvegarde et la portée des modifications. Les publications, abonnements et slots logiques sont exercés entre deux bases de test. Les scénarios PostgreSQL 17 des casts, des triggers d’événements et de la recherche plein texte vérifient les filtres, les dépendances, le rollback et la portée des sauvegardes. Le plein texte couvre aussi les options des dictionnaires, le résultat de la tokenisation, l’ordre des dictionnaires et le rejeu d’un index GIN avec colonne calculée. L’évolution avancée de l’héritage, la promotion d’un éditeur de secours et les autres familles hors catalogue restent à qualifier. |
| Privilèges PostgreSQL | Les droits directs et délégués des schémas, relations, routines, agrégats, ENUM, domaines, composites, ranges, wrappers et serveurs étrangers se rejouent lors du rapprochement et de la restauration. Les tests couvrent les surcharges, les droits par colonne, les séquences `SERIAL` et `IDENTITY` et le retrait d’une délégation par colonne qui a survécu au retrait du droit de table. Les privilèges par défaut se gèrent par schéma et à l’échelle de la base. Le manifeste rejoue les appartenances et les paramètres globaux ou par base. Le renommage conserve l’identité, les droits, les paramètres et le mot de passe SCRAM. La portabilité des délégations entre instances et la capture des droits des autres familles restent à compléter. |
| Datasets | Le merge des lignes propres à un parent traditionnel et la mise à jour à travers les partitions sont testés. L’export, la comparaison et l’application préservent les bornes des tableaux dans les clés, les filtres et les valeurs transformées. La sélection SQL délimite les lignes existantes du merge. L’application retourne les identifiants générés sur demande. Les scénarios vérifient le périmètre, le rollback et l’idempotence. Le manifeste choisit les sources par table et par action, avec sources JSON en ligne, fichiers, répertoires et requêtes. Le merge compare aussi des projections calculées tout en ciblant les lignes réelles. Le rapport et les notifications PostgreSQL exposent les actions réelles du merge et suivent la transaction englobante. Le rejeu de toutes les contributions Galaris reste à qualifier. |
| Extensions et migrations | Le rejeu suit les écarts DDL, les écouteurs et les hooks conditionnels avant et après. La suite teste les copies intermédiaires de tables, l’inspection et la répétition d’un script nommé avec rollback. Les modules Rust déclarent leurs actions et reconcilers. Les deux découpages historiques des privilèges, la conservation des droits Document et les identités d’agents du journal Mail ont été rejoués sur PostgreSQL 17. Les scénarios vérifient la reprise avec le checksum historique, la conservation des révocations et la journalisation d’une panne après rollback. Les autres actions et reconcilers historiques restent à rejouer. |
| Administration et bascule | La suite couvre la copie, la sauvegarde, la restauration, les séquences et les vues matérialisées. Le filtrage au moment de la sauvegarde, de la copie ou de la restauration vérifie le périmètre des lignes, des objets et de l’état des séquences. Une dépendance manquante annule l’opération cible. Les transformations SQL de lignes couvrent les trois commandes, les valeurs par défaut, l’exclusion de lignes, les bornes des tableaux et la reprise des séquences après modification des identifiants. Les tests vérifient l’annulation d’une transformation ambiguë et la lecture seule de la source. L'image Python de référence a initialisé un PostgreSQL de test sur lequel deux synchronisations Rust ont convergé en préservant la clé de signature et un réglage existant. Les autres chemins historiques et les contributions de données restent à qualifier avant de retirer Atlas de la distribution. |

Le rejeu depuis l’image Python 0.3.1 crée un utilisateur, un rôle, son
affectation et un réglage synthétiques en plus des données de référence. Sur
PostgreSQL 17, la suite DbAdmin avec le backend Rust complet vérifie la montée
des modules Calendar, Connection, Services, Document et Process. Le passage suivant
est sans effet et la clé de signature, le réglage et l’affectation sont préservés.
Le transfert de documents et de processus peuplés est vérifié sur une fixture
du schéma historique. DbAdmin archive désormais les reçus d’agenda encore
`pending` ou `error` lorsque l’identité et le propriétaire prouvent qu’une
Task terminale correspondante existe déjà. PostgreSQL conserve les lignes
historiques et l’action ne relance aucune Task. Les agendas avec droits
d’écriture, les règles actives et les autres déclenchements en attente restent
à porter. Un refus préserve leurs données.
Sur la base 0.3.1, le mode `--dry-run` projette les préparations structurelles
des agendas, des connexions et des Services dans une transaction annulée. Le
test vérifie que le catalogue, les identifiants, les réglages et le journal
restent intacts. La prévisualisation renseigne sur la structure. Les conditions
métier telles que les anciens déclenchements d’agenda sont vérifiées à l’application.

Le scénario des migrations nommées vérifie que `after_dataset` voit les
lignes chargées et la copie des anciennes, y compris en répétition. Un échec
du traitement annule la convergence et les écritures. Le placement des tables,
index, contraintes et vues matérialisées dans des tablespaces existants a
passé le rejeu DDL et la restauration de données sur PostgreSQL 17.

Des tests distincts qualifient les types incomplets PostgreSQL et leur
définition en place, avec conservation des identités et des fonctions qui les
référencent. Le MERGE accepte les métadonnées historiques explicites sur les
lignes insérées et vérifie le rejeu sans effet avec un horodatage fourni.
Le test de maintenance cible les séquences par table ou par nom et rejoue un
filtre dérivé d’une DDL pour rafraîchir une seule vue matérialisée. Il vérifie
les dépendances entre schémas et le retour aux valeurs précédentes en cas
d’échec d’une des vues sélectionnées.
Le scénario Domaines applique un changement de défaut, de nullabilité et
de contraintes à un domaine utilisé par une table peuplée. Il vérifie la
conservation des identités, des valeurs et des droits, ainsi que l’annulation
d’une contrainte incompatible avec les lignes existantes.
Le scénario des composites vérifie les changements d’attributs en place,
le renommage déclaré et la conservation des vues externes. Le scénario des
modèles Rust compile les séquences avant les tables qui les utilisent, vérifie
le lien `OWNED BY` dans le JSON et préserve le compteur lors d’un changement
d’incrément et de départ. Le rapprochement refuse une séquence possédée
par une colonne hors catalogue.
Le scénario des colonnes générées vérifie le recalcul des lignes, la
reconstruction des index, la conservation des valeurs lors du retrait de
l’expression et le rollback après erreur. La suppression dans un arbre
contrôle également le périmètre et la génération demandée pour les descendants.
La [reconstruction ENUM sur une clé RANGE composite](../../back-rust/tests/dbadmin/enum-partition-range.sh)
qualifie les options de table, de TOAST et de colonne conservées ou
réinitialisées, la conservation de la méthode d’accès de chaque relation,
les expressions de génération propres aux feuilles et le
rollback lorsqu’un réglage invalide ou une expression échoue.
Le [scénario LIST/HASH](../../back-rust/tests/dbadmin/enum-partitions.sh)
vérifie aussi la conservation des modes et commentaires propres aux clones
de triggers pendant une reconstruction.
Le [scénario des politiques](../../back-rust/tests/dbadmin/alter-policies.sh)
qualifie les modifications en place, les droits effectifs et le rollback.
Le [test de tolérance du merge](../../back-rust/tests/dbadmin/dataset-float-tolerance.sh)
qualifie le seuil historique sur les flottants finis, la précision des
décimaux et des clés PostgreSQL et l’horodatage préservé au rejeu.
Les modèles Rust déclarent aussi les collations `builtin`, `libc` et `icu`
utilisées par des types et des colonnes. Les scénarios de convergence et de
rejeu JSON vérifient la conservation des identités, des propriétaires et des
commentaires configurés en base. Les fichiers JSON historiques gardent le
comportement explicite de remplacement des commentaires.
La restauration des données d’extension conserve les lignes préinstallées et
charge dans une seule instruction les tables liées par des clés étrangères
immédiates cycliques. Les tests vérifient le rollback après une référence
invalide et le cas d’un filtre dépendant d’une autre table chargée.

### Correspondance des composants BddAdmin

La référence de cette comparaison est le code des managers PostgreSQL du
PHP à la révision indiquée ci-dessus. Les méthodes d’activation des clés
primaires, uniques et étrangères du driver PHP ne font aucune modification.
Le protocole de tests PHP ne couvre qu’un sous-ensemble des méthodes publiques.
Les scénarios Rust complètent ce protocole par des tests de données, de droits
et de périmètre sur PostgreSQL 17.

L'audit méthode par méthode de `Table::makeWhere`, `Table::merge`,
`Table::copy`, `Table::load`, `DdlDiff::toScript` et
`MigrationAction::utile` s'appuie sur le code PHP de cette révision. La
réservation d'un identifiant par `nextval` peut faire avancer une séquence
lorsque les écritures sont annulées. Les tests de portage vérifient donc les
lignes et le compteur séparément. Les filtres appliqués à une DDL JSON
utilisent les mêmes motifs `LIKE` que l'export Rust. Le PHP emploie
implicitement des expressions régulières dans `DdlFilter::match` et des
motifs `LIKE` dans `DdlFilter::toSql`. Un motif historique contenant des
métacaractères ou un caractère `_` demande une vérification avant sa
réutilisation.

| Composant PHP | Point d’entrée Rust | Écarts à traiter |
| --- | --- | --- |
| `Driver/Postgresql/Driver.php` | `core/dbadmin/driver/postgresql/` porte la connexion SQLx, la lecture du catalogue, le format des lignes et l’échappement SQL. `core/dbadmin/ddl/` assemble et compare les DDL. Les managers de tables, datasets et sauvegardes réutilisent le pilote. | Qualifier les types et familles d’objets hors catalogue et les parcours de connexion aux versions PostgreSQL prises en charge. |
| `Ddl/Ddl.php` et `Ddl/DdlDiff.php` | `ddl export` lit le catalogue et `ddl models` compile les déclarations des modules. Le [test de rejeu des modèles](../../back-rust/tests/dbadmin/model-row-security.sh) vérifie la conservation d’une politique de ligne active et de ses effets sur un rôle. Le [parcours répertoire](../../back-rust/tests/dbadmin/ddl-directory.sh) vérifie l’actualisation atomique. Les [suggestions hors connexion](../../back-rust/tests/dbadmin/rename-suggestions.sh) couvrent les tables simples. `ddl compare --sql` produit un [script transactionnel rejouable par psql](../../back-rust/tests/dbadmin/ddl-script.sh) pour les plans structurels à ordre fixe. | Étendre l’inférence aux familles que `Bdd::alterDdlObject` sait reconnaître. Qualifier les autres familles déclarables et leurs évolutions sur données peuplées. Le rejeu des plans nécessitant les gardes de catalogue, un ordre ajusté aux dépendances ou des migrations de données passe par `ddl apply`. |
| `Ddl/DdlFilter.php` et `Ddl/DdlFilters.php` | `core/dbadmin/ddl/filter.rs` gère les inclusions, exclusions, identités exactes, filtres de famille et dépendances des tables. Le [scénario de filtrage hors connexion](../../back-rust/tests/dbadmin/ddl-filter.sh) applique un filtre supplémentaire à une DDL existante et vérifie que le rejeu sous `--prune` préserve les objets et droits hors périmètre. | Étendre les scénarios de portée aux nouvelles familles à chaque ajout au catalogue. |
| `Driver/Postgresql/SchemaManager.php` | Le protocole du runner crée et renomme un schéma, exporte son contenu, puis vérifie la suppression explicite. Les tests de droits vérifient le propriétaire, les commentaires et les délégations. | Comparer les méthodes de listage et d’effacement avec des propriétaires distincts et les sélections de la référence PHP. |
| `Driver/Postgresql/TableManager.php` | Le runner teste les colonnes sur tables peuplées, les fichiers de positions, `LOGGED`/`UNLOGGED`, l’héritage et les partitions. Il vérifie la conservation des données et la restauration des dépendances autorisées. Le [scénario des options de colonnes](../../back-rust/tests/dbadmin/column-options.sh) vérifie leur export, leur rejeu, la portée par partition et les remises aux défauts. Le test des modèles confirme la conservation des options administrateur omises. | Rejouer chaque évolution de table du protocole PHP et les transitions PostgreSQL dont le changement de parent. |
| `ViewManager.php` et `MaterializedViewManager.php` | Le protocole exerce création, renommage et suppression. Les scénarios PostgreSQL couvrent les [options et droits des vues ordinaires](../../back-rust/tests/dbadmin/view-metadata.sh), le [remplacement d’une vue matérialisée avec ses index](../../back-rust/tests/dbadmin/materialized-view-rebuild.sh) et le [rafraîchissement après restauration sous les propriétaires déclarés](../../back-rust/tests/dbadmin/materialized-backup-owner.sh). | Les changements de type de sortie des vues ordinaires avec dépendances restent à porter. |
| `FunctionManager.php` et `ProcedureManager.php` | Le scénario des routines vérifie renommages par signature, remplacement, permissions, sauvegarde et rollback. | Étendre le rejeu aux changements de signature ou de type de retour sur des routines référencées. |
| `IndexManager.php`, `PrimaryConstraintManager.php`, `UniqueConstraintManager.php` et `RefConstraintManager.php` | Le protocole vérifie les renommages des index et les contraintes exportées. Les fixtures d’ENUM vérifient les clés étrangères multiples et les actions référentielles. Le [scénario des index incomplets](../../back-rust/tests/dbadmin/incomplete-partition-indexes.sh) préserve les attachements, l’unicité des feuilles indexées et le périmètre de restauration. | Porter l’évolution déclarative des topologies attachées existantes et vérifier les changements de clés référencées par d’autres tables. |
| `Driver/Postgresql/TriggerManager.php` | La [fixture des modes](../../back-rust/tests/dbadmin/trigger-modes.sh) qualifie activation, désactivation et sélection par identité. Le [remplacement sur table partitionnée](../../back-rust/tests/dbadmin/partition-trigger-replacement.sh) et le [changement de granularité](../../back-rust/tests/dbadmin/trigger-granularity.sh) vérifient le périmètre de l’arbre, les métadonnées des triggers et le rollback. Le [scénario d’archive](../../back-rust/tests/dbadmin/trigger-clone-archive.sh) qualifie le rejeu des clones. | La conversion qui supprime des clones exige l’autorisation explicite et un périmètre incluant tout l’arbre. |
| `Driver/Postgresql/SequenceManager.php` | `sequence next` appelle `nextval` pour l’identité qualifiée. Le scénario PostgreSQL vérifie la réservation concurrente, les valeurs 64 bits, les noms quotés et la distinction entre les droits `SELECT` et `USAGE`. La DDL gère les changements de définition. Les restaurations qui transforment un `id` réparent sa séquence, y compris les séquences historiques `<table>_id_seq` non possédées et dédiées à la table. | Qualifier les conventions historiques hors de ce périmètre. |
| `Table.php` | `core/dbadmin/table.rs` expose les sélections SQL en lecture seule, les écritures directes et le vidage. Les [formats de sélection](../../back-rust/tests/dbadmin/table-select-formats.sh) qualifient la première ligne et l’indexation par clé simple ou composite. Les [transformations NDJSON](../../back-rust/tests/dbadmin/table-row-transform.sh), [à l’écriture](../../back-rust/tests/dbadmin/table-audit.sh) et [dans les critères de sélection](../../back-rust/tests/dbadmin/table-query.sh) préservent les valeurs typées. Le [chargement et la copie](../../back-rust/tests/dbadmin/table-transfer-metadata.sh) appliquent les métadonnées d’écriture dans la destination avec rollback. La [réservation d’identifiants historiques](../../back-rust/tests/dbadmin/table-legacy-id.sh) préserve les séquences partagées et les défauts natifs. Le [scénario du merge historique](../../back-rust/tests/dbadmin/dataset-legacy-id.sh) vérifie l’allocation sur insertion, la préservation des identifiants existants, le rejeu et l’annulation des écritures après une erreur. | Qualifier les données historiques Galaris et les différences de comparaison avec `Table::mergeDiff`. Le PHP tient compte d’une tolérance absolue pour les flottants. |
| `Data/DataManager.php` | `core/dbadmin/dataset/sources.rs` exécute les actions et choisit les sources. `dataset make` produit du JSON. Le [test d’attribution](../../back-rust/tests/dbadmin/dataset-attribution.sh) vérifie la source héritée sur insertion et le rollback d’une contrainte. Le [test de projection historique](../../back-rust/tests/dbadmin/dataset-bddadmin-projection.sh) rejoue l’export des lignes actives, écarte les lignes dont une transformation legacy rend vide un champ obligatoire, préserve les clés et vérifie l’idempotence. | Rejouer les contributions Galaris et qualifier les options de transformation propres à chaque contribution. |
| `Migration/MigrationManager.php` | `core/dbadmin/ddl/migrate.rs` évalue les changements. Le planificateur exécute les hooks transactionnels, les copies intermédiaires et la répétition d’une migration nommée. Le [scénario de recalcul](../../back-rust/tests/dbadmin/migration-before-ddl.sh) conserve la colonne renommée par `before` et qualifie `migration test`, qui évalue l’applicabilité ou force une seule phase en annulant la transaction. Le [scénario de réparation](../../back-rust/tests/dbadmin/ddl-sequence-repair.sh) vérifie l’ordre DDL, séquences, merge, puis `after_dataset`, le veto avant `RESTART`, l’évaluation de `after_dataset_when`, le rollback et le rejeu. | Rejouer les scripts historiques sur une base peuplée et porter les reconcilers des modules. La référence permet de garder une copie intermédiaire persistante. |
| `Command/ClearCommand.php` et `Bdd::drop` | `ddl clear` prévisualise puis applique sur demande le [vidage des objets sélectionnés](../../back-rust/tests/dbadmin/ddl-clear.sh), y compris dans `public`. Le moteur vérifie les dépendances hors sélection et protège les objets d’extension. `ddl apply --prune` gère les autres contrats de suppression explicite de la DDL. | Qualifier le vidage de toutes les familles et de tous les objets d’une base de test. |

Le placement des relations dans des tablespaces existants est qualifié. Le
cycle de vie des tablespaces, celui des bases depuis une connexion de
maintenance, les ACL de paramètres et les labels de sécurité restent hors
du manifeste DDL général. Le catalogue des tables ne conserve pas encore le
lien d’une table typée créée par `CREATE TABLE … OF` ni son choix `CLUSTER ON`.

Le passage d’un trigger par instruction à un trigger par ligne refuse de
rattacher un trigger local homonyme. La conversion inverse retire la racine
et ses clones sous contrôle du périmètre, puis recrée le trigger par
instruction. Les commentaires des triggers racines sont rejoués par la
restauration et un commentaire inséré dans le SQL de définition ne force pas
une nouvelle application lorsque le catalogue a déjà convergé.

## Trajectoire étudiée le 4 décembre 2026

Cette trajectoire reposait sur la reprise de la branche `rust` et la coexistence
au sein du backend Python. La décision 0334 la remplace.

1. **DbAdmin et schémas.** Reprendre le pilote Rust de DbAdmin et garder un seul schéma PostgreSQL `public`,
   partagé par les deux runtimes. Pendant la transition, Rust peut appliquer via Atlas le SQL produit
   par les modèles SQLAlchemy de `dev`. Faire ensuite du SQL déclaratif la référence commune et
   vérifier la compatibilité des mappings Python et des accès Rust sur PostgreSQL. Chaque module déclaré
   fournit ses schémas, actions de migration, datasets et reconcilers. `make update` reste le point d'entrée
   pour les montées en version. Qualifier la montée depuis une base de la version précédente peuplée,
   la préservation des données et la convergence lors d'une seconde exécution.
2. **Inférence et exécution agentique.** Reprendre `galaris-llm` derrière la façade Python
   [`app.llm.facade`](../../back/app/llm/facade.py). Enregistrer les fournisseurs par driver et utiliser
   `rig-core` pour les capacités qualifiées. Commencer par un résumé de document structuré, puis exercer
   le streaming du Chat avant de remplacer le harnais Pydantic AI. Garder `app.agent` comme façade
   d'exécution. Vérifier depuis les façades la validation, les retries, les coûts, les outils,
   l'annulation et la reprise avant chaque bascule.
3. **Memory.** Reprendre `galaris-memory` derrière la façade Python
   [`app.memory.facade`](../../back/app/memory/facade.py). Porter d'abord le rappel en lecture avec
   `search_memory`, puis les écritures et les révisions. Conserver la portée et l'isolation par agent,
   les droits sur les sources, le classement et les transactions. Les documents partagés restent sous
   la responsabilité de Document.

Les façades Python gardent les contrats existants pendant le portage. Le backend Rust pourra ensuite
appeler les mêmes bibliothèques directement. Les routes et privilèges restent déclarés dans leurs
modules, et la compatibilité de l'API reste vérifiée avec les tests existants.

## Étude exploratoire du 27 octobre 2026

Les sections suivantes conservent les hypothèses, les sondes et la numérotation des lots de l'étude
d’octobre. Les options hybrides et le choix de framework évoqués ci-dessous sont
historiques. La cible actuelle est la destination C, avec Rig Core selon les
décisions 0334 et 0335 et les critères de réception définis en tête du plan.

### Résultat recherché par l'étude

Évaluer si un noyau Rust améliore la fiabilité de la concurrence, la consommation de
ressources et la maintenance de Galaris, en conservant les comportements existants.
Porter progressivement les dépendances autonomes, puis leurs consommateurs. Chaque
tranche doit pouvoir être qualifiée et conservée sans engager une réécriture totale.

L'étude proposait des expériences et des critères de qualification avant chaque décision de bascule.

Trois destinations doivent rester distinctes :

| Destination | Python restant | Condition de choix |
|---|---|---|
| A — Backend hybride | API, ORM, Pydantic AI et adaptateurs autour d'un noyau Rust. | Les gains utiles sont acquis sans remplacer les bibliothèques structurantes. |
| B — Runtime métier Rust | Hôte Python pour Pydantic AI, certains providers et la compatibilité historique. | Le runtime natif apporte un gain démontré et la frontière Python reste maîtrisable. |
| C — Backend entièrement Rust | Aucun interpréteur Python nécessaire au fonctionnement du backend. | Tous les consommateurs, protocoles, données et opérations d'administration ont un remplacement qualifié. |

Conserver A ou B est une issue valable. Un binaire Rust qui embarque CPython et Pydantic AI
reste hybride. Retirer Pydantic AI est une décision indépendante, tardive et facultative.
Aucun framework agentique Rust de remplacement n'est choisi. Rig est le premier candidat
sondé, sans priorité acquise sur ADK-Rust, AutoAgents et Swiftide ; le maintien hybride
reste la référence et une solution de repli.

## Sources et contraintes établies

Consulter à nouveau ces sources au démarrage de chaque lot : le checkout évolue.

- [Modules activés](../../back/modules.py), [cartographie générée](../../docs/fr/architecture/generated/project-map.md)
  et [invariants](../../docs/fr/architecture/invariants.md) : les couches sont `core/app/bridge` ;
  les cycles existants interdisent de supposer un ordre topologique module par module.
- [Contrats agentiques](../../back/app/agent/contracts.py) et
  [driver interne](../../back/app/harness/driver.py) : une frontière de driver existe déjà,
  indépendante du runtime concret ; son implémentation actuelle est Python.
- [Flux agentique](../../docs/fr/architecture/flows/agent-execution.md) et
  [machines d'état](../../docs/fr/architecture/state-machines.md) : les leases, commandes,
  checkpoints et journaux PostgreSQL portent la reprise, pas la mémoire du processus.
- [Runtime du harnais](../../back/app/harness/runtime.py),
  [checkpoints](../../back/app/harness/checkpoint.py),
  [inférence structurée](../../back/app/llm/structured_service.py) et
  [façade providers](../../back/app/llm/provider_facade.py) : Pydantic AI est utilisé au-delà
  de `app.harness`. `ModelProfile` apparaît même dans une interface publique de providers.
- [ADR 0095](../decisions/0095-pydantic-ai-request-ownership.md) : la construction des requêtes
  et la lecture des réponses ont été confiées au SDK pour éviter de maintenir localement
  les particularités des modèles. Les contrats actuels et le verrou de dépendances font foi.
- [Catalogue des tests](../../docs/fr/dev/functional-tests.md),
  [tests du driver](../../back/app/agent/tests/test_driver_testkit.py),
  [tests de checkpoints](../../back/app/harness/tests/test_checkpoint.py) et
  [tests d'annulation](../../back/app/harness/tests/test_runtime_cancellation.py) : réutiliser
  les garanties existantes avant d'ajouter de la couverture.
- [Dockerfile](../../back/Dockerfile) et [manifest Python](../../back/pyproject.toml) : le
  backend utilise Python 3.14 ; l'intégration Cargo/PyO3/Maturin reste à concevoir.

La lecture de ces fichiers ne constitue pas une validation de leur comportement actuel.
Les changements locaux d'autres travaux doivent être conservés ; figer une référence
isolée avant toute comparaison ou expérience.

## Architecture de transition proposée

```text
API, orchestration et dépendances Python conservées
                      |
           interfaces Python publiques existantes
                      |
          adaptateurs PyO3 minces et typés
                      |
     bibliothèques Rust autonomes par responsabilité
```

1. Le noyau Rust ne dépend pas de PyO3, de Pydantic ou d'objets SQLAlchemy. Ses données,
   erreurs et règles se testent sans initialiser Python.
2. L'adaptateur convertit les entrées, erreurs et résultats ; il ne devient pas un second
   service métier. Fournir des annotations Python vérifiées par Pyright.
3. Les appels Rust vers Rust deviennent directs lorsque les deux responsabilités sont
   migrées. Préserver `core` indépendant de `app/bridge`, y compris entre crates.
4. Une opération cohérente traverse la frontière en une fois lorsque possible. Mesurer
   conversions, copies et allocations ; ne pas imposer JSON comme format interne universel.
5. Les threads Rust possèdent leurs données. Les callbacks Python et leurs `ContextVar`
   restent attachés à l'hôte approprié ; aucune session SQLAlchemy partagée avec un worker.
6. Libérer l'interpréteur pendant une fonction longue ne suffit pas à préserver la
   réactivité du thread `asyncio` : prévoir une exécution déportée ou un pont async qualifié.
7. Le code natif partage le processus Python. Un crash natif peut arrêter tout le backend ;
   PyO3 n'est pas un mécanisme d'isolation ni une garantie de reprise après arrêt brutal.

Un workspace candidat serait `back/native/`, avec des bibliothèques de domaine et une
crate de liaison Python. Ce chemin et ce découpage sont à confirmer au lot R02 ; ne pas
créer une crate par fichier ni un nouveau système d'activation concurrent à `modules.py`.

## Ordre des lots étudiés en octobre 2026

```text
R00 référence -> R01 risque Pydantic AI -> décision sur l'expérience native
R02 outillage -> R03 première règle -> R04 dépendances pures -> R05 état métier
R06 pont async -> R07 premier worker -> R08 pilote du harnais
R09 extension des domaines -> destination A ou B possible
R10 remplacement facultatif de Pydantic AI -> R11 persistance et socle HTTP
R12 retrait final de Python, seulement pour la destination C
```

R01 étudie tôt le risque principal ; il ne remplace pas Pydantic AI. R08 démontre un
parcours agentique borné avant de généraliser la migration du runtime. R09 peut porter
des parties indépendantes sans attendre R08, mais aucun consommateur ne dépend d'une
capacité expérimentale non qualifiée. Chaque lot peut être subdivisé en livraisons.

### R00 — Figer les contrats, consommateurs et mesures de départ

Le [plan de persistance agentique asynchrone native](persistance-agentique-async-native.md)
prépare une référence ciblée sur PostgreSQL et un corpus de conformité réutilisable par
les lots R05, R07 et R11.

1. Établir un inventaire à partir de `back/modules.py` et des imports réels : module,
   interface publique, dépendances, consommateurs, tables, jobs, HTTP/MCP et tests.
2. Classer chaque responsabilité : règle pure, état en mémoire, I/O, persistance,
   orchestration ou dépendance Python. Repérer les cycles et les ensembles transactionnels.
3. Pour chaque candidat, écrire la garantie observable et les comportements à conserver :
   droits, données existantes, erreurs, annulation, reprise, événements et terminalité.
4. Mesurer sur infrastructure Docker isolée : CPU, RSS, allocations si pertinentes,
   débit, latences p50/p95/p99, retard de boucle async, requêtes SQL et coût des conversions.
5. Inclure repos, charge représentative, saturation et récupération ; figer corpus,
   version, matériel, concurrence, budgets CPU/RAM, caches et bibliothèques natives.

**Sortie :** registre de couverture pour tous les modules, graphe et référence reproductible.
Les mesures brutes restent sous `artifacts/` ; les conclusions versionnées sont agrégées.
**Arrêt :** aucun premier lot de performance choisi sur une intuition seule.

### R01 — Qualifier tôt la dépendance à Pydantic AI

1. Inventorier les imports et usages directs, différés, réexportés et persistés dans tout
   le backend : `app.harness`, `app.llm`, Lab, Services, voix et bridges providers notamment.
2. Compléter la matrice ci-dessous avec les symboles, consommateurs, versions verrouillées,
   tests disponibles et trous de couverture. Distinguer Pydantic validation, Pydantic AI,
   les SDK fournisseurs et Monty ; ce sont des remplacements différents.
3. Relever le format et les versions acceptées des historiques/checkpoints, y compris
   les éléments opaques propres aux fournisseurs et les appels différés en attente.
4. Décrire deux contrats candidats : appel d'un run Pydantic AI complet depuis Rust ;
   appel élémentaire de modèle depuis une boucle Rust. Le premier prouve l'interopérabilité,
   il ne prouve pas le remplacement de la boucle agentique.
5. Préparer la recette minimale R08 : texte, appel d'un outil de lecture, résultat final,
   annulation et reprise. Identifier ce qui restera réellement Python dans chaque variante.
6. Appliquer l'[étude comparative et ses expériences discriminantes](#alternative-à-pydantic-ai--étude-du-27-octobre-2026).
   La recherche et les sondes isolées ci-dessous amorcent R01 ; inventaire exhaustif,
   prototype intégré et qualification restent à réaliser. Un exemple upstream n'est pas
   une preuve Galaris.

**Sortie :** étude de faisabilité, contraintes et coût de maintenance, avant une extension
du runtime Rust. Décider si l'on poursuit vers A, explore B ou étudie C ; une difficulté
sur C ne bloque pas les lots utiles de A. Aucune promesse de suppression du SDK.

### R02 — Construire une extension native reproductible

1. Choisir et verrouiller Rust, PyO3, Maturin et les dépendances ; vérifier Python 3.14,
   les plateformes effectivement prises en charge et les licences. Évaluer l'ABI retenue.
2. Ajouter un workspace minimal et une liaison Python typée, puis construire les wheels
   en étapes Docker dédiées. Garder les compilateurs hors de l'image de production.
3. Intégrer des cibles Make ciblées pour formatage, analyse Rust, tests et construction.
   Ces cibles sont à créer ; elles n'existent pas à la date de ce plan. Ne rien installer
   sur l'hôte et ne pas modifier l'orchestration de `make validate` pour la reproduire.
4. Vérifier import et exécution de la vraie extension dans les images dev, tests et prod ;
   exercer wheel absente, version incompatible et erreur de chargement avec diagnostic utile.
5. Définir reconstruction native en dev, cache de compilation et association exacte entre
   code Python et binaire. Le hot reload Python ne recompile pas spontanément Rust.

**Sortie :** une image construite à neuf charge l'extension exacte, Pyright voit ses types,
les erreurs natives prévues deviennent des erreurs Python identifiables. Les défaillances
de build/install conservent commande, étape, cause et statut sans dépendre de la télémétrie.
**Retour :** ancienne image cohérente ; aucun changement de données.

### R03 — Porter une première règle déterministe d'incidents

1. Examiner `app.incident.sanitizer.fingerprint_failure` et ses consommateurs. Extraire
   précisément le traitement déterministe, en conservant la conversion des objets Python
   côté adaptateur. La catégorisation et la suppression de secrets restent hors du premier lot.
2. Écrire un corpus entièrement synthétique : Unicode, nombres, UUID, références d'erreur,
   espaces, valeurs absentes et limites de taille. Relever les empreintes Python de référence.
3. Implémenter les mêmes règles en Rust et vérifier normalisation, expressions régulières,
   sérialisation canonique et empreintes octet pour octet. Une différence peut changer les
   regroupements d'incidents existants : aucun changement implicite d'algorithme/version.
4. Conserver l'interface Python et remplacer son implémentation par l'adaptateur. Réutiliser
   les scénarios de persistance/groupement ; tester la vraie extension, pas un faux module.
5. Mesurer appel isolé, lot d'incidents et workflow complet, conversions incluses.

**Sortie :** parité des empreintes et regroupements, échec explicite sur entrée invalide,
coût d'intégration connu. Ce lot peut servir à éprouver l'outillage sans gain de vitesse.
**Retour :** restauration de l'implémentation Python ; empreintes persistées compatibles.

### R04 — Remonter les dépendances pures sélectionnées

1. Classer les candidats après R03 par coût mesuré, couplage et risque. Examiner les règles
   d'incidents restantes, codecs de valeurs et traitements de texte ; confirmer les propriétaires.
2. Pour chaque candidat, inventorier tous les consommateurs avant extraction ; établir
   formats, erreurs, limites, ordre, Unicode, nombres, dates et stabilité des identifiants.
3. Porter une opération complète à la fois avec son corpus de parité. Pour les structures
   aux entrées variées, évaluer les tests de propriétés et lire le skill correspondant.
4. Vérifier les données déjà persistées. Une nouvelle normalisation HTML, empreinte,
   interprétation d'URI ou de valeur JSON exige une décision explicite de compatibilité.
5. Retirer le doublon Python après qualification et période de retour définie pour le lot.

**Sortie par extraction :** consommateurs recensés, corpus compatible, coût total mesuré,
implémentation de référence et échéance de retrait identifiées.
**Limites :** le chiffrement, le hachage standard et une partie du traitement média/HTML
utilisent déjà des bibliothèques natives ; leur réécriture n'est pas un gain présumé.

### R05 — Porter l'état et les règles métier sans déplacer les effets

1. Choisir une machine d'état bornée après inventaire, par exemple une règle de transition
   ou de reprise ; utiliser les constantes et tests réels, pas uniquement la documentation.
2. Définir des valeurs natives : état lu, commande, révision, autorité et décision produite.
   Garder les appels réseau et les écritures PostgreSQL dans leur propriétaire actuel.
3. Porter les règles ; vérifier transition interdite, terminalité et données historiques.
4. Persister la décision seulement après une revalidation atomique dans la transaction.
   Le compilateur Rust ne garantit ni fraîcheur du lease ni absence d'écrivain concurrent.
5. Comparer les décisions Python/Rust sur des snapshots synthétiques sans appliquer deux
   fois les effets. Couvrir concurrence réelle par des transactions DB indépendantes.

**Sortie :** décisions équivalentes, écriture périmée refusée, aucun second propriétaire du
workflow. **Retour :** décision Python sur le même état durable, sans modification du schéma.

### R06 — Qualifier le pont async et le multithread avant tout worker

1. Comparer l'exécution CPU déportée depuis Python et un pont asyncio/Tokio maintenu.
   Choisir sur un prototype isolé ; ne pas imposer Tokio aux règles synchrones.
2. Définir propriétaire et durée de vie des runtimes, threads, travaux, buffers et clients.
   Borner concurrence, files et volume d'octets, avec ralentissement des producteurs.
3. Définir la propagation explicite des identités et échéances ; vérifier `ContextVar`,
   boucle d'origine et absence de session SQLAlchemy dans une branche native concurrente.
4. Exercer annulation avant départ, pendant calcul, I/O et callback Python, puis shutdown
   et réouverture. Un thread de calcul n'est pas arrêté de force par l'annulation de son attente.
5. Injecter erreur Python, erreur Rust, panic contrôlable et arrêt brutal dans un processus
   de test isolé. Conserver la cause initiale si le nettoyage échoue aussi ; aucun cleanup
   en mémoire ne constitue une preuve de reprise après crash.

**Sortie :** heartbeat Python réactif sous charge, ressources libérées après drainage,
arrêt borné et absence de croissance non bornée sur endurance. Mesurer threads et RSS.
**Arrêt :** aucune extraction de worker si annulation, autorité ou cycle de vie sont ambigus.

### R07 — Migrer un premier worker durable borné

1. Auditer comme candidat le suivi des générations de `app.multimedia` : admission,
   autorisation différée, polling fournisseur, checkpoint et livraison sont liés. Confirmer
   la frontière avant choix ; une petite taille de fichier ne prouve pas l'isolement.
2. Séparer décision native et effets hôtes via un protocole typé de commandes/résultats.
   Les fonctions Python propriétaires des permissions, fichiers et appels LLM restent utilisées.
3. Désigner un seul exécuteur actif pour chaque opération et un seul propriétaire des
   transactions. Ne pas traiter un appel PyO3 et deux connexions DB comme une transaction unique.
4. Tester doublon, deux workers, réponse inversée/tardive, lease expiré, arrêt après effet
   avant reçu, callback répété, révocation et reprise. Une issue inconnue non idempotente
   reste bloquée jusqu'à réconciliation ; aucune promesse d'effet exactement une fois.
5. Basculer un groupe défini d'opérations en développement. Le choix d'implémentation est
   figé pour leur durée ; le retour ne lance pas un second worker sur un run actif.

**Sortie :** parcours complet avec résultats et reçus durables, pannes injectées et mesure
comparative. **Retour :** drainer ou réconcilier les runs selon leur version, puis nouvelles
admissions Python. Conserver les formats et lecteurs nécessaires aux opérations en cours.

### R08 — Démontrer un harnais Rust en conservant Pydantic AI

1. Utiliser le contrat `AgentDriver` existant pour un candidat distinct, expérimental et
   explicitement sélectionné. Garder l'identité et les checkpoints du driver interne actuel.
2. Première expérience : un run Rust appelle un run complet Pydantic AI hébergé en Python.
   Vérifier événements, annulation et ressources ; comptabiliser cette étape comme un pont,
   pas comme une boucle d'agent migrée ou un gain de performance acquis.
3. Deuxième expérience, seulement si utile : une boucle Rust demande des inférences
   élémentaires à un adaptateur Python qui conserve Pydantic AI pour les messages, profils
   et protocoles. Désigner une seule boucle propriétaire des appels d'outils et des retries.
4. Exécuter texte -> outil de lecture -> suite -> résultat unique, puis erreur d'outil,
   JSON invalide, réponse incomplète, interruption, reprise et autorisation différée.
5. Conserver les façades `app.agent`, `app.llm`, `app.services` et le journal des effets.
   Chaque appel physique reste comptabilisé ; aucune route fournisseur directe de contournement.
6. Réutiliser le testkit de driver. Qualifier d'abord la compatibilité déterministe puis
   un parcours assemblé avec de vrais services et, dans une campagne distincte, fournisseurs.

**Sortie :** faisabilité mesurée de B et liste précise de ce qui reste fourni par Python.
Une expérience texte simple ne qualifie ni les médias, ni la voix, ni les anciens checkpoints.
**Retour :** nouvelles opérations sur le driver Python ; opérations existantes attachées à
leur moteur, version et autorité, sans conversion implicite d'un checkpoint actif.

### R09 — Étendre par groupes de consommateurs

Le registre R00 fixe l'ordre réel après chaque extraction. Ce tableau est une proposition
de vagues ; il couvre aussi les modules qui peuvent rester Python à la destination A/B.

| Vague candidate | Surfaces à inventorier et traiter séparément |
|---|---|
| Infrastructure autonome | Utilitaires purs de `core`, budgets, erreurs et contrats ; adaptateurs Python conservés. |
| Ressources et référentiels | `incident`, `share`, `document`, `dataset`, `memory`, `contact`, `topic`, `storage`, `file_share` ; droits et formats de chaque propriétaire. |
| Outils et intégrations techniques | `tools`, `connection`, `mcp`, `console`, `code`, `browser`, `skill`, `documentation`, `bridge.samba`, `bridge.code_server`, `bridge.harness` ; exécution et autorisations restent dans leurs domaines. |
| Médias et fournisseurs | `multimedia`, `image`, `audio`, `llm` et toutes les entrées de `LLM_PROVIDER_MODULES`, avec profil, auth, transport et comptabilité qualifiés par capacité. |
| Agent et travaux | `agent`, `work`, `goal`, `harness`, `harnesses`, `dream`, `process`, puis les bridges de harnais Hermes/Claude/Codex/DeepSeek et `bridge.n8n`. |
| Conversations et bridges | `messenger`, `conversation`, `chat`, `voice`, Mail/Calendar, Matrix/OneBot/Nextcloud/Telegram/WhatsApp ; journal canonique, médias et curseurs conservés. |
| Composition et administration | `user`, `team`, `authorize`, `params`, `dbadmin`, API/websocket/runtime, `dashboard`, `lab`, `onboarding`, `main.py`, déclarations et surfaces historiques comme `webhook`. |

Pour chaque module : sélectionner une responsabilité, recenser entrants/sortants,
relever la transaction, reprendre les contrats/tests, migrer ses dépendances admissibles,
exercer un parcours complet, mesurer puis retirer l'adaptateur devenu inutile. Un module
peut traverser plusieurs vagues. Les cycles se résolvent par ports ou extraction d'un
ensemble cohérent ; ne pas augmenter les baselines pour forcer la progression.

**Sortie par module :** état `Python`, `mixte`, `Rust avec adaptateur` ou `Rust autonome`,
preuves et dépendances restantes. Aucun pourcentage fondé seulement sur les lignes portées.

### R10 — Remplacer Pydantic AI seulement après une décision séparée

1. Refaire l'inventaire R01 ; vérifier l'ensemble des consommateurs, pas seulement le
   driver expérimental. Évaluer conserver Python, adopter une bibliothèque Rust maintenue
   ou posséder les composants nécessaires ; comparer contrats et coût de suivi upstream.
2. Définir la matrice des capacités réellement prises en charge. Un retrait de capacité
   ou de provider est une évolution produit explicite, jamais une réussite de migration.
3. Remplacer un élément à la fois : représentation portable et historique, validation
   structurée, outils/différés, boucle d'agent, puis adaptation des protocoles/providers.
   Conserver le SDK en Python pour les éléments non encore qualifiés ; ajuster cet ordre
   aux dépendances démontrées, sans double boucle ni doubles retries.
4. Exécuter la matrice de conformité ci-dessous sur chaque capacité, puis sur les parcours
   Work, Goal, texte, voix par tours, Process et Lab qui la consomment.
5. Qualifier l'ancien historique et les checkpoints dans les deux sens si un retour est
   annoncé possible. Garder les versions opaques et leurs lecteurs ; bloquer explicitement
   une reprise incompatible. Ne pas réinterpréter un checkpoint comme une nouvelle mission.
6. Comparer qualité, effets réels, coûts/appels, latences et stabilité. Les essais simulés
   couvrent les branches ; les essais réels qualifient les providers et la qualité sémantique.
7. Retirer `pydantic-ai` du manifest/verrou uniquement après disparition des imports,
   réexports, callbacks et formats encore dépendants, avec recette de l'image finale.

**Sortie :** chaque ligne de la matrice est démontrée ou la dépendance reste maintenue.
Une ADR acceptée doit précéder le changement structurel ; le présent plan n'en tient pas lieu.

### R11 — Porter la persistance et le socle applicatif restant

1. Choisir une stratégie DB qualifiée : accès natifs par domaines, transactions, niveaux
   d'isolation, contraintes, JSONB, vecteurs, notifications, pools et annulation des requêtes.
2. Maintenir d'abord DbAdmin comme unique autorité du schéma public. Si les modèles Python
   sont retirés, concevoir leur source déclarative de remplacement avec `database` et
   `core-dbadmin` ; aucune seconde autorité ni migration SQL manuelle parallèle.
3. Qualifier convergence sur base vide et synthétique existante, datasets, reconcilers,
   grants, historisation, reprise et échecs d'update/install. Ne supprimer les descriptions
   Python qu'après prise en charge de tous leurs objets et données.
4. Porter authentification/RBAC, paramètres, i18n, HTTP, Socket.IO/WebSocket et MCP en
   conservant leurs protocoles : un WebSocket générique ne remplace pas Socket.IO.
5. Rebrancher bootstrap, superviseur, readiness, arrêt et commandes d'exploitation.
   Vérifier les preuves locales d'échec, le rollback et les erreurs de diagnostic elles-mêmes.

**Sortie :** installation et mise à jour réelles sur environnement isolé, mêmes données et
droits, transports compatibles avec le frontend existant. **Retour :** compatibilité de
schéma démontrée ; une ancienne image ne suffit pas à annuler des transformations de données.

### R12 — Retirer Python si la destination C reste justifiée

1. Vérifier que le registre couvre tous les modules actifs, imports différés, scripts,
   outils CLI, contributions d'installation, plugins/skills et formats historiques.
2. Construire une image candidate sans Python. Exercer démarrage, update, index documentaire,
   administration et tous les groupes de consommateurs concernés, avec pannes et reprise.
3. Vérifier les intégrations externes qui peuvent conserver leur runtime propre : les
   inventorier séparément du backend, sans prétendre réécrire Hermes ou n8n dans ce chantier.
4. Faire une qualification combinée des changements cumulés et une répétition du retour
   arrière sur données synthétiques. Les seuls tests ciblés de chaque lot ne suffisent pas.
5. Retirer adaptateurs, descriptions et dépendances Python devenus inutiles, puis actualiser
   ADR, documentation FR/EN, cartes, installation et exploitation.

**Sortie :** backend fonctionnel sans CPython, sans lecteur historique nécessaire manquant,
avec preuve de compatibilité, exploitation et mesure globale. Si cette preuve manque,
conserver A/B et documenter les dépendances restantes.

## Alternative à Pydantic AI : étude du 27 octobre 2026

### Conclusion et niveau de preuve

**Rig reste un candidat à expérimenter ; un remplacement direct de Pydantic AI ne conserve
pas les garanties actuelles.** Neuf sondes exécutables ont confirmé des écarts de validation,
de retry et de reprise décrits ci-dessous. Les fonctions classiques
existent : modèles multiples, outils, historique, streaming, sorties typées et hooks.
L'intérêt supplémentaire est une machine d'exécution sérialisable que l'hôte peut piloter
par étapes. Cela rend le remplacement envisageable sans réécrire tout un SDK.
Voir l'[architecture Rig](https://rig.rs/docs/architecture) et ses
[runs persistables](https://rig.rs/docs/concepts/runs).

La recommandation est de **conserver Pydantic AI comme référence et de ne qualifier Rig
qu'avec une exigence explicite de non-régression**. Sa sélection comme candidat à une
expérience est une appréciation d'adéquation architecturale parmi
les solutions examinées, pas un classement exhaustif des frameworks Rust. Une amélioration
de qualité des réponses, de coût, de vitesse ou de fiabilité doit encore être mesurée.
Le langage ne rend pas le modèle plus compétent : changer le contexte, les schémas ou les
retries peut même dégrader ses résultats avec le même modèle et le même prompt apparent.

Références de version : le checkout verrouille `pydantic-ai` et `pydantic-ai-slim` en
**2.61.0** dans [uv.lock](../../back/uv.lock). La page des
[publications Rig](https://github.com/0xPlaygrounds/rig/releases) présente **0.45.0** comme
dernière version publiée hors préversion, et **0.46.0-rc.1** comme préversion.
L'[API publiée](https://docs.rs/rig/latest/rig/) confirme la façade 0.45.0. Les sondes utilisent
les crates publiées `rig-agent` et `rig-core` **0.45.0**, compilées avec Rust **1.97.1** ;
les fichiers critiques examinés correspondent à la révision
[`98ed06d7f1c911e6e4c7fdb5d690093bc964c514`](https://github.com/0xPlaygrounds/rig/tree/98ed06d7f1c911e6e4c7fdb5d690093bc964c514).
Les guides web évoluent indépendamment
et contiennent encore des exemples 0.44.0 : relever les signatures, features, dépendances
et formats sur la version figée avant tout prototype, sans copier les exemples tels quels.

### Ce que Galaris devrait effectivement remplacer

La dépendance actuelle comprend plusieurs couches, avec des difficultés différentes.
Les surfaces ci-dessous sont constatées dans le code ; cet échantillonnage ne clôt pas
l'inventaire exhaustif de R01.

| Couche | Usage actuel et source | Travail de remplacement |
|---|---|---|
| Boucle d'agent | `PydanticAgent`, hooks, `ToolSearch`, `ProcessHistory`, token d'annulation dans [runtime.py](../../back/app/harness/runtime.py). | Piloter modèles/outils, conserver gardes, budgets, compaction, interruption et sortie unique. Difficulté élevée, mais frontière `AgentDriver` déjà présente. |
| Validation et inférence structurée | `PromptedOutput`, `ModelRetry`, validateurs et contexte durable dans [structured_service.py](../../back/app/llm/structured_service.py) et [output_registry.py](../../back/app/llm/output_registry.py). | Reproduire modes tool/prompted, validation métier et feedback borné. Désérialiser un JSON dans une struct ne suffit pas. |
| Protocoles et profils fournisseurs | Construction Chat/Responses, profils et paramètres dans [pydantic_ai_utils.py](../../back/app/llm/pydantic_ai_utils.py), [protocol_inference.py](../../back/app/llm/protocol_inference.py), [provider_facade.py](../../back/app/llm/provider_facade.py) et les bridges. | Qualifier les requêtes réellement envoyées, authentification, raisonnement, refus, sorties incomplètes, coûts et annulation, pour chaque capacité et route. Risque transversal très élevé. |
| Historique et reprise | Messages SDK, `DeferredToolResults`, identités et versions 1 à 5 dans [checkpoint.py](../../back/app/harness/checkpoint.py). | Conserver l'existant, les parties opaques et les arguments approuvés ; rattacher les reçus au bon tour. Conversion à perte interdite. |
| Compétences et découverte | Capabilities chargées à la demande ou eager dans [skills.py](../../back/app/harness/skills.py), outils MCP filtrés dans le runtime. | Préserver instructions, catalogue autorisé, chargement et révocation. Une liste dynamique d'outils ne démontre pas cette sémantique. |

En revanche, Galaris possède déjà les contrats de driver, les droits, les travaux, les leases,
les décisions de routage et les journaux durables. Ces responsabilités restent dans leurs
domaines ; les fonctionnalités « multi-agent », « mémoire » ou « workflows » d'un framework
ne justifient pas de remplacer `app.work`, `app.memory` ou `app.process`.

Deux dépendances restent séparées : Pydantic validation des API/modèles n'est pas Pydantic AI ;
Monty n'est pas la boucle d'agent. Le [projet Monty](https://github.com/pydantic/monty) est
déjà écrit en Rust et sa [documentation Rust](https://pydantic.dev/docs/monty/quickstart/rust/)
décrit interpréteur et pool de workers. Le checkout l'utilise notamment pour
les computations Process. Étudier la conservation de ce moteur et le remplacement de son
binding hôte avant d'envisager un autre sandbox ; son intégration et ses limites doivent
être qualifiées séparément. Ne pas assimiler exécution de code Python dans ce sandbox et
dépendance du backend à CPython.

### Fournisseurs : partage réel entre Galaris et le SDK

La compatibilité fournisseur n'appartient pas entièrement à Pydantic AI. Le trajet actuel
compose construction SDK et adaptations Galaris :

```text
Agent / appel structuré
  -> modèle Pydantic AI : historique, schéma, construction et décodage
  -> transport interne Galaris
  -> gateway : droits, capacité, politique de paramètres, admission et comptabilité
  -> transport du bridge : authentification et protocole de l'endpoint
  -> fournisseur
```

| Responsabilité constatée | Propriétaire actuel | Conséquence pour Rust |
|---|---|---|
| Choix des paramètres, alias des plafonds, effort et protections des champs fonctionnels | [request_parameters.py](../../back/app/llm/request_parameters.py), appliqué par [proxy_service.py](../../back/app/llm/proxy_service.py). | Réutiliser ces règles et leur corpus ; ne pas les remplacer par les réglages par défaut de Rig. |
| Capacités sur lesquelles ces politiques sont fondées | Bridges, par exemple [OpenAI](../../back/bridge/openai/parameters.py) et [DeepSeek](../../back/bridge/deepseek/parameters.py), qui interrogent les profils Pydantic AI. | Le code d'adaptation est Galaris, mais sa source de capacités reste partiellement SDK. Ne pas supprimer ces imports sans une source qualifiée équivalente. |
| Négociation après rejet explicite d'un paramètre facultatif | `_send_best_effort` dans le proxy ; conservation des budgets/outils/schémas, retrait borné, aucun retry sur flux partiellement reçu. | Conserver la négociation existante ; ne pas ajouter une autre couche de retry payant. |
| Authentification, renouvellement et adaptation d'endpoint | Contrats de `provider_facade.py`, bridges et [transport Codex](../../back/bridge/openai/codex.py). | Garder leur propriétaire, avec le même endpoint et les mêmes droits pendant la comparaison. |
| Complétion des arguments fragmentés Responses | [responses_stream.py](../../back/app/llm/responses_stream.py), appelé par le proxy avant lecture SDK. | Réutiliser cette garantie ; un candidat doit refuser un suffixe terminal contradictoire avant effet. |
| Mappage des messages, schémas, parties natives et lecture des réponses | Modèles Pydantic AI reliés par [pydantic_ai_utils.py](../../back/app/llm/pydantic_ai_utils.py) et `protocol_inference.py`. | C'est cette couche SDK qu'un remplacement doit reproduire, même si le gateway reste inchangé. |

L'ADR 0095 ne transfère donc pas toute la compatibilité au SDK. Elle retire la copie locale
du constructeur/décodeur, tout en conservant le gateway et les bridges. Le test actuel
`test_sdk_inference_composes_with_provider_contract` vérifie justement cette composition.
Un essai Rig doit l'emprunter : remplacer uniquement le client et comparer son comportement
après les mêmes adaptations Galaris, avant d'élargir la migration.

### Options réellement différentes

| Option | Ce qu'elle apporte | Coût ou limite pour Galaris | Position proposée |
|---|---|---|---|
| Rust + Pydantic AI conservé | Migration des règles/runtime sans abandonner les adaptateurs et formats SDK actuels. | Deux runtimes et leur pont ; Python reste nécessaire. | Référence de comparaison ; destination A/B pleinement valable. |
| Rig + adaptateur Galaris | SDK fournisseurs et composants agentiques réutilisables, avec possibilité de piloter l'état par étapes. | Adaptation des contrats durables, profils et historique ; suivi des évolutions de dépendance. | Premier candidat sondé ; à comparer aux autres frameworks ci-dessous. |
| `rust-genai` + boucle Galaris | Client Rust multi-fournisseur, protocoles natifs, outils et streaming. | La bibliothèque se présente comme client ; la boucle, la reprise, les approbations et leurs politiques resteraient à posséder. | Candidat de comparaison si la couche fournisseurs de Rig échoue sur une route importante. |
| Distri | Framework Rust avec agents, skills, outils MCP et orchestration. | Recouvrement plus large avec Galaris ; extraire une simple couche SDK demande une étude spécifique. | Veille, sans l'adopter comme nouveau socle d'orchestration. |
| SDK propres à chaque fournisseur ou HTTP direct | Maîtrise du protocole et des fonctionnalités spécifiques. | Maintenir encodeurs, streaming, profils et compatibilités par fournisseur recrée le coût que l'ADR 0095 cherchait à retirer. | Adaptateur ciblé si nécessaire ; pas de SDK multi-fournisseur maison par défaut. |

Sources primaires pour les deux autres bibliothèques examinées :
[rust-genai](https://github.com/jeremychone/rust-genai) documente son rôle de client et
les réglages d'endpoint/authentification ; [Distri](https://github.com/distrihub/distri)
décrit sa propre orchestration et distingue les licences des composants communs et serveur.
Cette comparaison porte sur l'intégration au dépôt, pas sur leur valeur pour une application neuve.

### Autres frameworks Rust : élargissement de la sélection

La première étude était trop centrée sur Rig. Il existe d'autres frameworks agentiques
Rust, distincts des simples clients de modèles. La revue documentaire du 27 octobre élargit
la sélection ; seuls les neuf comportements Rig décrits plus bas ont été testés localement.
Les fonctionnalités des autres projets sont ici déclarées par leurs sources primaires,
sans preuve d'équivalence, de meilleure qualité ou de maturité suffisante pour Galaris.

| Framework | Périmètre documenté | Intérêt et vérification prioritaire pour Galaris |
|---|---|---|
| [ADK-Rust](https://github.com/zavora-ai/adk-rust/blob/v2.3.0/README.md) | Agents, outils, modèles multiples, sessions, callbacks, graphes avec checkpoints/approbations et voix temps réel. | Candidat à examiner pour la couverture des contrats et la reprise. Vérifier les capacités de la version publiée, l'exécution des validateurs et le feedback des erreurs, sans remplacer les domaines Work/Process de Galaris. |
| [AutoAgents](https://github.com/liquidos-ai/AutoAgents) | Exécuteurs Basic/ReAct, outils et sorties structurées, streaming, mémoire, hooks, orchestration par acteurs et outils WASM ; bindings Python. | Candidat pour une boucle agentique native et une transition Python/Rust. Vérifier validation locale, correction après erreur, états durables, annulation et coût ; les capacités diffèrent selon le fournisseur. |
| [Swiftide](https://github.com/bosun-ai/swiftide/blob/master/README.md) | Harnais agentique, historique, hooks, MCP, approbation humaine, suspension/reprise, graphes typés et pipelines RAG. | Candidat pour des composants adaptables à un hôte Galaris. Vérifier le contrat exact de validation/reprise et la frontière du contexte/exécuteur d'outils. Le projet annonce explicitement des API encore pré-1.0. |
| [Distri](https://github.com/distrihub/distri) | Framework agents/skills/outils/MCP avec son serveur et son orchestration. | Garder dans l'inventaire ; examiner l'extraction des composants sans créer un second propriétaire des travaux, des droits ou des sessions. |
| [LangChain Rust](https://github.com/Abraxas-365/langchain-rust) | Implémentation Rust de l'approche LangChain. | Alternative existante, sans priorité proposée compte tenu du retour utilisateur sur la migration passée. Ce retour Python ne démontre pas à lui seul la qualité de cette implémentation Rust. |

Les API publiées consultées affichent [ADK-Rust 2.3.0](https://docs.rs/adk-rust/2.3.0/adk_rust/),
[AutoAgents 0.4.0](https://docs.rs/autoagents/0.4.0/autoagents/) et
[Swiftide 0.33.0](https://docs.rs/swiftide/0.33.0/swiftide/). Le dépôt courant d'ADK-Rust
annonce déjà une 3.0 candidate non publiée : ne pas attribuer ses nouvelles garanties à la
2.3.0 sans vérification. Un numéro majeur, un nombre de téléchargements ou l'appellation
« production-ready » ne suffit pas à classer la maturité ou la qualité.

[Kalosm](https://github.com/floneum/kalosm) reste une piste distincte pour les modèles locaux,
les médias et la génération contrainte ; son périmètre documenté ne constitue pas une
preuve de remplacement de l'orchestration actuelle. `rust-genai` reste un client à combiner
avec une boucle possédée par Galaris, et non un framework agentique équivalent.

**Sélection proposée, sans vainqueur : Rig, ADK-Rust, AutoAgents et Swiftide.** Examiner
d'abord ADK-Rust sur la validation, le feedback d'erreur et la reprise, puis les contrats
d'AutoAgents et Swiftide, chaque fois sur une version publiée figée. Cette priorité est
un ordre d'investigation, pas un classement de maturité ou de qualité. Ensuite,
adapter les mêmes sondes de validation, feedback, effets et reprise. Comparer l'effort
d'intégration avant de retenir les candidats d'une campagne LLM réelle. Ne pas intégrer
quatre moteurs au produit et ne pas déduire qu'un framework plus large produit de meilleures
réponses. La référence reste Pydantic AI ; l'exigence de non-régression s'applique à tous.

### Rig face aux garanties utiles de Pydantic AI

« Documenté » signifie que l'amorce existe chez Rig, **aucune ligne n'est encore qualifiée
dans Galaris**. L'absence de preuve n'affirme pas qu'une fonctionnalité est impossible.

| Garantie | Point d'appui Rig documenté | Écart ou preuve Galaris nécessaire |
|---|---|---|
| Appel multi-fournisseur | Clients, modèles et transports remplaçables. | Même route, modèle/effort et restrictions ; pas seulement une réponse texte. Ne pas supposer que tous les endpoints compatibles OpenAI ont le même profil. |
| Résultat structuré | `Extractor` et `prompt_typed`, schémas et désérialisation. | Règles Pydantic et validateurs métier, différence absent/null, unions, champs supplémentaires, formats et modes sans outils. |
| Streaming | Événements texte, raisonnement, arguments, résultats d'outils et appels de modèle. | Projection `AgentEvent`, clôture normale, erreur après fragments, contenu provisoire rejeté et absence d'effet sur arguments partiels. |
| Outils et approbation | Hooks avant dispatch ; `AgentRun` peut conserver les appels en attente. | Autorisation durable Galaris, revalidation après accord, arguments inchangés et révocation. L'exemple d'accord en mémoire n'est pas suffisant. |
| Reprise | État sérialisable pilotable par étapes. | Journal avant effet et reçu après effet, leases, crash aux frontières et issue inconnue. Un snapshot ne prouve pas la non-répétition d'un effet. |
| Retry et erreurs | Hooks de retour au modèle, erreurs typées, retries d'extraction. | Budgets séparés outils/sortie, restitution des erreurs et attribution de tous les appels. Le guide des hooks demande un compteur propre pour les retries de réponse. |
| Compétences et grand catalogue | Outils dynamiques et modification de requête par hooks ; intégration MCP. | Reproduire chargement différé/eager et recherche autorisée, sans injecter tous les schémas à chaque tour. Pas d'équivalence établie avec les capabilities actuelles. |
| Historique et médias | Messages, historique et capacités média selon les fournisseurs. | Signatures de raisonnement, blocs opaques, compaction native, pièces jointes seules, références URI et voix interrompue. TTS/STT n'est pas une preuve de parité de la voix temps réel. |
| Tests et supervision | Modèles scriptés, erreurs/fragments simulés, inspection des requêtes ; spans via `tracing`. | Réemployer corpus synthétiques et garanties existantes, corrélation entre runtimes et comptabilité persistée. Une trace ne remplace pas `LLMCall`. |

Sources des capacités : [clients](https://rig.rs/docs/concepts/provider_clients),
[sorties structurées](https://rig.rs/docs/concepts/extractors),
[streaming](https://rig.rs/docs/concepts/streaming), [hooks](https://rig.rs/docs/concepts/hooks),
[MCP](https://rig.rs/docs/integrations/model_context_protocol),
[tests](https://rig.rs/docs/concepts/testing), [médias](https://rig.rs/docs/concepts/media_generation)
et [télémétrie](https://rig.rs/docs/concepts/observability).
Pour la référence Python, voir les [validateurs de sortie](https://github.com/pydantic/pydantic-ai/blob/main/docs/output.md)
et les [budgets de retry](https://github.com/pydantic/pydantic-ai/blob/main/docs/retries.md) ;
les comportements du checkout et de sa version verrouillée restent à relever par les tests.

### Maturité de Rig : constats sur le code et neuf sondes exécutées

La maturité ne se déduit ni du nombre de fournisseurs ni du langage. Le retour utilisateur
sur de meilleurs résultats après LangChain → Pydantic AI fixe une exigence de conservation
de la réussite métier ; il ne constitue pas une mesure comparative avec Rig.

**Indices positifs :** les sources de la révision examinée contiennent des tests de
streaming, de protocoles fournisseurs enregistrés, d'annulation, d'identifiants réutilisés
et de reprise. Les checks GitHub de cette révision indiquent notamment des succès pour les
tests, doctests, conformance et dépendances minimales ; cela atteste ces exécutions upstream,
pas leur adéquation à Galaris. Voir la [CI de la révision](https://github.com/0xPlaygrounds/rig/actions?query=98ed06d)
et sa [définition](https://github.com/0xPlaygrounds/rig/blob/98ed06d/.github/workflows/ci.yaml).

**Stabilité à qualifier :** le [changelog figé](https://github.com/0xPlaygrounds/rig/blob/98ed06d/CHANGELOG.md)
décrit des changements incompatibles des messages, hooks et reprises en 0.43, 0.44 et 0.45,
ainsi qu'une correction de la reprise des étapes en vol dans la dernière version. C'est
une activité de maintenance réelle, avec un coût d'adaptation encore élevé. Un correctif
récent n'est pas une preuve de défaut toujours présent. Le guide web de reprise annonce
encore `RUN_FORMAT=2`, alors que le code testé lit/écrit **5** : la source figée est impérative.

Neuf sondes entièrement synthétiques ont été exécutées contre les crates publiées, sans
réseau à l'exécution finale, sans clés et sans modèle réel. **9/9 réussissent leurs assertions ;
plusieurs assertions démontrent un écart, ce résultat n'est pas un certificat de conformité.**
Le code, le verrou et le résultat local sont conservés sous
`artifacts/rust-migration/2026-10-27/`, hors fichiers versionnés.

| Sonde | Résultat observé | Interprétation pour Galaris |
|---|---|---|
| Schéma avec `minLength=3`, outil `submit` renvoyant `"x"` | L'Extractor accepte `"x"` avec le type `String`, bien que le schéma expose la contrainte. | Schéma annoncé et désérialisation ne valent pas validation locale complète. Une désérialisation personnalisée peut refuser la valeur, mais doit être implémentée et qualifiée. |
| Réponse de mauvais type, puis réponse valide | Le retry typé renvoie le même historique, sans feedback de validation ajouté. | Écart avec la correction guidée actuelle ; la réussite avec réponse scriptée valide ne prouve aucune capacité de réparation du modèle. |
| Outil compteur, réponse finale invalide, retry puis réponse valide | Le compteur passe à **2** : le run recommence et exécute l'outil deux fois. Les messages et `completion_calls` retournés décrivent seulement la tentative acceptée ; le code conserve toutefois l'usage agrégé des tentatives. | Ne pas employer ces retries tels quels avec des effets ; garder aussi les appels et traces des tentatives rejetées dans le journal Galaris. |
| Appel modèle en attente sauvegardé puis restauré | `CallModel` est réémis avec le même numéro de tour. | L'hôte doit rattacher l'inférence durable et contrôler les réponses tardives, le budget et les coûts. |
| Snapshot outil avant effet, crash après effet sans acquittement | Le même appel est réémis ; un hôte naïf fait passer le compteur d'effets à **2**. | La sûreté dépend du journal externe et de la réconciliation. Ce n'est pas un bug propre à Rig : un snapshot seul ne résout pas cette fenêtre. |
| Appel acquitté, puis sauvegarde et restauration | Le run demande le modèle suivant, sans réémettre cet outil. | Protection utile après acquittement sauvegardé ; ne couvre pas le crash précédent. |
| Réponse d'un ancien tour avec identifiant fournisseur réutilisé | Réponse ancienne refusée ; réponse du tour courant acceptée. | Protection présente contre ce mélange de tours, à préserver dans l'adaptateur. |
| Réponse provenant d'un autre run avec mêmes tour, position et identifiant fournisseur | Acceptée si l'hôte la donne au mauvais run. | La corrélation Rig est locale au run ; l'hôte doit imposer identité d'opération, autorité et isolation des files. Ce n'est pas une frontière d'autorisation. |
| Chargement du format précédent | Refus explicite. | Bonne détection ; drainage, lecteur ancien ou migration nécessaires lors d'un changement de format. |

Sources vérifiées : [sorties typées](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-agent/src/agent/typed.rs),
[Extractor](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-agent/src/extractor.rs),
[contrôle partiel du schéma](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-core/src/structured_output.rs),
[état et réémission](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-agent/src/run/mod.rs)
et [tests de reprise upstream](https://github.com/0xPlaygrounds/rig/blob/98ed06d/crates/rig-agent/src/run/tests.rs).
Ces différences sont des politiques et responsabilités d'intégration ; elles ne permettent
pas de déclarer Rig inutilisable. Elles interdisent de le présenter comme un remplacement
équivalent sans travail supplémentaire. Aucun résultat comparatif de qualité LLM n'est acquis.

### Architecture candidate : réutiliser Rig et garder les effets dans leurs domaines

```text
app.agent : contrat AgentDriver et sélection d'un seul moteur
    |
adaptateur du harnais Rust : événements, contexte, arrêt et checkpoint versionné
    |
état agentique Rig piloté par un hôte Galaris
    |-- demande de modèle -> app.llm -> adaptateur fournisseur -> transport autorisé
    |-- demande d'outil  -> app.services -> droits, autorisation, effet et reçu
    `-- état à sauver   -> propriétaire durable actuel -> PostgreSQL
```

Ce dessin est une proposition, pas un nouveau contrat public accepté. Les flèches traversent
PyO3 pour les domaines encore Python ; elles deviennent natives au fil de leur migration.
Le même principe peut être éprouvé dans un worker isolé si la durée de vie du pont devient
le problème dominant, mais cela ajoute protocole et déploiement : aucune nouvelle séparation
en service n'est requise à ce stade.

1. **Une seule boucle.** Choisir soit `AgentRunner` de Rig entouré de hooks, soit l'état
   `AgentRun` piloté par l'hôte. Pour Galaris, étudier d'abord le pilotage par étapes qui
   expose les points de persistance. Ne pas faire tourner simultanément cette boucle et
   celle de Pydantic AI ; R08 peut utiliser le SDK Python pour une inférence élémentaire.
2. **Un seul chemin d'inférence.** Le candidat passe par `app.llm`, avec autorité, échéance,
   admission, corrélation et coût par appel physique. Étudier le transport injectable Rig
   dans cette frontière. Appeler aujourd'hui une route Galaris qui utilise encore
   `protocol_inference.py` démontre l'intégration, pas la suppression de Pydantic AI.
   Un client Rig qui appelle directement Internet contournerait ces garanties.
3. **Des outils soumis au domaine.** Les appels natifs et MCP restent filtrés et exécutés
   par leurs façades ; l'intégration MCP de Rig est un moyen de transport éventuel.
   Elle ne doit pas devenir un deuxième catalogue de droits ni réexécuter les appels
   persistés automatiquement. Les lectures sûres peuvent être concurrentes ; les mutations
   exclusives conservent leur barrière. L'hôte contrôle la planification du lot.
4. **Un contexte explicite.** Autorité de run, agent, demandeur, échéance et jeton d'arrêt
   traversent la frontière comme données typées. Conserver l'injection de dépendances
   nécessaires sans envoyer de session SQLAlchemy ou de secret dans l'état sérialisé.
5. **Des données portables sans perdre le contenu natif.** Définir une enveloppe versionnée
   pour ordre des messages, appels/résultats, références média et blocs fournisseur opaques.
   Ne pas imposer le plus petit format commun texte/rôle. Les lecteurs historiques restent
   disponibles tant qu'un run ou une conversation en dépend.

Rig ne doit pas forcer le stockage Galaris à épouser ses structs internes. Son guide de reprise
demande de reprendre un état avec la même version Rig ; prévoir version de moteur et lecteur
compatibles, drainage ou migration explicitement qualifiée. Une mise à jour Cargo peut donc
avoir un coût opérationnel même si le code appelant compile.

Le [guide d'erreurs Rig](https://rig.rs/docs/concepts/error_handling) distingue les retries
de requête et les corrections de contenu ; il précise qu'un retry du prompt complet
redémarre le run, y compris ses outils. Cet exemple générique ne convient pas aux effets
durables Galaris. Réessayer seulement l'étape admissible sous l'autorité de son propriétaire,
avec les reçus acquis conservés et chaque appel physique compté. Désactiver ou intégrer
les retries implicites de chaque couche pour éviter multiplication des appels et des coûts.

### Les trois difficultés à résoudre avant de parler d'équivalence

**Validation :** `serde` lit/écrit des valeurs ; `schemars` décrit un schéma. Cela ne remplace
pas automatiquement les coercitions, contraintes, validateurs avec contexte et règles métier
Python. Les schémas d'outils MCP sont aussi dynamiques, ils ne deviennent pas tous des structs
compilées. Évaluer un validateur tel que [jsonschema](https://docs.rs/jsonschema/latest/jsonschema/)
pour ces schémas, avec draft, formats, nombres et résolution de références explicités ;
conserver des validateurs métier séparés et un feedback au modèle sous budget. La crate
documente des différences de conformité selon les drafts et des formats à activer :
l'étiquette « JSON Schema » ne garantit pas la parité avec le contrat courant.

**Providers :** conserver le partage de responsabilités décrit plus haut ; ne pas transformer
tous les appels en Chat compatible OpenAI pour faciliter
la migration. Raisonner par route et capacité : Chat, Responses, routage, authentification
avec renouvellement, raisonnement opaque, outils, cache, comptage et refus/incomplet.
L'ADR 0095 confie construction et décodage au SDK, en complément des adaptations Galaris.
Si Rig impose de recopier des
tables locales par famille/version de modèle pour retrouver les garanties, le coût évité
revient dans Galaris : contribuer upstream ou conserver Python est préférable à une parité
apparente. Les capacités officiellement documentées ne qualifient pas nos bridges spécifiques.

**Reprise :** conserver un checkpoint n'est pas savoir si un effet a eu lieu. Pour une écriture,
le moteur sauvegarde l'intention avant départ, puis le reçu après effet. Un crash entre les
deux exige la réconciliation du domaine, pas un nouvel appel aveugle. La clé d'appel tient
compte du tour et de la réponse : les fournisseurs peuvent réutiliser un identifiant d'outil.
Les tests actuels couvrent déjà ces cas, les résultats parallèles, les erreurs acquittées
et les arguments différés ; ils constituent les premiers scénarios à adapter.

### Reprise : protocole d'hôte à qualifier, au-delà de la sérialisation

Le code Rig précise qu'un appel modèle réémis porte le même tour, que ses réémissions
ne consomment pas de tour supplémentaire et qu'une réponse tardive de l'appel précédent
n'est pas distinguable par cet état seul. Les appels n'ayant pas atteint l'enregistrement
du résultat peuvent aussi manquer à l'usage Rig. `max_turns` ne remplace donc ni le budget
d'inférence ni la corrélation de Galaris.

| Point d'interruption | Reprise exigée du candidat Galaris |
|---|---|
| Modèle demandé, inférence déjà admise ou en vol | Rattacher l'identité durable existante et relire son journal ; ne pas créer une seconde inférence parce que Rig réémet `CallModel`. Toute nouvelle tentative suit le contrat LLM existant et conserve son coût. |
| Approbation en attente | Garder outil, arguments exacts et identité d'autorisation ; aucun effet avant décision durable. Au départ, revalider droits, portée et lease courants. |
| Intention d'outil sauvegardée, effet non commencé | Vérifier que le journal autorise encore le départ avant exécution ; le simple état `Execute` de Rig n'est pas une autorisation. |
| Effet possible, reçu absent | Réconcilier dans le domaine propriétaire. Réexécution limitée aux garanties de lecture/idempotence déjà déclarées ; sinon issue inconnue bloquante. |
| Reçu présent, réponse outil absente de l'état Rig | Réinjecter le résultat acquis sans réexécuter l'effet, puis sauvegarder l'avancement. |
| Ancienne autorité ou réponse tardive | Refuser son application au run courant ; conserver une preuve tardive via la réconciliation propriétaire sans réautoriser l'ancien worker. |
| Résultat terminal acquis, fermeture du stream retardée | Respecter la validation commune du driver et la fermeture bornée ; aucun deuxième succès ni événement post-terminal. |

Enveloppe d'hôte à concevoir : identité du run et de l'inférence/effet durable, génération
d'autorité, moteur/version, tour, position, identifiant fournisseur, empreinte des arguments
et révision du checkpoint. Les identités de tour de Rig complètent cette enveloppe sans
la remplacer. Les écritures qui appartiennent à une même transaction restent atomiques ;
un effet distant et son reçu ne sont pas rendus atomiques par PyO3 ou une struct Rust.

Les sondes sur le crash avant acquittement et sur les deux runs démontrent pourquoi ces
gardes sont nécessaires. Le protocole n'a pas été implémenté ni éprouvé sur deux workers,
sur des leases PostgreSQL ou sous arrêt brutal du backend Rust. Ces preuves restent des
conditions bloquantes de R08/R10.

### Non-régression : comportement, réussite métier et décision de bascule

La demande est **aucune régression**. Le plan n'autorise ni baisse de qualité compensée par
un gain de mémoire, ni retrait discret d'une fonctionnalité. Un écart volontaire devient
une décision produit séparée. Une campagne finie ne démontre pas l'absence de tout défaut ;
un résultat inconclusif ne permet pas la bascule.

1. **Référence actuelle vérifiée.** Les suites existantes de paramètres fournisseurs,
   d'inférence structurée, de checkpoints et d'annulation ont été exécutées : **1 032 tests
   réussis**, avec huit avertissements de dépréciation. Elles vérifient le backend actuel,
   pas Rig. Le scénario structuré `count=0 → 2 → 3` conserve le feedback métier, les trois
   appels et leur coût ; ce comportement devient une exigence du candidat.
2. **Conformité déterministe avant qualité.** Fournir les mêmes réponses externes scriptées
   aux deux moteurs, avec vrais validateurs, journaux et droits. Comparer acceptation et
   rejet, coercitions utiles, valeurs absentes/nulles, aliases, unions, nombres, contexte
   métier, arguments d'outils et erreurs. Une validation plus stricte qui rejette un ancien
   cas accepté peut aussi être une régression. Récupérer les données structurées non
   ambiguës et préserver le contenu partiel. Ne pas présenter une structure non
   validée comme validée. Aucun effet non autorisé, doublé ou attribué à un autre
   traitement n’est admissible.
3. **Réparation guidée à restaurer.** Une erreur doit revenir au modèle avec son contexte
   et son budget, sans redémarrer les effets acquis. Les hooks de Rig offrent des points
   d'extension ; l'équivalence de ces politiques n'est pas implémentée. Ne pas confondre
   `TypedRun.retries(n)` et ce contrat de correction.
4. **Campagne de qualité appariée.** Réutiliser le Lab et les cas synthétiques conversation,
   Dispatcher/Planner, Goal, outils, recherche, documents, médias et refus. Figer modèle,
   endpoint, effort, paramètres, capacités, données et budgets, puis alterner l'ordre des
   essais et répéter. Garder une réserve de cas indépendante pour éviter de qualifier les
   seuls exemples ayant servi à adapter le candidat.
5. **Résultats à examiner par famille.** Vérifier les effets et le livrable réel, les faux
   succès, omissions, capacité à corriger un outil, appels inutiles et coût par réussite.
   Conserver les paires où Pydantic AI réussit et Rig échoue ; une moyenne globale ou un
   juge LLM unique ne peut pas masquer ces pertes. Relecture à l'aveugle des sorties et
   désaccords, en séparant variation du candidat et variation du juge.
6. **Décision explicite sur les preuves.** Figer avant campagne un effectif et une analyse
   appariée adaptés aux écarts à détecter ; documenter l'incertitude et les cas discordants.
   Aucune marge de baisse de qualité n'est accordée par ce plan. Zéro nouvelle régression
   connue dans le corpus et absence de dégradation étayée sont nécessaires ; une absence de
   différence statistiquement détectée n'est pas une preuve d'équivalence. Tant que les
   conditions ne sont pas remplies, conserver Pydantic AI.

Les comparaisons réelles et les parcours assemblés du candidat restent à réaliser. Les
sondes hors réseau ne mesurent ni l'intelligence des agents ni la fidélité d'un fournisseur
réel. Le [plan Lab](lab-evaluation-mecanismes-ia.md) conserve les limites de comparabilité
et de jugement ; aucun benchmark upstream ne remplace cette qualification Galaris.

### Expériences R01 à plus forte valeur de décision

Ces expériences restent à réaliser dans un environnement Docker isolé après qualification
de l'outillage R02/R06 nécessaire ; on peut préparer leur corpus dès R01. Elles n'autorisent
ni bascule du harnais actuel ni campagne fournisseur payante.

| Étape | Expérience bornée | Preuve et conséquence attendues |
|---|---|---|
| R01-a — requêtes et validation | Figer Pydantic AI 2.61.0 et une version Rig ; utiliser vrais encodeurs/décodeurs avec transport externe simulé. Comparer Chat et Responses, noms de modèle opaques, effort retiré, outil, sortie structurée, 429, refus et flux tronqué. | Produire les différences sémantiques de requêtes/résultats et le nombre d'appels ; une bibliothèque qui répond « bonjour » ne passe pas cette porte. Conserver la route Python si un profil critique manque. |
| R01-b — effet et accord | Même scénario synthétique : lecture, écriture soumise à accord, refus/révocation, redémarrage après effet avant reçu, identifiants réutilisés. Vrais journaux et transactions Galaris, seule frontière externe remplacée. | Zéro écriture non autorisée ou doublée ; arguments exacts à la reprise, issue incertaine bloquée. Choisir pilotage par étapes ou runner sur cette preuve. |
| R01-c — contexte historique | Corpus de checkpoints versions 1 à 5, raisonnement signé synthétique, média seul, compaction et compétence eager/différée. Réouvrir conversation et run avec contexte/droits modifiés. | Chaque élément est conservé, transformé sans perte démontrée ou explicitement non reprenable ; aucun effacement silencieux. Mesurer la nécessité de conserver les lecteurs Python. |
| R01-d — parcours et coût total | Relier le candidat au testkit de driver, puis Work, texte et consommateurs structurés ; étendre ensuite à Goal, Process, Lab et voix. Comparaison scriptée puis campagne réelle distincte. | Vérifier succès métier et droits avant CPU/RSS, p95 et coût par réussite ; publier la couverture restante et l'effort d'adaptation/upstream. Choisir A/B/C sur ces résultats. |

Réutiliser notamment `test_checkpoint.py` (effets, identités et concurrence),
`test_runtime_cancellation.py` (reprise d'accord et interruption),
`test_structured_service.py` (modes et coût) et `test_driver_testkit.py` (contrat de stream).
Les suites checkpoint/annulation et l'intégration structurée ont été exécutées sur le
backend actuel ; le testkit de driver reste ici un point d'appui inspecté. Aucun de ces
résultats ne qualifie un driver Rig intégré.
À chaque nouvelle capacité, compléter la matrice ci-dessous et le registre des consommateurs.

### Peut-on faire aussi bien, voire mieux ?

| Axe | Conclusion raisonnable aujourd'hui | Condition pour revendiquer un progrès |
|---|---|---|
| Capacités d'un agent classique | Rig couvre les briques usuelles ; alternative crédible. | Qualification des capacités Galaris réellement utilisées, sans perte masquée. |
| Qualité des réponses et réussite | Aucun avantage du langage établi ; contexte et protocole peuvent changer le résultat. | Campagne appariée, même modèle, paramètres, budgets et cas, avec effets vérifiés. |
| Concurrence et ressources | Possibilité de mieux contrôler état, propriété des données et allocations côté Rust. | Mesures bout en bout, pont compris, saturation et endurance ; les races DB restent à traiter. |
| Reprise et contrôle | Machine par étapes intéressante pour exposer les décisions et points de sauvegarde. | Pannes injectées avec journal d'effets et autorité réels ; davantage qu'un état sérialisable. |
| Déploiement | Un backend sans CPython devient envisageable à C. | Toutes les dépendances et données qualifiées ; A/B gardent le coût du double runtime. |
| Maintenance | Réutiliser Rig évite de posséder tout un SDK ; coût d'adaptation encore inconnu. | Suivre au moins une mise à jour upstream, son diff de protocole et la reprise des états sauvegardés. |

La valeur la plus plausible est donc **un meilleur contrôle du runtime et des ressources**,
à confirmer. Accélérer le code local ne réduit pas le temps de génération chez le fournisseur ;
mesurer séparément attente réseau/modèle, outils, DB et orchestration avant de choisir les lots.
Sans bénéfice démontré ou si la parité impose trop de code de compatibilité, conserver
Pydantic AI avec un noyau Rust reste la conclusion technique recommandée.

## Pydantic AI : matrice de remplacement à compléter dès R01

Les liens ci-dessous pointent vers des couvertures existantes à examiner et paramétrer ;
ils ne signifient pas que ces tests sont suffisants ni qu'ils ont été exécutés ici.

| Capacité et risque | Preuve requise avant remplacement | Points d'appui existants |
|---|---|---|
| Construction Chat/Responses et profils | Même sémantique de messages/outils/effort, paramètres retirés ou envoyés, erreurs HTTP, limites et auth ; requêtes réelles des bibliothèques candidates. | `back/app/llm/tests/test_pydantic_ai_utils.py`, `back/tests/test_provider_parameters.py`, bridges providers. |
| Historique et compaction | Rôles, ordre, instructions, fragments, résultats d'outils, références médias, contenu natif et signatures opaques conservés ; aller-retour de l'existant. | `test_agent_history_compaction.py`, `test_local_executor_history.py`, `test_checkpoint.py` dans `app/harness/tests`. |
| Sorties structurées | Normalisation des variantes non ambiguës, validation des données effectivement appliquées et restitution des résultats partiels. Correction bornée seulement si une donnée indispensable reste inexploitable. | `back/app/llm/tests/test_structured_service.py`, `structured_service.py`, `decision_service.py`. |
| Streaming et terminalité | Fragments corrélés, un seul terminal et rien après, absence de faux succès à la fermeture, sortie partielle conservée. | `back/app/agent/tests/test_driver_testkit.py`, `test_executor_streaming.py`, `test_runtime_guards.py`. |
| Outils natifs et MCP | Noms/arguments/résultats/erreurs, contexte et droits réévalués ; découverte filtrée ; identités réutilisées entre tours sans mélange. | `test_tool_discovery.py`, `test_checkpoint.py`, suites `app/services/tests`. |
| Autorisations différées et compétences | Suspendre avant effet, conserver les arguments exacts, reprendre l'appel approuvé après revalidation ; découverte à la demande et politique eager conservées. | `test_runtime_cancellation.py`, `test_skills.py`, `checkpoint.py`, `skills.py`. |
| Concurrence des outils | Lectures sûres concurrentes, mutations exclusives comme barrière, ordre/résultats stables, aucune session DB partagée. | `test_checkpoint.py` : concurrence sûre, appels en attente et snapshots immuables. |
| Effets, checkpoints et reprise | Journal avant effet, reçu après effet, aucun rejeu aveugle, issue inconnue bloquante, vieux formats traités explicitement. | `test_checkpoint.py`, `test_ssh_checkpoint_recovery.py`, `test_execution_evidence.py`. |
| Annulation et récupération d'appel | Demande distincte de l'arrêt confirmé, transport fermé, effets engagés drainés, budget original conservé et checkpoint durable. | `test_runtime_cancellation.py`, `test_call_recovery.py`, `test_run_control.py`. |
| Budgets, gardes et coûts | Compter tous les appels physiques et retries, plafonds/échéances conservés, détection des boucles, cache et consommation renseignés sans double compte. | `test_runtime_budget_wrapup.py`, `test_runtime_guards.py`, suites usage/inférence de `app.llm`. |
| Multimodal et voix | Pièce jointe seule, historique avec média, octets temporaires bornés, URI canonique, interruption/reprise par tour et priorité voix. | `test_native_media.py`, `test_media_resource_policy.py`, suites `app/voice/tests`. |
| Consommateurs hors harnais | Décisions Dispatcher/Planner, Lab, Services, providers et façades publiques continuent de fonctionner sans types SDK qui s'échappent. | Imports réels de `app/llm`, `app/lab`, `app/services`, `bridge/*` et tests de leurs consommateurs. |

La compatibilité du harnais ne suffit pas à retirer Pydantic validation des contrats/API.
Monty et les moteurs externes sont aussi inventoriés séparément ; les remplacer n'est pas
un prérequis implicite de R03–R09.

## Recette minimale de conformité du harnais

Construire cette recette en réutilisant les suites existantes, avec état synthétique et
vérification des effets persistés. Les doubles remplacent les fournisseurs/serveurs externes,
pas le journal, le moteur ou les transactions que l'expérience prétend qualifier.

1. Texte sans outil ; outil de lecture ; deux outils sûrs ; mutation entre deux lectures.
2. Argument invalide puis correction bornée ; erreur d'outil rendue au modèle ; réponse
   fournisseur malformée, tronquée ou interrompue sans succès fictif.
3. Approbation et refus ; révocation avant exécution ; reprise avec les mêmes arguments.
4. Coupure avant effet, après effet avant reçu, après reçu avant événement, puis redémarrage.
5. Annulation pendant inférence, outil, persistance et nettoyage ; réponse tardive d'un
   ancien run ; reprise avec checkpoint historique et version inconnue.
6. Tours réutilisant le même identifiant d'appel ; raisonnement opaque et média conservés ;
   découverte de compétence et d'outil sous droits différents.
7. Conversation simultanée avec Work/Goal/Process ; tour vocal interrompu ; changement
   de contexte ou de droits ; saturation puis récupération des ressources.

Comparer d'abord des réponses externes scriptées identiques pour isoler l'orchestration.
Ensuite apparier et répéter les parcours avec fournisseurs réels, paramètres et budgets
figés. Mesurer réussite métier, effets, coûts et incertitude ; une prose identique ou un
juge LLM seul ne prouve pas la compatibilité. Ne jamais jouer deux fois une mutation réelle
pour comparer les moteurs : clones isolés, réponses enregistrées synthétiques ou simulation
sans effet pour le candidat. Les campagnes réelles sont à planifier séparément.

## Réception, retour arrière et suivi par tranche

Chaque fiche de lot devra contenir : propriétaire métier, hypothèse, interfaces et
consommateurs, dépendances entrantes/sortantes, données et transactions, critères chiffrés
choisis avant mesure, vérification directe, implémentation de retour et formats supportés.

Conditions communes :

- Zéro régression connue sur droits, perte de données, doublon d'effet ou terminalité.
  Toute divergence critique suspend la bascule et exige un diagnostic.
- Parité exacte pour les formats/hashes contractuels ; équivalence métier documentée pour
  les réponses non déterministes, avec limites et couverture explicitement publiées.
- Performance mesurée en build Rust optimisé, conversion et workflow complet inclus,
  conditions identiques, distributions et dispersion ; aucune vitesse présumée du langage.
- Choix du moteur figé par opération ; retour après drainage/réconciliation. Les nouveaux
  checkpoints restent lisibles par le moteur de retour ou leurs runs gardent leur moteur.
- Repli uniquement sur un échec de sélection avant effet démontré. Une exception après
  démarrage natif ne déclenche jamais automatiquement la même opération en Python.
- Réduire les anciennes dépendances et les baselines lorsqu'elles disparaissent ; ne pas
  conserver indéfiniment deux moteurs par commodité. Aucun délai global fiable avant R01–R03.

Exemples de contrôles existants à sélectionner selon le lot :

```bash
make tests ARGS='app/incident/tests'
make tests ARGS='app/harness/tests/test_checkpoint.py app/harness/tests/test_runtime_cancellation.py app/harness/tests/test_call_recovery.py'
make tests ARGS='app/agent/tests/test_driver_testkit.py app/agent/tests/test_driver_boundary.py'
make tests ARGS='app/llm/tests/test_pydantic_ai_utils.py app/llm/tests/test_structured_service.py'
make typecheck
make architecture-check
make docs-prepare
git diff --check
```

Ces commandes sont des exemples ciblés, pas une orchestration à exécuter intégralement
pour chaque lot. Les tests Rust et de liaison doivent être intégrés aux cibles Make à R02.
La validation complète reste réservée à l'utilisateur ; ne pas lancer `make validate`.

Pour ce plan : revue des sources et de la cohérence, neuf sondes Rig isolées et suites
Galaris ciblées ci-dessus, préparation documentaire et diff.
Aucun comportement utilisateur/navigation ne change ; aucun nouveau parcours FR/EN à créer.
Les parcours et guides seront mis à jour avec chaque changement effectivement réalisé.

## Références externes et limites de l'étude

Sources primaires du plan initial revues les 25–27 octobre 2026 ; leurs pages courantes ne remplacent pas
la vérification des versions retenues lors d'une implémentation :

- [PyO3 — introduction](https://pyo3.rs/main/) : modules natifs Python et construction avec Maturin.
- [PyO3 — parallélisme](https://pyo3.rs/main/parallelism) : détachement de l'interpréteur et limites des accès Python depuis les threads Rust.
- [PyO3 — async](https://pyo3.rs/main/async-await) : interface native encore présentée comme expérimentale dans cette documentation.
- [pyo3-async-runtimes](https://docs.rs/pyo3-async-runtimes/latest/pyo3_async_runtimes/) : pont entre deux modèles de boucles, contexte et durées de vie à qualifier.
- [Pydantic AI — historique](https://pydantic.dev/docs/ai/core-concepts/message-history/) et
  [outils différés](https://pydantic.dev/docs/ai/tools-toolsets/deferred-tools/) : capacités à conserver, pas un format Rust déjà disponible.

Les sources Rig, rust-genai, Distri, Monty et validation sont liées directement dans
l'étude comparative du 27 octobre. Les capacités déclarées et exemples upstream servent
à sélectionner une expérience ; ils ne constituent pas des résultats sur Galaris.

La lecture du dépôt établit des couplages et des garanties recherchées. Elle ne démontre
ni un gain de performance, ni une compatibilité PyO3 avec toute la stack, ni l'existence
d'un remplacement Rust équivalent à Pydantic AI. Ces inconnues motivent les portes de
décision précoces et la possibilité de rester durablement hybride.
