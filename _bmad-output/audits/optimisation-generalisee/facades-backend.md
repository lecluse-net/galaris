# Façades et mémoire du backend

État du 20 décembre 2026. La [décision 0349](../../decisions/0349-domain-entity-stores.md)
fixe le contrat. La première matrice décrit les candidats et les exclusions au
début de la campagne. Les tableaux suivants recensent les projections retenues,
les raisons de conserver certains accès SQL et les mesures sur données synthétiques.

## Périmètre et méthode

Les 77 modules déclarés sont couverts, ainsi que les sources d’infrastructure et
les adaptateurs auxiliaires. L’inventaire initial comptait 2 738 fichiers Rust et SQL,
dont 609 fichiers de tests et de fixtures repérés par leur chemin. Parmi les autres,
1 466 contiennent un indice SQL. Ce nombre inclut les accès légitimes du propriétaire,
les tests intégrés et des migrations. Il ne mesure ni les requêtes à supprimer ni la
charge à l’exécution. Le repérage textuel peut manquer des requêtes construites ou
des appels indirects. Le [registre général archivé dans Git](README.md#registres-et-preuves)
correspond à une campagne antérieure.

Pour reprendre un module, lister tous ses fichiers Rust et SQL, y compris les modules
frères déclarés par un fichier à la racine. Examiner aussi les lecteurs et les
écrivains externes, les tests et les chemins de reprise. Par exemple pour les
paramètres, partir de ces commandes depuis la racine du dépôt.

```bash
rg --files back/core/params -g '*.rs' -g '*.sql' | sort
rg -n -i -g '*.rs' -g '*.sql' 'params::|\b(from|join|update|into)\s+(public\.)?params\b' back
```

Dans le tableau, « fichiers » inclut les tests. « SQL » compte une seule fois
chaque fichier hors chemins de test contenant une ressource SQL, une construction
de requête SQLx ou une instruction SQL détectée. Les lignes sont regroupées par
risque commun. Les quatre dernières incluent les modules techniques hors catalogue
et les points d’entrée de l’application.

| Domaine | Fichiers | SQL | Partage possible à la demande | À exclure du cache partagé |
|---|---:|---:|---|---|
| `core.params` | 11 | 5 | Valeurs publiques courtes, politiques statiques du catalogue | Secrets, prompts, paramètres de sécurité, instantané administrateur |
| `core` · authorize, team, user | 32 | 16 | Définitions de rôles, privilèges, équipes, identités minimales par contexte | Droits effectifs, révocations, sessions persistantes, authentification, annuaire entier |
| `core` · storage, dbadmin | 152 | 107 | Schémas compilés, formats et limites ordinaires | Manifestes, octets, migrations, verrous, état réel du schéma |
| `app.services` | 144 | 88 | Descripteurs par code, capacités et schémas bornés par version | Secrets, consentement, décisions par appel, gros schémas externes |
| `app.connection` | 28 | 21 | Identité du compte, liaison, révision, options publiques par propriétaire | Jetons, mots de passe, résultats d’autorisation, réponses distantes |
| `app.agent` | 57 | 33 | Identité et préférences actives par agent, références aux services | Avatars, longs prompts, mémoire, permissions dérivées et historique |
| `app` · share, project | 32 | 26 | Types de ressources et rôles de partage, référence du projet actif | ACL effectives, listes de projets, tâches et membres sans limite |
| `app` · llm, harness, harnesses | 254 | 116 | Fournisseurs, profils et modèles utilisés, tarifs versionnés, appels actifs | Clés, instructions complètes, sorties, factures et historique des appels |
| `app` · work, goal | 215 | 125 | État et version des exécutions actives, signaux, prochaine échéance | Historique, preuves, budgets engagés sans validation, contenu des journaux |
| `app.process` | 215 | 128 | Identité et version de définition, exécution active, attentes, signaux | Tous les BPMN, variables volumineuses, callbacks et décisions de reprise |
| `app` · dream, incident | 76 | 51 | Règles compilées, compteur demandé, propriétaire et travail actif | Reçus, traces, rapports, ensembles candidats et politiques de purge périmées |
| `app` · calendar, contact | 70 | 37 | Réglages et références des sources actives, prochaine alarme | Événements, récurrences développées, carnets et photos |
| `app` · skill, plugin, mcp | 136 | 48 | Déclarations versionnées, schémas d’outils bornés, codes et routage | Archives, code téléchargé, exécutions historiques, droits calculés |
| `app` · messenger, chat, conversation | 317 | 171 | Canaux, capacités, abonnements et tours en cours | Messages, pièces jointes, participants de toutes les salles, historique |
| `app` · document, dataset, memory, file_share | 444 | 286 | Types, formats, curseurs actifs et politiques de taille | Listes d’objets, documents, révisions, fichiers, souvenirs, graphes, embeddings et index |
| `app` · topic, documentation | 28 | 15 | Vocabulaires bornés et référence de version du corpus | Tous les sujets, affectations, textes et résultats de recherche |
| `app` · browser, console, code | 60 | 19 | Sessions actives et références aux exécuteurs, expirations | Contenu des terminaux, fichiers, captures, cookies et clés |
| `app` · audio, image, multimedia, voice | 84 | 27 | Formats, moteurs et voix utilisés, opérations et appels actifs | Audio, images, vidéo, transcription complète et listes distantes illimitées |
| `app` · lab, dashboard, onboarding | 165 | 89 | Définitions de métriques, campagnes actives, étapes disponibles | Datasets, observations, agrégats sans invalidation et résultats individuels |
| `app.webhook` | 1 | 0 | Types et routage stable | Secrets, corps des requêtes, déduplication et journal de livraison |
| `bridge` · mail, matrix, nextcloud, one_bot, telegram, whatsapp | 80 | 39 | Adaptateurs, capacités et écouteurs actifs via les propriétaires de compte | Synchronisations, messages, pièces jointes et identifiants secrets |
| `bridge` · n8n, calendar, samba, code_server | 18 | 3 | Paramètres de protocole et handles actifs par compte | Listes distantes, accès effectif, jetons et données métier |
| `bridge` · openrouter, systemone, mammouth, openai, anthropic, deepseek, fireworks, groq, mistral, models_dev, together, cerebras, google, xai, nvidia, huggingface, cohere, perplexity, elevenlabs, sunoapi, byteplus, azure_speech, ollama | 46 | 4 | Contrats et références de modèles via le domaine propriétaire | Copies du catalogue par bridge, clés, échanges et sorties |
| `core` · backup_validation, database, editorial, events, health, http, outbound_https, release, settings, websocket | 32 | 3 | Registres, formats, politiques non sensibles, quota et connexions actives | Copies de tables, état durable, droits client et réponses privées |
| `app` · dispatch, progress_metrics, realtime, signals | 13 | 6 | Abonnements, échéances et compteurs bornés | Copies des objets des domaines et séries historiques |
| `bridge` · affine, claude_agent, file_locator, openai_messages | 19 | 3 | Contrats et transports actifs | Duplications de magasins, contenu, identifiants secrets |
| `bootstrap` | 9 | 0 | Références des services et du pool | Préchargement systématique, caches privés et fixtures |

## Critères de reprise par domaine

1. Identifier la façade existante et son propriétaire. Pour chaque fichier, distinguer
   lecture réutilisable, recherche paginée, lecture transactionnelle, écriture et test.
   Déplacer les accès directs des consommateurs vers la façade. Garder les requêtes
   groupées et éviter les lectures en boucle, même sur un cache froid.
2. Choisir la plus petite projection utile. Une nomenclature compilée immuable peut
   rester statique. Pour les données administrées, borner à la fois le nombre de clés et
   les octets retenus. Pour les données par compte, prévoir un plafond global en plus
   des limites individuelles. Une limite par utilisateur seule ne borne pas le serveur.
3. Recenser toutes les mutations, y compris import, suppression, changement de rôle et
   mise à jour en ligne. Tester deux identités, une révocation, une lecture tardive, un
   échec, un retour arrière, le rechargement forcé et la reprise selon le cas.
4. Inscrire les fichiers et consommateurs traités, les exceptions, les mesures à froid
   et à chaud et les preuves restantes. Une mesure au repos ne qualifie pas la mémoire
   sous charge. Ne pas conserver une collection tant que son coût maximal reste inconnu.

## Avancement par propriétaire

### Premier lot de paramètres et autorisations de lecture

- `core/params/definitions.rs` garde le catalogue embarqué. `store.rs` sert les valeurs
  ordinaires. `mod.rs` fournit les lectures brutes, groupées ou verrouillées.
  `administration.rs` fournit les valeurs administrables, les verrous et les écritures.
  `routes.rs` garde les contrôles du canal et la validation. `core/authorize/mod.rs`
  résout les droits de la liste dans la même transaction que les données.
- Les neuf premières clés étaient la langue par défaut, le quota HTTP, les délais de modèle,
  de démarrage et d’actualisation de processus, le seuil d’ancienneté du processus,
  la limite de candidats Memory et les deux limites de taille des ressources et entrées
  binaires. Maximum de 64 octets par valeur, soit 576 octets de contenu utile par
  génération, hors clés, conteneurs et lectures en cours. Les valeurs plus grandes
  sont rendues sans rétention. Les clés absentes restent à relire.
- Les appels avec transaction et les lectures de sécurité restent directs. En particulier
  `core/user/accounts.rs`, `core/user/smtp.rs` et `core/storage/disk.rs` utilisent la
  façade pour ces lectures. Les secrets, les prompts, la politique d’inscription,
  le contrôle des canaux avant un envoi et la purge des incidents restent hors du cache.
- Les consommateurs ordinaires incluent HTTP, la langue des comptes, LLM,
  `conversation/image_input.rs`, `memory/lab_recall.rs`, `document/import.rs` et
  `process/external_worker`. La découverte d’un démarrage utilise le délai partagé.
  `process/external_dispatch.rs` le relit avant d’expirer une réservation.
- Une écriture validée invalide le cache local. Le signal transactionnel
  `settings.wake` atteint aussi les autres serveurs. Le service peut appeler
  `core::params::invalidate(pool)` puis relire. Le canal coupé, les lecteurs passent
  directement par la base. À la reconnexion, ils repartent à vide. Les instances
  sans observateur, dont les outils de maintenance, lisent directement PostgreSQL.

### Mesures du premier lot

Sur PostgreSQL isolé, les compteurs de `pg_stat_statements` ont été remis à zéro
après 33 secondes de chauffe. Deux fenêtres de 60 secondes sans activité utilisateur,
avant et après introduction du cache, donnent 26 puis 14 lectures directes de
valeurs dans `public.params` (requêtes simples et groupées, y compris les quatre
lectures avec verrou partagé). Une deuxième mesure de la version finale donne
également 14. Les jointures et sous-requêtes ne sont pas incluses. Le gain de 46 %
concerne cette famille de lectures. La charge CPU et la consommation mémoire sous
charge ne sont pas mesurées.

Sur trois ouvertures HTTP de la liste avec le même rôle limité aux langues,
les requêtes de vérification des privilèges passent de 54 à 3. Les trois lectures
de valeurs renvoient toujours les mêmes deux paramètres. Après retrait des droits
du rôle, la prochaine ouverture reçoit une réponse HTTP 403.

Deux serveurs sur la même base de test appliquent successivement la réduction
du quota HTTP et son rétablissement par l’API. Une écriture de maintenance sans
signal laisse la valeur chaude inchangée. Une notification annulée ne la recharge
pas. Une notification validée provoque la relecture au contrôle suivant.

Les 30 tests Rust ciblés passent, dont 12 scénarios PostgreSQL. Dans le test
`postgres_params_coalesce_reads_and_bypass_disconnected_or_unrelated_pools`,
32 demandes simultanées du même couple de réglages à froid utilisent une seule
acquisition de connexion. Le test HTTP vérifie aussi que sauvegarder la même
langue conserve la version de ligne et que les secrets restent masqués.
La perte du canal est simulée au niveau de son observateur. Aucune mesure
d’endurance ni validation complète du backend n’a été effectuée dans ce lot.

## Projections partagées après généralisation

Le budget s’applique à chaque processus serveur. Une valeur appartient à une génération
liée au pool actif. Les appels concurrents partagent le chargement d’une clé. Le plafond
porte sur les données retenues, y compris les capacités des vecteurs et chaînes dynamiques.
Une valeur trop grande est rendue sans rétention. Les petits catalogues de titres et
d’équipes reviennent à la pagination SQL au-delà de leur limite de cardinalité.

| Service et source sous `back/` | Ce que le serveur garde | Plafond |
|---|---|---:|
| `core/params/store.rs` | 24 réglages publics utilisés par les lecteurs ordinaires, dont 9 réglages Browser, les limites de Memory, le profil courant et les canaux affichés | 24 × 256 octets |
| `core/authorize/catalogue.rs` | Définitions et libellés, puis liste distincte des rôles | 1 024 + 512 Kio |
| `core/team/catalogue.rs` | 500 équipes au plus, avec leur ordre | 512 Kio |
| `app/agent/preparation/titles.rs` | 500 titres au plus | 128 Kio |
| `app/agent/management_read/options.rs` | Annuaire des deux sélecteurs d’équipes, jusqu’à 500 agents, sans image | 1 024 Kio |
| `app/agent/defaults.rs` | Présence d’une proposition d’installation, uniquement en cas positif | 1 indicateur |
| `app/services/management_read.rs` | Sélecteur public sérialisé, jusqu’à 512 services, sans valeurs globales | 2 048 Kio |
| `app/services/management_read/references.rs` | Identifiants, codes et libellés par famille définie dans le code | 8 × 64 Kio |
| `app/connection/mod.rs` | Disponibilité par code de service intégré, indépendamment de l’identité de l’appelant | 32 × 128 octets |
| `app/console/accounts.rs` | Disponibilité de la console intégrée pour la navigation | 1 booléen |
| `app/skill/service.rs` | Catégories et nombres de compétences, jusqu’à 1 024 catégories | 256 Kio |
| `app/llm/discovery.rs` | Profils et modèles utilisables pour la présentation | 256 + 512 Kio |
| `app/llm/profile_admin/catalogue.rs` | Sélecteurs d’usage des profils | 256 Kio |
| `app/harnesses/configuration.rs` | Révisions et politiques validées des moteurs connus | 64 Kio |

Ces budgets cumulent environ 6,95 Mio pour une génération complète. Ils excluent
les conteneurs des caches, le catalogue compilé, les objets encore utilisés par un
lecteur après invalidation, les allocations temporaires, les sessions et les travaux
actifs. Cette somme ne prédit donc pas la mémoire résidente. Les réglages de la
première étape sont compris dans les 24 clés. L’activation des canaux affichés et
le profil sélectionné sont relus dans la transaction avant une décision sensible.
Aucune clé de cache ne provient d’une recherche libre.

### Écritures et reprise

`core/store.rs` rattache les valeurs au pool qui reçoit les notifications. Dans
`app/signals/changes.rs`, chaque opération typée déclare les tables touchées.
`app/dream/events.rs` regroupe ces dépendances au niveau de la transaction.
Les autres écritures passent par `store::commit` ou ajoutent le signal à la
transaction du propriétaire. La validation détache les anciens objets. Un
chargement tardif ne peut plus remplir la nouvelle génération.

Pour forcer la relecture dans ce serveur, appeler `core::store::invalidate(pool,
&["services"])` puis la façade. Pour tous les serveurs connectés, appeler
`core::store::stage(db, &["services"])` dans la transaction d’écriture et
invalider localement après validation. La liste vide vise toutes les projections.
La perte de l’écoute, une instance en attente de relève ou un autre pool imposent
la lecture directe. La reconnexion réveille aussi les files. La synchronisation
explicite de DbAdmin invalide les projections à la validation. Le démarrage
ordinaire reste indépendant de cette opération.

### Autres données de référence

Les catalogues externes et les sources livrées ne relèvent pas des tables
PostgreSQL. Leurs limites s’ajoutent aux budgets ci-dessus.

- `bridge/models_dev/catalog` conserve une projection publique pendant une heure,
  dans la limite de 32 768 modèles et de 16 Mio.
- `app/llm/provider_specialized.rs` conserve les noms publics de voix Google et
  Azure pendant six heures, au plus 8 192 noms et 512 Kio par fournisseur.
  Le rechargement forcé reste possible.
- `app/documentation/corpus.rs` partage l’instantané de la documentation livrée.
  Les sources sont limitées à 64 Mio, 4 Mio par fichier et 20 000 passages.
  Le manifeste est limité à 16 Mio. Les documents des utilisateurs n’y entrent pas.
- Les schémas de protocoles, les définitions de messagerie, les formats de
  documents et les mécanismes de Lab sont intégrés au programme. Plusieurs
  consommateurs utilisent la même définition immuable au premier accès.

### Parcours des consommateurs

Le point d’entrée dépend de la nature des données. Dans un même domaine,
une liste de choix peut être partagée alors que la commande qui applique le choix
doit relire et verrouiller la ressource. Les chemins sont relatifs à `back/`.

| Domaines | Où demander les données | Où la lecture directe reste utile |
|---|---|---|
| Paramètres, utilisateur, autorisations, équipes, partage | `core/params`, `core/user`, `core/authorize`, `core/team` et `app/share`. L’audience WebSocket regroupe l’authentification et les droits des destinataires. | Identité, portée de session, rattachement, révocation, accès aux ressources et écritures protégées. |
| Agents, délégation, installation | `app/agent` fournit les sélecteurs, la préparation, les valeurs par défaut et les identités nécessaires à l’exécution. | Relations entre personnes, préférences privées, pièces jointes, prompts, versions et état d’installation à modifier. |
| Services, connexions, MCP, plugins, compétences, webhooks | `app/services/management_read`, `app/connection`, `app/mcp`, `app/plugin`, `app/skill`, `app/webhook`. Les adaptateurs reçoivent les informations du compte exact. | Paramètres globaux privilégiés, secrets, journaux, mandat de l’agent, accord et preuve de l’effet. Les options publiques de service n’incluent aucune valeur globale. |
| Modèles, moteurs et médias | `app/llm`, `app/harness`, `app/harnesses`, `app/multimedia`, `app/image`, `app/audio`, `app/voice` et leurs adaptateurs. Les sélecteurs et les politiques de présentation sont partagés. | Compte, modèle effectif, prix, budget, permis, traces et réparation des pièces jointes avant tout effet. |
| Travaux, objectifs, projets et accueil | `app/work` conserve la machine d’état et le contrôle de ses tentatives. `app/goal`, `app/project` et `app/onboarding` réutilisent ses projections et leurs propres droits. | Verrou du propriétaire, bail, révision, changement de parent, tentative terminale et arbitrage d’un cycle. |
| Process et n8n | `app/process/definition_store` pour les définitions, `run_access` et les services de l’exécuteur pour les exécutions. `bridge/n8n` traduit les appels externes. | Historique, XML, variables, recherches, reçus, fichiers, relance et déduplication des callbacks sous verrou. |
| Chat, conversation, messagerie et courrier | `app/chat`, `app/conversation` et `app/messenger` tiennent les journaux et la portée des destinataires. Les ponts de messagerie et `bridge/mail` gardent les contraintes du protocole. | Visibilité d’une salle, messages, historique, remise incertaine, brouillons par compte et décisions de l’utilisateur. |
| Agenda, contacts | `app/calendar/event_store` unifie les lectures par identifiant local ou distant. `app/contact` regroupe acquisition et rapprochement. | Délégations de calendrier, état distant, version du prochain rappel, consentement et suppression. |
| Documents, données, mémoire, sujets | `app/document`, `app/dataset`, `app/memory` et `app/topic` servent les pages, les révisions et les recherches. | Contenus, vecteurs, fichiers, historique, résultats classés et périmètre de l’agent. Les notifications ne transportent que les références de travail. |
| Stockage et partage de fichiers | `core/storage`, `app/file_share`, le résolveur de fichiers et `bridge/samba` conservent les mêmes règles pour les outils et HTTP. | Contenu, listing, version, manifeste, propriétaire, limites de stockage et résolution de l’URI au moment de l’accès. |
| Navigateur, code, console et bureau | `app/browser`, `app/code`, `app/console`, `bridge/code_server` et les services de contrôle du bureau gèrent leurs sessions actives. | Contrôle d’origine, titre de propriété de la session, identifiants, autorisation du geste et fermeture. |
| Dream, supervision, incidents et Lab | `app/dream`, `app/progress_metrics`, `app/dashboard`, `app/incident` et `app/lab` distinguent règles, mesures et exécutions. | Journaux, résultats de campagne, jeux de cas, prélèvements de santé, échéances et vérification de l’élection du diffuseur. |
| Infrastructure et mise à jour | `core/websocket`, `core/events`, `core/health`, `core/dbadmin` et l’assemblage du serveur relaient les changements et le cycle de vie du pool. | État du schéma, convergence, verrous, sélection de l’instance active et restauration. |

Une seconde lecture statique a recherché les corps de gestionnaires Axum qui
appellent directement SQLx. Le même repérage sur les deux arbres relève 304
gestionnaires avant la généralisation et 48 sur les 2 850 fichiers examinés à la fin.
Les accès restants incluent des pages de recherche, des listes filtrées par
l’identité et les droits, des exports et des agrégations d’exécution. Ce relevé
inclut quatre gestionnaires ajoutés en parallèle pour les préférences de
messagerie, l’annulation d’un brouillon et la recherche d’un carnet personnel
déjà présent.
Le repérage textuel ne classe pas les requêtes indirectes et ne mesure
aucune fréquence d’appel.

### Attente, reprise et limites en activité

La [décision 0348](../../decisions/0348-worker-wakeups.md) fixe le contrat.
Chaque serveur reconstruit les attentes qui le concernent. La mémoire n’est
jamais la seule trace d’une transition. Les limites ci-dessous ne tronquent pas
les files durables.

| Attente | Réveil et bornes |
|---|---|
| Work natif | Identité du Work, tentative, bail, révision et curseurs de contrôle et de résultat. Fenêtre de 100 candidats. Un changement réconcilie les générations concernées. Une lecture compacte commune détecte aussi les changements silencieux de bail ou de révision. Contrôle de secours à 10 s pour une génération suivie, 1 s si l’écoute est indisponible. |
| Process natif | 64 places pour les identifiants et échéances. Jusqu’à 64 identifiants en attente par type de signal. Débordement, démarrage et reconnexion déclenchent la redécouverte. Réconciliation de secours à 300 s, 1 s hors ligne. Les échéances antérieures restent prioritaires. |
| REST et n8n | Quatre activités REST en vol et quatre lancements n8n simultanés au plus par exécuteur. Notification du reçu ou du changement de dépendance, échéance du bail ou contrôle distant lorsqu’aucun événement fiable n’est disponible. |
| Inférence et flux | Jusqu’à 4 096 identifiants de résultat suivis et un signal de débordement. Les fichiers contiennent le flux rejouable. Le lecteur reprend à son curseur sans répéter la demande au fournisseur. Les décisions de coût, de capacité et d’annulation restent transactionnelles. |
| Navigateur et bureau | Jusqu’à 2 048 entrées de propriété Browser. Le dernier départ libère la surveillance. Le délai d’inactivité et la grâce des appels en vol couvrent la disparition d’un client. Le bureau attend la demande, le consentement, la réponse ou l’expiration sans monopoliser de connexion. |
| Agenda, objectifs, mémoire, Dream et Lab | Découverte à l’ouverture du service et après perte d’écoute. Réveil sur changement validé, arrivée à échéance, expiration du bail ou fin d’une dépendance. Pour les producteurs historiques, une vérification bornée reste possible. |
| Courriels programmés | `mail_schedule.wake` ne transporte aucune donnée du message. Vingt identifiants et délais au plus par lecture. Redécouverte à 300 s, après déconnexion ou à la prochaine échéance. Reprise à 5 s hors ligne, quand une ligne est verrouillée ou en cas d’erreur. |
| Présence et supervision | Dream renouvelle la présence du diffuseur toutes les 4 s et celle des destinataires de règles toutes les 10 s. Un arrêt brutal n’émet aucun événement. Les mesures de progression espacées de 10 s suivent aussi des valeurs qui changent sans transaction, comme la pression du pool et les âges. |

Les libérations de créneaux d’inférence réveillent la file du fournisseur par
`llm_provider_capacity`. Pendant une saturation, une nouvelle tentative de
réservation est possible après 30 s si le signal manque, ou 1 s si l’écoute est
coupée. Les vérifications de bail des traitements déjà engagés restent espacées
de 5 s au plus. Une demande directe en attente revérifie ses droits sous 3 s.
La passerelle Claude embarquée borne son attente avant envoi par le délai
d’appel configuré. Un budget épuisé ou une révocation interdit l’envoi.

Une découverte MCP conserve ses observations uniquement pendant la construction
du catalogue d’un agent, dans la transaction qui tient les verrous. Les outils
réutilisent le propriétaire du Work, le compte exact, les délégations et les
politiques de ce compte. Une recherche de boîte vide ne vaut que pour la même
portée de partage et le même droit d’écriture. La découverte suivante, même
dans cette transaction, repart des valeurs courantes. Les approbations et les
appels vérifient encore les autorisations.

Après un premier refus de capacité, le serveur vérifie la priorité et les
créneaux avant de reconstruire le catalogue. Le départ exige toujours une
nouvelle admission verrouillée. Pour une approbation en cours, le signal
`approval.wake` et la date d’expiration remplacent l’interrogation toutes
les 250 ms. Le contrôle de secours revient après 10 s pour une révocation
silencieuse, après 1 s si l’écoute est coupée. Pour les Works déjà suspendus,
la lecture commune détecte une demande résolue, disparue ou expirée. Une
reprise vérifie toutes les autorisations par pages de 32, sans ouvrir de
transaction par demande à chaque événement d’un autre Work.

Le relais des notifications traite les signaux internes dès réception. Un seul
lecteur assure ensuite l’ordre et la vérification des droits des événements
destinés aux navigateurs. La file accepte 64 notifications en attente. Si elle
est pleine, la réception attend une place pour préserver l’ordre sans perdre
d’événements. Une perte d’écoute force la resynchronisation des clients.

### Mesures sur base jetable

Comparaison de deux instantanés du même chantier avec la même configuration
Rust locale, PostgreSQL 17 et `pg_stat_statements`. Le premier inclut déjà le
premier lot de paramètres. Les mesures au repos et sur les routes ont
été répétées après les ajustements du transport WebSocket et de la capacité
des modèles. Les chiffres caractérisent ces parcours synthétiques. Le volume
de requêtes propre à une installation dépend de ses usages.

| Scénario | Avant | Après | Indicateur |
|---|---:|---:|---|
| 60 s au repos après 33 s de démarrage | 376 | 210 à 211 | Instructions, dont 59 contrôles de santé dans chaque série |
| Même minute au repos | 213 | 87 | Hors contrôle de santé, commandes de transaction, `SET LOCAL` et remise à zéro des statistiques |
| Même minute, lecture directe de valeurs de paramètres | 14 | 2 | Lectures simples ou groupées du magasin de paramètres |
| Même minute, présence du diffuseur Dream | 36 | 15 | Mises à jour de la ligne du diffuseur |
| 22 routes d’administration, 20 appels par route | 1 580 | 1 200 | Instructions répétées hors commandes de transaction, soit 24 % de moins |
| Sélecteur de services, 20 ouvertures avec le seul droit de lecture des connexions | 100 | 40 | Même JSON. Il reste l’authentification et le contrôle de droit à chaque appel |
| 64 Process avec échéance future, 20 changements d’une échéance | 1 280 | 20 | Lignes renvoyées par la recherche des échéances, pour 20 requêtes dans chaque série |
| 12 Works actifs, 20 changements individuels | 240 | 20 | Relectures de la tentative concernée. Même évolution pour la recherche de son parent |
| Même activité Work | 221 | 0 | Tentatives de renouvellement qui n’auraient modifié aucune ligne pendant la mesure |
| Un événement Work, 24 sessions Socket.IO | 48 | 6 | Vérifications SQL d’identité et de privilèges, par groupes de huit sessions |

Chaque parcours HTTP commence par une ouverture de chauffe. On compare le JSON
complet après tri des clés des objets, en conservant l’ordre des tableaux. Pour
chaque requête SQL normalisée, le quotient entier du nombre d’appels par 20
isole les répétitions régulières. Une opération intermittente peut donc échapper
à ce décompte. Les 22 réponses correspondent à celles de référence. Les routes
couvrent rôles et privilèges, utilisateurs et équipes, choix d’agents, titres et
groupes, catégories de compétences, services et catalogue, connexions et leurs
options, profils LLM, configurations des moteurs, console et paramètres.
Le sélecteur avec droits limités est mesuré séparément. Après révocation,
le serveur refuse l’ouverture suivante avec HTTP 403.

Les deux mesures d’activité utilisent des transitions synthétiques espacées
de 200 ms après la découverte initiale. La mesure Work conserve une requête
commune sur les générations, 21 exécutions et 252 lignes compactes dans le
second relevé. Les 20 mises à jour ne provoquent plus une transaction détaillée
pour chaque Work. La projection commune détecte aussi un bail remplacé sans
signal et les révisions qui ont changé pendant une attente.

Après les 440 requêtes HTTP, la mémoire résidente observée dans
`/proc/1/status` est de 185 332 Kio au départ puis de 196 592 et 187 132 Kio
sur deux passages. Sa partie anonyme est respectivement de 46 516, 45 112 et
45 004 Kio. Les pages de fichiers mappées contribuent aussi au total résident.
Ces observations ne permettent pas d’isoler le coût de chaque magasin ni de
conclure à une économie de mémoire sous charge.

### Envois programmés

Une autre mesure porte sur le serveur qui contient aussi la file des
brouillons programmés. La base de test, après interruption et reprise,
contient deux Works et deux Process terminés. Les deux séries d’une minute
commencent au moins une minute après le démarrage, sans envoi à effectuer.
Les lectures de la file des brouillons passent de douze à zéro. Le total
hors commandes techniques, sonde et contrôles de santé passe de 95 à 83.
Une transaction annulée portant `mail_schedule.wake` ne provoque aucune
lecture. Deux signaux identiques validés dans une même transaction en
provoquent une seule. Le contrôle de secours à cinq minutes reste actif.

### Journal des flux

Le test comparatif écrit puis relit le même texte synthétique de 340 000
octets UTF-8 en dix salves. Pour 10 000 fragments, le journal SQL produit
10 000 lignes d’événements. Le journal de fichiers en produit zéro et écrit
703 017 octets sur disque. Le volume mesuré avec `pg_column_size` sur les
lignes de l’exécution et de ses événements passe de 6 693 948 à 3 557 octets.
Cette mesure exclut les index et le journal de transactions de PostgreSQL.
L’état durable du travail et le résultat restent en base. Les découpages
en dix et en 10 000 fragments restituent exactement la même réponse.

### Admission et approbation des outils

Le fournisseur synthétique répond au client Claude embarqué sur le réseau
de test isolé. Un Work créé en pause est repris par HTTP et termine avec
une seule génération. Les séries commencent par une remise à zéro des
statistiques et se terminent à l’observation du résultat. Le décompte exclut
les commandes de transaction, les contrôles de santé et les lectures de la
sonde. Les travaux auxiliaires peuvent encore ajouter quelques instructions.

Les valeurs de départ de ce tableau viennent d’une version intermédiaire
qui contenait déjà les magasins de référence. Les mêmes comptes, droits,
outils et réponses synthétiques sont utilisés avant et après le regroupement
des lectures d’autorisation et la modification des réveils.

| Scénario | Avant | Après | Indicateur |
|---|---:|---:|---|
| Work sans connexion de service attribuée | 5 377 | 615 | Instructions hors commandes techniques |
| Même Work avec 16 connexions | 7 951 | 1 036 | Instructions hors commandes techniques |
| Deux réveils pendant la saturation, puis reprise | 3 894 | 22 | Instructions pendant l’attente, avant libération du créneau |
| Deux réveils pendant la saturation, puis retrait du droit | 3 917 | 24 | Même fenêtre de mesure |
| Fournisseur saturé pendant 60 s après une coupure | 2 863 | 402 | Instructions hors commandes techniques, deux contrôles de capacité dans chaque série |
| Approbation en attente pendant huit secondes | 34 | 1 | Vérifications de l’autorisation en attente |
| Huit Works en attente, vingt changements sur un autre Work | 168 | 0 | Vérifications individuelles en cinq secondes, après le contrôle initial |

Pour le Work avec 16 connexions, les lectures du propriétaire de l’agent
passent de 1 240 à 20, celles de l’identifiant du service de 1 248 à 76.
Une liste d’outils partage les résolutions dans une seule transaction pour
un seul agent. L’exécution réévalue ses droits. Un réveil sans créneau
disponible évite de reconstruire cette liste. La libération du créneau
déclenche un seul appel au fournisseur. La révocation du droit ou
l’annulation du Work pendant l’attente n’en déclenche aucun.

Une attente sur signal vérifie aussi l’échéance et conserve un contrôle de
secours. Une réponse, une expiration ou la disparition de l’autorisation
relance le traitement. Après annulation de la transaction, une autorisation
toujours valide reste en attente.

Le fournisseur de test retarde la fin du flux de 1,8 seconde après la
fermeture du bloc d’appel d’outil. L’approbation produit exactement une
révision du document. Le refus et l’annulation n’en créent aucune. Le cas
avec 16 connexions produit une seule révision après huit puis quatorze
secondes d’attente, y compris au-delà du contrôle de secours. Dans le Chat,
un retard de 750 ms imposé à l’enregistrement de la proposition reproduit
sur la version précédente un appel laissé en attente. Le client ne reçoit
désormais la fin du bloc qu’une fois la proposition durable.

### Vérifications de cohérence

- Deux serveurs Rust partagent une base de test. Une mise à jour de rôle via
  l’API de l’un modifie la prochaine projection après réception du signal sur les deux.
  Une transaction annulée et un signal visant une autre table laissent le rôle
  inchangé. Une invalidation explicite recharge la valeur écrite hors application.
- Après interruption forcée des deux connexions d’écoute, les deux instances
  retrouvent la valeur courante. Huit lectures suivantes utilisent le catalogue
  sans nouvelle requête de libellés. Une écriture via la commande de table
  DbAdmin provoque aussi une relecture au premier accès.
- Un événement atteint les 24 sessions Socket.IO autorisées, chacune une seule
  fois. Après suppression du privilège d’un rôle, seules les 16 autres reçoivent
  le suivant. Pendant un verrou exclusif de sept secondes sur les Works,
  une invalidation de rôle devient visible avant le déverrouillage. La diffusion
  en attente reprend ensuite dans l’ordre.
- Sur une autre instance de test, une interruption brutale laisse le Work et
  le Process suspendus en pause. Les fichiers déjà écrits sont identiques au
  redémarrage. Deux reprises portant la même clé et deux livraisons du même
  événement donnent une seule transition et un reçu identique. Un second
  Process en attente accepte l’annulation.
- Après les deux arrêts forcés, le journal DbAdmin ne contient que la
  convergence initiale de préparation. Les 22 routes d’administration
  répondent à nouveau après rechargement à la demande. Les 440 lectures
  répétées totalisent encore 1 200 instructions SQL hors commandes de
  transaction. Pour chaque route, le JSON trié de la dernière lecture
  correspond à celui de la première sur cette même instance.
- Un Work interrompu pendant son appel au fournisseur de test conserve un
  résultat terminal d’interruption. L’appel est clos sans réémission. Le Work
  repris attend la libération du dernier créneau et réussit avec un seul appel.
  Un deuxième arrêt brutal laisse les résultats inchangés et aucun créneau pris.

## 30 décembre 2026 — catalogue agentique

Le service [Tools](../../../back/app/services/tools.rs) sépare les déclarations
configurées des autorisations d’une exécution. Chaque liste est indexée par
agent et destination Chat ou Work dans le magasin du serveur connecté.
Chaque agent a au plus deux entrées par magasin, une par destination.
Les prompts, secrets, reçus, sessions Desktop
et contenus des fichiers restent exclus.

Décompte des requêtes dans les deux lecteurs, hors autorisation et exécution.
Le chargement initial des règles natives regroupe les comptes et les règles
en deux requêtes. Le chargement initial des skills lit les seuils et les
affectations puis inspecte les paquets. Une entrée réutilisée ne relance
aucune de ces lectures. La liaison MCP continue à vérifier les comptes et à
produire les déclarations liées à la tentative. Mesurer ce coût séparément.

Les événements validés des agents, services, connexions, politiques, paramètres
et skills invalident les magasins concernés. La perte du canal PostgreSQL
désactive la réutilisation et sa reconnexion repart à vide. Le traitement
Desktop ajoute ses outils et son guide au résultat privé du Chat autorisé.

## Mise à jour du 30 décembre 2026

La [décision 0354](../../decisions/0354-instance-reference-catalogues.md)
précise le périmètre des petits référentiels. Les observations du 20 décembre
ci-dessus décrivent l’état antérieur.

| Façade | Données partagées à la première lecture | Hors de cette lecture |
| --- | --- | --- |
| Agent | Index des agents non archivés par identifiant | Prompts personnels, avatars binaires, admission transactionnelle |
| Utilisateur | Profils par identifiant | Authentification et droits |
| LLM et Services | Listes de découverte et références de gestion | Identifiants secrets et exécution |
| Paramètres | Valeurs scalaires publiques éligibles | Secrets, prompts et valeurs volumineuses |
| Tools | Configuration par agent et destination | Autorisation de l’opération et partage VNC |

Le test PostgreSQL `postgres_instance_directories_load_once_and_refresh_after_commit`
compte les acquisitions de connexion sur un pool réservé aux lectures des annuaires.
Les mutations passent par un autre pool.
