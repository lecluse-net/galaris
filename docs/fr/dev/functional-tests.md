<p align="right"><strong>Français</strong> · <a href="../../en/dev/functional-tests.md">English</a></p>

# Catalogue des garanties fonctionnelles

`app/document/tests/test_mindmap.py` couvre les conversions structurelles, l’import
dans la bibliothèque, l’export d’une révision sous ACL et les commandes MCP atomiques.
`front/browser-tests/mindmap.spec.mjs` exerce la création d’une branche au clavier,
la réouverture du document enregistré et la demande d’export. Un graphique édité dans un
nœud est conservé à la réouverture, à l’impression et dans l’instantané du PDF partagé.
`e2e/specs/mindmap.spec.mjs` relie l’import réel, l’édition, la réouverture et le
téléchargement FreeMind dans l’application assemblée.

`document-resources.spec.mjs` protège les modes proposés par type, la distinction entre
aperçu et lecteur et la réouverture d’une image avec son habillage et sa légende.
`document-print.spec.mjs` couvre le rendu statique et la commande spécialisée BPMN.
Le parcours assemblé `e2e/specs/mindmap.spec.mjs` exerce les références Texte ↔ Carte
mentale et le repli en cas de cycle. Le codec éditorial vérifie les attributs enregistrés
et conserve les pièces jointes utilisées par une présentation mise en réserve.

Les scénarios de reprise `front/browser-tests/preferences.spec.mjs` et
`request-lifecycle.spec.mjs` vérifient les erreurs propres à chaque lecture, leur retry et
la conservation d'un formulaire Service rouvert pendant une sauvegarde. Les interactions
Pinia sont exécutées dans Vue réel, avec les proxys de développement. Le test central
`front/core/util/sessionStore.test.mjs` protège aussi l'identité des proxys et l'ordre des
réponses ; les tests des stores couvrent les mutations et changements de session.
`task-panel.spec.mjs` conserve le détail Task pendant un changement de borne de message,
et le ferme au changement de conversation. `llm-calls.spec.mjs` vérifie le détail partagé ;
`agents.spec.mjs` vérifie la reprise et l'effacement des tokens MCP au changement d'agent.
Les dépendances inter-modules sans cycles et sans imports privés sont contrôlées par la
baseline frontend. Ces garanties ne remplacent pas les E2E de l'application assemblée.

Le catalogue de services et le YAML autonome sont couverts par
`app/services/tests/test_service_catalog.py` : icônes SVG/PNG/GIF, ancien YAML, absence de
secrets distribués, compatibilité et actualisation atomique avec repli hors ligne.
`app/services/tests/test_naming_migration.py` vérifie les identités, connexions, secrets et
droits ainsi que convergence Atlas, interruption et reprise.
`front/browser-tests/service-catalog.spec.mjs` couvre la copie, la reprise après échec de
sauvegarde, la conservation des paramètres et les permissions. À l'import YAML, il vérifie
l'aperçu, la confirmation de remplacement, la reprise avec le même fichier et l'isolation d'une réponse tardive après
réouverture. `e2e/specs/services.spec.mjs` vérifie la création, le rechargement et
l'aller-retour YAML avec conservation de l'icône et de la connexion dans l'application
assemblée. Les scénarios des services système portent sur l'absence d'actions
Modifier/Supprimer, sans interdire diagnostic ou inspection des droits.
La même suite de composants vérifie que le diagnostic MCP utilise la configuration
non enregistrée, permet une relance après erreur et ignore le résultat d'une modale
fermée. La préparation d'un candidat conserve l'agent sélectionné et écarte une
référence produite pour d'anciens paramètres temporaires.

Les diagnostics des connexions et leurs permissions ciblées sont couverts par
`app/services/tests/test_connection_diagnostics.py` et le scénario HTTP de portée de
`app/connection/tests/test_connections.py` : secrets enregistrés, inactivité préservée,
sources indépendantes, erreurs assainies et refus hors périmètre. Les scénarios
`front/browser-tests/connection-actions.spec.mjs` et `connections-loading.spec.mjs`
vérifient test, échec/reprise, réponses tardives, droits de décision, sauvegarde,
réouverture et isolation entre connexions, avec le tableau partagé de Permissions.
La lecture ciblée conserve ces garanties avec 0 ou 500 Services volumineux sans rapport,
sans matérialiser leurs configurations ; une connexion inconnue ne déclenche aucune
découverte MCP et la réouverture restitue le libellé courant.

`make tests-document-formats` regroupe les garanties documentaires et leurs parcours
navigateur. `app/document/tests/test_formats.py` vérifie l'enregistrement de contributions,
la qualification par preuves exactes, le cycle commun Texte/Data/format synthétique,
les copies avec assets, les imports, la conservation binaire et la récupération sans plugin.
`front/browser-tests/document-formats.spec.mjs` couvre l'éditeur contribué, le repli inerte,
le téléchargement de source et le catalogue avec erreur/retry ; les suites existantes
conservent les garanties d'aperçu, d'impression et d'export PDF. Voir le
[contrat des formats](document-formats.md) pour distinguer capacité déclarée et qualification.

`app/document/tests/test_sample_drawing.py` relit les pixels historiques, compare deux
versions et leurs zones, et vérifie les refus d'accès. `chat-document-workspace.spec.mjs`
vérifie que le Chat envoie la version effectivement chargée dans l'historique.
`app/plugin/tests/test_plugins.py` couvre la reprise après redémarrage du worker Process,
les révocations persistantes, les attestations du catalogue et la reprise des Connexions
après retrait d'un protocole. `plugin-release-lifecycle.spec.mjs` éprouve la conservation
de l'éditeur et de ses révisions après un échec de chargement Python ou JavaScript.

`app/services/tests/test_action_authorizations.py` exerce le Sample MCP monté
sur Streamable HTTP, la lecture du formulaire, le filtrage et le refus lorsque
l’outil n’est plus actif. `app/chat/tests/test_attachment_http.py` vérifie que
l’historique restitue le tableau initial sans appel réseau et que le filtre reste
lié à la conversation. `chat-document-workspace.spec.mjs` vérifie que le tableau
filtré est sauvegardé en HTML éditable, relu et transmis à l’export PDF.

`app/calendar/tests/test_contacts.py` protège la référence facultative vers un contact privé
de l’agent : création et modification MCP, retrait explicite, conservation lors des éditions
et rafraîchissements distants, historique, fusion/oubli, découpage des récurrences et contexte
de la Task à l’échéance sans extension de ses droits. Le scénario de création de
`front/browser-tests/calendar.spec.mjs` conserve aussi le contact choisi après un échec de sauvegarde.

`app/calendar/tests/test_dbadmin.py` vérifie que le dataset Rust complète les
réglages manquants, sans réécrire des refus ou demandes d’accord existants.
Le test de démarrage natif sur une base vide vérifie leur création après le Service Agenda.

`app/calendar/tests/test_context.py` protège le résumé automatique borné des agendas et
l’accès aux fonctions de l’agenda personnel depuis les tâches et les conversations, avec
application des permissions courantes. La projection conversationnelle expose seulement
`calendar_list` et `calendar_events`. Les tests vérifient aussi l’effet d’une révocation sur
un serveur MCP déjà monté et la disponibilité des écritures Agenda en tâche.

`app/calendar/tests/test_providers.py` exerce Google Calendar et Microsoft Graph sur une
frontière HTTP synthétique : découverte et lecture seule, allers-retours en base, création
sans doublon après perte de réponse, ETag, conservation sur réponse incomplète, journées
entières et exceptions récurrentes au changement d’heure. `test_mcp_oauth.py` couvre aussi
les autorisations agenda Google/Microsoft/CalDAV, la rotation des refresh tokens et
l’indépendance des grants MCP. `mcp-oauth.spec.mjs` exerce les deux autorisations côte à
côte, la reprise d’erreur et la déconnexion ciblée dans les vrais composants.

`app/goal/tests/test_calendar.py` protège l’identité des passages, leur lien à la Task exacte,
les changements de planning limités au futur, les reprises après interruption, les retards,
la pause/reprise et les limites de fuseau. `goals.spec.mjs` vérifie l’enregistrement puis la
réouverture d’une récurrence fixe. `calendar.spec.mjs` vérifie les passages prévisionnels puis
liés à leur cycle, les liens Goal/Task et l’absence d’action Agenda concurrente, en mobile et
desktop, clair et sombre. Les contrôles HTTP restent séparés par privilèges et portée d’agents.

`front/browser-tests/calendar.spec.mjs` exerce l’Agenda complet : création et réouverture,
fuseaux, dates de journée entière, récurrences, déplacements, conservation des brouillons
sur conflit ou échec, actions et accès aux Tasks, réglages, conflits CalDAV et réponses tardives.
Les menus d’agendas couvrent clic droit, bouton, clavier, copie du lien, visibilité et synchronisation.
`app/calendar/tests/test_resources.py` protège les références stables, la recherche, les aperçus
sans miniature et l’isolation par agent ; les pièces jointes conservent le contrôle du privilège Agenda.
`e2e/specs/calendar.spec.mjs` vérifie le même parcours principal avec le vrai backend,
la persistance de l’événement et du lancement et l’action Créer dans le shell assemblé.
`app/calendar/tests/test_native.py` protège aussi les états groupés par occurrence et
la sauvegarde idempotente d’une action après perte de réponse. Les contrôles de droits
existants couvrent les privilèges, connexions et limites de la lecture groupée.

`app/services/tests/test_protocols.py` couvre les protocoles Mail/Calendrier sur un Service fournisseur,
l'isolation des connexions et secrets, la sélection explicite et la migration idempotente des
anciens Services sans perte des identités et calendriers. `system-services.spec.mjs` vérifie leur
création, champs fixes et références aux paramètres dans les onglets Mail/CalDAV, reprise après erreur,
réouverture et désactivation indépendante en composants réels. Le parcours HTTP de
`test_capabilities.py` vérifie l'enregistrement atomique des réglages et références avec le Service et les refus de droits.

`app/calendar/tests/test_service.py` exerce le véritable adaptateur CalDAV sur une frontière HTTP
synthétique avec état : paramètres standards, découverte, diff et multiget, écritures conditionnelles,
perte d'accusé, jeton expiré, conflits, réponses invalides et droits distants. Des sessions PostgreSQL
indépendantes vérifient le bail et le rejet d'une réponse après changement de configuration.
Les échecs conservent le cache, le curseur et leur journal sans secret.
Les scénarios de synchronisation protègent l’intervalle commun des agendas d’une connexion
(2 h par défaut), les anciennes échéances courtes, les écritures en attente et les reprises
après erreur ou interruption sans polling anticipé. Les contrôles HTTP couvrent les valeurs
entières, la persistance et les droits. `connections-loading.spec.mjs` exerce le paramètre
standard de la connexion, sa réouverture et l’absence de lecture des agendas. L’ancien
diagnostic listant agendas et tâches dans la connexion est retiré ; les liens et historiques
restent couverts sur la page Agenda par `calendar.spec.mjs`, y compris les tentatives en
direct, leur conservation et la réouverture après erreur, sur mobile et bureau.
La découverte depuis la racine DAV suit le compte puis son espace de calendriers, sans
confondre les espaces des groupes de délégation, quel que soit l’ordre des réponses.
Le même scénario protège les écritures et la reprise après une redirection DAV.
Le fournisseur synthétique utilise une IPv4 privée via le véritable résolveur du transport.
`test_transport.py` vérifie les lectures HTTPS sur IPv4/IPv6 publiques et privées, l’épinglage
DNS, les redirections et la confidentialité des identifiants. Les adresses spéciales restent
refusées, y compris en IPv4 mappée et parmi des réponses DNS mixtes.
`test_native.py` couvre CRUD local, historique, révisions, exceptions et scission de série,
indépendance entre navigation et actions, admissions perdues, résultats et relances idempotentes.
`test_ical.py` couvre annulation, dates exclusives et fuseaux lors des changements d'heure.
`test_volume.py` charge 10 000 et 100 000 événements synthétiques, vérifie les fenêtres complètes
de plus de 1 000 occurrences et l'absence de parsing de source pendant une lecture chaude.
`test_source_domain_boundaries.py` protège les consultations, mutations et conflits HTTP par
privilège et périmètre. Les anciennes attentes de lecture réseau directe, de réécriture du flux
natif et de compatibilité des anciens réglages sont retirées : le contrat est désormais local,
sans données historiques à migrer. La qualification d'un serveur Nextcloud réel est distincte.

`app/services/tests/test_capabilities.py` vérifie l'unicité du protocole par capacité,
la cohérence avec les configurations, les identifiants personnalisés conservés lors des
modifications et exports/imports, et la reprise de la migration Rust avec Atlas après un
réglage historique invalide, sans écrasement des choix existants ni réécriture au rejeu.
`app/connection/tests/test_mcp_oauth.py` vérifie que la migration Rust rétablit le mode
OAuth sans refaire la demande au fournisseur, sans modifier les autorisations chiffrées
et sans écraser un choix Bearer explicite.
`app/services/tests/test_protocols.py` vérifie la reprise Atlas de la migration Rust
Mail/Agenda, y compris les identifiants de connexion, paramètres chiffrés, réglages
personnalisés, politiques et historiques. Un réglage de protocole enregistré avant la
reprise est préservé.
`app/services/tests/test_file_indexing.py` vérifie la réconciliation Rust des
paramètres Services, la conservation des valeurs forcées et des références aux
secrets, la reprise après une configuration invalide et le refus d’écraser une
édition concurrente.
`app/services/tests/test_builtin_merge.py` vérifie le transfert Rust des droits
et de l’historique des anciens outils. Un conflit ou une autorisation encore
ouverte annule le transfert, une connexion recréée pour un agent archivé reste
inactive, et les politiques de ressources étrangères au transfert sont conservées.
La fusion Audio, Image et Recherche y couvre aussi un lien composite avec
suppression en cascade absent du modèle ORM, la reprise après retrait explicite
du lien et la conservation des accès propres à chaque agent.
La fusion Administration et Voix y couvre les conflits de délégation,
d’activation et de réponse automatique, les autorisations réaffectées et
les connexions archivées. `core/dbadmin/tests/test_fresh_schema.py` vérifie
l’ordre des fusions et renommages Services avant la proposition de l’assistant
au démarrage Rust. `app/agent/tests/test_native_default_agent.py` couvre la
reprise de cette proposition depuis DbAdmin et l’inscription après une
annulation transactionnelle, sans accorder de droits sur les documents privés.
`system-services.spec.mjs` couvre aussi le sélecteur avec bouton « + », le refus des doublons,
la reprise après échec du catalogue et la réouverture d'une entrée de plugin issue du catalogue.

`app/agent/tests/test_operating_instructions.py` vérifie l'édition, la désactivation et la
réinitialisation du guide commun aux tâches, conversations et voix, la conservation des
instructions spécifiques et le gel des prompts du Lab. `app/lab/tests/test_operating_benchmark.py`
vérifie les contrats réels des références, la détection des effets manquants, l'équivalence
des heures et le regroupement statistique des répétitions/traductions avec exclusion des
pannes. `test_reference_corpus.py` couvre leur import authentifié et leur persistance.
La [campagne avant/après](lab-reference-corpus.md)
utilise de vrais modèles avec des outils simulés ; ses scores ne prouvent pas les effets métier.
Les cas de limites conversationnelles imposent une tentative en Task lorsque les moyens sont
inconnus et protègent interdictions, choix humains, priorité Process et lectures directes.
Leurs mutations retirent un appel requis ou ajoutent une Task interdite pour vérifier les
oracles. Le bench peut reprendre les prompts complets d'une référence antérieure, mais refuse
une comparaison si modèle, effort, entrées, outils, réponses ou oracles diffèrent. Les tests
de composition couvrent l'injection unique de la politique et le même contexte de capacités
pour texte, voix par tours et voix temps réel. Aucun de ces jugements n'est ajouté au runtime.
`test_executor_outcomes.py` reproduit aussi le défaut d'égalité brute entre arguments soumis
et valeurs par défaut liées par le framework. Les anciennes références fournissaient les
arguments explicitement ; les nouveaux cas couvrent leur omission et les vraies divergences.

`app/goal/tests/test_autonomous_goal.py` vérifie avec PostgreSQL la poursuite sans revue ni
pause automatique, la conservation du suivi et du résultat Task, les décisions périmées,
les baux, les pauses humaines et le retrait des anciennes pauses de supervision.
`test_review_retirement.py` vérifie avec PostgreSQL et le vrai Atlas la suppression du lien
de revue, le nettoyage idempotent des marqueurs, le rollback et la conservation de toutes les
tâches et de leur état. Les anciens tests d'annulation des revues sont retirés : ces tâches
ne sont plus pilotées par les objectifs. Le schéma de synthèse générative inutilisé et ses
tests spécifiques sont retirés ; les mises à jour du suivi et l'adaptateur JSON générique
conservent leur couverture.
`test_decision_monitoring.py` impose un seul choix natif, sans modèle texte ni repli.
`test_goal_runner.py` conserve les contrôles de coûts, de scheduling et de reprise ; un échec
du monitoring conserve son diagnostic sans bloquer le Goal. Les attentes de revue obligatoire,
de synthèse générée et de pause sur blocage sont retirées selon la décision 0296.
`test_supervision_benchmark.py` mesure sept scénarios du contrat courant en base isolée, avec une
frontière modèle scriptée ; ses prix synthétiques ne sont pas des économies mesurées.
Dans le backend de développement,
`python -m scripts.qualify_goal_autonomy --output /tmp/goal-trial.json --max-cost 1` exerce six
cas synthétiques sur le modèle décisionnel configuré, sans génération de suivi ni repli texte.
Les attentes restent hors du prompt ;
`--prompt-file` permet une référence antérieure. Le rapport conserve empreintes, décisions,
coût et durée ; échec ou budget dépassé rendent le code de sortie non nul. Cette qualification
porte sur le jugement réel, pas sur la résolution autonome complète avec outils.

`app/conversation/tests/test_process_input_provenance.py` vérifie la séparation entre audit
et contexte IA : rejet des chargements ORM implicites, absence dans les réponses ordinaires
et prompts identiques même avec un gros audit en base. Les corrections/historiques restent
atomiques et sans doublon ; les droits HTTP, les accès révoqués et la filiation PDF/image sont
exercés avec des ressources réelles synthétiques. Le parcours de performance conserve deux
appels IA auxiliaires ; la journalisation ajoute cinq lectures SQL au scénario de référence
(99 → 104). Ce chiffre ne qualifie pas la latence d'un fournisseur réel.

`app/conversation/tests/test_process_outputs.py` couvre la restitution des sorties typées
et historiques : résumé conservé, valeurs nommées, fichiers imbriqués dédupliqués, refus
d'accès et timeout sans perte des autres résultats ni renvoi de la notification. Le parcours
`app/chat/tests/test_attachment_http.py` vérifie avec de vraies ressources la réponse Process,
sa réouverture, les cartes de pièces jointes, le téléchargement et le refus d'un fichier privé.
`chat-internal-attachments.spec.mjs` vérifie que les valeurs et les cartes fichier/document
de la réponse restent visibles ensemble sur mobile et bureau.

`app/conversation/tests/test_direct_process_inputs.py` couvre les contributions structurées,
droits HTTP, révisions dépassées, dépôts réels, conservation des autres données après disparition
d'un fichier, confirmation d'une valeur inchangée après erreur, reprise par l'agent et lancement unique sans
extraction IA. Les parcours `native-processes.spec.mjs` exercent saisie, dépôt, conservation
du brouillon face à une révision concurrente et démarrage du même run sur mobile/bureau.
`app/file_share/tests/test_operation_memos.py` vérifie la réutilisation réelle des conversions,
les clés liées au contenu/paramètres, les droits vivants, l'expiration, le rafraîchissement
des recherches et la limite de 200 reçus par agent.

En développement, `python -m scripts.qualify_process_inputs --output /tmp/trial.json`
dans le conteneur backend effectue au plus huit appels sur le modèle conversationnel configuré
(`--llm-id` permet un autre candidat). Le corpus est entièrement synthétique et les attentes
restent hors du prompt : bénéficiaire distinct du demandeur, absence, annulation, changement de
sujet, date ambiguë, lancements multiples, absence de consentement et sources contradictoires.
Le rapport conserve résultats, coût, durée et empreintes du prompt/corpus ; tout échec produit
un code non nul. L'essai ne crée aucun run métier et qualifie le mécanisme d'analyse, pas le
parcours complet du contrôleur ni tous les modèles. Ne pas le lancer dans la suite automatisée.

`app/conversation/tests/test_process_input_reliability.py` et
`app/process/tests/test_input_preparation_contract.py` couvrent les valeurs limites et les
refus de coercition, l'absence de perte lors des mises à jour concurrentes, l'attente de verrou
interrompue, les défauts devenus indisponibles, les null imbriqués et les reçus rejoués après
suppression d'une source. Une nouvelle contribution, un retrait d'accord ou un changement
de périmètre ne peut pas reprendre une ancienne autorisation. Les valeurs ajoutées après
analyse conservent le contrôle final de leurs paramètres. Les URI doivent provenir de
références exactes et autorisées ; les questions de l'assistant ne font pas preuve.
Le test `test_process_input_performance.py` mesure un parcours complet avec base réelle et
fournisseur synthétique : une demande, deux relectures, un complément de valeurs, démarrage
et rejeu. Il borne les lectures SQL et les appels auxiliaires IA. Les ressources partagées
par 1, 10, 50 et 200 champs ne nécessitent qu'une lecture de métadonnées par lot ; l'appel
suivant revérifie les droits. Ces mesures ne qualifient pas la latence d'un fournisseur réel.

Les tests du store Goals vérifient le chargement différé des cycles, le regroupement des
événements en lots sans chevauchement, la récupération après erreur, les réponses tardives,
la fermeture et le retour direct à la dernière page disponible. `goals.spec.mjs` exerce les
composants réels sur mobile et bureau : ouverture/réouverture, erreurs et réessais, droits,
conservation du brouillon et de sa révision face à une mise à jour concurrente. Les captures
incluent les thèmes clair et sombre. Les tests du runner comparent les lectures SQL avec
1 et 25 Goals affectés à un agent occupé, puis conservent la vérification sous verrou avant
création d’un cycle et le parcours d’un autre agent disponible. Le suivi reste présent dans
le prompt du cycle, sans lecture supplémentaire pour reconstruire la demande d’origine.
Le scénario de migration différée attend le code de sortie bloquant déjà imposé par DbAdmin ;
il continue à vérifier la reprise sans perte des contenus, droits et classements.

`app/conversation/tests/test_process_inputs.py` exerce la collecte d'entrées natives v2
dans un run en attente : reprise sur plusieurs messages puis démarrage du même identifiant,
absence d'activités et de job avant complétude, état d'attente visible à l'agent, valeurs connues, faux/zéro/défauts,
pièces jointes et date de naissance, null explicitement confirmé, refus des mauvais
formats/dates, isolation des participants, annulation et changement de sujet. Les scénarios
couvrent aussi les résultats IA périmés, une panne fournisseur, la relance pronominale
avec l'historique réel et le rejeu sans deuxième exécution. Seul le fournisseur IA externe
est simulé ; persistance, contraintes et admission Process sont réelles.
Les scénarios de suivi des runs couvrent les cartes de variables, les valeurs absentes/nulles
et l'ouverture/téléchargement des fichiers. Les anciennes assertions sur le tableau de variables
et le JSON global sont retirées ; la conservation des valeurs et l'inspection technique des
activités restent couvertes. Les tests backend vérifient les droits parent et leur révocation
pour les aperçus de variables, avec des fichiers réels synthétiques.

Les suites `app/process/tests` vérifient le registre unique des variables du processus,
sa conservation en BPMN, les valeurs indépendantes par run, le contrat figé après une
modification de définition et les mises à jour partielles sans réapplication des défauts.
Elles couvrent les types, les réponses humaines, les boucles, les sous-processus, les conflits,
les reçus et les refus d'accès. Le parcours `native-processes.spec.mjs` vérifie l'enregistrement,
les brouillons invalides et le réordonnancement du registre, ainsi que les valeurs absentes,
nulles, simples et imbriquées dans le suivi d'un run.
`test_wait_events.py` vérifie l’import et l’export d’une attente Message BPMN,
la persistance du QName ainsi que le refus d’une référence homonyme ou d’un
appelant non autorisé. Chromium vérifie l’inspecteur, le refus d’un signal avec
le mauvais identifiant et la reprise de l’exécution avec le bon message.
`test_bpmn_message_dispatch.py` vérifie l’émission durable, l’arrivée tardive du
destinataire, les messages corrélés et l’isolation des collaborations et des
propriétaires. Chromium lance les deux participants et vérifie la reprise sans
signal manuel pour les événements intermédiaires et les tâches Send et Receive.
Les tests backend vérifient aussi la réception face à un minuteur et l’émission
par instance de tâche.
`test_bpmn_message_data.py` vérifie l’aller-retour XML des associations, le refus
des types incompatibles, la conservation du contenu après reprise et l’écriture
dans la variable destinataire. Chromium affiche cette variable et vérifie la
valeur finale après une livraison automatique.
Les cas de données structurées couvrent les types qualifiés préservés à
l’export, les objets imbriqués, les collections et le refus des éléments de
type incompatible. Chromium vérifie aussi la livraison d’un objet imbriqué.
Les transformations couvrent une expression constante, la combinaison de
plusieurs propriétés, l’attente d’une source et l’écriture d’un résultat
d’un autre type. Chromium vérifie l’extraction du numéro de commande.
Les affectations vérifient l’ordre d’exécution, la modification ciblée d’un
objet et d’un tableau, le refus des cibles ambiguës et la reprise. Chromium
vérifie qu’une affectation importée écrit le numéro du message reçu.
Le test de corrélation BPMN vérifie les deux champs d’une clé composite,
la mise en attente d’une livraison ambiguë et sa reprise après modification
des données d’une exécution destinataire. Une extraction invalide sur un
flux empêche la mise en file de tous les flux de la même émission.
Le cas structuré lit un champ imbriqué et distingue deux messages dont
les types XSD qualifiés diffèrent.
`test_bpmn_message_start.py` couvre la sélection du début Message, la coexistence
avec un début manuel, les destinataires absents ou ambigus et le retour arrière
lors d’un échec d’admission. Chromium vérifie le refus d’un lancement manuel et
la création d’une seule exécution après l’envoi.
Le scénario corrélé démarre deux commandes par événement Message, tâche
Receive ou passerelle exclusive. Il vérifie la restauration du premier
message lors d’une relance compatible, le refus d’une révision incompatible
et le routage des réponses reçues dans l’ordre inverse, avec une clé ajoutée.
Plusieurs débuts d’une Conversation explicite rejoignent le même run en file
ou en attente, y compris quand des workers concurrents livrent les messages.
Le test vérifie la relance des débuts acceptés et l’isolation des clés différentes
et des débuts qui ne partagent pas cette Conversation.
Les mêmes scénarios couvrent deux flux attachés au pool, une combinaison
de flux vers un début et vers un pool, et deux pools partageant la même
définition. Ils testent la lecture du Message depuis l’émetteur, la
concurrence, l’isolation des pools et le rejeu dans le pool d’origine.
Chromium vérifie l’ouverture de deux débuts dans une seule exécution
quand les deux flux visent le même pool.
`test_bpmn_receive_start.py` vérifie l’attribut BPMN `instantiate`, la coexistence
avec un début manuel, la sauvegarde et la consommation du premier message.
Chromium vérifie le refus du lancement manuel et le démarrage de l’exécution
avec la valeur reçue.
`test_bpmn_event_gateway_start.py` vérifie l’aller-retour XML d’une passerelle
événementielle instanciante, le refus des connexions invalides et l’exécution
indépendante de la branche sélectionnée par chaque message. Chromium vérifie
la passerelle affichée et son chemin d’exécution.
Le cas parallèle vérifie l’admission concurrente, l’isolation de deux valeurs
de corrélation et la reprise des branches après recréation du moteur. Avec
les clés BPMN, il couvre les clés supplémentaires propres à chaque branche,
les valeurs partagées contradictoires et le rejeu des règles de corrélation.
Chromium vérifie qu’une seule exécution reçoit les deux messages corrélés.
Les scénarios de relance couvrent la réception partielle, le rejeu des messages
acceptés, la révision incompatible et le contrôle d’accès. Chromium relance
un processus annulé après la réception des deux messages.
`test_bpmn_message_subprocess.py` couvre la livraison à une portée imbriquée,
le traitement interruptif et les déclenchements successifs en mode non
interruptif. Chromium modifie le mode du début Message et vérifie l’arrêt
de la branche active avec la valeur reçue.
`test_bpmn_message_boundary.py` couvre l’attachement XML, l’interruption
limitée à l’activité, la poursuite du flux normal en mode non interruptif et
la fin de l’attente après l’activité. Chromium enregistre le mode et vérifie
la branche de bordure et le contenu reçu.
`test_bpmn_message_events.py` vérifie les associations XML des débuts et fins
Message, la conservation des références lors d’une modification du graphe et
la livraison par jeton. Chromium vérifie les variables liées dans l’inspecteur
et le transfert de données de la fin Message au début Message.
Les scénarios de sous-processus événementiel Multiple et Parallel Multiple
dans `test_bpmn_message_subprocess.py` vérifient les trois familles de
déclencheurs, les données reçues, la reprise des groupes et l’interruption
limitée à la portée après réception du dernier déclencheur. Chromium importe
le diagramme, livre deux Messages et vérifie le reçu d’attente et le
déclenchement unique du sous-processus.
`test_bpmn_multiple_catch.py` couvre les trois familles de déclencheurs
dans le flux normal et après une passerelle événementielle. Il vérifie la
transmission des données, le
rejeu après reprise et la victoire d’une autre branche pendant l’attente.
Chromium importe le diagramme et livre deux Messages pour vérifier
qu’une seule branche est empruntée après la seconde réception.
Les versions intermédiaires de `test_bpmn_message_events.py` et
`test_bpmn_compensation.py` vérifient les associations, les opérations du
même Message, l’absence d’émission partielle, la reprise et la continuation
après Message, Signal, Escalation ou Compensation. Une Escalade interruptive
écarte le chemin normal. Chromium ouvre le diagramme et vérifie le résultat
des deux destinataires et la continuation de l’émetteur.
Les scénarios qui combinent des émissions et un Link vérifient la reprise
au récepteur par occurrence, les références qualifiées dans une révision
multifichier et le renommage local sans perte des autres résultats.
`test_bpmn_multiple_boundary.py` vérifie les trois déclencheurs, les données
reçues, les modes interruptif et non interruptif, la fermeture de l’activité
et l’isolation des reçus de deux occurrences simultanées. Chromium modifie
l’interruption, rouvre le diagramme et vérifie l’arrêt au second Message.
Le début Multiple vérifie les définitions incorporées et référencées.
Les réceptions Message et Signal démarrent des exécutions indépendantes
après reprise et écrivent chacune dans la propriété associée à leur port.
Chromium ouvre le diagramme du destinataire et vérifie les deux
déclencheurs sur le même événement de début.
La fin Multiple couvre l’ordre des ports et des résultats, les définitions
partagées, la réédition du XML et l’émission de chaque Message par jeton.
L’échec d’un flux laisse toutes les émissions du jeton absentes. Chromium
affiche la fin dans l’éditeur Processus et vérifie l’exécution des deux destinataires.
Une fin Multiple Message et Signal vérifie le contenu propre à chaque
résultat, la reprise du sous-processus dans sa propre portée, le démarrage
Signal d’un autre processus et l’absence de diffusion partielle en cas
d’échec du flux de message.
Les résultats partageant un Message vérifient la conservation des opérations
dans le XML, la livraison du bon contenu, le refus d’un pool ambigu et la
revalidation des révisions destinataires. Les tests vérifient aussi les
livraisons indépendantes après reprise pour une opération identique, une
opération absente ou un mélange des deux. Chromium couvre un Message avec
un Signal, deux opérations sur le même Message et deux livraisons vers le
même événement de début.
La fin Multiple avec Escalade vérifie le contenu typé, les gestionnaires
locaux interruptifs et non interruptifs, la reprise sans nouvel envoi et
l’attente de l’acquittement de l’appelant. Une destination Message invalide
empêche aussi l’Escalade. Chromium vérifie le destinataire et le gestionnaire.
La fin Multiple avec Erreur vérifie les déclarations incorporées et partagées,
le détail typé dans le reçu du gestionnaire local ou de l’appelant, le cas sans
gestionnaire et l’absence d’effets si le flux Message échoue. Chromium vérifie
que le gestionnaire et le destinataire du message terminent chacun une fois.
La fin Multiple avec Terminate vérifie ses déclarations incorporées et
partagées, le port du Message, l’arrêt à la racine ou dans un sous-processus,
et la conservation d’un seul envoi lors de la reprise d’un arrêt en attente.
Un flux Message invalide empêche la Terminaison. Chromium vérifie les
destinataires Message et Signal ainsi que l’arrêt de la branche temporisée.
La fin Multiple avec Cancel vérifie le contenu du Message, les déclarations
d’annulation incorporées ou partagées et le refus hors d’une transaction
avec bordure Cancel. Le moteur conserve une seule émission après reprise et
attend la compensation avant d’ouvrir la branche d’annulation. Chromium
vérifie les destinataires Message et Signal et l’ordre de la compensation et
de l’annulation.
La fin Multiple avec Compensation vérifie une définition incorporée ou
partagée, le refus d’une activité hors portée, les demandes synchrones ou
asynchrones et l’absence de nouvel envoi ou de nouvelle compensation après
reprise. Chromium vérifie les deux destinataires et la poursuite du flux
parent après le gestionnaire de compensation.
Les fins qui combinent Compensation et Escalade vérifient les deux
déclarations XML, le traitement local non interruptif et la reprise avant
une Escalade interruptive ou propagée à l’appelant. Chromium vérifie la
compensation avant l’interruption du sous-processus et les deux destinataires.
Les fins qui associent Compensation à Error, Cancel ou Terminate vérifient
l’arrêt du travail actif, la reprise pendant la compensation et l’absence de
doublon lorsqu’un même résultat est demandé explicitement et par Cancel.
Chromium vérifie aussi qu’une Terminaison dans un sous-processus laisse le
parent reprendre après la compensation demandée.
Les fins qui associent Terminate à Cancel ou Error vérifient l’aller-retour
XML et l’arrêt du travail actif. Après reprise, la transaction passe par la
bordure Cancel une seule fois après compensation, ou le gestionnaire reçoit
l’Erreur et ses données. Chromium couvre les deux interruptions et les
livraisons associées.
Les scénarios où deux pools partagent un processus vérifient le démarrage
sur le pool destinataire, la conservation du participant lors d’une relance
et le rejet d’une sélection incompatible. Le parcours Chromium lance deux
attentes via l’API et vérifie que seul le pool destinataire reprend.
`test_bpmn_message_dispatch.py` couvre aussi plusieurs réceptions possibles
pour le même Message dans un pool. La livraison attend une réception active
unique, qu’il s’agisse d’une attente intermédiaire ou d’un événement de
bordure. Le message reste en attente quand plusieurs réceptions sont actives
dans une exécution ou dans deux exécutions. Chromium vérifie que le flux
adressé au pool réveille l’unique tâche de réception active.
`test_bpmn_message_start.py` vérifie le choix du début pour un flux adressé
au pool quand deux participants utilisent le même Message. Un flux direct
vers l’autre début désigne son émetteur, y compris un pool sans processus
décrit. Chromium vérifie l’import et le démarrage par le seul chemin choisi.
La même suite vérifie deux opérations définies pour le même Message et le
même émetteur, le démarrage par événement ou tâche Receive, la qualification
des opérations importées et la conservation des références après édition.
Un changement d’opération dans le modèle destinataire rend la livraison
incompatible. Chromium vérifie le démarrage de la seule branche associée
à l’opération émise.
`test_bpmn_signal_events.py` couvre les références XML, la diffusion durable
vers plusieurs occurrences en attente, l’isolation par espace de noms et
propriétaire, les attentes tardives et la concurrence avec un Timer. Il vérifie
aussi l’interruption ou la poursuite de l’activité et de la portée, et l’émission
au dernier événement de fin. Chromium vérifie la reprise automatique de plusieurs
exécutions et le mode d’interruption enregistré pour une bordure et un début Signal.
Les débuts Signal à la racine couvrent l’admission par abonnement, la révocation
par modification du déclencheur, la relance et l’échec d’admission sans exécution
partielle. Chromium vérifie l’enregistrement du début et son lancement automatique.
`test_bpmn_signal_data.py` vérifie les associations directes, la conservation
du type et de la valeur sur les livraisons en attente, et les refus de types
incompatibles. Le parcours Chromium du début Signal vérifie la variable liée
et le transfert d’une valeur booléenne `false`.
Le parcours de création Signal sélectionne une déclaration importée sans
référence, crée une seconde déclaration et la réutilise sur une branche de
passerelle instanciante. Après réouverture, l’émission lance une seule exécution
et franchit la branche attendue. `test_bpmn_event_gateway_start.py` couvre aussi
les branches mixtes Message, Signal et Timer, le départage des attentes recevant
le même Signal, la compatibilité des données et la relance. Le parcours Chromium
relie la branche temporisée et observe une exécution distincte pour chaque
déclencheur, Signal et Timer.
`test_bpmn_link_events.py` vérifie les allers-retours XML None et Link, la portée
des références Link, plusieurs émetteurs vers une arrivée et une convergence
inclusive à travers un Link après redémarrage. Chromium modifie et rouvre le
graphe importé, puis vérifie que l’exécution traverse les deux événements Link.
La validation de modèle refuse les raccordements inversés, les noms manquants,
les récepteurs en double et les références à un autre niveau. Un test de
persistance vérifie qu’une définition importée incompatible laisse la révision
et ses dépendances intactes. Un second test exécute une paire dont les deux
définitions ont le même identifiant dans des espaces de noms différents,
après validation, modification et enregistrement du graphe. Il vérifie le
refus d’une révision obsolète, d’un acteur sans accès et d’une suppression
qui laisserait une dépendance invalide. Chromium valide, enregistre, rouvre
et exécute une paire Link qui référence un fichier importé.
Le parcours de l’activité d’appel vérifie que chaque flux entrant conserve le point de départ choisi pour le processus appelé, de l’enregistrement à l’exécution.
`test_bpmn_terminate.py` vérifie les définitions BPMN locales et référencées,
l’arrêt au premier jeton, la reprise pendant l’arrêt d’une tâche et l’isolation
du sous-processus ou de l’instance concernée. Le parcours Chromium enregistre
l’événement puis vérifie l’interruption d’un minuteur parallèle.
`test_bpmn_error_end.py` vérifie les références d’erreur BPMN, la priorité du
code exact, la propagation par des sous-processus et appels imbriqués, l’arrêt
avant remise à la bordure et le code de l’échec non capturé. Le parcours
Chromium enregistre une fin Error et vérifie la branche de bordure exécutée.
`test_bpmn_event_subprocess.py` vérifie le XML d’un début Error interruptif,
la priorité sur une bordure, la reprise pendant l’arrêt d’une tâche,
la propagation d’une nouvelle erreur vers l’extérieur et le contexte de
l’instance courante. Les parcours Chromium couvrent l’enregistrement, la
réouverture et le déclenchement du sous-processus.
`test_bpmn_event_timer.py` vérifie les formes XML du début Timer, la
durabilité de l’échéance, l’exécution parallèle, l’interruption confirmée,
la fermeture de la portée et les délais indépendants de chaque instance.
Il couvre également les intervalles ISO ancrés, les mois, l’import sans
extension Galaris, le rattrapage à la reprise et l’arrêt des déclenchements
quand le flux principal a terminé.
Les expressions XPath couvrent les trois formes de minuteur, les résultats
invalides, les variables typées et la reprise de l’échéance armée.
Chromium vérifie l’enregistrement et l’exécution des minuteurs interruptifs
et récurrents.
`test_bpmn_timer_boundary.py` couvre la notation XML et BPMN DI de la
bordure, la reprise d’un cycle, l’attente de la fin de ses branches et la
convergence avec le flux normal. Il vérifie aussi l’arrêt confirmé de la
tâche associée et de toutes les instances d’un sous-processus. Chromium
vérifie la création, la réouverture et l’interruption effective avec une
durée XPath calculée à partir d’une variable du processus.
La suite vérifie aussi que la passerelle parallèle consomme une arrivée par
entrée, conserve les arrivées excédentaires après reprise et attend une entrée
manquante. Elle couvre la convergence implicite de cycles répétés et le
rattachement à toutes les activités concernées. Chromium crée puis rouvre
une passerelle et exécute deux franchissements d’une passerelle mixte après
import et enregistrement du BPMN.
`test_bpmn_exclusive_gateway.py` vérifie l’ordre des flux à l’aller-retour
XML, le premier résultat vrai, le repli, les erreurs de routage et l’accès
aux variables typées. Une convergence à deux entrées transmet chaque arrivée,
y compris après reprise. Chromium vérifie la création et la réouverture,
puis l’ordre réellement exécuté après édition d’une passerelle importée.
`test_bpmn_inclusive_gateway.py` couvre les branches simultanées, le
repli et les erreurs. Après une reprise, la convergence distingue une
entrée vide encore accessible, une entrée déjà alimentée que le même jeton
peut atteindre et une branche qui quitte la convergence. Chromium édite le
flux par défaut d’une passerelle importée et vérifie les deux branches lancées.
`test_bpmn_complex_gateway.py` couvre l’aller-retour XML, le décompte par
entrée, la consommation d’un seul jeton par entrée et le réarmement local
après reprise. Il vérifie les arrivées tardives, le contournement d’une
entrée et le réarmement avec ou sans sortie. Chromium modifie la condition
d’activation et le flux par défaut d’une passerelle importée, puis les rouvre.
Les scénarios de **Synchronisation** vérifient les trois réglages après export
et import, puis le déclenchement de la tâche avec deux liens distincts malgré
un doublon et une troisième arrivée tardive. Chromium sauvegarde et rouvre
chaque mode depuis le même nœud.
`test_bpmn_activity_flows.py` couvre l’export des conditions et du défaut
BPMN, la validation des références de flux et le routage selon le résultat
intégré. Il vérifie la combinaison des sorties, les erreurs avant admission
et le routage unique à la fin d’une activité multi-instance. Chromium
modifie le défaut et la condition d’un sous-processus importé, puis exécute
les chemins enregistrés.
`test_bpmn_sequence_cycles.py` couvre le flux de retour sans marqueur
propriétaire, les trois occurrences distinctes d’une activité avec reprise
durant le minuteur et la fin sous condition. Il vérifie également qu’une
activité BPMN à deux entrées traite chaque arrivée. Chromium crée et rouvre
un retour dessiné et exécute un cycle importé jusqu’à l’événement Terminate.
`test_bpmn_implicit_events.py` couvre la conservation des débuts et fins
implicites dans le XML, l’attente de plusieurs chemins après une reprise, les
convergences terminales et les entrées multiples des sous-processus répétés.
Chromium retire les événements dans l’éditeur, rouvre le diagramme enregistré,
exécute le modèle implicite et rétablit un début et une fin.
`test_bpmn_explicit_starts.py` couvre les débuts alternatifs, la sélection
figée avant reprise, le rejet d’une répétition incohérente et les entrées
propres à chaque événement. Chromium ajoute un deuxième début, enregistre le
diagramme et vérifie le chemin exécuté par le lancement API.
`test_bpmn_call_starts.py` vérifie l’aller-retour de la référence d’appel et
du début par flux entrant, la création des enfants après une reprise, les
appels multi-instances et le rejet d’un début absent. Chromium sélectionne
deux débuts dans l’éditeur et vérifie les chemins des enfants.
`test_bpmn_document.py` vérifie la sélection d’un processus dans une
collaboration, la conservation du second processus et de ses diagrammes lors
d’une modification, la restauration et l’exécution de la révision figée.
Il couvre aussi les droits d’édition des collaborations, les conflits de
révision et la suppression conjointe d’un participant et de son flux. Les
références conservées bloquent la suppression, les figures associées sont
retirées et la version précédente est restaurable. Chromium ajoute et retire
un participant et son flux via l’API, enregistre le graphe et lance le processus.
Le parcours Chromium ouvre aussi un ancien lien vers l’éditeur et vérifie le
téléchargement du XML enregistré.
Les tests de validation rejettent un flux dans un même
pool, un événement dans le mauvais sens et les connexions supplémentaires des
événements Message simples. Ils couvrent le début Message à plusieurs entrées,
les événements multiples, le pool principal sans bordure et la conservation
des connexions historiques.
`test_bpmn_conversations.py` couvre les groupes imbriqués, les appels vers
une conversation globale, les liens vers des pools ou activités, la conservation
des clés et associations et le retrait de leurs objets BPMN DI. Il vérifie les
droits d’écriture, les conflits et la restauration.
`test_bpmn_imports.py` couvre les imports BPMN directs, indirects et cycliques,
les identifiants partagés entre fichiers, les types des références et
l’appartenance aux pools. Une édition invalide d’un fichier importé laisse la
révision publiée et ses sources intactes.
Une édition de flux relie deux pools qui partagent un processus importé, puis
vérifie les références qualifiées, le retrait de l’ancien ancrage BPMN DI et la
conservation des fichiers. Une extrémité absente ou ambiguë laisse la révision
en place.
Les tests de validation des appels de conversation couvrent un appel local
imbriqué et un appel importé. Ils refusent une association sans cible d’appel
ou avec un participant étranger à l’appel ou à la collaboration appelée.
Le parcours HTTP vérifie les droits, la création,
le refus d’une révision invalide ou périmée et la restauration des fichiers
d’une collaboration multifichier. Il vérifie aussi la création d’une révision
quand seul un fichier importé change et la conservation des fichiers pendant
une édition du modèle principal. Deux exécutions conservent leurs sources
respectives après la suppression d’une ancienne révision.
`test_bpmn_import_execution.py` exécute l’envoi, la reprise et le démarrage
par un Message déclaré dans un import. Il vérifie les identifiants homonymes
de processus, d’activités et de flux dans des fichiers différents. Les
tâches peuvent déduire le Message du flux importé. Le test vérifie le choix
du flux quand le processus désigne sa collaboration de définition.
Deux clés de corrélation
homonymes acheminent chacune la valeur à l’instance correspondante. Il
couvre aussi un début Signal qui reçoit
une valeur typée issue d’un import indirect, une erreur reçue par son événement
de bordure et le recalcul d’un début Timer quand seule sa source change.
`test_bpmn_callable_imports.py` exécute des appels vers un Process local ou
importé et vérifie les chemins d’un appel imbriqué avec des imports circulaires
après une révision, un archivage et un redémarrage. Il couvre la reprise
après perte du reçu d’admission, l’interception d’une erreur, la relance
du processus appelé, le refus d’une cible inexécutable et l’annulation du
run enfant.
`test_bpmn_call_data.py` couvre l’aller-retour XML des ports, les types
importés, les entrées disponibles au lancement ou produites après une attente,
la remise en correspondance des noms au retour et la reprise après
redémarrage. Il vérifie le refus d’une interface incompatible avant le
lancement du processus appelé et l’absence d’intégration d’un résultat incomplet.
Les scénarios XPath vérifient la combinaison de plusieurs sources, une entrée
obtenue par affectation sans source déclarée, l’ordre des affectations au retour,
et l’intégration atomique des sorties. L’édition XML préserve les identifiants et
les espaces de noms des expressions.
Les ensembles de ports couvrent la priorité XML, l’attente, les entrées et
sorties facultatives, les liaisons entre ensembles et la reprise. Une sortie
incompatible avec l’ensemble sélectionné laisse les données de l’appelant intactes.
`test_bpmn_global_tasks.py` couvre les tâches globales locales et importées,
les contrats de ports, les éléments non opérationnels et l’exécution du script
par le moteur isolé. Il vérifie la révision admise après modification et reprise
et l’absence d’intégration si une sortie est incompatible.
`test_bpmn_global_user_tasks.py` vérifie la priorité du rôle de l’appel,
l’affectation par XPath, les ports de la demande, les refus d’un tiers et
des réponses invalides, ainsi que le rejeu après reprise.
`test_bpmn_global_rule_tasks.py` vérifie la liaison à une opération de
Service, les droits et approbations, la conservation du résultat après
redémarrage, le refus d’une collection d’entrée mal typée et l’échec atomique
si le résultat ne respecte pas les ports.
La validation BPMN vérifie l’import et la restauration du
XML complet, le contrôle des conflits, les droits de lecture et
d’écriture et la conservation du minuteur après un enregistrement refusé.
Elle rejette un espace de noms cible absent, les identifiants XML invalides
ou en double et les déclarations d’exécution incorrectes. Le schéma BPMN
2.0.2 refuse aussi les éléments BPMN inconnus, les flux de séquence sans cible,
les formes BPMN DI sans dimensions et les imports sans emplacement. Les tests
vérifient le fichier et la ligne du diagnostic, le rejet d’une révision sans
modifier la définition enregistrée et la restauration d’un document historique.
Le test de révision historique vérifie aussi le refus dans l’éditeur de
collaboration, puis une sauvegarde réussie après réparation du BPMN.
La projection d’exécution rejette le même document à la création et à
la mise à jour. Après restauration d’une révision historique compilable,
son exécution se termine. Chromium vérifie qu’une erreur de schéma dans
un processus voisin bloque la validation et l’enregistrement, puis importe
le document réparé.
Les tests de raccordement refusent un flux entre deux processus, une
extrémité qui n’est pas un nœud BPMN, une entrée vers un début ou un événement
de bordure, une sortie depuis une fin et les connexions à un sous-processus
événementiel ou à une activité de compensation. Ils vérifient le passage
par un événement sur la bordure d’un sous-processus déplié, avec et sans
diagramme, le diagnostic d’un flux dans un document importé et le refus
d’une copie supplémentaire d’un flux historique invalide.
Les tests de routage refusent un défaut qui pointe vers un flux entrant,
une condition sur la seule sortie d’une activité et une condition sur une
sortie de début, de passerelle parallèle ou de passerelle événementielle.
Ils couvrent la conservation d’une expression portée par le flux par défaut.
Chromium vérifie le diagnostic d’une condition invalide dans un processus
voisin du processus sélectionné.
Les tests du graphe contrôlent le schéma du XML généré. Un scénario associe
un message typé par un schéma importé et une fin Erreur, puis recompile le
document généré pour retrouver les deux déclarations.
Un modèle de documentation qui partage le flux d’un destinataire exécutable
ne rend pas l’admission Message ambiguë. Le test de l’édition d’un processus
unique vérifie qu’une déclaration BPMN de catégorie est conservée dans le XML.
Un contrôle séparé a relu sans
changement 22 documents du corpus de référence BPMN MIWG. Il a renommé
chacun de leurs 39 processus en conservant le reste du document. Les
22 documents d’origine et les 39 résultats ont passé le schéma BPMN 2.0.2.
[Corpus BPMN MIWG](https://github.com/bpmn-miwg/bpmn-miwg-test-suite)
`test_bpmn_subprocess.py` vérifie l’aller-retour des sous-processus incorporés,
les débuts et fins implicites, l’imbrication et l’attente de tous les chemins
après une reprise. Chromium vérifie l’édition d’un corps importé vide et
l’exécution dans le run parent après enregistrement du diagramme.
`test_bpmn_standard_loop.py` vérifie l’aller-retour XML des boucles standard,
les modes de test avant et après le premier passage, la limite d’itérations,
les conditions XPath, la reprise moteur et l’arrêt de l’activité. Les scénarios
Chromium vérifient les réglages persistés et exécutent une tâche avec une limite.
`test_foreach.py` vérifie l’enregistrement, l’import BPMN, la restauration et le
traitement séquentiel d’un tableau, y compris les doublons, le tableau vide et
une erreur de type. Chromium vérifie l’insertion par les points de connexion
et la conservation des deux branches et des variables après réouverture.
`test_bpmn_multi_instance.py` vérifie l’aller-retour BPMN, la reprise des admissions
parallèles après interruption, l’isolation des convergences et l’annulation.
Les scénarios Chromium vérifient la sélection, l’enregistrement et la réouverture
des deux modes et des deux sources d’instances. Le parcours de bout en bout lance
le sous-processus parallèle enregistré dans l’éditeur.
Les mêmes suites vérifient les associations de données d’une tâche multi-instance,
la conservation de ses entrées et sorties et l’état agrégé avant la dernière
instance. Le parcours applicatif d’une tâche séquentielle traite un vrai tableau
et vérifie le résultat métier ainsi que la portée de l’élément courant.
`test_bpmn_call_collections.py` couvre les associations externes de
collection et les ports de chaque appel. Les scénarios exécutent les
appels séquentiels et parallèles, vérifient l’attente du tableau, la reprise,
l’ordre des résultats, le tableau vide et la conservation du XML après édition.
Les tests de cardinalité vérifient le langage de l’expression, la conservation
de son identifiant et de ses espaces de noms après édition, la lecture d’un
port BPMN de type collection et le refus des valeurs invalides avant toute
admission. Le nombre calculé reste fixe après modification des données puis
reprise du moteur, y compris entre lots parallèles. Le navigateur lance aussi
un sous-processus parallèle avec un nombre fourni à l’entrée du processus.
Le test de composant Chromium vérifie la saisie, le contrôle du champ vide,
l’enregistrement et la réouverture d’un calcul XPath.
Les tests de seuil d’achèvement vérifient l’aller-retour BPMN, la reprise
entre deux instances, les seuils sous et au-dessus du nombre prévu et la
poursuite unique du flux. Le scénario de bout en bout enregistre le seuil
dans l’éditeur puis vérifie qu’il s’applique lors de l’exécution.
Les conditions XPath couvrent les compteurs, les éléments courants, la
collection de résultats encore locale, la reprise dans les deux modes et
l’absence de publication si l’expression ne retourne pas de booléen.
Les tests vérifient que `numberOfInstances` égale la somme des instances
actives, achevées et terminées, y compris après `Terminate`. Le parcours
Chromium enregistre une cardinalité de quatre et vérifie l’arrêt au deuxième
achèvement.
Les notifications multi-instances vérifient la référence à la définition
Signal partagée, la livraison unique à la première fin ou à chaque fin,
les compteurs transmis, la reprise entre émission et livraison et
l’interruption de la boucle séquentielle ou parallèle.
Les signaux d’achèvement par défaut couvrent la validation XSD, l’aller-retour
XML avec définition intégrée ou partagée, l’enregistrement dans l’éditeur,
l’isolation entre deux occurrences concurrentes et l’association des compteurs
à une propriété BPMN.
Les parcours Chromium créent un signal au premier achèvement avec une bordure
interruptive et un signal nommé à chaque achèvement avec une bordure non
interruptive. Ils enregistrent, rouvrent et lancent les processus. Le test de
composant vérifie qu’une bordure par défaut reste en place durant la correction
d’un paramétrage invalide.
En mode `Complex`, plusieurs règles peuvent émettre le même Signal au même
achèvement. Les tests vérifient les valeurs distinctes, les démarrages Signal,
la reprise et l’annulation transactionnelle des émissions si une condition
ultérieure est invalide.
Le parcours Chromium crée deux règles qui émettent le même Signal après
un seul achèvement et vérifie les deux passages dans la bordure. Le test de
composant couvre l’annulation d’un brouillon, la suppression d’une règle et
la conservation des associations importées. Le test backend valide un mode
`Complex` sans règle, son aller-retour XML et la fin de son exécution.
Les règles Message sont testées avec une définition intégrée ou référencée.
Deux règles vraies au même achèvement créent des livraisons distinctes avec
leur contenu XPath. La livraison reprend après redémarrage. Une condition
invalide empêche toute livraison pour l’achèvement concerné. Un parcours
Chromium modifie la condition et vérifie le démarrage du destinataire.
Les règles Erreur conservent leur déclaration lors d’un aller-retour XML et
d’une modification de condition dans l’éditeur. Les tests du moteur vérifient
la bordure, le sous-processus événementiel, l’erreur non interceptée et la
reprise pendant l’arrêt d’une tâche parallèle dont le bail est encore actif.
Les tests d’escalade couvrent l’aller-retour XML des définitions intégrées et
référencées, l’interception par code et par un gestionnaire générique, ainsi
que les bordures et sous-processus événementiels interruptifs et non
interruptifs. La reprise attend la fin d’un effet sous bail sans interrompre
le travail hors de la portée. Chromium crée une émission intermédiaire et
une bordure non interruptive, enregistre, rouvre et vérifie les deux chemins.
Les associations d’escalade vérifient les types équivalents aux identifiants
distincts, la copie directe et les transformations XPath à l’émission et
à la réception. Les tests changent la source après l’émission et vérifient
la valeur reçue après redémarrage. Chromium modifie le code de l’escalade,
conserve les associations importées et vérifie le résultat du traitement.
Les tests des activités d’appel vérifient la remontée des données sur deux
niveaux, la suite d’un appel sans gestionnaire et la reprise sans double
traitement. Une bordure interruptive arrête l’enfant avant sa continuation.
Sur un appel multi-instance, le test vérifie l’arrêt des enfants parallèles.
Chromium lance un document qui définit le processus appelé et la bordure
dans le même XML et vérifie la valeur reçue après l’interruption.
Les règles d’achèvement Escalade vérifient l’aller-retour des définitions
intégrées et partagées, deux émissions au même achèvement, la reprise et
l’arrêt des instances restantes en modes séquentiel et parallèle. Un test
vérifie que la boucle appelée attend la décision de l’appelant pour chaque
émission. Un parcours Chromium modifie et ajoute une règle, vérifie le XML
enregistré et observe les deux traitements déclenchés par la même bordure.
Les tests de compensation valident les définitions d’événement intégrées et
partagées et leurs associations avec les schémas BPMN. Ils rejettent les
liaisons qui raccordent un gestionnaire au flux de séquence. Le moteur est
vérifié après redémarrage en mode synchrone et asynchrone, avec un événement
intermédiaire ou de fin. Les cas couvrent l’ordre inverse de deux activités
enchaînées, l’exclusion d’une activité toujours active et une demande par
activité multi-instance achevée.
Deux scénarios couvrent les gestionnaires indépendants qui traitent leurs
activités en parallèle après une convergence et le cas d’une bordure non
interruptive. Dans ce second cas, l’ordre inverse des dépendances diffère
de la chronologie d’achèvement. Le test redémarre le moteur pendant
l’attente et vérifie que l’activité précédente attend tous ses successeurs.
Les tests de données comparent une variable effectivement lue à une variable
que l’activité ne sélectionne pas. Ils couvrent les propriétés locales et les
activités dans des sous-processus distincts. Une demande générale qui suit une
demande ciblée asynchrone attend son gestionnaire une seule fois.
Le sous-processus événementiel de compensation est testé avec des propriétés
locales distinctes par occurrence et des modifications ultérieures des données
du parent. Les tests redémarrent le moteur pendant le traitement et vérifient
les instantanés, les écritures locales et la compensation d’une activité
interne. Les cas couvrent une exécution simple et les modes multi-instances
séquentiel et parallèle.
Les tests d’appel couvrent la révision figée du gestionnaire, la lecture des
données de l’exécution achevée, la compensation récursive, la reprise, les
demandes répétées et l’arrêt du gestionnaire si l’appelant est annulé. Une
occurrence est vérifiée pour chaque appel séquentiel ou parallèle. Le parcours
Chromium enregistre le gestionnaire à la racine, rouvre le modèle et vérifie
son exécution par un appelant.
La compensation automatique sur erreur vérifie l’attente de l’arrêt d’une
tâche sous bail, le redémarrage pendant la compensation et la propagation
vers une bordure, un sous-processus événementiel ou l’état d’échec. Un test
avec gestionnaire d’erreur local vérifie que celui-ci décide quelles activités
compenser dans sa propre portée.
Les tests de transaction valident les allers-retours XML avec événements Cancel
intégrés et partagés. Ils distinguent fin normale, annulation avec attente des
arrêts et des compensations, et incident sur erreur. Ils vérifient la reprise
et le rejet d’une méthode externe avant l’admission d’une activité. Le parcours
Chromium configure la bordure et l’événement de fin, rouvre le modèle enregistré
et exécute le flux d’annulation.
En parallèle, les tests couvrent la fin de toutes les branches d’une instance,
la reprise pendant l’arrêt, les tâches et processus enfants à arrêter, le refus
d’une admission tardive et la poursuite des branches indépendantes.
Les tests de collection de sortie vérifient les associations BPMN, l’ordre
des résultats malgré des terminaisons hors ordre, le tableau vide, l’arrêt
anticipé, l’absence de publication partielle et les écritures concurrentes.
Le parcours applicatif configure le tableau dans l’éditeur et le relit dans
le résultat d’une exécution.
Dans les sous-processus, les tests vérifient la portée de chaque valeur entre
étapes, les portées imbriquées, les conflits entre branches et l’usage de
l’association BPMN après enregistrement et réouverture dans l’application.
Les sélections d'entrée/sortie référencent ce registre, y compris dans les boucles : les tests
vérifient les frontières de lancement et de résultat, le refus d'une écriture non sélectionnée,
la décision technique d'un IF sans écriture métier et la conservation des sélections par run.
Ils refusent les sorties de Début/IF et les entrées de Fin, et vérifient que seules les entrées
de Début sont exposées aux agents et acceptées au lancement. Le parcours navigateur
vérifie l'édition depuis l'étape ou la variable, l'enregistrement et le renommage sans perte de liens.
Les sorties du processus proviennent uniquement des Fin : les branches non parcourues
ne publient pas leurs variables, et aucun usage générique « Processus » n'est ajouté.
Les scénarios de tâches IA et d'IF simples vérifient le contrat réellement transmis : valeurs
sélectionnées, URI de fichiers/documents, absence distincte de null, sorties et contraintes,
paramètres préparés et exclusion des variables non sélectionnées. Les variantes LLM texte
et décisionnel conservent ce contexte jusqu'au fournisseur sans tâche agentique auxiliaire.

`app/memory/tests/test_messenger_contact.py` vérifie que les contacts ne stockent aucun
contenu dans Memory ni ses révisions, que chaque lecture restitue le JSON canonique
actuel, et que le nettoyage DbAdmin est idempotent sans restaurer les anciennes copies
au rejeu de la migration textuelle. Les souvenirs ordinaires et les droits privés sont préservés.

`app/contact/tests/test_mcp.py` traverse le serveur MCP avec les portées personnelle,
équipe et globale. Il vérifie la pagination, les refus hors périmètre, la permission de
fonction de l’appelant, le retrait d’équipe et la création dans le carnet du propriétaire ciblé.

`app/contact/tests/test_file_resources.py` traverse Contacts, File Sharing et MCP avec la
base réelle : noms et coordonnées actuels, export JSON, isolation entre agents, refus des
déplacements et suppressions, oubli et pagination/recherche sur 501 fiches. Le parcours HTTP vérifie
`CONTACT_ACCESS`/`CONTACT_EDIT`, le refus avec Fichiers seul et le périmètre des agents gérés.
Les écritures et éditions contrôlent le JSON, les champs protégés, les coordonnées omises et
le jeton de concurrence. `app/contact/tests/test_file_resource_concurrency.py` vérifie, dans
deux transactions indépendantes, qu'une seule écriture d'un même snapshot est acceptée.
Le scénario Contacts de `front/browser-tests/file-browser.spec.mjs` ouvre désormais la modale
d'édition existante, vérifie l'enregistrement, la réouverture et le changement d'agent sur
mobile et bureau ; l'ancienne ouverture JSON est remplacée par ce contrat métier.
`front/browser-tests/contact-references.spec.mjs` couvre insertion depuis l'explorateur,
conversion lien/carte, corps enregistré sans coordonnées ni DOM de rendu, consultation,
édition, révocation, reprise après refus et vérification d'accès avant export. L'API de lecture
d'une fiche vérifie aussi les refus Contacts et le périmètre des agents dans le parcours HTTP.

Ce catalogue indique où chercher une preuve existante avant de modifier un contrat.
Il décrit les garanties couvertes par les suites ; leur présence ne signifie pas qu'elles
ont été exécutées sur votre checkout. Pour choisir une commande et comprendre sa portée,
consultez la [méthode de test](testing.md).

`tests/test_pdf_illustrations.py` vérifie sur des PDF synthétiques la séparation du texte
modifiable et des illustrations raster/vectorielles, les objets imbriqués, la rotation,
les scans avec et sans illustration, les libellés internes aux schémas et la reprise des
conversions interrompues ou privées d'un dérivé. Les images complètes restent disponibles
pour l'analyse documentaire. `app/document/tests/test_file_import.py` vérifie la publication
avec images propres au document, original immuable et droits conservés, ainsi que l'absence
du paragraphe éditable dans les illustrations importées. L'obligation historique d'une
capture pour le tableur synthétique sans illustration est retirée.

## Collecter les échecs avant une livraison

La CI automatique exécute les contrôles rapides. Les suites fonctionnelles complètes
se lancent explicitement avec **Quality → Run workflow → full** sur GitHub, ou
`FULL_FUNCTIONAL=true` dans une pipeline GitLab manuelle. Les composants et parcours
assemblés utilisent `--max-failures=0` pour conserver tous les échecs d'un même candidat.
Les trois navigateurs restent isolés, avec un passage par navigateur et un statut d'échec
dès qu'un cas échoue. Les répétitions de stabilité restent un choix explicite.
Pour diagnostiquer un lot, figer les sources, terminer la collecte, puis regrouper les
corrections et vérifier les parcours concernés. Une collecte interrompue ne prouve pas
la validation fonctionnelle ; reprendre les cas manquants sans rejouer aveuglément les cas terminés.
La publication exige Security sur le commit final et `make release-check` ; les résultats
Quality sont conservés séparément et ne bloquent pas la publication des sources.

## RAG documentaire selon la capacité et purge du fichier

`app/file_share/tests/test_resource_index.py` couvre la réutilisation entre agents,
la synthèse éditée, les pointeurs JSON, le rappel combiné, les droits des tâches
et fichiers, la révocation, la purge et l'expansion du graphe avec des pièces
commerciales liées. `bridge/mail/tests/test_inbound.py` exerce l'admission dans le
même index par Dream et le refus après révocation du compte.

`app/file_share/tests/test_resource_search_qualification.py` qualifie la recherche
fédérée sur un corpus synthétique. Le scénario commercial demande un rappel complet
des résultats annotés, la facture exacte en première position et un nDCG@5 d'au moins
0,85. Les cas complémentaires vérifient la pagination sans perte d'un corpus mixte,
les accents, les phrases à cheval sur deux passages, les mots dispersés, le classement
hybride, les rapprochements sans jointure entre émetteurs, et l'absence de résultats
privés. Les vecteurs contrôlés isolent la qualité du classement de celle du fournisseur.
Les questions sur une échéance ou un montant exigent la référence exacte dans la
source autorisée et un passage qui contient le champ demandé. Les cas testés
couvrent les passages séparés, les références voisines, les pièces privées et les
e-mails dont l’accès a été révoqué.
La recherche temporelle vérifie les bornes de la semaine, les preuves datées dans
les souvenirs et les ressources, le classement et la pagination, ainsi que la
distinction entre la date de rédaction et la période couverte par un bilan.
Le contexte conversationnel et la recherche explicite retrouvent des documents
partagés pertinents. Les demandes personnelles distinguent les homonymes et
les rôles de sujet et de destinataire. Les scénarios couvrent aussi un contact
inconnu, les preuves contradictoires, la reformulation et la pagination.
La qualification de fusion présente quatre pièces exactes et cinq mentions par
référence. Elle exige les quatre pièces en tête et publie le nDCG@4 et la latence
de 36 requêtes lexicales sur le même corpus.

`app/llm/tests/test_document_rag.py` couvre le choix local direct/RAG selon le contexte,
la conversation, les outils et la réserve de sortie, les preuves en fin de fichier,
les citations bornées, la réutilisation des embeddings et la reconstruction d'un
index incomplet. Les parcours Chat et Responses conservent le protocole et les outils.
`app/file_share/tests/test_document_rag.py` utilise un vrai téléversement et deux agents :
passages recherchés, réouverture sans réindexation, refus d'accès, même source fournie
intégralement à un modèle plus grand, purge SQL à la suppression et suppression pendant
l'appel d'embedding. `core/storage/tests/test_derivatives.py` vérifie le rollback et
la publication tardive avec des transactions réellement indépendantes. Les limites
de requêtes de suppression en lot restent couvertes par `test_lifecycle.py`.

Le même scénario File Sharing exerce `file_search` MCP dans les contextes internal et
Hermes : deux questions sur une source, index réutilisé, pages et offsets exacts,
recherche lexicale sans embeddings, refus d'accès et aucune création de MemoryItem
ou révision. Une pièce jointe documentaire partagée réutilise son index entre agents,
puis refuse le lecteur après révocation du partage.

`app/file_share/tests/test_document_preparation.py` couvre la réutilisation immuable mesurée,
le refus d'accès au cache, la purge, l'interruption d'une conversion à la suppression et
l'échec explicite du nettoyage après une suppression externe confirmée. Les analyses
reprenables, les changements de lecteur et les changements de source restent couverts par
`tests/test_document_analysis.py`. `tests/test_document_rag_qualification.py` vérifie que
le contrôle de qualification refuse faits/citations fabriqués et affirmations de lecture
complète fondées sur du base64. Avec un fournisseur synthétique et PostgreSQL, il vérifie
aussi la lecture d'un PDF, la correction du résultat structuré dans Rust et l'usage
journalisé, sans Pydantic AI. `make qualify-document-rag` exécute les cas avec un vrai
modèle sur des sources synthétiques, sans entrer dans le scheduler des Tasks ni créer de souvenir.
Les scénarios Dream de `app/memory/tests/test_dream_attachments.py` refusent une analyse
native interrompue (`length`, `content_filter`) : la description partielle n'est pas
persistée, le reçu reste à reprendre et la pièce jointe suivante peut être traitée.

## Renommer les Documents et Datasets par un agent

Le renommage agentique des titres est couvert par
`app/file_share/tests/test_resource_rename.py` : parcours MCP et persistance Document/Dataset,
URI stable, conservation du corps, des révisions, des pièces jointes et de l'accès partagé,
conflits de métadonnées, titres pilotés par un Goal et jeux en lecture seule. Les fichiers
à chemins vérifient la conservation du parent et le refus des collisions et traversées.
Les tests de catalogue MCP vérifient l'exposition de `file_rename` dans les deux runtimes.

## Variantes Fast du fournisseur ChatGPT

`bridge/openai/tests/test_fast_models.py` vérifie le catalogue du compte, les capacités
héritées, les requêtes Chat/Responses et l'enregistrement puis la réouverture des variantes
Fast et standard avec PostgreSQL. `tests/test_codex_provider.py` exerce aussi Fast dans le
SDK réel, les sorties structurées, les erreurs de stream et le renouvellement d'authentification.
`tests/test_protocol_inference.py` conserve le niveau de service lors d'un refus explicite.
`front/browser-tests/provider-resources.spec.mjs` sélectionne une variante Fast distincte
du modèle standard et conserve ce choix pendant le chargement différé du formulaire sur
mobile et bureau. Ses utilisateurs synthétiques possèdent explicitement le droit de créer
un modèle ; le seul droit de configurer un fournisseur ne le permet pas.
Ces scénarios synthétiques ne mesurent ni l'éligibilité ni l'accélération du compte OpenAI réel.

## Services spécialisés Hugging Face

`bridge/huggingface/tests/test_resources.py` couvre les catalogues par tâche, pagination,
filtrage des fournisseurs actifs, routes natives, MP3, vecteurs invalides et erreurs HTTP
sur des réponses entièrement synthétiques. Le scénario de capacités échoue avant la
correction du profil limité au chat. `tests/test_profile_gateway.py` exerce aussi les
embeddings Hugging Face via HTTP et PostgreSQL : ordre, dimensions, usage et trace durable.
Ces tests ne qualifient pas une inférence payante sur un compte Hugging Face réel.

## Tarification nocturne des modèles

`app/llm/tests/test_pricing_sync.py` exerce les vrais bridges HTTP sur des réponses
synthétiques et PostgreSQL : priorité fournisseur, complément models.dev pour le cache,
zéro explicite, tarifs absents/invalides, reprise après arrêt, délai de nouvelle tentative,
mode manuel, réponses tardives et limites horaires avec changements d’heure. Un nouvel
appel utilise les prix importés tandis que l’appel historique garde ses coûts et tarifs.
Le scénario prix nul/vide/booléen reproduit l’ancien défaut de normalisation qui confondait
absence et gratuité ; il échoue avant la correction du parseur.
`front/browser-tests/llm-multimodal.spec.mjs` couvre le choix et la réouverture du mode
manuel en composants. `e2e/specs/llm-pricing.spec.mjs` le vérifie dans l’application
assemblée avec conservation du prix saisi, clavier et vues ordinateur/mobile.

## Catégories de privilèges par défaut

`core/authorize/tests/test_default_lists.py` vérifie l’installation des rubriques par défaut,
la reprise des regroupements existants, le rollback et la conservation des renommages,
déplacements et suppressions après synchronisation, avec refus HTTP pour un lecteur.
Il vérifie aussi l’accès au catalogue avec `READ_ROLE` et la persistance des ajouts et
retraits avec `MANAGE_ROLE`.
`front/browser-tests/privilege-lists.spec.mjs` couvre les libellés traduits, les textes
personnalisés et l’édition des catégories sans perte de la clé. Il vérifie aussi l’accès à
l’onglet **Privilèges** en développement et la reprise après un échec d’enregistrement sur un rôle.
`e2e/specs/privilege-categories.spec.mjs` vérifie l’accès à **Utilisateurs & Droits** depuis
l’ancienne adresse, les rubriques installées et l’absence de l’onglet **Privilèges**
en production. Sur mobile et ordinateur, il exerce le défilement de la liste sous
un en-tête fixe et les modifications par clic ou au clavier, avec rechargement de la page.
`app/chat/tests/test_dbadmin.py` vérifie aussi que les contributions Chat et Authorize
réunies ne recréent ni l’ancienne catégorie Chat ni les affectations retirées. L’ancien test
imposant ce regroupement propre au Chat est remplacé par cette garantie administrable.

## Domaines fonctionnels RBAC et projection des rôles

`core/user/tests/test_admin_invariants.py` vérifie les filtres utilisateurs combinés avant
pagination, le total filtré et le refus des filtres sur des appartenances non autorisées.
`front/browser-tests/user-administration.spec.mjs` exerce la recherche et les trois
filtres dans **Utilisateurs**, ainsi que la modification des affectations dans la fiche.
`core/user/tests/test_invitations.py` vérifie le cycle HTTP, le chiffrement du secret SMTP,
les refus, l’expiration et la connexion après activation. Le scénario utilisateur Playwright
vérifie aussi le blocage d’un mot de passe faible ou non confirmé et le renvoi après un échec.

`core/authorize/tests/test_domain_authorization.py` exerce les vraies routes avec lecteurs,
opérateurs, anciens droits seuls et droits voisins : Contacts, indexation, tableau de bord,
historiques texte/voix, appels/modèles/profils LLM, harnais et permissions. Il vérifie les
paramètres génériques par clé, Dream et son périmètre global, la provenance des Topics,
les catalogues minimaux, les URI de fichiers et le refus de réactiver avec le seul droit
de révocation. `test_guard_policy_parameters.py` couvre les substitutions de politique par
requête, JSON et formulaire, avec chemins et paramètres serveur autoritaires.

`test_domain_projection.py` vérifie la correspondance explicite des anciens grants,
l'initialisation unique, les nouveaux rôles, le rollback et les révocations conservées.
`test_reference_labels.py` couvre aussi la suppression d'un privilège et la cascade de ses
grants, sans suppression du rôle ni de la liste. Le scénario HTTP des fichiers gérés conserve
la lecture d'une pièce jointe Document et d'un Dataset après retrait des droits Files.
Le parcours Contacts utilise désormais `CONTACT_*` : l'ancienne assertion de source imposant
le réemploi de Memory est retirée au profit des refus HTTP des anciens droits seuls.
L'oubli d'un contact exige aussi `MEMORY_EDIT`, car il efface les souvenirs liés ; le
parcours HTTP vérifie le refus avec Contacts seul puis l'effet avec les deux droits.

`domain-access.spec.mjs` vérifie les onglets et requêtes permis, les changements de rôle,
les permissions sans administration des connexions et l'indexation sans Dream/Files sur
ordinateur et mobile. Il conserve aussi l'onglet Modèles demandé dans l'URL pendant le
renouvellement des droits. `agent-selection.spec.mjs` conserve sélection, réouverture et changement
de session. `e2e/specs/rbac-domains.spec.mjs` connecte un rôle Contacts seul à l'application
assemblée, crée un contact, le retrouve après rechargement et vérifie les refus Memory,
catalogue Agent et agent étranger sur ordinateur/mobile. Les données sont entièrement fictives.
`e2e/specs/agent-admin.spec.mjs` ouvre la page Agents sans droits de gestion, affiche les
fiches de deux équipes et sélectionne un agent d’équipe dans le filtre Connexions.
`app/agent/tests/test_selection.py` vérifie les profils
visibles, les refus de modification et la perte d’accès au retrait de l’équipe commune.
Le même parcours refuse les requêtes API de domaines non autorisés dans l'interface globale.
Le sélecteur des connexions expose les paramètres globaux hérités aux lecteurs du domaine
Services uniquement, sans valeur secrète ni configuration privée du transport. Les rôles limités
aux connexions conservent leur projection restreinte.
`front/scripts/navigation-context.test.mjs` vérifie aussi que les droits générés des paramètres
figurent dans les deux cartes documentaires, tout en refusant les imports non examinés.
`app/chat/availability.test.mjs` vérifie que les sondes Chat/Mail attendent les droits et
ignorent les réponses tardives après révocation ; le scénario navigateur des notifications
vérifie le démarrage après attribution de Chat et l'arrêt après retrait.

`test_functional_settings.py` vérifie toutes les clés déclarées et chaque paire de réglages :
lecture limitée au domaine, écriture réservée à son opérateur, clés inconnues ou internes
refusées, contrat TypeScript généré identique. `test_functional_projection.py` vérifie aussi
la reprise directe des deux générations avec Atlas et le rejeu sans delta. Il vérifie
aussi le rollback des deux projections si un droit cible manque, puis la reprise avec
le journal et la conservation des révocations entre les deux générations.
`test_source_domain_boundaries.py` couvre les cinq reproductions HTTP de l'audit, les
lectures positives et étrangères, les calendriers et les métadonnées sans secrets.
Les choix de permissions vérifient aussi les boutons, réponses textuelles et reprises après
retrait du droit ; réattribuer le droit ne rejoue pas une ancienne réponse.

`e2e/specs/rbac-isolation.spec.mjs` ouvre les fonctions de l'application assemblée avec un
rôle distinct pour chaque lecteur et opérateur, y compris les rubriques Lab, les réglages,
les utilisateurs et l'administration RBAC. Les exceptions de composition Chat/Équipes et
la portée globale de Dream sont explicites. Aucun refus API de domaine voisin n'est ignoré.
Une référence Document synthétique exerce Memory avec du contenu et un rôle Memory seul,
sans demander les icônes ni les aperçus Documents. Les lecteurs Documents ne chargent pas
les choix de changement de propriétaire. Les scénarios de composants couvrent les changements
de rôle, conservent les icônes autorisées et effacent les miniatures après révocation.
Les scénarios d'aperçus utilisent les droits de leur source, et non une ancienne délégation
Task utilisée indistinctement pour tous les objets. `useAgentChoices.test.mjs` vérifie les
réponses tardives, changements de rôle, refus et fermeture des sélecteurs de métadonnées.

## Lectures groupées des catalogues et retrait des fichiers

`app/services/tests/test_catalog_sql_budget.py` borne les lectures du catalogue délégué
à 10, 50 et 500 Services et conserve ordre, pagination, recherche Unicode, masquage des
secrets et configuration courante après une écriture indépendante. Les tests Agent
et `e2e/specs/agent-admin.spec.mjs` vérifient les cibles autorisées et le refus après révocation.
Une page de dix Services conserve un budget d'allocations Python avec 0 ou 500 configurations
volumineuses non affichées ; les consommateurs sans projection retrouvent ensuite leur
configuration complète dans la même session.
La page de métadonnées Services garde aussi ce budget à 10 et 500 éléments malgré
des descriptions privées volumineuses ; ouvrir ensuite le détail restitue sa configuration
complète avec les secrets masqués. Les filtres et révocations restent couverts par
`app/services/tests/test_service_admin.py` et le parcours Services ordinateur/mobile.

`core/storage/tests/test_lifecycle.py` exerce le retrait de 10, 100 et 1 001 références,
le partage, le rollback, les octets conservés avant commit et la reprise du purgeur.
Deux sessions PostgreSQL vérifient qu'un enregistrement concurrent attend le verrou du
retrait, réussit après rollback et refuse une identité retirée après commit.
`app/file_share/tests/test_managed_http.py` utilise les routes et privilèges Documents
actuels pour atteindre aussi les refus et la suppression des fichiers indépendants ;
`e2e/specs/file-browser.spec.mjs` exerce cette suppression sur ordinateur et mobile.

`app/contact/tests/test_service.py` borne la recherche sans route joignable à une
lecture de connexions, avec 0 ou 501 contacts canoniques conservés. Le parcours réel
active ensuite le Chat et retrouve son humain sans conserver le résultat vide.
`app/contact/tests/test_coordinates.py` protège les téléphones et adresses postales :
persistance, recherche isolée par agent, pays explicite issu de la localisation, conservation
lors des observations/fusions/scissions et effacement explicite des champs. Le parcours HTTP
existant protège aussi la création sans e-mail et la validation des coordonnées. Le scénario
Chromium Contacts conserve le brouillon après erreur, rouvre les valeurs enregistrées et vérifie
la reprise du chargement du pays ainsi que les interactions sur mobile.
Les tests existants conservent filtrage des bots, fusion multicanal, ordre et route exacte.
Les cas non vides à 0, 501 et 2 001 contacts sans rapport bornent aussi les lectures
canoniques et le travail PostgreSQL, en conservant nom canonique, route et propriétaire.
Les filtres d'identités sont exacts et sélectionnent leur union ; une collection vide
explicite ne parcourt pas l'annuaire. Les cas de 501 et 1 001 routes traversent les
contacts canoniques PostgreSQL, conservent chaque destinataire et bornent les lectures
par lot, sans page vide supplémentaire. Une réouverture et l'attribution des messages
relisent indépendamment les noms modifiés malgré un objet conservé en session ; les
contacts d'un autre propriétaire restent exclus. Seul l'annuaire du transport est simulé.

## Lectures natives des Documents

`resource-summaries.spec.mjs` vérifie l'accès en lecture au résumé courant depuis les
éditeurs Document et Dataset, les mots-clés masqués dans la vue Document, l'état vide, les erreurs et la reprise,
le rechargement à la réouverture et le rejet des réponses tardives après changement
de ressource. Le résumé Document remplace l'éditeur et revient au contenu sans le modifier ;
sa saisie, son enregistrement, la conservation du brouillon après erreur ou conflit et la
régénération sont couverts. Les lecteurs ne disposent pas des actions d'écriture.
La fenêtre Dataset conserve les fermetures par bouton, Échap et arrière-plan ;
le parcours est aussi inspecté sur petit viewport et en sombre.
`app/document/tests/test_summary_editing.py` vérifie les droits, les résumés manuels,
la régénération forcée des petits documents Texte et Données, les sources longues,
la protection contre un résultat tardif et la conservation du contenu, de ses versions et des mots-clés.

`app/dream/tests/test_resource_summaries.py` couvre les seuils stricts de taille et de
changement cumulé, les petits contenus, la protection des descriptions manuelles, le
regroupement des demandes, la modification des paramètres et les résultats Dream tardifs
pour les documents Texte et Données, via les contrats commun et Dataset compatible.
La lecture du résumé, son format, sa taille et son empreinte restent cohérents après génération
ou édition manuelle. Le modèle externe est remplacé, les domaines et la base restent réels.
`app/memory/tests/test_document_retrieval.py` protège aussi les types documentaires canoniques,
la lecture d'un résumé Données courant et la conservation de sa recherche JSON native sans
ajout au rappel général ni création d'un index Memory concurrent.
`app/document/tests/test_summary_retirement.py` protège le résumé courant pendant le retrait
de son historique et la conservation des métadonnées lors d'une restauration de contenu.
Les anciennes attentes de versions de résumé et de mots-clés historiques sont retirées ;
les versions du contenu, leurs droits et les scénarios de mise à niveau restent couverts.
Avant le retrait de l'ancienne table d'historique des résumés, toutes ses lignes sont
archivées avec une empreinte vérifiée ; leurs fichiers restent référencés. Une source
modifiée ou une archive altérée bloque le retrait sans remplacer les données conservées.

`app/document/tests/test_document_read_performance.py` borne la résolution d'un pointeur
natif à une lecture SQL, après les contrôles de droits de son consommateur. Les scénarios
préservent la priorité contenu/révision de contenu/résumé courant, les valeurs nulles,
les textes vides et Unicode, les providers externes et les archives. Une ligne en attente
ne doit pas être publiée par autoflush. Les écritures locales non validées restent lisibles
sans SQL ; un rollback retrouve les octets validés. Deux sessions indépendantes vérifient
la fraîcheur après commit et l'absence de mélange entre pointeurs lors de lectures concurrentes.
Les parcours Document/Memory et Storage existants conservent historique, restauration,
repli sur fichier et refus après révocation ; l'E2E de partage Document exerce aussi la
réouverture mobile et les droits de modification sans droit de repartage.

## Démarrage frontend et lecteurs différés

`scripts/report-build.mjs` mesure le graphe initial gzip avec des budgets de 460 000 octets
en anglais et 600 000 en français ou chinois, catalogue sélectionné inclus.
Le build d'installation avertit sans échouer sur un dépassement ; la CI exécute
`npm run check:build-budgets` pour le refuser. Son test vérifie le comptage des assets
partagés et les deux comportements pour chaque langue et les dépendances du chat.
Les artefacts PWA invalides restent refusés dans les deux modes.
Le volume du précache PWA reste distinct du démarrage.

`presentation.spec.mjs`, `context-help.spec.mjs` et `business-references.spec.mjs` couvrent
les consommateurs de la façade utilitaire : langues et thèmes, aide persistée, formats
et modales des références métier. `attachment-previews.spec.mjs` retarde le vrai module
du lecteur Memory : ouverture froide, changement de contexte pendant l'attente,
téléchargement Office, réouverture et libération du chargement après deux imports refusés.
Les aperçus existants conservent aussi les retries de données, les réponses tardives et
le renommage. `localization.spec.mjs` vérifie le vrai bootstrap de production : libellé
de connexion et langue HTML restent cohérents après installation de Quasar en EN/FR/ZH.
Le parcours E2E `business-references.spec.mjs` conserve l'onglet Tâches et le lien direct
vers une tâche pendant le chargement des droits ; `domain-access.spec.mjs` conserve
les refus et l'absence de requêtes des domaines non autorisés.

## Qualification d'une équipe avec de vrais modèles

`tests/test_agent_team_recovery.py` vérifie le bootstrap sans réinitialisation, le refus d'une
identité ou configuration différente, l'injection limitée au backend, la conservation des erreurs
de redémarrage et l'attente d'une consigne durable avant interruption. Une mission terminée ne
prouve ni qu'une panne a eu lieu ni qu'une contribution a été conservée. L'essai réel optionnel
`--restart-after-amendment` conserve les états avant/après et reste soumis à relecture.
`--restart-after-write` exige aussi la conservation de la révision écrite et une livraison après
redémarrage ; les tests refusent une révision perdue, une empreinte changée ou une livraison antérieure.

Le [pilote de travail d'équipe](agent-team-qualification.md), lancé par `make agent-team-pilot`,
utilise une stack et des données fictives isolées, avec le véritable runtime. `prepare` vérifie
la préparation sans mission ; `run` soumet une mission dans le Chat et conserve les preuves.
`tests/test_agent_team_pilot.py` protège les refus hors base dédiée, la collecte paginée, les
identités des contributions, l'expurgation et l'absence d'acceptation depuis un statut SUCCESS.
Il protège aussi le signalement des titres identiques consécutifs, sans rejeter une répétition
légitime séparée par du contenu ni présenter une cible absente comme vérifiée.
Ces tests ne prouvent aucune compétence du modèle. Les scénarios `baseline`, `missing`, `conflict`
et `amendment` restent soumis à qualification réelle et relecture humaine. `amendments` vérifie
deux envois distincts après admission de la première consigne ; une issue incertaine n'est pas rejouée.
`peer_failure` expose Finances à une vraie panne fournisseur. `comparison` fournit la même mission
et la même grille en équipe et en solo ; leurs résultats restent à relire, sans avantage présumé.

`app/task/tests/test_amendment_service.py` vérifie l'instruction reçue pendant deux délégations,
son rejeu idempotent, l'ordre d'application, la reprise dans une nouvelle session et la limite
de file. Les pauses humaines, annulations et checkpoints incompatibles conservent leurs protections.
`app/task/tests/test_collab.py` vérifie que deux fan-in concurrents ne consomment qu'une fois
la contribution et la consigne, avant reprise de la synthèse. Les tests d'admission et de ressources
conversationnelles couvrent le reçu et l'audit des instructions en attente ou appliquées.

## Compétences personnelles, étalonnage du Lab et sources XLS

La désactivation globale des génériques est couverte par `app/skill/tests/test_mcp.py` :
priorité sur les droits d'agent/catégorie/global, retrait des projections et capacités,
révocation d'un lecteur déjà chargé, maintien de la gestion MCP et des affectations après
rescan et réactivation, y compris pour les packages système. `test_agent_reads.py` vérifie
les droits HTTP et conflits de révision ; `skills.spec.mjs` vérifie l'action et la reprise
après conflit. `e2e/specs/personal-skills.spec.mjs` vérifie la persistance après rechargement
et les autorisations effectives dans l'application assemblée, sur mobile et ordinateur.

Les mutations humaines des compétences personnelles sont couvertes par
`app/skill/tests/test_agent_reads.py` (droits, périmètre, révisions, contenu, activation
et suppression), `skills.spec.mjs` (brouillon conservé après conflit et reçu de conversion
réutilisé) et `e2e/specs/personal-skills.spec.mjs` (application assemblée, persistance,
réouverture, conversion et suppression sur ordinateur et mobile).
Les menus des listes génériques/personnelles sont exercés par `skills.spec.mjs` : choix
d'action au clic droit, lecture au clic gauche, accès clavier, classement, activation, sélection
standard du propriétaire et respect des droits. Les consommateurs
existants du composant partagé restent couverts par `context-menus.spec.mjs`.
`app/skill/tests/test_ownership_assignment.py` vérifie le passage en personnel : un seul
propriétaire actif, révocation de tous les anciens droits, conservation des fichiers et de
l'auteur, collisions, quotas, rejeu sans réactivation et reprise après panne ou interruption.
Le parcours HTTP vérifie aussi le transfert entre deux propriétaires gérés, le refus des cibles
hors périmètre, les homonymes du destinataire et la restauration après une panne de déplacement.
Le Lab complète ses revues avec `test_statistics.py`, `test_stability_and_review.py`
et `test_comparison.py` : poids égal des cas malgré les répétitions, intervalle absent
sans données suffisantes, faux passages non assimilés à une certitude et isolation par
utilisateur/campagne. `lab-insights.spec.mjs` exerce l'affichage après révélation du juge.
`test_judge_repeatability.py` vérifie les sorties fixes, les configurations séparées, le poids
des cas, les métriques inconnues en cas de panne ou d'absence et les vrais droits HTTP du Lab.
Le scénario de rejugement de `test_stability_and_review.py` vérifie aussi le rapport sur
l'historique publié, sans appel supplémentaire ni nouvelle génération candidate.
`lab-insights.spec.mjs` exerce la lecture de ce rapport sur ordinateur/mobile : configurations
séparées, couverture, inconnus, incertitude, retry et réponses tardives après changement de
benchmark ou de Lab. Le parcours `e2e/specs/lab.spec.mjs` ouvre et rouvre le panneau avec
la vraie API et des jugements sauvegardés entièrement synthétiques.
`tests/test_legacy_spreadsheets.py` protège les caches XLS originaux, formules/tokens,
feuilles et dimensions cachées, formats, fusions, diagnostics, limites et préparation
complète d'un XLS produit par le vrai LibreOffice, sans modification de l'original.

## Accueil et première mission

`work-experience.spec.mjs` côté composants vérifie
les changements de rôle, les réponses tardives,
le réessai d’un message de mission avec la même identité et le retour sur son suivi.
`e2e/specs/work-experience.spec.mjs` parcourt les vraies API, droits et persistances jusqu’au
document enregistré et à sa réouverture sur Welcome, sur ordinateur et mobile ; le modèle
est scripté. Ces garanties ne mesurent pas la qualité d’un fournisseur réel.
Le bloc « Travaux à suivre » et sa projection dédiée ont été retirés : l’accueil conserve
« Activité récente », sans seconde liste de tâches et de résultats.
La page de recherche globale et ses tests dédiés ont été retirés ; les recherches restent
dans les écrans métier. Le parcours de première mission reste couvert sur Welcome.

`app/dream/tests/test_memory_extraction.py` couvre ENRICH et CONTRADICT : contenu et mots-clés
préservés, provenance, rejouabilité et refus d’une révision périmée. Les faits déjà présents
dans un Document réutilisent sa référence sans ajouter de copie ni de provenance privée à la source.
`test_atomic_facts.py` et `test_mcp.py` vérifient les valeurs typées, liens réels, homonymes,
déduplication exacte, propriétés séparées, refus de prose et de coordonnées génériques.
`test_semantic_search.py` rappelle les fiches Contacts avec et sans accents, sans fuite inter-agent.
`test_maintenance.py` privilégie une source réelle malgré une copie plus ancienne et protège
la fiche ; `test_mcp.py` supprime un fait lié tout en conservant son contact.
`test_conversation_summary.py` et `test_acquisition_automation.py` couvrent l'extraction atomique,
le masquage des secrets et la reprise depuis checkpoint sans nouvelle extraction.

`test_conversation_recall.py` couvre aussi « mon email » sans nom, le scope strict, les
acquiescements FR/EN et les numéros métier qui ne doivent pas sélectionner une fiche contact.
`test_document_retrieval.py` préserve les URI citées en phrase, plusieurs sources à comparer,
les liens en fin d'objectif long et le refus des références non autorisées.
`test_recall_evaluation.py` qualifie 51 requêtes dans chacun des modes hybride et repli lexical,
sur six contacts, trois documents et 24 notes distractrices. Les services et PostgreSQL sont
réels ; seuls les appels fournisseur sont remplacés, avec des vecteurs volontairement uniformes.
Le rapport agrégé donne recall@1, rang réciproque, fuites, p95 et nombre de requêtes SQL.
Ce corpus exige 100 % au premier rang et zéro fuite ; il ne mesure pas la latence réseau ni
l'infaillibilité sur toute formulation. Les recherches simples de coordonnées déjà identifiées
vérifient aussi qu'aucun modèle d'embeddings n'est appelé.

`make tests ARGS='app/memory/tests/test_turn_relevance_benchmark.py -q -s'` mesure les
éléments effectivement transmis au modèle sur 17 tours synthétiques français et anglais.
Le rapport distingue souvenirs et documents de continuité et donne la précision sur tous les
éléments émis, le rappel, le rang réciproque moyen et la proportion de demandes sans preuve
qui produisent une liste vide. PostgreSQL effectue le rappel. Les vecteurs contrôlés simulent
des voisins faussement proches et une paraphrase pertinente. Les références de continuité
sont fournies à la capsule par un fournisseur de test.
`app/memory/tests/test_conversation_recall.py` utilise aussi un annuaire bilingue avec des
organisations aux noms proches et des notes sans rapport. Il vérifie le passage transmis
à l’agent, l’abstention pour une personne inconnue et une question composée dont une seule
partie possède une réponse. `app/file_share/tests/test_resource_search_qualification.py`
vérifie le classement quand un fichier et un souvenir personnel se disputent la première place.

`app/memory/tests/test_temporal.py` vérifie le rappel à cheval sur deux années avec une
personne nommée, un nom voisin, une date invalide et plusieurs dates dans une note.
La campagne appariée accepte également `--memory-benchmark-derived-titles` pour mesurer
le rappel avec les titres natifs dérivés du contenu visible.

Les tests de pertinence vérifient aussi qu’une quantité ou une durée demandée est
attribuée au bon sujet. Ils opposent un décompte écrit en toutes lettres à une date,
à un horaire, à un nombre exprimé dans une autre unité et à un titre qui annonce une
quantité encore inconnue. Le parcours documentaire indexe un document partagé dont
le texte donne la quantité, le met en concurrence avec un souvenir personnel, puis
retire le partage et vérifie le contexte du tour suivant.

Le rappel conversationnel de rôles et de surnoms vérifie à qui le passage attribue
le fait. Les scénarios couvrent deux homonymes pour deux places disponibles, un nom
de code de projet, un surnom cité dans une phrase rapportée et un projet ancien.
Le contrôle hybride fait remonter une visite de la bonne personne avec une similarité
vectorielle supérieure à celle de son profil, puis vérifie le passage envoyé à l’agent.
Pour les contacts de projet, une question anglaise doit retrouver l’affectation en
français dans un document partagé. Le test retire le droit de lecture et repose la
même question. Les recherches de notes privées distinguent la demande exclusive
visant un autre agent des demandes portant sur une source partagée ou alternative.

Les recherches mentionnant la langue d’une source opposent deux notices avec des
valeurs différentes. Les tests vérifient le texte français ou anglais transmis à
l’agent, un titre comme seule indication du sujet, la révocation du document et
une paraphrase sémantique sans mot commun. Les demandes de traduction et de
rédaction dans une langue donnée conservent le parcours conversationnel général.

Pour les questions de rangement, le test vérifie que l’extrait associe le bon
objet au bon lieu. Une note concurrente parle du même objet et donne un lieu
pour un autre. Le contrôle porte aussi sur le titre visible, les questions
françaises et anglaises, les négations et les documents partagés. L’option
`--memory-benchmark-reference` permet de comparer le contexte rendu par les deux versions.

Le contrôle central `app/chat/tests/test_authorization.py` vérifie aussi les privilèges Documents
sur la liste et la création dans une conversation, avec l’assertion d’accès à la room conservée.

## Qualité des preuves mémoire

`app/memory/tests/test_evidence_quality.py` protège la conservation des compléments,
négations, montants et dates en l'absence de décision d'équivalence ; l'attribution des
objectifs préparés/délégués/Goal ; le souvenir utile sous saturation du calendrier ; les
conflits accessibles et le regroupement des reçus d'une même origine. Les tests
d'acquisition existants gardent la déduplication exacte, la décision positive et le rejeu.
`tests/test_document_analysis.py` réutilise la même analyse acquise dans une tâche directe,
enfant ou déléguée, sans nouvel appel fournisseur. Le benchmark conversationnel compare
recherche et injection ; la qualification des modèles réels reste une campagne opt-in
distincte, avec échecs fournisseurs explicites.

`app/memory/tests/test_conversation_recall.py` exerce les relances FR/EN sans embeddings,
les changements explicites de sujet, les messages non humains et les limites de requête.
360 historiques générés vérifient les bornes et l'indépendance des tâches nommées.
Quatre recherches simultanées utilisent de vraies sessions/transactions distinctes pour
deux agents et deux contacts par agent, puis rouvrent leurs capsules sans mélange de preuves.
`test_recall_admission.py` garde les retraits de droits, corrections et suppressions intercalés.
`tests/test_memory_benchmark_query_routing.py` vérifie que les bras appariés utilisent leurs
propres constructeurs de requête, même concurrents et avec une ancienne signature.
Le scénario de contradictions de `test_evidence_quality.py` s'exécute aussi avec un filtre
de sujet : le rappel doit conserver la contradiction accessible et exclure une preuve du
même agent hors sujet, ainsi que celle d'un autre agent. Cette combinaison couvre la
réutilisation des filtres dans la jointure SQL d'annotation, au-delà de la recherche simple.

| Garantie à vérifier |
|---|
| [JSON et droits Dataset](#datasets) |
| [Processus natifs et interactions humaines](#processes) |
| [Éditeur Git et reprise des sessions](#code) |
| [Parcours entre domaines](#workflows) |
| [Garanties des domaines](#domains) |
| [Infrastructure et interface communes](#shared) |
| [Documents et interactions](#documents) |
| [Catalogue des fichiers](#files) |
| [Portée, supervision et commandes durables](#scope) |

## Interface partagée et édition documentaire

`document-conversation.spec.mjs` vérifie les notifications dans Documents et Discussion,
sur mobile et bureau : silence de la conversation affichée, notifications des autres fils,
fermeture des toasts après ouverture et reprise après masquage du panneau ou de l'onglet.
Il vérifie aussi la dernière conversation par document après réouverture, les réponses
tardives et le réessai des préférences sans perte du brouillon.
`app/chat/tests/test_document_conversation.py` couvre l'isolation utilisateur/document,
la valeur nulle, les droits actuels et les suppressions SQL en cascade des trois références.
Les tests Inbox annulent les délais et réponses tardives après consultation et ferment les
notifications système concernées ; les tests PWA vérifient le filtrage quelle que soit la page.
`app/chat/tests/test_push_service.py` vérifie l'absence
de mise en file d'un push pour une conversation visible et son annulation si elle s'ouvre
pendant l'attente ou la préparation du payload, avant l'appel réseau.
Le scénario de relais stream/message enregistré dans `chat-performance.spec.mjs` conserve
le message utilisateur et vérifie aussi la détection de visibilité du nouvel identifiant :
le contrôle historique du texte seul ne détectait pas le compteur non lu resté actif.

`document-authoring.spec.mjs` vérifie les cases à cocher, leur annulation/rétablissement,
leur imbrication, la réouverture et l'export, ainsi que la navigation hiérarchique dans le
plan. `document-conversation.spec.mjs` couvre le choix et la création de conversations dans
Documents, le filtrage des conversations et destinataires par accès documentaire, le refus
d'envoi après révocation, les listes d'agents tardives après navigation,
l'ouverture exclusivement manuelle et la restauration par document après clic,
l'absence de chargement à l'ouverture ou au changement de document, le panneau vide sans
conversation mémorisée, la pagination et la recherche parmi plus de 100 échanges sur mobile et bureau,
la sélection souris/clavier conservée avant l'ouverture du chat, sa transmission après
sauvegarde et réessai, et l'invalidation des positions après remplacement du contenu,
la sauvegarde avant envoi, la conservation des brouillons en cas d'erreur et les
privilèges. Le parcours E2E `document-authoring.spec.mjs` traverse la persistance réelle et
le streaming, puis retrouve la même conversation dans Chat. Les fixtures des consommateurs
utilisent les privilèges `DOCUMENT_*` et les événements `document.update`/`document.delete` :
les anciennes fixtures Memory masquaient le décalage des contrôles du Chat.
Le parcours clavier attend la sélection native avant Tab et le focus de l’éditeur avant
Home, puis vérifie la plage et le curseur réellement transmis au Chat.
L’annulation d’une activation de harnais utilise son action nommée, y compris dans
les confirmations mobiles plein écran. Les scénarios de dialogue partagés couvrent
la fermeture par l’arrière-plan lorsqu’il est visible.

`app/services/tests/test_management_scopes.py` vérifie les neuf portées de gestion locales
et l’isolation des permissions de fonction pour chaque outil rattaché à ces services
ou aux inspections partagées. Les parcours métier vérifient le filtrage
avant pagination, refus des réaffectations hors périmètre et révocation après retrait
d'une équipe. `app/agent/tests/test_agent_admin.py` vérifie la création en équipe et
l'interdiction de s'automodifier ; les scénarios d'avatar, connexion et harnais ciblent
un autre agent. Les inspections des tours et appels LLM appliquent la portée Services.
Les tâches et leurs projections `galaris://task/` appliquent la portée Tâches.
`service-parameters.spec.mjs` couvre le formulaire
commun, sa sauvegarde atomique, les erreurs et la réouverture.
`test_conversation_admin_mcp.py` exerce les inspections texte et voix avec portée Services,
permission Chat, et révocation dans la même session MCP.
`management-scopes.spec.mjs` vérifie les formulaires Agent, Services, Processus et Objectifs,
leurs appels MCP, l’inspection Galaris et la lecture d’une campagne sur Dataset natif.
Les tests de campagnes Process couvrent aussi l'idempotence, les conflits et
l'absence de Document créé pour conserver les entrées synthétiques.
`app/goal/tests/test_goal_runner.py` vérifie la description HTML dans le Goal, l'unique document
de suivi et les conflits avec un jugement périmé. `test_content_upgrade.py` vérifie le transfert
de la description récente, son rejeu et le rollback sur source manquante, sans toucher au suivi.
Il exerce aussi l'expansion/contraction Atlas réelle, le rollback d'un lot partiellement traité,
la reprise et les objectifs supprimés logiquement, en comparant le suivi, ses révisions, ses droits
et son classement avant/après. `e2e/specs/goal-content.spec.mjs` vérifie l'enregistrement de la
description depuis l'interface, la réouverture du suivi et son classement personnel après renommage.
Le scénario de contraction différée crée un nouvel objectif et modifie une description
déjà transférée, puis vérifie que la reprise conserve ces écritures. La migration Agent
dans `app/agent/tests/test_column_retirement.py` protège de même le HTML d'un agent créé
pendant cette période, ainsi que le diagnostic précis d'un profil historique refusé.
Il retire aussi une appartenance après transfert et vérifie qu'elle reste révoquée
après reprise et contraction. `app/agent/tests/test_dbadmin.py` couvre le premier import
et celui déjà terminé par un binaire publié, même après remise en attente du journal.
La qualification Agent vérifie aussi le transfert Hermes après le rejet d'une
configuration historique invalide, les réglages plus récents et les identifiants chiffrés. Le test
`bridge/hermes/tests/test_dbadmin.py` vérifie le chiffrement des anciennes
variables, l’annulation du lot invalide et le rejeu sans réécriture.
Il vérifie aussi la résolution des liaisons de session par connexion, l'isolement
des agents, les routes ambiguës et le refus d'une empreinte incohérente sans fusion
de deux historiques.
`app/document/tests/test_goal_folders.py` remplace les anciennes garanties de classement
automatique par la présence en liste non classée, l'absence de placement dans l'arbre,
le respect du classement manuel et la neutralisation des anciens jobs.
`app/memory/tests/test_source_projection.py` vérifie aussi que le rattachement ou le retrait
d’une projection dérivée conserve la révision et les métadonnées historiques du Goal : une
édition déjà ouverte peut enregistrer, tandis qu’une édition réellement périmée reste rejetée.

`metric-card.spec.mjs` protège la valeur affichée, le chargement, l’activation facultative
à la souris et au clavier et l’état sélectionné de `MetricCard`. Les historiques texte et
voix gardent leurs paramètres de filtre et leur remise à zéro ; `execution.spec.mjs` couvre
les filtres exclusifs des tâches. `dialogs.spec.mjs` exerce `DialogHeader` dans les confirmations
et les détails : titre accessible, fermeture, réouverture et défilement sur mobile.
`dataset-dialog.spec.mjs` conserve la protection des brouillons JSON invalides lors de la fermeture.

`panel-state.spec.mjs` couvre les annonces de chargement, d’absence et de refus d’accès,
la reprise au clavier et son branchement aux trois panneaux du chat. Les scénarios
d’historique de `metric-card.spec.mjs` vérifient aussi la recherche et les dates de
`HistoryToolbar`. `core/util/usePaginatedQuery.test.mjs` protège les données lors d’un
échec, la concurrence, le changement de contexte, la destruction et la correction bornée
des pages hors limites. `process-loading.spec.mjs` exerce ses deux consommateurs Process :
réouverture, isolement des processus, réponses tardives et reprise après erreur.

`presentation.spec.mjs` vérifie le démarrage selon la langue du navigateur, la préférence
personnelle et la reprise après échec du téléchargement d’un catalogue sans recharger la page.
`core/i18n/loading.test.mjs` couvre les téléchargements partagés, le repli anglais et les
réponses obsolètes ; `authStore.test.mjs` empêche une ancienne session de modifier le profil.
Les tests `locale-catalogs.test.mjs` préservent tous les messages des catalogues générés ;
`report-build.test.mjs` vérifie les mesures de démarrage par langue.

`editor-toolbar.spec.mjs` vérifie aussi la saisie, les liens et l'annulation dans les champs
simples sur mobile et bureau, la conservation des références, tableaux et équations existants,
la création de code, listes à cocher, tableaux et séparateurs, ainsi que l'état coché après
réouverture et lecture. Les pièces jointes et équations ne sont pas proposées dans la barre simple.
Les sélections natives après Home et Maj+Fin sont conservées jusqu’au formatage ; les
répétitions sur mobile et bureau vérifient aussi la synchronisation après relâchement des touches.
Le parcours d’écriture documentaire vérifie qu’un clic dans un paragraphe cible la liste à
cocher, puis conserve cette liste après sauvegarde et rechargement.
Les confirmations imbriquées conservent le focus demandé sur Annuler lors d’un Retour
navigateur ; les tests Files vérifient que l’annulation garde le brouillon invalide.
La commande Tout sélectionner rend le focus au document après la recherche et permet
de remplacer tout le contenu, tableau compris, puis d'annuler sur mobile et bureau.
`editor-toolbar.spec.mjs` vérifie la barre contextuelle des tableaux, liens, images,
cartes, agents, processus, blocs de code et objets HTML sur mobile et bureau : commandes au pointeur et au clavier, ciblage direct, fusion/scission des cellules,
styles, langage, lecture seule et fermeture lors d’un changement de document.
La même suite couvre les sélections de texte, titres et listes, les commandes de mise en forme
depuis la barre d'outils dans les liens et cellules, le presse-papiers enrichi, les coupes refusées ou tardives et le
clic droit et raccourcis contextuels laissés au navigateur, sans barre vide ni barres contextuelles en lecture seule ou visualisation,
avec ouverture des liens et fonds de cartes au clic gauche sur mobile et bureau.
`e2e/specs/editorial-html.spec.mjs` vérifie aussi les propriétés d’un tableau depuis la barre contextuelle,
leur sauvegarde réelle et leur conservation après rechargement.
Ce parcours vérifie également le changement de niveau de titre depuis **Style** dans la barre d'outils,
sa sauvegarde puis son rechargement.

`context-menus.spec.mjs` protège l’ouverture au clic droit et au clavier sans bouton dédié, la
fermeture, les changements de disponibilité, les erreurs récupérables et la conservation du
menu natif sur le texte sélectionné. Il vérifie aussi les protections documentaires,
les états terminaux des tâches et l’ouverture d’une conversation sans menu contextuel.
Cette suite couvre aussi les sous-menus au survol : passage entre fenêtres imbriquées,
remplacement des voisins, fermeture, focus clavier, tactile et éléments désactivés.
La fermeture extérieure couvre aussi la zone d’origine, les événements dont la propagation
est arrêtée et les cadres embarqués, en conservant le focus et l’action du contrôle cliqué.

`document-group-move.spec.mjs` vérifie l’ordre des groupes, les descendants, le refus de toute
la sélection sans déplacement partiel, la reprise et les réponses tardives après changement
de session. La frontière HTTP simule la transaction groupée ; `app/document/tests/test_bulk_moves.py`
vérifie son atomicité sur PostgreSQL. `library-root.spec.mjs` exerce les formats Texte et Data
dans la bibliothèque commune, sur mobile et desktop, sans monter l’ancien arbre Dataset.

`attachment-rename.spec.mjs` vérifie la saisie d’un nom, les erreurs récupérables et
la fermeture du dialogue dans les composants réels. Son parcours E2E vérifie sur mobile
et bureau le renommage documentaire, la réouverture, le renommage depuis Fichiers et
la conservation du corps, de la révision, de l’identité et des octets. Les tests backend
Documents, Chat, Dataset et Process couvrent les droits et la lecture du seul nom dans
`files`, sans réécriture des métadonnées documentaires. Le navigateur et le parcours E2E
ouvrent aussi un fichier déjà en cache après un renommage réalisé ailleurs.

`document-apps.spec.mjs` vérifie le contraste du texte HTML isolé avec des couleurs CSS
imposées et des panneaux clairs/sombres. La bascule de thème sur mobile et bureau ne
redémarre pas les scripts, n’efface pas les champs et n’émet aucune modification du contenu.
Les parcours d’impression conservent les styles lisibles et les valeurs calculées.
L’export d’un formulaire entièrement hors écran conserve aussi ses valeurs courantes :
la capture ne dépend pas du rafraîchissement visuel de l’iframe, suspendu par Chromium.
Un panneau documentaire étroit sur un grand écran garde les boutons de formulaire accessibles
au défilement, y compris sous WebKit, après redimensionnement et en plein écran. La fermeture
de l’éditeur restitue la configuration de défilement du conteneur hôte.

`rich-text.spec.mjs` couvre le choix d’un style de tableau dans sa galerie contextuelle,
l’annulation/rétablissement, le changement et le retrait du style, puis une réouverture réelle,
la lecture et le rendu imprimable sur mobile et bureau. Colonnes, fusions et légende sont
préservées ; les nouvelles lignes héritent de la présentation. `core/util/tests/test_rich_text.py`
vérifie la conservation des 18 combinaisons par la normalisation HTML backend.
Les changements de thème adaptent le rendu sans nouvelle édition ni modification du HTML ;
la réouverture et la lecture suivent le thème actif, tandis que l’impression et le PDF restent clairs.
La recherche utilise la même barre pour les profils `document` et `rich-text`, sur mobile
et ordinateur, en plein écran et en lecture seule : surlignage temporaire, navigation,
réouverture et contenu intact. Les remplacements restent réservés à l’édition.
`document-dialog-navigation.spec.mjs` vérifie aussi cette barre dans les documents ouverts
en fenêtre et après navigation, sans ouvrir de modale de recherche imbriquée.

`document-print.spec.mjs` vérifie que le PDF conserve les diagrammes de processus, leurs
participants et les portraits d’agents. Images et cartes y restent sans liens actifs, tandis
que les liens textuels ordinaires restent utilisables. Le scénario produit un vrai PDF
synthétique pour contrôler son rendu et ses annotations de liens.

`equations.spec.mjs` vérifie les équations inline/bloc avec le vrai MathLive : saisie,
modification, menu contextuel, saisie avant/après, suppression annulable, réouverture,
lecture seule et mobile, isolement des brouillons
lors d’un changement de contenu et export statique avec polices intégrées sans réseau.
`core/util/tests/test_rich_text.py` valide leur contrat HTML ;
`app/document/tests/test_editorial_content.py` vérifie persistance, révisions et droits.

`document-figures.spec.mjs` crée des graphiques dans l’éditeur de documents, reprend leurs
données après sauvegarde et réouverture, et vérifie le SVG de l’instantané PDF sur ordinateur
et mobile.

`front/browser-tests/tiptap-preservation.spec.mjs` couvre la conservation du corpus HTML
dans Tiptap, la sérialisation, la réouverture et la lecture : références canoniques, tableaux et
HTML/CSS/JavaScript opaque. Le navigateur vérifie que le JavaScript d’un calculateur ne
charge pas Three.js. Une vraie scène exerce son chargement local dans le runtime isolé,
ses contrôles et une capture statique non vide, sans exécution dans l’origine de l’éditeur.
`document-apps.spec.mjs` vérifie aussi la substitution locale des imports CDN reconnus,
les alias d’importmap et le blocage réseau des autres modules.
`front/browser-tests/resource-links.spec.mjs` couvre les URI de Services et natives dans les
deux profils HTML : édition, réouverture, choix de l'agent, refus, retry et révocation avant
réutilisation d'un aperçu en cache sur ordinateur et mobile. Les tests du parseur d'URI,
du HTML et de l'API File Sharing vérifient syntaxe, droits de domaine et isolation des fichiers.
Le même scénario couvre le lecteur Markdown et son ancien éditeur ; les tests d'import
documentaire vérifient la conservation des locators Chat opaques après conversion.
La vue Source documentaire et son scénario de focus dans Discussion sont retirés ; les
scénarios de sélection rendue restent dans `chat-document-workspace.spec.mjs`. La vue Source
des champs `rich-text` reste couverte par `source-editing.spec.mjs`, et `rich-text.spec.mjs`
vérifie son absence dans les documents et les changements de profil sur mobile et ordinateur.
Le texte entre objets statiques indépendants et les tableaux à couleur héritée restent éditables ;
les régions à CSS/scripts partagés conservent leur source et son ordre. Le passage d’une sélection
d’objet au texte avant la saisie préserve l’objet. Le parcours de tableau vérifie aussi que
fusionner/scinder est disponible uniquement pour une sélection compatible.
Les suites existantes d’édition, de pièces jointes, de voix, d’exports et de Chat conservent
leurs garanties avec les commandes Quasar. Les citations internes sont qualifiées dans
leurs modales métier par `galaris-links.spec.mjs` et `process-references.spec.mjs` ; l’ancien
test d’ouverture d’un Goal dans un onglet est remplacé par ce contrat actuel.

`rich-text.spec.mjs` vérifie que la taille choisie par la poignée d’une image est conservée
à la fin du geste, après modification de ses propriétés, puis dans un nouvel éditeur et
en lecture : image de bloc, en ligne, enveloppée ou dans une cellule, agrandie ou réduite.
La réouverture recrée le composant ; réinjecter sa dernière valeur ne suffit pas à exercer
ce contrat. `e2e/specs/editorial-html.spec.mjs` couvre la sauvegarde réelle de cette taille
et son maintien après rechargement du document.
Les mêmes suites protègent l’alignement réel des images en bloc à gauche, au centre et à droite :
commandes sur mobile et bureau, propriétés, réouverture, lecture et sauvegarde via les vraies API.
La présence de boutons d’alignement ou le centrage par défaut ne prouve pas leur effet sur une image.

`document-resources.spec.mjs` distingue la sélection d’images en édition de leur ouverture
directe en lecture seule, avec ou sans lien. `document-apps.spec.mjs` conserve la saisie
et les commandes autour d’un bloc HTML groupé ; sa lecture seule ouvre une capture plein
écran sans scripts ni nouvelle sauvegarde, sur mobile et bureau.

`front/browser-tests/chat-home.spec.mjs` vérifie que l’accueil et le panneau Conversations
incluent les mêmes conversations, anciennes ou sans message. L’ancien filtre par défaut
sur sept jours et sa bascule sont retirés ; recherche, pagination, reprise après erreur et
rejet des réponses tardives après filtrage restent couverts.

`app/memory/tests/test_process_references.py` protège les références Process et Run :
droits indépendants et révocation, manifeste borné, concurrence et diagrammes de runs
figés. Les scénarios `process-references.spec.mjs` couvrent miniatures, modales,
choix lien/diagramme, zoom et sauvegarde HTML sans UI injectée.
`e2e/specs/process-document-references.spec.mjs` exerce le parcours avec les vraies API.
`internal-file-picker.spec.mjs` couvre les cases de sélection des fichiers et répertoires,
au clavier et à la souris, et leur conservation pendant la navigation et les recherches,
sur mobile et bureau.
Il vérifie aussi les aperçus texte et audio en plein écran : fermer l’aperçu, y compris
avec Échap, conserve la modale et les éléments sélectionnés.
Le parcours de pièces jointes de `e2e/specs/chat.spec.mjs` termine une vraie miniature entre
l’appui et le relâchement du pointeur : le fichier reste sélectionné et conserve son URI après
envoi et rechargement sur les trois navigateurs.
`document-folder-collections.spec.mjs` protège le lecteur de collections contre les réponses
tardives et vérifie le refus d'accès suivi d'une reprise. Le parcours E2E
`document-folder-sharing.spec.mjs` couvre les liens stables, l'insertion et la réouverture
dans Documents et Discussion, sur bureau et mobile, ainsi que la révocation côté agent.
`app/document/tests/test_folder_resources.py` vérifie aussi la lecture MCP du JSON imbriqué,
les frontières de pages à 200, 201 et 405 placements, leur reconstruction sans perte, les
classements multiples et les descendants lisibles sous un parent interdit.

`dataset-documents.spec.mjs` vérifie l'insertion
de citations sans écriture de manifeste ni copie des fichiers existants, avec conservation
de la sélection mise en forme. `file-browser.spec.mjs` couvre leur ouverture par URI,
le refus d'accès et la reprise. La collection de PJ exclut les anciens manifestes internes ;
les tests de références backend conservent leurs garanties de droits, concurrence et rejeu.
Les anciens scénarios d'ajout/détachement dans la liste de PJ sont remplacés par ce contrat.
Les menus fusionnés conservent les liens web, la sélection de texte et l'upload dans
`galaris-links.spec.mjs`, `mobile-editor-toolbar.spec.mjs` et `document-upload.spec.mjs`.
`galaris-links.spec.mjs` remplace les scénarios de l'ancienne recherche de liens par le
sélecteur interne commun, notamment dans le formulaire Memory au menu réduit : conservation
du texte et de sa mise en forme, annulation, fermeture, reprise après erreur et rejet d'une
sélection après changement de contenu. La navigation et la sélection multiple restent
couvertes par `internal-file-picker.spec.mjs`.
`agents.spec.mjs` couvre la carte insérée, son avatar, le choix lien/carte, la sauvegarde
sans UI injectée et l'ouverture de la carte complète par son titre en lecture et en édition,
sur mobile et bureau ; en lecture seule, l’avatar ouvre aussi la fiche.
`galaris-links.spec.mjs` vérifie l'ouverture des cartes documentaires et des liens :
clic simple en lecture seule, Ctrl/Cmd+clic en édition. `editor-toolbar.spec.mjs` vérifie
que le clic simple en édition sélectionne l'objet et expose ses actions sans navigation. Il vérifie aussi que
les tâches s'ouvrent et se rouvrent en modale sans navigation, en lecture et en édition.

`chat-document-workspace.spec.mjs` vérifie que les liens et cartes documentaires remplacent
le document dans le Chat sans changer de page, avec historique précédent/suivant, sauvegarde
avant navigation, refus d’accès et rejet des réponses après fermeture. Le document transmis au
message suivant est celui affiché après navigation. `document-navigation.spec.mjs` et
`document-dialog-navigation.spec.mjs` conservent les contextes Documents et modale. Les trois
suites vérifient aussi l’action contextuelle **Ouvrir dans une modale**, sans remplacer le
document d’origine ni partager son historique en édition. En lecture seule, le fond d’une carte
ouvre directement sa cible dans le contexte courant, sans barre contextuelle.
`goals.spec.mjs` vérifie la même garantie pour les objectifs, avec leurs actions et sans
modifier la sélection d'un objectif déjà ouverte ailleurs.

`document-flows.spec.mjs` exerce le dépôt depuis la liste et l’arborescence : lien titré sans
déplacement de la source, conversion en carte, sauvegarde, réouverture et ouverture de la cible
en modale. `galaris-links.spec.mjs` vérifie le titre lors du collage d’une URI ou URL documentaire,
l’annulation, le refus d’accès et les réponses tardives.
`e2e/specs/document-links.spec.mjs` exerce les deux sources de glisser-déposer avec les vraies
API, la persistance après rechargement, le retour carte/lien et le maintien du classement.
Le document contenant appartient à un agent et la référence privée à l’utilisateur : les
titres, cartes et modales doivent résoudre les droits de la cible sans réutiliser ceux de
l’agent du document contenant. Les fixtures de bibliothèque distinguent les droits humains
des droits agents ; une autorisation humaine systématique masquerait cette régression.
`galaris-links.spec.mjs` vérifie la miniature et la copie de l’UUID au clic et au clavier,
en lecture et en édition, sur mobile et bureau, y compris pour une ancienne carte sans UUID.
La copie ne modifie pas le document et n’ouvre pas la cible. `document-print.spec.mjs` conserve
la miniature et l’UUID dans le rendu PDF, sans bouton ni lien actif sur la carte.
`document-resources.spec.mjs` couvre l'insertion répétée et le glisser-déposer de PJ
existantes sans nouvel envoi ; l'ancienne contrainte masquant l'insertion est supprimée.

`app/share/tests` vérifie l’exclusivité des configurations, l’isolation entre ressources et propriétaires, les droits de lecture/écriture et l’interdiction de repartager comme simple éditeur. La migration PostgreSQL couvre Documents, Dataset et Process, les trois types de destinataires, les accès généraux et de groupes, les suppressions logiques, le rejeu après révocation et le rollback d’une copie interrompue. Les scénarios de partage frontend communs incluent aussi Dataset.

`front/browser-tests/owner-select.spec.mjs` protège la sélection commune : accès aux propriétaires
par recherche et pages indépendantes par équipe et type, sections courtes sans pagination, identité humaine
courante, fermeture au clavier et lecture seule, sur mobile et bureau. Les filtres Documents
conservent le couple type/identifiant sans demander deux champs. Les scénarios Process vérifient
le transfert, les conflits et les brouillons conservés ; les tests HTTP refusent un transfert
hors périmètre ou par un simple éditeur et préservent l’ancien propriétaire comme éditeur.
Le parcours E2E des processus internes transfère puis rouvre une définition dans l’application.
Chaque équipe présente les Agents puis les Utilisateurs, avec des identités distinctes même
lorsque les identifiants se recoupent et des membres répétés dans leurs différentes équipes.
Les tests HTTP de `core/team/tests/test_authorization.py` limitent les appartenances humaines
à l’annuaire autorisé ou à soi-même, excluent les équipes supprimées et conservent leur ordre.
La recherche d’agent sans distinction de casse ni d’accents conserve le choix courant et les
sections d’équipe dans `agent-selection.spec.mjs`.
La sélection commune vérifie aussi les images réelles des utilisateurs et agents et la
réutilisation des avatars entre ouvertures. `front/app/share/ownerCache.test.mjs` exerce les
services Documents, Dataset et Process : requêtes simultanées mutualisées, expiration à cinq
minutes, copies indépendantes, séparation des ressources et versions, invalidation de session
et réessai après erreur. Le scénario Process vérifie le rechargement à la réouverture après
expiration, sans perdre le brouillon.


`app/services/tests/test_action_authorizations.py` vérifie aussi que les anciens accords
automatiques non consommés sont invalidés avant exécution, directement ou par réconciliation.
`app/agent/tests/test_agents.py` refuse les anciens réglages d’approbation dans les écritures API.

`app/process/tests/test_definition_storage.py` vérifie que le BPMN est stocké dans Process,
sans création de Document, ainsi que le transfert des anciens contenus, historiques et
droits, le rejeu et le rollback d'un lot invalide. Les définitions Process restent exclues
de la création documentaire. Le parcours E2E Process vérifie aussi
l'absence de la définition dans la bibliothèque Documents avant de la modifier et l'exécuter.

`tests/test_module_loading.py` vérifie les imports obligatoires tâche, plusieurs ordres de
chargement et les jobs injectés, y compris le rafraîchissement Process. Les suites embedding LLM,
recherche Services et Memory protègent l'identité des index et les replis. Les scénarios
`app/memory/tests/test_mcp.py` passent par `file_search`/`file_read` pour les droits, le contexte
du contact et les lectures bornées ; les anciens wrappers MCP retirés ne servent plus de parcours.

Le transfert des textes natifs vers les colonnes SQL et sa sauvegarde immuable sont
couverts par `back/app/memory/tests/test_inline_content.py` : octets exacts et rejeu,
historique et synthèses, rollback, sources absentes ou altérées, UTF-8/NUL et suppression.

`app/memory/tests/test_document_library.py` couvre aussi les anciens documents `form` :
liste et filtre HTML, lecture, droits et conservation du contenu sans réécriture.
`e2e/specs/document-refresh.spec.mjs` vérifie la redirection de `/memory/documents` vers
`/documents` avec la sélection conservée, puis le rafraîchissement et le partage.

<a id="datasets"></a>

## Documents typés et contrats Données

`app/document/tests/test_document_apps.py` vérifie qu'une écriture de contenu Données
notifie les lecteurs sans révoquer les applications HTML en cours. Un changement d'accès
coalescé avec une écriture conserve son invalidation ; un rollback n'émet aucun événement.
Les droits indépendants, les consentements liés à la révision et les quotas restent vérifiés.
`e2e/specs/document-apps.spec.mjs` exerce deux formulaires, leurs écritures et leur export PDF.
`front/browser-tests/file-browser.spec.mjs` couvre aussi le retour navigateur sur un brouillon
JSON invalide : Annuler est sélectionné par défaut, conserve le brouillon, et l'abandon permet
de rouvrir le dernier contenu enregistré sur mobile comme sur ordinateur.

`app/share/tests/test_upgrade.py` vérifie les interruptions et la reprise Atlas sur plus
d'un lot de processus historiques, avec droits agents/utilisateurs/équipes et tombstones.
La séparation des Documents et la conversion Données sont couvertes par les deux suites
de migration documentaire ci-dessous ; les anciennes ACL sont aussi reconstruites dans
`app/share/tests/test_sharing.py`. Les parcours `library-roots.spec.mjs` et `library-icons.spec.mjs`
utilisent la bibliothèque documentaire commune plutôt que l'écran Dataset retiré.

`app/document/tests/test_typed_documents.py` vérifie la bibliothèque commune filtrée par
type, l'identité unique du JSON, ses droits, les brouillons invalides côté serveur et la
restauration des octets sans restaurer les métadonnées courantes. Les essais de migration
préservent contenus, révisions, auteurs, partage et résumés ; le rejeu ne rétablit pas un
droit révoqué et un ancien classement de projection ne doit pas élargir les accès.
Les collisions avec un document Texte indépendant sont refusées sans perte de contenu.

`core/dbadmin/tests/test_actions.py` utilise le binaire Rust et PostgreSQL pour vérifier
l’enregistrement atomique des obligations, les prérequis de schéma, la reprise sans delta,
la criticité des révisions et la conservation des causes d’échec sans leurs secrets.
`core/dbadmin/tests/test_operator_guarantees.py` vérifie l’annulation de la phase active
si le pilote Rust ou le verrou disparaît. `test_postgresql_transitions.py` vérifie avec le
vrai Atlas les décisions de préservation des sources et le refus d’un verdict de succès
quand le dernier diff n’a pas convergé.
`core/dbadmin/tests/test_dataset_guarantees.py` teste les clés typées, la restauration,
le rollback et le rejeu sans écriture sur PostgreSQL. Le scénario du coordinateur vérifie
aussi l’ordre d’un graphe mixte, le passage des réglages protégés et le rafraîchissement
après commit avant les traitements Python dépendants. `core/authorize/tests/test_dbadmin.py`
vérifie que la convergence restaure les droits administrateur sans modifier les rôles
personnalisés.
`core/dbadmin/tests/test_registry.py` vérifie que tous les jeux de données permanents
du registre courant sont compilés. `app/services/tests/test_system_services.py` vérifie
la reprise des descriptions standard, la conservation de la prose personnalisée et le
rejeu sans écriture.
`app/agent/tests/test_dbadmin.py` et `app/document/tests/test_format_migration.py`
exercent les actions natives. Ils vérifient la reprise avec un delta disparu, le
rollback lorsque le reçu ne peut être écrit, le maintien des révocations et la
conservation des documents et de leurs révisions.
`app/llm/tests/test_dbadmin.py` vérifie le refus d'un coût contradictoire, la
reprise de l'attribution après transfert des coûts et la conservation des traces.
`app/llm/tests/test_user_attribution.py` vérifie plusieurs lots, les attributions
figées et les appels système laissés sans utilisateur.
`app/llm/tests/test_initial_configuration.py` vérifie l'installation des modèles
sans identifiant secret, l'annulation en cas d'échec tardif et la reprise
sans écraser un profil personnalisé. `app/llm/tests/test_llm_profiles.py`
vérifie la reprise des codes historiques et la conservation des codes déjà attribués.
`app/document/tests/test_native_sharing_inheritance.py` vérifie les accès hérités
et effectifs après les deux réconciliations Rust de DbAdmin.
`app/process/tests/test_dbadmin_participants.py` exerce la reprise après une page
invalide et préserve le graphe gelé, les listes déjà calculées et les exécutions externes.
`test_typed_document_upgrade.py` reconstruit un ancien schéma PostgreSQL puis exécute le
vrai pipeline Atlas/DbAdmin, avec interruption entre expansion et finalisation, reprise
et rejeu. Les lignes d'un document Texte sont comparées intégralement avant et après,
hors changement explicite de type et nouvelles colonnes : HTML Unicode et applicatif,
révisions, résumé manuel, mots-clés, métadonnées, droits, classement, provenance,
URL et pièces jointes. Les octets du fichier joint et des archives restent identiques.
Les colonnes ajoutées après 0.2.0 sont réellement absentes avant expansion ; l'archive
précède la copie et un journal d'échec au checksum publié en 0.3.0 reste reprenable.
`make tests-upgrade` peuple l'ancien binaire avec un document Texte, ses droits et sa pièce
jointe, ainsi qu'un Dataset et sa révision. Il vérifie les API et refus d'accès après
convergence, une seconde synchronisation et la restauration avec l'ancien binaire.
`test_independence_upgrade.py` combine aussi la séparation historique Memory avec
l'unification des types. Le test vérifie la restauration d'une ancienne version sans
perdre son original ni les métadonnées courantes. Il vérifie aussi la rétention des fichiers binaires encore référencés par une
révision. `front/browser-tests/typed-documents.spec.mjs` exerce le menu des types et
l'éditeur JSON commun sur mobile et bureau : aucun enregistrement avant confirmation,
brouillon invalide préservé, sauvegarde JSON et réouverture.

La navigation est exercée pour Texte et Données dans `document-navigation.spec.mjs`.
Les anciennes assertions sur une bibliothèque Dataset séparée et son bouton Enregistrer
sont retirées : les visites, branches et erreurs relèvent désormais de la navigation commune,
et les scénarios Données protègent l'autosauvegarde JSON et les brouillons. La fermeture d'une
modale conserve le brouillon local ; sa réouverture le retrouve. `dataset-navigation.spec.mjs`
vérifie les redirections historiques et `dataset-dialog.spec.mjs` les cartes depuis Chat.

Le scénario `test_obsolete_process_markers_do_not_override_dataset_deletion_rights` vérifie
les anciens marqueurs de processus sur `data://`, les alias et les appels Memory : droits,
versions, écritures, pièces jointes et suppression logique avec historique conservé.
Les tests HTTP de propriété couvrent aussi leur suppression autorisée. Le scénario des
données de run vérifie qu'une telle suppression ne modifie ni les valeurs ni les fichiers du run.

`app/dataset/tests/test_ownership.py` vérifie les transferts sous droits et version de verrou,
la conservation du contenu et des accès, et le refus des cibles hors périmètre.
Le scénario Dataset frontend conserve le brouillon lors d'un transfert et indente les
révisions ; `formatJson.test.mjs` protège la précision des nombres et les échappements.
Le parcours E2E Dataset vérifie le transfert, la réouverture et le retour au propriétaire initial.

`app/dataset/tests/test_datasets.py` vérifie aussi qu'une création native ne crée pas de
projection Memory et que les alias historiques suivent métadonnées, révisions, révocations
de droits et suppression. Les anciennes API Dataset délèguent aux documents Données.
Le contrat de bibliothèques séparées est retiré par la décision 0252 ; les assertions
de contenu, de droits, d'historique et de liens restent applicables à l'identité commune.
Les tests de PJ Dataset vérifient les liens vivants, les droits indépendants, les conflits,
les doublons, le détachement sans suppression et la liste File Sharing. Les anciens tests
d'édition JSON passent désormais par DocumentEditor avec sa contribution Données.
Les tests HTML vérifient aussi la lecture d'une valeur native actuelle sous ses droits propres.

`app/dataset/tests` couvre le codec commun, le JSON libre à chaque écriture, les alias
vérifiés, les droits, les révisions et la restauration. `test_schema_removal.py` vérifie la
contraction DbAdmin et son rejeu sur une base synthétique peuplée, sans perte de contenus,
d'historique, de droits ou de PJ. `e2e/specs/datasets.spec.mjs` exerce l'éditeur assemblé.
`test_upgrade.py` reconstruit l'absence des tables Dataset avec les anciennes références
documentaires et le cycle Process ajouté dans le même delta. Le vrai pipeline Atlas/DbAdmin
doit préserver JSON, historique, droits, consentements et quotas, puis converger au rejeu,
y compris après interruption entre expansion et transfert. Le scénario reproduit l'erreur
`42P01` avant la correction de la politique d'expansion.
Les suites Memory et Process conservent les contrôles de consentement, quotas concurrents,
révocation des droits, profils historiques et intégration moteur.
La saisie et la collecte HTML restent couvertes par les tests des applications documentaires.
`test_management.py` vérifie le remplacement atomique des droits agents/utilisateurs/groupes,
le refus du repartage par un éditeur et en lecture seule, les versions obsolètes, la suppression
et les utilisations filtrées avant pagination. Le parcours E2E Dataset exerce le même composant
de partage que les Documents, découvre une application documentaire puis confirme la suppression.
Il vérifie aussi le changement de sélection dans la bibliothèque, la conservation de la recherche,
la confirmation des brouillons non enregistrés, le retour mobile et la création depuis la liste.

Ce catalogue part des usages et des responsabilités des modules. Les suites citées sont les
points d’entrée vérifiables ; une ligne ne signifie ni couverture exhaustive ni qualification
d’un service externe. Les résultats exécutés et les remplacements sont consignés dans
[la revue du 10 septembre](../../../project/audits/2026-09-10-functional-tests.md).

Pour une évolution, préciser la garantie changée et celles à préserver, lire leurs contrats
et tests, puis choisir la couche la moins coûteuse qui prouve l’effet. Conserver un test utile
est une décision à part entière : aucun quota de tests nouveaux par module.

## Audio et catalogues fournisseurs

`app/audio/tests/test_audio_mcp.py` vérifie le schéma facultatif `minutes`, le refus des durées
invalides avant lecture, et le fichier MP3 réellement transmis au STT : source complète sans
limite, préfixe avec décimales, source plus courte que la limite, nettoyage et original intact.
La couverture existante des contenus longs vérifie aussi qu’un préfixe court n’entraîne aucune
synthèse du reste. `test_audio_service.py` décode les MP3 produits pour contrôler leur durée,
les limites entre segments et l’arrêt anticipé de la lecture. La sélection des sous-titres
YouTube reste bornée à leurs horodatages, avec conservation des phrases chevauchant la limite.

Les suites `tests/test_transcription_service.py` et `core/util/tests/test_http_multipart.py`
protègent l'envoi audio depuis des octets ou un fichier et la fermeture des handles après
erreur ou annulation. `tests/test_audio_resource_discovery.py` couvre les catalogues vocaux
publics, leur cache séparé par fournisseur, son expiration et le réessai après panne.

<a id="processes"></a>

## Processus métier internes

Le scénario de convergence de `test_native_bpmn.py` couvre les bifurcations directes et
imbriquées par des activités ordinaires, les six ordres de réponse et une seule admission
de la tâche suivante. Il conserve aussi un cas de passerelle historique. Le parcours
`ordinary activities can branch` de `native-processes.spec.mjs` construit les branches et
leur réunion par les poignées ordinaires, sans bloc de parallélisme à ajouter.

`back/app/process/tests/test_run_execution_state.py` vérifie l'atomicité des données
fonctionnelles et des reçus du run, le rejeu idempotent, les rollbacks et le refus des
écritures tardives après un état terminal. Les scénarios existants de
`test_native_bpmn.py` couvrent les fusions concurrentes, la perte d'accusé de réception
et les fichiers transmis aux sous-processus. Le test de stockage vérifie aussi l’absence
de création de Dataset/Document et l’héritage puis la révocation des droits du processus
sur les variables et les fichiers gérés.

`test_run_observation.py` protège les dates de début et de fin de la liste native.
`front/app/process/runTiming.test.mjs` vérifie que la durée commune aux deux moteurs
exclut l’attente initiale, se fige en fin d’exécution et reste indisponible sans début.

`front/browser-tests/process-loading.spec.mjs` vérifie que le catalogue s'affiche sans
télécharger les fiches d'exécution ni attendre les agents et le contrôle n8n. Les runs
ne sont chargés qu'au dépliage du processus ; les sous-listes restent isolées et une erreur
de chargement permet un réessai, sur ordinateur et mobile. La pagination conserve les totaux
serveur et les pages indépendantes ; le rafraîchissement global recharge les sous-listes
ouvertes sans changer leur page, comme les événements d’exécution et les reconnexions.
Le retour de l’éditeur conserve recherche, tri, pagination et dépliage sur ordinateur
et mobile ; changer d’utilisateur réinitialise ces préférences.
Une rafale pendant un chargement lent déclenche un seul rechargement supplémentaire ;
replier la liste retire ses abonnements aux événements.
La recherche, les archives, les descriptions et les compteurs en direct se vérifient
sans charger de fiche d’exécution ; une réponse tardive d’un filtre précédent est ignorée.
Le catalogue de l’éditeur exclut les workflows externes. La ligne et l’icône d’édition ouvrent le processus sans déplier les exécutions ;
la zone de la flèche à gauche déplie les exécutions sans naviguer, avec accès au clavier.
L’éditeur externe conserve les brouillons après
échec, respecte la lecture seule et ignore une réponse tardive d’un autre processus. Les fiches
retardées restent refermables et se rouvrent sur ordinateur/mobile. Le scénario de mesure
joint les requêtes de modules, leur volume décodé et le délai d'affichage, sans seuil temporel
fragile. `e2e/specs/process-catalogue.spec.mjs` crée un processus depuis le catalogue dans le
frontend compilé en mode production, le rouvre et déplie cinq exécutions réellement lancées.
Il vérifie que le catalogue mobile exclut les processus externes et que les profils complets
des agents ne sont pas chargés. `storeConcurrency.test.mjs`
protège l'affichage indépendant des définitions et la conservation des agents lors d'un filtre.

`back/app/process/tests/test_catalogue_performance.py` mesure les listes autorisées sur une
base PostgreSQL isolée avec cinq exécutions et force les seuils de compilation JIT qui
reproduisaient plusieurs secondes de latence. Il contrôle le réglage JIT local à la transaction
avant les lectures réelles des catalogues et des inspections de runs, métriques, activités et
occurrences, puis son rétablissement après commit et rollback. Les fixtures d'inspection
vident leur cache d'identité ORM pour provoquer de vraies lectures. L'ancien seuil global
de deux secondes est retiré : il ne distinguait pas la compilation SQL des pauses ailleurs
dans la suite. Les durées restent diagnostiques ; une mutation jetable qui réactive le JIT
doit faire échouer ce contrôle. Les tests de permissions des processus conservent les refus,
les partages et l'exclusion des définitions orphelines ; l'optimisation du filtre d'accès
retire les branches de dossiers et de pièces jointes inutiles à ces listes.
La même suite borne à trois les lectures SQL des pages de 10, 50 et 500 résumés liés
aux Tasks/runs autorisés. Les listes MCP personnelles et administratives réutilisent
la sélection SQL des droits et la projection groupée, sans hydratation de l'état privé
ni vérification par élément ; les scénarios conservent la révocation de connexion et
le refus des runs hors périmètre. La suite préserve les JSON métier complets,
l'ordre, les libellés archivés et les données stockées,
compare les changements tardifs à la lecture détaillée et relit un résultat validé par
une session indépendante. Le parcours E2E du catalogue vérifie aussi les cinq résumés
de l'API générale avant et après réouverture. Les contrôles MCP et HTTP existants
conservent les refus après révocation ; leurs vérifications de droits restent actives.
Le même budget couvre le handler de liste générale : la sélection omet ses cinq JSON
privés, tout en conservant les entrées/sorties publiques et en excluant un lanceur hors
périmètre. Les neuf filtres sont exercés avec et sans projection. Une lecture détaillée
puis un consommateur complet dans la même session retrouvent l'état privé conservé.
`test_router_scope.py` vérifie aussi les refus HTTP de cette liste sans session ou sans droit.

Le scénario HTTP de contenu dans `app/topic/tests/test_service.py` traverse réellement
la résolution asynchrone des privilèges par domaine et la réouverture du même sujet.
Il complète les tests de service qui ne passent pas par ce handler.
`test_catalogue.py` protège la pagination commune au-delà de 500 définitions, les recherches
littérales et les archives, les droits distincts des runs natifs et externes, les attentes
humaines et le nombre borné de lectures SQL. La mesure de transfert compare l’ancienne liste
complète avec une page sur les mêmes données synthétiques.

`front/browser-tests/native-processes.spec.mjs` exerce le diagramme d'exécution dans les
modales du Chat, de la définition et du suivi ainsi que le contenu partagé : activité en cours,
résultats/données en lecture seule, activité non exécutée et rejet d'une réponse tardive
après changement de nœud. Le parcours Chat vérifie aussi fermeture/réouverture sur ordinateur
et mobile ; son scénario de processus externe conserve la lecture des entrées/sorties.
Les entrées Chat, catalogue et suivi réutilisent la même modale native, y compris son en-tête.
Le scénario temps réel vérifie le statut, la durée et le coût de cette modale,
les événements filtrés par run, les mises à jour pendant
des requêtes en cours, la fiche ouverte jusqu'au résultat final, la reconnexion et le
nettoyage des abonnements à la fermeture. Les statistiques retardées ne bloquent ni
l'ouverture du graphe ni sa progression, et une réponse tardive d'un autre run est ignorée.
Le scénario externe de `chat.spec.mjs` vérifie aussi la lecture du résultat actualisé par
WebSocket, les actions limitées aux privilèges, la fermeture et la réouverture du détail partagé.
`test_native_bpmn.py` vérifie les permissions et la consultation
indépendante de la pagination générale, avec isolation des corps de boucle et limite de 500.

Les modales de processus restent utilisables lorsque le téléchargement d'un écran d'un
autre domaine est indisponible. `topic-detail.spec.mjs` conserve la lecture, les erreurs,
le réessai et la fermeture des autres types de ressources. `chat.spec.mjs` vérifie le tri
chronologique, la conservation de la position au chargement des runs plus anciens et le
défilement vers les nouveaux runs sur ordinateur et mobile.

`test_run_observation.py` couvre la participation figée, les rôles inutilisés, les ACL
héritées du Process, la révocation de l'administration dédiée et le cycle
attente/pause/reprise/arrêt. Les scénarios de suivi de `native-processes.spec.mjs`
exercent les commandes sur la même exécution, la confirmation d'arrêt, la lecture seule
et la disparition des attentes terminées. Le parcours assemblé reprend une activité
humaine après pause puis recueille sa réponse dans le Chat.

Le scénario d'historique de `front/browser-tests/native-processes.spec.mjs` vérifie la
pagination serveur des sauvegardes, le réessai d'une page en erreur et la conservation
du brouillon pendant la navigation dans l'historique. Les confirmations de retour et de
suppression sont exercées avec annulation et erreur serveur, sans perte du brouillon.
`test_native_bpmn.py` vérifie les droits HTTP, le refus de supprimer l'état courant,
la pagination sans cet état et la conservation des exécutions après suppression d'une sauvegarde.

Le profil v2 est couvert par `test_typed_values.py` et les scénarios typés de
`test_native_bpmn.py` : transport récursif, nullable omis, défauts, types stricts,
round-trip XML, sorties locales, protection du Dataset global, intégration idempotente
après accusé perdu, conflits et URI sans transfert. Les six ordres de convergence de
trois tâches humaines n'admettent qu'un successeur. REST utilise un serveur HTTP
synthétique avec les vraies connexions ; les refus HTTP sont conservés. Les tests du port
de code remplacent seulement le runner distant et vérifient attente, identité, refus
sans runner et confirmation d'arrêt ; ils ne qualifient aucune isolation système.
Les composants testent la sauvegarde des déclarations, les brouillons invalides et
omission/null/false. Le parcours assemblé typé utilise un vrai utilisateur affecté,
le formulaire de sortie et PostgreSQL, avec refus des défauts invalides à la sauvegarde.
Les garanties de pool partagé décrites ci-dessous concernent le profil historique v1.

`back/app/process/tests/test_native_bpmn.py` exerce le compilateur, les expressions,
Documents/grants/Datasets réels, la reprise tâche, les droits humains et orphelins,
FOR/WHILE, convergence, arrêt à la première erreur, debugger et appels courants. Les services et PostgreSQL
restent réels ; la réponse du harnais est synthétique. La campagne Lab admet et observe
un vrai Run sans mock externe. `front/browser-tests/native-processes.spec.mjs` monte
les composants réels avec des réponses HTTP synthétiques : connexions/clavier,
lecture seule, conservation des brouillons et sauvegarde avec révision attendue.
Les acteurs survivent à l'aller-retour XML ; les inversions humain/agent sont refusées.
La suite vérifie l'agent réellement affecté et l'écriture des données de son run, ainsi que
l'attente humaine, le refus d'un autre utilisateur, la désactivation,
les réponses répétées et l'annulation. Les composants construisent le flux depuis Début,
insèrent depuis les poignées en préservant les conditions et filtrent les acteurs compatibles.
La réponse humaine conserve son brouillon après une erreur réseau. Les captures synthétiques
servent à l'inspection visuelle en clair, sombre et mobile, sans figer la présentation.
Le glisser-déposer change les acteurs agents et humains au dépôt, conserve types et liens,
refuse les lignes incompatibles et annule sur Échap ou révocation de l'édition. Le parcours
assemblé vérifie l'affectation après sauvegarde, rechargement et lancement.
`e2e/specs/native-processes.spec.mjs` exerce l'application assemblée : édition et
sauvegarde, tâche réellement admise, suivi de fin, données persistantes et graphe du Run
préservé après modification de la définition. API et PostgreSQL restent réels ; seul
le harnais est synthétique. Les paramètres de pagination encodés dans l'URL sont aussi
vérifiés par HTTP avec les droits réels sur les routes Process et Lab.
Les valeurs du run sont vérifiées dans les cartes des variables. Les anciennes assertions
sur les champs JSON d'entrée, de sortie et de retour d'opération sont retirées : la fiche
d'activité vérifie désormais les statuts, les instructions en lecture seule et l'absence
de ces champs. Le scénario d'événements concurrents vérifie le statut final de la fiche
ouverte après une réponse tardive.

Le parcours de `test_activity_controls.py` utilise le vrai scheduler, ses leases,
la façade Agent, le client du harnais, MCP HTTP et PostgreSQL ; seul le harnais distant est
synthétique. Il couvre la perte du résultat distant avant la réponse humaine, la réconciliation
sans nouvel effet, un nouveau tour consommant la réponse, une deuxième question dans la tâche
suivante, la pause du processus, le redémarrage de l'engine et l'unique notification finale.
Les tests protègent aussi les anciennes références, les retraits concurrents, le rollback
et une activité déléguée qui continue d'échanger dans la conversation de lancement.

`app/process/tests/test_decisions.py` exerce les deux branches des IF IA/code/humain,
et `app/process/tests/test_llm_decisions.py` les deux sous-modes IA : appels LLM directs
texte/décisionnels sans tâche, résultat réutilisé après reprise, annulation et erreurs sans
branche implicite. Un IF texte préparé avant le rendu Rust reprend sans Pydantic AI
si son premier appel n'a jamais été soumis. Le test vérifie l'identité de la demande,
la tentative unique et l'absence de nouvelle branche après relecture.
Ce dernier fichier protège aussi les tâches LLM à appel unique : sorties
sélectionnées, acteur délégué ou ligne humaine, absence de Task, reprise, annulation et
refus des sorties invalides. `graphEditing.test.mjs` protège la création des quatre types
et la conservation du traitement lors d'un changement d'acteur.
`native-processes.spec.mjs` vérifie le panneau de paramètres, le choix du traitement et du modèle,
la reprise du chargement après erreur, l'enregistrement et la réouverture en lecture seule.
Le premier fichier protège aussi les droits et reçus humains, la modification du Dataset par retour Python ordinaire et
le vrai worker Monty : accès système/réseau refusés, boucle et saturation bornées.
Le test du broker Python dans `test_native_bpmn.py` utilise les vraies façades de Services
avec PostgreSQL et remplace le transport runner. Il couvre une approbation MCP, une connexion
REST révoquée, une référence étrangère et la redélivrance d'un reçu sans rejouer l'effet.
Les scénarios REST direct et Python vérifient qu'une requête rejetée localement ne contacte
pas le fournisseur. Le scénario de réponse REST perdue conserve l'intention incertaine.
`test_python_reconciles_n8n_insert_with_read_only_evidence` vérifie une insertion unique,
le refus des preuves absentes, étrangères, contradictoires ou multiples, la connexion d'origine
et un seul reçu face à deux workers. `make qualify-process-n8n` ajoute le même parcours
de perte de reçu sur l'API réelle d'une instance n8n 2.48.5 jetable.
`make qualify-process-harness` fait exécuter une activité BPMN v2 par le scheduler de
Tasks, le vrai SDK Claude Agent et le serveur MCP Galaris dans un réseau Docker isolé.
Le modèle est déterministe. Les scénarios vérifient une sortie valide et un type incompatible,
puis la lecture du fichier par `file_read` et le résultat remis par `process_activity_complete`.
Une fonction active avance sans accord supplémentaire. En mode Sur demande, le test vérifie
que le reçu n'existe qu'après l'accord, que le même run agentique reprend et que le contexte
révoqué refuse un appel tardif. Les scénarios d'annulation vérifient l'arrêt de Claude, le rejet
d'un accord tardif et la préservation des données. Si la première confirmation d'arrêt se perd,
le Process reste en annulation jusqu'à ce que le harnais confirme l'arrêt.
Les droits de lancement et de lecture du Process sont aussi vérifiés.
Les résultats détaillés sont conservés sous `artifacts/process-harness-qualification/`.
Les composants Chromium exercent les trois choix du diagramme. La qualification du superviseur et de `runsc`
sur une VM dédiée reste suivie dans le plan BPMN.
Le parcours de fichiers utilise le bootstrap CPython, le stockage et les outils MCP réels.
Il perd une réponse du broker et interrompt la clôture de la Task pour vérifier une seule
création et la consommation de son URI par le successeur. Les scénarios locaux couvrent
aussi un refus d'URI privée, une révocation après accord et un bail Python expiré.
`test_worker_concurrency.py` vérifie les slots indépendants et redémarre le vrai processus
de travail après sa terminaison dans la base isolée. `test_python_supervisor.py` injecte
une panne Docker qui dépasse les premières tentatives de nettoyage et des reçus Docker
perdus. `make qualify-process-python` vérifie le transport TLS, l'arrêt physique et les
capacités du broker sur la VM de test. `test_python_runner_endurance.py` y qualifie 112
calculs à quatre en parallèle et mesure le délai d'obtention de leurs reçus d'arrêt.
La variante Monty vérifie le nettoyage après perte de la réponse de soumission.
Les scénarios REST vérifient la connexion de l'agent
affecté, le refus après révocation, l'expiration à quinze minutes et le rejet d'un ancien
identifiant ou d'un appel dont les arguments ont changé. Après la perte du résultat REST,
l'inspection garde le blocage de réconciliation et le debugger refuse la reprise même si
la sandbox s'arrête avant l'échéance.
Deux sessions PostgreSQL exercent la livraison tardive d'un reçu REST. Un second worker
ne renvoie pas la requête, une modification concurrente du run reste intacte et le suivi
retire le blocage de réconciliation lorsque l'arrêt se termine avec le reçu d'origine.
Le scénario File Sharing perd le reçu du broker après une création locale approuvée.
Le journal de Services suffit pour clôturer la Task et le test vérifie exactement un
fichier créé. Une preuve d'un autre agent, d'une autre tâche ou d'un autre appel est refusée.

Le test `test_n8n_qualification_maps_a_result_between_two_native_runs` utilise le fichier
`back/bridge/n8n/tests/fixtures/qualification-cycle.json` importé et publié sur un n8n
jetable. Depuis le conteneur de tests, `QUALIFY_N8N_URL` désigne cette instance et
`QUALIFY_N8N_TOKEN_FILE` un fichier privé contenant une clé de lecture des workflows
et exécutions. Deux BPMN encadrent l'exécution n8n et vérifient sa transformation
de la variable, le refus d'un agent étranger et le départ après une lecture anticipée.
Les tests locaux couvrent aussi cinq niveaux de boucle et la pagination de 505 occurrences.
Les parcours Chromium assemblés exécutent une tâche code, puis un IF code ou le clic
humain False dans Chat pour les anciennes définitions. Les composants vérifient les deux
poignées et la conservation du mode lors du déplacement entre acteurs.
Le parcours humain ajoute une activité par poignée, sauvegarde, lance, répond depuis
la boîte d'activités affectées et vérifie la reprise jusqu'à la fin du Run.
Le JSON métier et les pièces jointes sont communs à toutes les tâches d'un Run : les
tests vérifient lecture/écriture via File Sharing, révisions dépassées, préservation
des modifications parallèles, accès humain/agent, boucles et isolation entre Runs.
Les anciens oracles de schémas, slots et affectations sont retirés avec ces fonctions ;
le compilateur vérifie qu'ils ne créent plus d'exigences cachées. Le brouillon JSON
invalide est protégé sur les arguments Service qui restent éditables. Le parcours humain
assemblé édite le Dataset, ajoute un fichier et vérifie leur conservation jusqu'à la fin.
L'arrêt sur erreur remplace les anciens tests de réessai/secours : une seule tentative,
aucun successeur, annulation des branches actives, codes d'erreur conservés pour les
exécuteurs et les enfants, données préservées. Les exceptions inattendues sont aussi couvertes.
Les suites Dataset/partage couvrent les consommateurs communs. Elles ne qualifient
pas à elles seules les effets d'un harnais ou d'un serveur n8n réel.

<a id="code"></a>

## Dépôts Git dans la discussion

`front/browser-tests/file-browser-code.spec.mjs` couvre aussi le menu contextuel des
dépôts `console://` dans Fichiers : checkouts et worktrees, clic droit, clavier, mobile,
réouverture avec brouillons conservés, refus et réponses tardives. Le menu du répertoire
ouvert est accessible depuis la zone des fichiers. `back/app/code/tests/test_workspaces.py`
vérifie l’enregistrement hors discussion, la déduplication et les droits propres au dépôt.

`back/app/console/tests/test_repository_listing.py` couvre la découverte SFTP bornée,
les chemins depuis le home, les worktrees, les liens symboliques et les résultats partiels.
`back/app/code/tests/test_workspaces.py` couvre aussi la découverte réservée au propriétaire,
les refus HTTP hors discussion et l’association explicite sans démarrer l’IDE.
`front/browser-tests/chat-code-workspace.spec.mjs` exerce l’ouverture depuis la liste sans
message de l’agent, au clavier et sur mobile, le retry, les résultats partiels et les réponses tardives.

`back/app/code/tests/test_workspaces.py` vérifie les grants exacts, la déduplication,
les tickets expirés, la révocation et le refus de changer de cible avec PostgreSQL réel.
Le déploiement Console couvre les droits de gestion, la vérification du tunnel avant publication
des paramètres chiffrés, les changements de droits pendant l’installation et la conservation
des URI des seuls checkouts inchangés. Une session ouverte empêche de changer son runtime.
`front/browser-tests/console-recovery.spec.mjs` protège le déploiement direct sans test SSH
préalable dans la fenêtre, les blocages globaux explicitement expliqués au clic, le retry,
les réponses tardives et la sauvegarde qui conserve le credential sans le renvoyer au navigateur.
Le parcours avec `ConnectionList` et son formulaire réel vérifie que Tester et Déployer
conservent l’activation enregistrée, même après modification non enregistrée, annulation et
réouverture, pour une Console active comme pour une Console volontairement inactive.
Le panneau vérifie aussi les changements de thème Galaris sans API de synchronisation IDE,
les réponses retardées et la navigation explicite sans remplacer un buffer. La qualification
native exerce le diff d’un fichier et les vues de changements indexés/non indexés.
La maintenance automatique sélectionne uniquement les Consoles externes actives déjà configurées,
vérifie un service à jour même avec des sessions ouvertes, refuse un remplacement avec sessions
actives et conserve les paramètres d’accès. Les erreurs distantes reconnues indiquent l’étape
et le motif ; un motif inconnu ou une sortie distante privée ne sont jamais réaffichés.
Une panne ne divulgue pas de secret et n’empêche pas
les autres cibles d’être vérifiées. `make tests-update` protège l’exécution après disponibilité
du backend et la propagation d’un échec de maintenance à `make update`.
Les échecs injectés imposent aussi un journal privé de l’étape, de la commande, du code de
sortie et de tous les logs de démarrage backend, pour les sources et les releases :
première erreur suivie de plus de 350 lignes, erreurs multiples, stderr, masquage des
secrets, erreurs non fatales et échecs de collecte, de filtre ou d'écriture. Une panne de
diagnostic conserve le code d'échec initial et ne réaffiche jamais la sortie brute.
`core/tests/test_update_diagnostics.py`
vérifie la conservation des causes et des sorties utiles sans secrets, les permissions,
la rétention bornée et le repli explicite lorsque le stockage échoue. La CLI de maintenance
doit afficher le chemin du diagnostic et poursuivre les autres cibles.
`code-executor/tests/test_deployment.py` vérifie l’orchestration avec une frontière Docker
simulée, dont l’exigence d’une colonne PID pour `docker top` et le refus de remplacer un
éditeur dont des processus de session sont actifs. Le contrôleur demande `pid,comm` et
compare les noms de processus sans leurs PID. Les suites natives ci-dessous vérifient
séparément code-server réel et ses montages.
`make tests-code` vérifie également ce contrat de `docker top` avec Docker réel sur un
conteneur jetable suspendu, pour ne pas qualifier le seul comportement d’un double de test.
`front/browser-tests/chat-code-workspace.spec.mjs` exerce les composants du panneau partagé,
la conservation de l’iframe non enregistrée et l’isolation des séquences/rooms ; son contenu
IDE est une fixture explicite. La suite documentaire existante protège ses propres parcours.
`make tests-code` utilise Bubblewrap, un Git réel et une forge SSH synthétique pour les
montages, les worktrees, l’identité partagée, pull/push et un rebase en conflit.
`make tests-code-browser` utilise code-server réel pour les changements externes et le
conflit de sauvegarde natif, puis le transport Console réel vers une cible SSH préparée.
Les archives de profils sont restaurées avec leurs brouillons ; une sauvegarde échouée,
une maintenance concurrente ou une archive dangereuse laisse les données protégées.
Elle exerce également le lancement à ticket, le cookie scoped, les workers, WebSockets
et la sauvegarde sur l'origine unique, derrière les proxies Nginx et Vite réels,
à travers la passerelle Galaris avec PostgreSQL réel, dans Chromium,
Firefox et WebKit, y compris l'expiration suivie d'une reprise du cookie et des WebSockets
sans remplacement du buffer. L'arrêt réel du processus IDE vérifie la sauvegarde dans
une fenêtre de récupération avec l'ancien brouillon toujours accessible. Le panneau
vérifie aussi l'annulation par backdrop et la confirmation avant un second remplacement.
Les droits retirés et les cibles modifiées restent refusés.
L'aperçu Markdown Firefox est une limitation acceptée, surveillée par un scénario distinct
en échec attendu ; les scénarios d'édition restent entièrement bloquants. Les mesures agrégées d'ouverture,
d'actualisation, de mémoire et de CPU sont jointes aux résultats du runtime synthétique.
Les résultats de ces dernières qualifications sont des artefacts d’exécution ; leur
présence au catalogue ne remplace pas une exécution réussie.

## Médias et preuves acquises

`chat.spec.mjs` distingue les appareils mobiles des fenêtres desktop étroites : Retour
insère un saut de ligne sur téléphone/tablette, Entrée envoie sur ordinateur et Maj+Entrée
conserve le saut de ligne. Les profils tactiles Android, iPhone et tablette vérifient le focus
sans aucun blur pendant la préparation, son refus et l’envoi, le vidage après acceptation
et la conservation d’un nouveau brouillon saisi pendant l’envoi. L’émulation Chromium
ne qualifie pas l’affichage du clavier logiciel sur un véritable appareil Android ou iOS.

`chat-internal-attachments.spec.mjs` vérifie la sélection de fichiers internes hors du
texte, l’envoi sans texte, le maintien du brouillon après refus et les cartes avec
miniature en mobile et desktop. Le scénario « internal image attachments » de
`e2e/specs/chat.spec.mjs` vérifie la publication réelle d’une URI `file://`, seule ou avec
une image locale dans le même message, et leurs cartes après rechargement.
`test_native_resources.py` couvre les droits de publication ;
`test_native_facade.py` conserve la séparation texte/références dans le journal et le runtime.
`app/chat/tests/test_attachment_http.py` traverse le véritable endpoint multipart : un ou trois TXT
dans un même envoi, liste interne vide ou mélange avec une URI interne, persistance et relecture.
Chaque fichier reste référencé dans le prompt agentique et lisible par la façade de fichiers.
Les références mal formées, non textuelles, trop nombreuses ou inaccessibles sont refusées
avant stockage de l'upload et publication. Ce niveau HTTP couvre le décodage du formulaire,
qui n'était pas exercé par les appels Python directs des tests précédents.

`tests/test_transcription_service.py` vérifie qu'un commit ElevenLabs vide conserve la session
et permet de transcrire le tour suivant. `app/voice/tests/test_engine.py` empêche ce résultat
de relancer une transcription ou de créer un round, un message ou une réponse vocale.
`front/app/chat/liveState.test.mjs` couvre le retrait de son indicateur sans message vide.
Ces tests synthétiques ne mesurent pas la latence d'un appel réel ni les hallucinations STT.
`tests/test_embedded_claude_voice.py` vérifie que l’affectation du harnais des tâches laisse le
choix vocal au fournisseur temps réel ou à Pydantic AI pour les tours transcrits. Les anciens
cas propres au pipeline vocal Claude sont retirés. Les interruptions et la transcription
en streaming restent couvertes par `app/voice/tests/test_engine.py` et
`app/voice/tests/test_realtime_engine.py`.
Le scénario d'annulation immédiate sur détection locale est remplacé par la garantie
pause → reprise sans texte, ou annulation après transcription finale non vide,
en STT batch et streaming. Les tests couvrent les détections successives, les
résultats périmés et le raccrochage pendant une pause. `test_audio_pacing.py`
vérifie aussi la conservation exacte du PCM et des fragments de trame durant la
pause sur les pistes réelles Chat, Matrix et Nextcloud, puis leur reprise ou abandon.

Ces suites couvrent aussi la transcription partielle avant commit, le cumul des longs
segments et le rattachement à la bonne prise de parole pendant un commit lent.
`liveState.test.mjs` vérifie le remplacement des fragments et le relais au message
persisté sans réapparition due à un fragment tardif. `chat-transcription.spec.mjs`
exerce la bulle d'écoute, le texte littéral progressif et le message définitif sur
mobile et ordinateur. Les événements fournisseurs sont synthétiques, sans compte ElevenLabs réel.

`app/voice/tests/test_turn_detection.py` exécute le vrai modèle Silero sur une voix Flite
entièrement synthétique, normale ou atténuée, et sur silence, bourdonnement, souffle et clics.
Les découpages de transport varient sans changer le signal. Les tests de segmentation
injectent leur classificateur pour conserver leurs garanties de pré-roll et de pause sans
assimiler une amplitude constante à de la parole. `test_engine.py` vérifie l'écoute pendant
un STT batch ou streaming lent, la conservation du texte arrivé tard, l'absence de réponse
périmée après nettoyage, l'annulation au raccrochage, le dépassement borné de la file et le
départ anticipé du premier segment TTS sans perte de texte. Le test ElevenLabs couvre aussi
40 secondes de parole ou de silence avant le commit final et le tour suivant.

`app/voice/tests/test_audio_pacing.py` exerce les pistes réelles du Chat, de Matrix et
de Nextcloud avec une horloge synthétique commune : cadence sans dérive due à l'encodage
ou aux réveils tardifs, reprise sans rafale après une suspension, PCM et timestamps
préservés, interruption pendant l'attente et annulation sans perte de trame. Les tests
de vidage seuls ne détectaient pas cette dérive. Ces mesures isolent le transport ;
elles ne mesurent pas la latence du fournisseur vocal ni celle du réseau réel.

`app/voice/tests/test_realtime_engine.py` reproduit un outil suspendu pendant une reprise
de parole : l'interruption et l'audio suivant passent sans attendre son résultat. Le même
moteur vérifie les annulations fournisseur, les événements tardifs, l'ordre des outils,
le round d'autorité conservé, la file bornée, la fermeture après erreur, l'annulation au
raccrochage et une seule relance après les résultats et autorisations. Les fournisseurs
et outils de ces scénarios sont entièrement synthétiques.

La révocation et la suppression différée des flux audio sont couvertes par
`app/voice/tests/test_monitoring_service.py`, `test_runtime_control.py` et `test_session.py` :
transactions PostgreSQL réelles, propriétaire distant, erreurs tardives de fermeture,
reprise du nettoyage, permissions HTTP et écritures tardives refusées.
`front/browser-tests/voice.spec.mjs` exerce aussi la confirmation du raccrochage,
la conservation du tour pendant un nettoyage, le réessai et les réponses tardives après
navigation. Les transports audio et API des composants sont synthétiques ; aucun appel
réel réparti entre deux processus avec redémarrage n'est certifié par ces scénarios.

`front/app/chat/voiceCallPlayback.test.mjs` couvre l'ouverture de la sortie Web Audio Android
après l'acquisition du micro, le consommateur WebRTC natif silencieux requis par Chromium,
le déblocage par geste, les reprises tardives, la fermeture et les traitements micro de conversation.
L'attente ou l'annulation de permission ne doit pas ouvrir la sortie prématurément.
Les anciennes préférences locales de volume et de mode multimédia sont ignorées ; leurs tests
de persistance ont été retirés avec ce contrat abandonné.
Le scénario Android de `front/browser-tests/voice.spec.mjs` transmet une tonalité synthétique
entre deux vrais pairs WebRTC dans Chromium, mesure le signal envoyé à la sortie,
vérifie l'acquisition du micro avant la sortie, l'absence de curseur de volume interne et
la libération au raccrochage au clavier. L'user-agent Android
sélectionne le chemin applicatif ; ce test sur Linux ne certifie ni les touches physiques
de volume Android, ni les profils Bluetooth, ni le focus audio d'une PWA sur téléphone.

`back/app/image/tests/test_image_mcp.py` couvre les références d'image sous forme d'URI,
de liste ou de liste JSON encodée, le nettoyage des temporaires et le nom conforme au format
natif sans conversion ni remplacement d'un fichier voisin. Le parcours de
`back/app/memory/tests/test_document_resources.py` génère un PNG synthétique, le copie en pièce
jointe, l'intègre au document et vérifie les droits du lecteur.
`back/app/llm/tests/test_native_image_generation.py` couvre aussi un fournisseur OpenRouter
dont les résolutions disponibles sont plus restreintes que celles du modèle : après un refus
explicite du routage, une seule tentative utilise la résolution par défaut, avec les mêmes
références et le même cadrage demandé. Les deux appels gardent leur diagnostic ; un second refus
ou une annulation termine le repli. Les refus d'accès, de contenu et les erreurs ambiguës
ne déclenchent pas de nouvelle génération.
`back/app/chat/tests/test_native_facade.py` vérifie l'envoi MCP d'un fichier à un humain,
avec et sans tâche, sur de vraies transactions PostgreSQL indépendantes : la synchronisation de
la room ne bloque pas son propre reçu, les octets et le message restent lisibles. Ce scénario
emploie `committed_database` ; les savepoints partageant une connexion masqueraient ce blocage.

L'analyse documentaire relève de `app.llm` et ne crée aucune définition ni exécution
de processus métier. `back/tests/test_document_analysis.py` protège cette séparation,
la reprise des lots de 500 pages sans double facturation, l'annulation, les droits,
la progression par le scheduler et le transfert idempotent des anciens runs techniques.
Le cache de préparation temporaire réutilise les conversions, revalide les droits et disparaît
avec son espace de travail.
Les scénarios HTML paramétrés de `front/browser-tests/attachment-previews.spec.mjs` protègent
le lecteur commun des PJ Documents, messages et liens : interaction isolée sous CSP restrictive,
téléchargement des octets d'origine, nouvel onglet et réouverture sur petit écran sans upload
de prévisualisation. L'ancien contrat de copie HTML temporaire avec ticket est retiré ;
les tests du stockage Chat protègent désormais aussi le round-trip d'une PJ HTML ordinaire.
Le même scénario raccorde les passages acquis au round sans préparation ni nouvelle inférence,
vérifie l'isolation agent/tâche/URI, les versions obsolètes et les reçus tardifs.
`back/app/dream/tests/test_conversation_memory.py` protège la capture d'un audio sans texte,
l'attribution et la langue, les répétitions, la revalidation avant application et après capture
(lecture, rappel et graphe), ainsi que la conservation d'une provenance indépendante.
`test_acquisition_automation.py` bloque la réacquisition d'un fait oublié depuis une révision
tardive du même round, tout en admettant une correction.
`test_search_performance.py` vérifie aussi le budget de requêtes par page pour les nouvelles
provenances conversationnelles sur un corpus synthétique de 6 000 souvenirs, sans cache
persistant des droits et sans élargir la portée privée de l'agent.
Les requêtes avec CTE sont incluses. La politique de planification ne modifie pas les
paramètres de connexion des transactions suivantes, après commit comme après rollback.
`test_memory_extraction.py` vérifie qu'une provenance ajoutée par LINK ne rend pas un
souvenir manuel ou un document préexistant dépendant de cette preuve conversationnelle.

## Administration des agents

`app/task/tests/test_galaris_isolation.py` vérifie le refus des délégations vers et depuis
l'assistant identifié, même renommé et sous droits administratifs, ainsi que les origines
héritées et les tâches déjà en file avant inférence. Les requêtes humaines et étapes du même
agent restent admises. `app/messenger/tests/test_contact_access.py` applique la même interdiction
aux deux sens des transports, salons, fichiers et invitations, sous les portées none/team/all.
`app/agent/tests/test_default_agent.py` vérifie les droits maximaux à l'installation et la
conservation des restrictions humaines lors des synchronisations suivantes.

Agent est documenté dans [agent-admin.md](agent-admin.md).
`back/app/agent/tests/test_team_directory.py` protège l'annuaire partagé en lecture seule :
équipes vides ou homonymes, effectifs courants, identités humaines/IA de même numéro,
recherches littérales et filtres, exclusion des comptes inactifs et suppressions logiques,
relecture après retrait et pagination sans omission après compactage réel du harnais.
Les appels sur serveur MCP réel, pour les runtimes interne et Hermès, vérifient l'accès sans
délégation administrative, l'exposition conversationnelle, la validation des arguments et
la révocation/réactivation d'une fonction sur le même serveur.
`back/app/agent/tests/test_tools.py` parcourt des annuaires synthétiques de 16 et 63 agents,
avec de petites pages et un annuaire vide, après compactage réel de l’historique du harnais.
Il vérifie chaque identité et URI, la continuation jusqu’à la fin sans doublon ni omission,
et le rejet des paramètres invalides avant accès aux données. Cette couverture remplace
le contrôle des résolutions LLM séquentielles : l’annuaire compact ne résout plus les
modèles de chaque profil ; cette lecture détaillée reste dans `agent_get`.
`back/app/agent/tests/test_avatars.py` vérifie le stockage JPEG dans une limite de 500 × 500,
les proportions, l’absence d’agrandissement, l’orientation EXIF et la transparence.
Son parcours HTTP remplace un PNG synthétique de plus de 8 Mio par un JPEG compact,
puis vérifie qu’un remplacement invalide conserve l’avatar et sa révision.
`back/app/agent/tests/test_avatar_generation.py` vérifie la génération humaine avec le profil
LLM par défaut, les droits de gestion, l’indisponibilité du modèle et la conservation de
l’avatar après une erreur ou une modification concurrente. Le parcours du bouton dans
`e2e/specs/agent-admin.spec.mjs` vérifie l’affichage et la réouverture avec un fournisseur
synthétique ; `front/browser-tests/agents.spec.mjs` vérifie le réessai et les réponses tardives.
`back/app/agent/tests/test_agent_admin.py` protège le CRUD sans contexte humain HTTP,
le périmètre du responsable, les services système et la délégation réservée aux humains,
les 34 fonctions et leur révocation sur un serveur MCP monté. Les appels directs sans Process
vérifient l’image valide, le fournisseur incertain, la révocation, le profil modifié,
l’avatar tardif, la suppression et le rejeu d'une autorisation sans nouvelle soumission.
`back/app/process/tests/test_dbadmin.py` vérifie la purge ciblée des anciens workflows
d’avatar et d’actualisation de catalogue. Les processus métier restent intacts et
les tâches d’attente reprennent. Sans tâche à réveiller, Rust règle les
autorisations dans la transaction de suppression, conserve les reçus existants
et vérifie l’état courant après une mise à jour concurrente.
`e2e/specs/agent-admin.spec.mjs` vérifie la création et deux portraits successifs réellement
affichés après navigation Vue sans rechargement, une civilité renommée et le refus après
révocation, avec un fournisseur synthétique.
`front/browser-tests/agents.spec.mjs` retarde la réponse d'un ancien catalogue puis
vérifie qu'elle ne retire pas le portrait chargé par le catalogue courant et que son
URL temporaire est libérée.

`front/browser-tests/agents.spec.mjs` exerce aussi la fiche Agent lors d’une bascule de
harnais. Une tâche active bloque toute écriture, même si d’autres tâches sont en pause.
Fermer le dialogue conserve les tâches en pause. Dans le cas où elles sont seules à
bloquer, la confirmation les termine avant l’enregistrement. Le parcours couvre aussi
la bascule sans tâche bloquante et le refus d’enregistrer si la vérification échoue.

## Organisation des tâches et planification

`back/app/agent/tests/test_conversation_dispatch.py` protège la préanalyse réservée au mode
conversation et conditionnée à Décision : références exactes, réponse versus suivi, lancement
indépendant, absence de conclusion avec contexte incomplet, erreur et annulation.
`back/tests/test_decision_workflows.py` vérifie la résolution réelle du profil et la persistance
des inférences conversationnelles, avec remplacement du seul transport HTTP. Le scénario du
contrôleur dans `back/app/harness/tests/test_conversation_prompt.py` vérifie l'injection dans le
prompt, les pièces jointes et la responsabilité de l'exécuteur sans analyse. Ces tests ne
mesurent ni la qualité sémantique ni la latence d'un modèle réel.

`back/app/task/tests/test_execution_scope.py` vérifie le refus d'écriture hors périmètre avant
tout effet, sa cause distincte d'une erreur d'arguments, sa transmission MCP jusqu'au modèle
avec ou sans checkpoint et la réussite après un amendement sourcé. Le test de preuve externe
dans `back/app/harness/tests/test_execution_evidence.py` interdit de falsifier ce diagnostic
comme une preuve native. Les modèles de ces parcours sont synthétiques ; ils ne qualifient
pas l'obéissance d'un fournisseur réel à la consigne de ne pas réessayer.

`back/app/agent/tests/test_planner_collections.py` couvre les traitements répétés : petits lots
mécaniques connus d'au plus cinq éléments en une feuille sans découverte ni replanification,
décomposition des traitements substantiels ou des lots trop grands/inconnus, une tâche
par élément de collection, vagues bornées, inventaire Dataset vérifié avec les ACL, refus des listes
incomplètes ou ambiguës, progression et reprise après rechargement sans rejouer les succès.
Le parcours PostgreSQL conserve l'inventaire figé même si le Dataset est modifié ensuite.
Il couvre les créations natives `data://` et les anciens alias documentaires vérifiés,
sans exiger la livraison d'un inventaire interne. `app/dataset/tests/test_datasets.py`
vérifie le refus d'un appel de création sans JSON avant effet, puis sa correction sans
ressource supplémentaire ni Document HTML de substitution.

Ces scénarios couvrent aussi les clôtures durables demandées après erreur ou blocage :
rapport exécuté sans reprendre les dépendances, échec global conservé, rechargement,
réveils idempotents et bilan actualisé après reprise manuelle. `test_planner_service.py`
couvre une clôture elle-même en erreur. `test_document_retrieval.py` vérifie la recherche
documentaire par nom sans rappel sémantique ni passages du corps, avec pagination et refus ACL.

`back/app/agent/tests/test_task_organization.py` protège le choix d'organisation dans
l'inférence existante, l'attente sans exécution, l'expiration et la réponse tardive.
Son scénario PostgreSQL couvre deux séries de clarification d'organisation puis la reprise,
sans accepter un ancien retour ; un autre cas protège la réponse reçue pendant l'envoi.
`back/app/task/tests/test_scheduler.py` vérifie la clôture de ces échecs sans retry automatique
dès le routage, en conservant le diagnostic et en libérant le bail.
`back/app/task/tests/test_work_tracking.py` vérifie avec PostgreSQL la reprise des jalons,
les écritures concurrentes, la révision, les droits, les pauses, l'idempotence et la
préservation des checkpoints, y compris une sauvegarde d’exécution entre lecture et écriture du suivi.
Ces tests vérifient aussi la persistance et la réouverture motivée des omissions facultatives,
le refus d'omettre un jalon obligatoire et la progression des seuls jalons applicables.
`back/app/agent/tests/test_executor_lifecycle.py` vérifie qu'un jalon obligatoire explicitement
bloqué interdit le succès et le retry automatique, tout en conservant bilan et coûts ;
une note facultative refusée ou omise ne fait pas échouer la réponse principale.
`back/app/file_share/tests/test_resource_service.py` vérifie l'export complet d'un snapshot
contenant des marqueurs historiques, en création et remplacement ; les écritures de contenu
abrégé fourni par le modèle restent refusées.
Le corpus synthétique `task_organization_corpus.json`
s'importe avec `scripts/import_lab_reference.py --corpus task-organization --install`.
Ses huit cas complètent les quinze frontières de routage ; une comparaison avec modèle
réel mesure décisions et latence, sans certifier la réalisation complète des missions.

Le corpus synthétique `back/app/lab/planner_boundaries_corpus.json` contient 24 cas de
granularité : collections ordonnées, reprise partielle, volumes inconnus, petits lots,
tâches uniques complexes, PLAN forcé, plan écrit explicitement demandé et clarification.
Il s'importe avec `scripts/import_lab_reference.py --corpus planner-boundaries --install`.
`test_reference_corpus.py` vérifie l'import authentifié, la persistance et les contrats.
Les références sont des exemples sémantiques ; les critères `acceptance_by_case` permettent
de distinguer plans vides, tâches uniques fragmentées et collections manquées. La qualité
requiert des appels réels et une revue des plans, pas seulement ces tests sans modèle.
`back/app/lab/tests/test_evaluation.py` interdit un verdict favorable pour une sortie
sans brief ou étapes, ou mélangeant plan et clarification. Les fixtures de succès des
tests de génération et de revue utilisent donc un vrai plan exécutable.
`back/tests/test_protocol_inference.py` reproduit une réponse fournisseur `response.failed`
contenant un appel d'outil vide : l'inférence et sa trace restent en échec, en flux comme
en réponse JSON, au lieu de transformer cet appel en plan accepté.

<a id="workflows"></a>

## Parcours traversant plusieurs domaines

Le parcours `front/browser-tests/memory-3d.spec.mjs` exerce 10 000 nœuds et 20 000 relations
synthétiques en 3D. Il vérifie la couverture des groupes spatiaux,
leur ouverture vers un item canonique, les filtres, le clavier, le réessai 3D après une perte WebGL,
le changement d'agent et les miniatures retardées jusqu'à leur taille native. Les cas de
huit feuilles retiennent la première page jusqu'après l'initialisation d'une scène vide :
ils protègent le cadrage d'ensemble à l'arrivée des données et le maintien du groupe ouvert.
Le premier pixel de glissement et la rotation conservent la position à l'écran d'un
nœud décentré ; l'aller-retour restitue la pose caméra initiale. Le geste avec le clic gauche reste une rotation autour de l'objet pressé,
sans ouverture ; seul le clic immobile ouvre. Un glissement gauche commencé sur le fond
translate le graphe avec le pointeur sans modifier l'orientation, depuis la vue d'ensemble
ou une vue tournée, y compris après zoom sur desktop/mobile avec les boutons gauche et droit.
Le déplacement à l'écran suit celui de la souris sans accélérer à l'approche des nœuds ;
l'aller-retour restaure le cadrage et le déplacement s'arrête au relâchement.
La navigation traverse un nœud puis
continue en espace vide, avec boutons, molette et pincement. Le zoom à la molette conserve
le centre d'une miniature décentrée sous le pointeur à l'approche et au recul, sans rotation,
se dirige aussi vers un fond vide et retrouve une vue d'ensemble stable au recul maximal.
La taille native des
aperçus est vérifiée avant de dépasser leur plan ; leur présence après dépassement
n'est plus une contrainte de zoom. Le compteur de frames confirme l'arrêt du rendu au repos. Le parcours HTTP réel
`e2e/specs/memory-graph.spec.mjs` conserve positions et filtres après réouverture en 3D.
`app/memory/tests/test_graph_state.py` protège les caméras indépendantes et les valeurs invalides.
`front/app/memory/graph3dCamera.test.mjs` vérifie avec une projection Three.js que les
graphes larges, hauts et profonds sont entiers, centrés et utilisent le viewport desktop/mobile,
y compris avec de grandes coordonnées ; les graphes vides et à un seul nœud gardent une pose finie.
Les cas desktop/mobile protègent l'affichage d'une première page pendant l'attente de la
suivante, la navigation conservée, le réessai après erreur, les répertoires connus dès
l'ouverture et leurs fichiers à l'approche, puis leur réouverture. Un lien dont une
extrémité est derrière la caméra reste absent jusqu'au recentrage. `graph3dChildren.test.mjs`
vérifie concurrence bornée, curseurs, pagination complète des dossiers proches, arrêt des pages
suivantes hors champ et rejet des réponses obsolètes. `graphRefresh.test.mjs` protège la fusion
des différences, les données inchangées, les réponses concurrentes et les suppressions confirmées.
Les parcours desktop/mobile vérifient les actualisations périodiques et reconnexions sans
effacement, le maintien de la caméra, les titres modifiés sans nouveau placement, les erreurs
temporaires et le retrait sur refus d'accès. Un dossier de 501 fichiers traverse deux pages,
le réessai, la réouverture puis l'ajout et la suppression de fichiers en arrière-plan.
Le test `graph_hierarchy` du catalogue traverse les vrais services de ressources,
la pagination des enfants, les filtres et les sources disparues ou révoquées.
Les tests du catalogue vérifient aussi les titres de racines persistés depuis le libellé du
Service, le repli sur le schéma, la réparation des anciens titres et les noms personnalisés.

`front/browser-tests/async-views.spec.mjs` couvre l'ouverture différée d'un vrai éditeur,
la saisie dans le reste de la page pendant l'attente, la fermeture avant la réponse,
la réouverture et le réessai du chargeur sans perdre le brouillon, sur mobile et desktop.
Un téléchargement de module en échec reste explicite sans imposer un rechargement global.
`provider-resources.spec.mjs` conserve la sélection d'un modèle lorsque le formulaire
arrive après la transition d'onglet. `memory.spec.mjs` impose une seule recherche et une
seule lecture des filtres à l'initialisation de l'agent de la page Mémoire.

`back/tests/test_api_read_cost.py` ouvre et réouvre les Documents via HTTP avec 1 puis
1 000 révisions : contenu courant frais sans matérialiser l’historique, ancienne version
lisible et pagination bornée. Il mesure aussi identité, Agents, bibliothèque, propriétaires
et cycles Goal, puis vérifie les refus après retrait du gestionnaire et du rôle.
`app/messenger/tests/test_contact_access.py` vérifie `services.management_scope` aux frontières
émission directe, salon et réception, la révocation immédiate, l'isolation des connexions et
les droits humains indépendants. `test_mcp_routing.py` couvre aussi les demandes internes,
le refus avant création de tâche et les portées des deux agents.
`app/agent/tests/test_management_scope.py` couvre l’invalidation du périmètre à l’écriture,
aux changements de rôle, aux fins de transaction et après la réponse ;
`core/user/tests/test_refresh_session.py` couvre le contrôle compte/session regroupé,
les jetons historiques, l’expiration, la révocation et les UserToken.
`make tests-dependencies-audit` couvre la découverte des projets
imbriqués, les dépendances de développement et versions dans les Dockerfiles, les alertes
sans correctif, les seuils, les nouveaux fichiers non couverts et les erreurs de
scanner/registre avec conservation des autres résultats. Le rapport réel se lance par
`make dependencies-audit`, indépendamment du contrôle de publication.
Le test de commande utilise Git et le rapporteur réels, un scanner simulé et des
métadonnées de registre synthétiques : changements non committés conservés, données
ignorées et liens symboliques exclus, aucun script de paquet exécuté, cache horodaté
avec expiration, rafraîchissement forcé et protection contre les écritures concurrentes.
`make tests-release-check` exécute les scripts de publication avec Git réel et des frontières
scanner/API synthétiques : refus des preuves Security absentes, échouées, annulées, périmées ou issues
d’un fork, sélection du dernier résultat, archive du commit exact et arrêt de la construction
sur alerte. `tests/test_release_publication.py` vérifie que la publication dépend de ce contrôle
et utilise le commit qualifié. Les échecs fonctionnels n'empêchent pas la publication ;
les scans refusent aussi les vulnérabilités d'image HIGH/CRITICAL sans correctif disponible.
La VEX SSH est testée séparément : preuve manquante, image/version/CVE hors périmètre,
expiration et disparition d'une alerte brute bloquent. Les scans Trivy réels et la
vérification du contenu des en-têtes complètent les frontières synthétiques.
`make tests-executor` utilise désormais l'image SSH livrée, avec son vrai interpréteur
et ses permissions Unix, plutôt qu'une autre distribution Python.
`core/user/tests/test_security_unit.py` conserve un jeton entièrement synthétique émis par
l’ancien python-jose pour vérifier la compatibilité après passage à PyJWT. Il reproduit aussi
une signature HMAC forgée avec une clé publique DER et exige son refus, même si HS256 est
autorisé. Les vérificateurs applicatifs gardent leur liste fixe d’algorithmes et leur secret
privé ; aucune exclusion Trivy n’est ajoutée pour cette vulnérabilité.
`core/user/tests/test_token_management.py` exerce les routes HTTP réelles : gestion
des jetons personnels et MCP réservée aux JWT web, refus des UserToken même administrateurs,
absence de mutation après refus, isolation entre propriétaires et fermeture des conversions
UserToken → JWT par `keep-alive` ou changement de rôle. Le parcours web conserve création,
consultation, modification, révocation et renouvellement ; les appels API ordinaires restent possibles.
La même suite vérifie le refus des jetons API pour les comptes, mots de passe, avatars,
MFA, aides masquées, rôle par défaut et préférences LLM/voix, y compris les routes administratives.
Le changement de mot de passe en session web reste possible et révoque l’ancienne session.
`core/user/tests/test_user.py`, `test_help_dismissals.py`, `test_mfa.py` et
`app/llm/tests/test_personal_speech.py` conservent les parcours web de ces réglages.
La description du Goal se lit dans sa colonne et le suivi conserve son contrat documentaire ;
`app/goal/tests/test_goal_runner.py` vérifie aussi propriétaire et référent.
Ces budgets SQL synthétiques ne constituent pas une mesure de latence en production.

`app/dataset/tests/test_list_performance.py` vérifie les droits, tailles UTF-8 et checksums
des listes sans charger les contenus JSON, ainsi que la révocation à la réouverture.
`app/memory/tests/test_search_history_budget.py` protège la recherche de documents partagés :
droits de lecture/écriture conservés, nombre de requêtes borné et historique non matérialisé.
`app/services/tests/test_catalog_sql_budget.py` contrôle les lectures groupées du catalogue MCP,
l'héritage des modes de fonctions et la prise en compte immédiate d'une désactivation.
`app/task/tests/test_tree_performance.py` exerce pause et reprise d'un arbre en base réelle,
sans retirer les autres raisons d'attente ni modifier les tâches terminées.
La comparaison Lab garde ses contrôles d'ambiguïté avec un budget indépendant de la taille
de page dans `app/lab/tests/test_comparison.py`. Les recherches vectorielles restent exactes ;
les compteurs et les pages de doublons partagent leur calcul dans un même snapshot SQL.
`app/memory/tests/test_vector_read_cost.py` compare les résultats à un corpus vectoriel
synthétique connu et vérifie l'isolation entre propriétaires. Le scénario
`app/task/tests/test_list_plan.py` compare les buffers de la même page sur 20 000 tâches,
avec et sans les index temporels, uniquement dans la base éphémère.

`app/browser/tests/test_network_permissions.py` couvre permissions durables par agent/origine,
réponses par texte et boutons, refus, nouvelle demande après suppression ou expiration,
concurrence entre sessions SQL, priorité de la connexion, DNS mixtes, filtres et droits HTTP
des gestionnaires. Il vérifie aussi le mode public sans question, l’héritage global et la surcharge
par agent, le retour aux demandes par site, les refus explicites et le maintien du blocage local.
Le défaut public des installations neuves et la conservation du mode des instances existantes,
y compris sans paramètre enregistré, sont vérifiés avec deux synchronisations successives.
`app/browser/tests/test_mcp.py` vérifie que contenu et capture distinguent un blocage local
sans demande créée d'une vraie attente ou d'un refus, avec consigne de résolution explicite.
`browser-executor/network-proxy.test.mjs` utilise Chromium et des serveurs
synthétiques pour vérifier POST, redirections, isolation, HTTPS avec validation du certificat,
WebSocket et révocation. `front/browser-tests/permissions.spec.mjs` vérifie le tableau de bord
par agent, la recherche au-delà de la première page, le filtre par Service combiné aux états,
la hiérarchie Service → fonctions, la désactivation puis réactivation sans perdre le Service sélectionné,
les règles MCP héritées et interdites et leur présélection dans les bascules, les réponses ponctuelles
sans accord permanent, les décisions de contact et le réessai après erreur sur mobile et desktop.
Les anciennes confirmations de retrait sont remplacées par la bascule « Sur demande » ; les tests
de revue d’action conservent la fermeture par fond de modale. Les anciens scénarios d’onglets sont
remplacés par la conservation des actions et l’isolation des réponses tardives entre agents.
Les périmètres `services.management_scope` sont visibles en lecture seule ou modifiables selon les droits,
avec réessai et retour au défaut. `app/connection/tests/test_connections.py` couvre la délégation
humaine globale, les choix valides, la persistance locale et la protection des autres paramètres.
La même suite backend vérifie l’accord couvrant tous les sites, sa révocation, la priorité des
filtres et la séparation du réseau local, ainsi que le français, le chinois et la langue par défaut.
Les accords historiques par site ne sont pas élargis ; les anciennes questions sont remplacées
avant de recueillir un accord pour tous les sites.
`app/services/tests/test_action_authorizations.py` vérifie l’accord permanent par fonction et
connexion, la reprise sans rejeu de l’action initiale et l’exécution suivante sans question.
Pour chaque fournisseur de harnais externe enregistré (Hermès, DeepSeek Harness, Codex,
Claude Agent et OpenAI Messages configuré), elle vérifie aussi l’accord par type d’action, la séparation
des harnais et des capacités, la reprise dans un autre contexte, la révocation et les changements
de configuration, d’affectation, de responsable et de version de politique. Les scénarios navigateur
`action-authorizations.spec.mjs` et `permissions.spec.mjs` couvrent le choix et sa révocation.
Ces scénarios couvrent aussi **Toujours interdire** : refus permanent par fonction ou type
d’action, absence de nouvelle demande dans une autre tâche, retrait du refus et blocage d’une
action déjà approuvée mais non commencée. La projection dans Chat accepte une demande antérieure
à l’ajout du bouton. Les refus réseau, dont celui de tous les sites, restent visibles et retirables
avec les accords dans les décisions permanentes ; le refus global reste prioritaire au mode public.
`mail-inbound.spec.mjs` et `bridge/mail/tests/test_inbound.py` vérifient aussi le choix permanent
de refus du traitement : aucun contenu lu, aucune tâche et aucune nouvelle demande pour le mail suivant.
Ils couvrent le suivi de la tâche exacte depuis la réception sur mobile et ordinateur, avec les
droits de lecture Task, la reprise d'une admission sans tâche, l'échec de prélecture et la sélection
du compte source quand plusieurs boîtes sont connectées.
Le parcours assemblé `tool-authorizations.spec.mjs` vérifie le blocage réel puis le retrait de
la décision sur mobile et desktop. Sa fermeture de revue utilise le bouton accessible ; les
scénarios de composants conservent la fermeture par Échap et par fond de modale.
Le harnais interne est explicitement exclu de ces accords de runtime.
Elle couvre aussi le claim concurrent, le refus non répétable, l’expiration, les quotas,
la révocation du contexte ou de la configuration, les accords explicites et les préconditions des fichiers.
Les scénarios d’expiration comparent réponse tardive, nouvel appel et réconciliation :
ils libèrent une vraie tâche en attente sans exécuter l’action. L’annulation et le timeout
d’un outil natif après son envoi conservent un résultat incertain et interdisent son rejeu.
`app/voice/tests/test_conversation_service.py` vérifie qu’un accord ou un refus reçu avant
la suspension du tour reste à traiter, puis réveille ce tour après sa mise en attente.
`app/services/tests/test_action_authorizations.py` vérifie aussi que `voice_call_stop`
arme le raccrochage sans accord par défaut, tout en respectant une règle explicite
Sur demande ou Bloqué ; après un accord ponctuel, la même opération ne peut pas être rejouée.
`front/browser-tests/execution.spec.mjs` vérifie sur mobile et ordinateur que cette attente
ne produit aucun faux échec dans le Chat ni dans le résultat partagé, avant le rafraîchissement
de l’activité et après réouverture. La reprise retire l’attente et les véritables erreurs
restent visibles ; `runtimeState.test.mjs` couvre la transition entre tentatives.
`bridge/hermes/tests/test_executor_history.py` simule la disparition d’une exécution distante
à la reprise : l’attente se termine en erreur sans rejeu, en conservant les effets et coûts tracés.
Une copie reprend après un accord ponctuel ou permanent seulement si la source observée
est inchangée ; le changement de mode ne retire pas sa précondition.
Le choix permanent refuse une configuration MCP changée, y compris si le changement
survient entre la préparation de l'appel et la création de sa question.
Les routes HTTP réelles refusent le jeton système d'un runtime sans son contexte,
acceptent un contexte valide, refusent un contexte révoqué et conservent les clients MCP indépendants.
`app/connection/tests/test_function_modes_migration.py` exerce le parcours DbAdmin
Rust avec PostgreSQL et Atlas à partir d’une structure ancienne ou déjà étendue.
Il vérifie le rollback de l’archive Mail, la reprise des reçus et la préservation des
refus comme des choix humains ultérieurs.
`bridge/mail/tests/test_dbadmin.py` vérifie la reprise d’un ancien journal Mail
après l’échec d’une page de reçus chiffrés. Le parcours conserve les envois terminés,
refuse le rattachement depuis une autre connexion et préserve une autorisation plus récente.
`front/browser-tests/system-services.spec.mjs` vérifie les trois choix à chaque niveau :
une exception locale décoche le groupe global sans le bloquer ; un choix global remet
cette connexion en héritage, y compris après réouverture sur desktop et mobile.
Il vérifie aussi les choix immédiats pendant une réponse retardée, leur sauvegarde
ordonnée, les lignes indépendantes, les refus et les réponses perdues après commit,
ainsi que les changements de connexion et la réouverture pendant une sauvegarde.
`app/connection/tests/test_connections.py` vérifie l'atomicité de cette sauvegarde,
la conservation des autres connexions et types de capacités, le refus d'un responsable
à périmètre limité et le rollback des deux effets après un échec du commit. Les appels
globaux sans option de remise en héritage conservent leurs exceptions locales.
La sauvegarde ne déclenche aucune redécouverte du catalogue. La recherche effective
reste filtrée et indexe les nouvelles fonctions visibles lors de la requête suivante
(`app/services/tests/test_tool_search_service.py`). Le parcours assemblé
`e2e/specs/tool-authorizations.spec.mjs` retarde une réponse de la véritable API,
enchaîne les choix dans l’interface, relit les règles et exerce leurs effets via MCP.
`app/harnesses/tests/test_runtime_control.py` vérifie les appels suspendus, la réponse de claim
perdue et le redémarrage sans réexécution. Les workflows Mail et Process vérifient les permis
avant effet et la réconciliation après une issue inconnue.
`bridge/mail/tests/test_inbound.py` fait passer une lecture MCP par l’accord propre au
message puis la suspension et la nouvelle tentative tâche : suivi HTTP sans 404, absence
de lecture avant accord, refus et contrôle du demandeur enregistré. La qualification
DeepSeek exécute aussi Landlock sur deux montages inscriptibles : workspace autorisé,
écriture hors workspace refusée.
La même qualification lit un fichier hors workspace avec le véritable outil natif `read`,
sans accord de modification, et refuse cette lecture après révocation du contexte de run.
Les scénarios MCP Mail refusent `has_attachments=false` avant IMAP et une mutation de
flags vide avant la demande d'accord ; les filtres `true`/`null` et l'effacement explicite
d'un flag conservent leurs chemins normaux.
`bridge/mail/tests/test_browser.py` vérifie aussi la découverte administrative des dossiers
exclus, sans lecture de message, avec refus hors périmètre ou sans droit de modification.
`front/browser-tests/connections-loading.spec.mjs` couvre le choix des dossiers par cases à
cocher, la sauvegarde, le retour à tous les dossiers, les erreurs, la sélection vide et les
réponses tardives après changement de boîte, sur mobile et bureau.
`bridge/mail/tests/test_common_authorizations.py` vérifie aussi la copie du MIME accepté dans
Sent, sa réparation après panne IMAP ou perte de réponse APPEND et l'absence de second envoi
SMTP. `test_imap_client.py` couvre la relecture par Message-ID et la déduplication d'une copie
déjà créée par le serveur.
Il couvre les décisions Chat/journal, leurs appels concurrents, le refus des autres utilisateurs
et des décisions opposées, le rattachement idempotent des anciens liens par DbAdmin et la reprise
du MIME exact sans SMTP au moment de la décision. `e2e/specs/mail-approval.spec.mjs` exerce les
accords et refus communs depuis les deux interfaces ainsi que les anciennes validations Mail,
avec accès au détail et aux actions du journal sur mobile et bureau.
Seuls les transports externes et la continuation du runtime sont synthétiques.
`app/process/tests/test_common_authorizations.py` exerce le transport MCP et les transactions
réels : pause, révocation, changement de workflow, reprise après la fin de la tâche,
réponse perdue et priorité d'un callback terminal sur une observation révoquée.
`bridge/deepseek_harness/tests/test_runtime_authorizations.py` exerce les routes HTTP
du runtime pour l'accord, le refus, la révocation et l'annulation, sans relancer le SDK.
`make tests-harness-runtimes` exerce les SDK embarqués Codex, Claude, Hermes et DeepSeek,
avec modèle et transports externes synthétiques : aucun effet avant accord, refus, reprise
de l’appel exact et continuation MCP. Cette qualification ne prouve pas un déploiement.
La qualification de l’image Claude vérifie aussi que le scheduler reprend une tâche après
un `SIGKILL` entre l’écriture du document et son reçu, et retrouve l’URI d’origine sans
seconde création. Voir [Claude Agent](../components/claude-agent.md).
Pour Codex, Claude Agent et DeepSeek Harness, le modèle synthétique attend cinq appels
simultanés et vérifie l’identité d’exécution reçue pour chacun. Le scénario de passerelle
dans `app/services/tests/test_action_authorizations.py` vérifie la tâche, le run et la
tentative de cinq appels concurrents, le refus d’un contexte absent ou contradictoire et
la révocation d’un seul run. `app/llm/tests/test_call_lineage.py` couvre la conservation
de la tentative admise lors d’une relance. Le scheduler et la façade Agent vérifient
le plafond configuré et le champ vide.
Pour Codex et Claude, l'annulation est exercée pendant une autorisation en attente :
le sous-processus doit avoir disparu avant `stopped`, un accord tardif reste sans effet
et le même contexte ne redémarre pas. `test_runtime_control.py` vérifie aussi que les
arrêts répétés préservent le nettoyage, y compris après une annulation interne du SDK
ou une attente de collègue.
Les scénarios vérifient aussi les noms, arguments, retours, identités et échecs des outils
Codex, Claude et DeepSeek ; Hermes conserve son historique natif. Les tests de projection
Tâche et de reconnexion conservent des aperçus bornés et masqués sans modifier les reçus.
`execution.spec.mjs` exerce leur lecture et réouverture au clavier à 390 et 1280 pixels ;
le scénario tâche de `e2e/specs/chat.spec.mjs` traverse WebSocket, rechargement et terminaison.
La réponse d’autorisation DeepSeek est retardée dans le transport synthétique : le test
attend l’état suspendu avant de répondre et annule les workers encore actifs en cas d’échec.
`test_runtime_adapter.py` impose un délai d'inactivité HTTP inférieur au temps d'attente humaine :
en-têtes immédiats, keepalives MCP et natifs, accord et refus tardifs, un seul appel et aucun
effet avant accord. La qualification SDK exerce aussi le vrai client MCP sur la réponse SSE,
avec un seul effet après la continuation et aucun après refus.
Les diagnostics Services utilisent des serveurs HTTP/SSE synthétiques successifs et vérifient
les bornes du catalogue sans exécuter ses fonctions. Chaque serveur repart avec son indicateur
d'arrêt SSE réinitialisé, car la bibliothèque le conserve au niveau du processus de test.
Les parcours Rust de Chat et de Deep interdisent les imports Pydantic AI pendant
l’accord et la reprise. La qualification vérifie le reçu, la livraison et
l’absence de double effet. La relecture d’une transcription historique conserve
les champs opaques de la tentative exacte sans renvoyer d’appel fournisseur.
`e2e/specs/tool-authorizations.spec.mjs` vérifie dans l’application assemblée l’accord et le
refus, la réouverture, le clavier, les accords explicites et les fonctions bloquées à 390 et 1440 pixels.
`e2e/specs/document-authorization.spec.mjs` traverse le vrai contrôleur Chat, le harnais interne,
MCP, les accords persistés, le scheduler Task et Documents : création sur demande, reprise
après accord et modification du même document par une tâche de fond avec un nouvel accord.
Il vérifie aussi le refus de création et de modification, la réouverture pendant l’attente,
la libération du bail, l’absence d’effet avant accord et la conservation du contenu initial.
Seules les réponses du modèle sont déterministes ; les décisions passent par les boutons
du Chat et leurs effets sont relus en base dans une stack isolée.
`front/browser-tests/action-authorizations.spec.mjs` couvre le choix permanent avec sa portée
explicite, les trois langues, le clavier, le mobile et le réessai après un refus HTTP.

`app/task/tests/test_agent_run_trace.py` protège le mouvement des arguments d'outils
sans résultat visible, son isolation par run et la préservation des reçus. `activity.test.mjs`
et le scénario de silence de `front/browser-tests/execution.spec.mjs` vérifient l'alerte après
inactivité, sa disparition au mouvement suivant et son absence pendant une attente déclarée
ou une consultation indisponible. Cette alerte n'interrompt aucune exécution.

Les scénarios de reprise du même fichier vérifient la commande manuelle, les erreurs et
refus, le blocage des doubles clics et l'isolation des réponses tardives après changement de
Tâche, run, tentative ou réouverture. `app/task/tests/test_call_recovery.py` couvre la commande
durable, ses versions, les droits HTTP et sa remise au seul propriétaire du lease courant.
`app/harness/tests/test_call_recovery.py` vérifie la fermeture de l'appel avant sa reprise,
les effets acquis et le budget conservés, ainsi que le refus d'interrompre un outil actif.
Le parcours de silence de `e2e/specs/chat.spec.mjs` exerce la discussion assemblée,
PostgreSQL, le scheduler et le harnais interne réels avec un fournisseur synthétique :
tentative courante conservée, même tâche, appel fermé puis reprise guidée et résultat durable.

`app/conversation/tests/test_service.py` protège aussi les commandes humaines Pause, Stop,
Reprendre, Relancer et Répondre maintenant : tentative exacte, inputs conservés, suppression
du brouillon, round arrêté immuable et refus de reprendre des effets incertains.
Le scénario pause puis envoi conserve la demande initiale et le complément, reprend
automatiquement et couvre aussi un message reçu pendant la mise en pause.
Les tests de harnais vérifient que Répondre maintenant contourne le dispatcher et expose
zéro outil au modèle. `front/browser-tests/conversation-control.spec.mjs` exerce clavier,
doubles clics, erreurs réessayables, droits et réponses tardives sur les composants réels.
`front/app/chat/liveState.test.mjs` et `front/browser-tests/chat-recovery.spec.mjs`
protègent la disparition de la réponse arrêtée, même après des fragments tardifs et
réouverture, tout en conservant la demande humaine, la pause et une réponse dont l’arrêt
a été refusé. L’ancienne attente d’un bloc de réponse arrêtée réouvrable est retirée.
Les deux parcours de contrôle de `e2e/specs/chat.spec.mjs` utilisent Chat, PostgreSQL,
le scheduler et le harnais réels avec un fournisseur synthétique ; ils couvrent réouverture,
reprise, disparition après arrêt, nouvelle demande et reprise automatique après un complément.
L’action Répondre maintenant reste couverte côté API/harnais ; son bouton a été retiré du Chat.

L'admission par fournisseur est couverte par `app/llm/tests/test_provider_scheduler.py`
et `tests/test_inference_lifecycle.py` : priorité, places protégées, partage entre modèles
et appels natifs, changement à chaud, arrêt/pause/expiration en file, transcription vocale
sous charge et libération après annulation d'une transcription ou image native. Le test
de transport dans `tests/test_protocol_inference.py` compare les commits du journal,
préserve les grands fragments Unicode et conserve l'arrêt anticipé du raisonnement.
`front/browser-tests/provider-autosave.spec.mjs` vérifie sauvegarde de 0, réouverture,
validation et préservation des autres paramètres.

`tests/test_provider_admission_context.py` traverse PostgreSQL, la file réelle et un
fournisseur HTTP synthétique : les Tasks d'un même round gardent leur rotation propre,
les runs sans Task ni round conservent leur propriétaire, et les dialogues directs
gardent leur capacité protégée et leurs identités texte/voix. Chaque parcours est
exercé par l'inférence durable et par l'appel texte direct.
Les propriétaires Process, source serveur, agent, demandeur restauré et utilisateur
authentifié exercent le même scénario. Les traces conservent le demandeur des appels
hors abonnement ; une source serveur issue d'un round reste du fond.

`back/tests/test_embedded_claude_lineage.py` traverse l’API agent compatible OpenAI en
JSON et en SSE avec chacun des deux harnais embarqués. Le scénario vérifie le résultat,
la session rattachée au demandeur, la fin unique du flux et la correspondance entre les
reçus fournisseur et les tentatives de dispatch et d’exécution de la tâche.

La stabilisation du journal et du streaming est couverte par
`back/app/agent/tests/test_reasoning_guard.py` (fragments irréguliers, snapshots rejoués,
absence de faux positif sur un mot découpé) et `back/app/incident/tests/test_capture.py`
(tentatives distinctes, clés historiques, diagnostic après rollback, enrichissement sans doublon
ni fuite dans le résultat MCP). Le scénario de récupération conversationnelle de ce même
fichier exige `SUCCEEDED` réellement persisté avant de marquer les incidents LLM/outils du
round comme récupérés. Il conserve ceux d’un autre run et refuse ce marquage en attente d’accord,
après interruption, remplacement, perte de lease, annulation, échec ou livraison incertaine.
Le test de protocole avec fournisseur suspendu vérifie que le texte SSE et sa supervision
arrivent avant la fin de la génération. Une régression dédiée vérifie la diffusion du dernier
fragment sans nouvel événement fournisseur, y compris pendant la limitation de fréquence.
`app/llm/tests/test_stream_performance.py` mesure les octets diffusés et requêtes SQL sur
de grands contextes synthétiques, borne la mémoire des traces et vérifie supervision lente,
fin immuable et réveils séparés. `front/browser-tests/stream-progress.spec.mjs` couvre les
deltas Unicode, leur rattrapage et les événements tardifs ; `storeCatchUp.test.mjs` conserve
tous les fragments d'une rafale avec une seule projection et annule le rendu après déconnexion.
Le regroupement des deltas consécutifs est comparé au traitement séquentiel pour Unicode,
fragments vides, raisonnement, outils, coûts, erreurs, doublons, trous, snapshots, resets,
tentatives et fin du stream. Les événements entrants et projections déjà publiées restent immuables.
`front/app/task/aiResult.test.mjs` conserve l'ordre des blocs lors de fusions de longues
traces, y compris les messages manquants, les identifiants d'outils modifiés et les mélanges
de messages historiques et identifiés. Le parcours Chat exige un fragment visible avant la fin.
`storeCatchUp.test.mjs` vérifie aussi le partage des seules lectures de contrôles encore
en cours, leur relance après erreur et leur isolation à la navigation, à la reconnexion,
au changement de session et aux transitions d'appel. Le navigateur conserve messages frais
et brouillon pendant ces lectures lentes, sans requêtes de commandes en doublon.
Les tests de rétention empêchent une observation tardive de
restaurer une trace expirée. `test_editorial_html.py` conserve le contenu et la révision après
refus de mutation ; `app/image/tests/test_image_mcp.py` conserve le rejet des URL privées et
le guidage vers l'URI canonique, sans contacter le fournisseur d'images.

Les aides contextuelles des écrans métier restent visibles jusqu’à une fermeture
explicite, mémorisée définitivement par compte et par aide. Les écrans courants et le
menu Préférences restent sans aide. Le Lab porte une explication de sa philosophie
uniquement sur son accueil ; `lab-access.spec.mjs` couvre cette distinction et le
journal des échecs sans aide. `core/user/tests/test_help_dismissals.py` prouve la persistance, l’isolation
des comptes et l’idempotence sur l’API réelle. `context-help.spec.mjs` couvre la croix,
« J’ai compris », réouverture, préférences préexistantes, erreurs et nouvelle tentative,
réponses tardives et changement de compte avec les composants Vue/Quasar réels.
Les textes restent dans les catalogues des domaines ; modifier une traduction ne
réinitialise jamais le statut « vu ».

`front/browser-tests/client-config.spec.mjs` couvre la génération Codex/Claude Code
depuis les jetons utilisateur : sélection de profils disponibles, copie sans secret,
profils incomplets, droits, états vide/erreur, réouverture et réponses tardives.
Le parcours utilise la vraie page et les composants Quasar sur mobile et desktop.

`back/tests/test_profile_gateway.py` vérifie que les références à des tâches,
modèles ou runs dans les résultats d'outils des clients externes restent du contenu
sur les API de profils OpenAI et Anthropic : streaming terminé, modèle conservé,
aucune corrélation déduite du texte. `test_anthropic_api.py` et
`test_call_router_lineage.py` préservent la corrélation des runtimes gérés.

Le nom du jeton API est figé dans les traces LLM : `test_profile_gateway.py`
couvre Messages, Chat Completions, Responses, embeddings et décisions, ainsi que
renommage/suppression, jeton sans nom et alternance avec une session navigateur.
`test_inference_lifecycle.py` vérifie sa transmission au worker sans hériter du
jeton d'un autre appel. `front/browser-tests/llm-calls.spec.mjs` couvre son affichage
et les appels historiques ou rattachés à un agent.

`tests/test_llm_call_trace.py` couvre aussi les fournisseurs Responses qui terminent les
arguments d’une fonction seulement dans un événement `done` : suffixe manquant ajouté une fois,
appels séparés conservés et préfixe contradictoire rejeté avant effet. Le scénario traverse
le proxy et le SDK Pydantic AI réels.

Le suivi des tâches pendant la génération d'arguments d'outil est couvert par
`app/harness/tests/test_message_fragments.py` et `test_executor_streaming.py` :
progression durable sans faux résultat d'outil, arrêt des flux silencieux et des deltas
vides. Le scénario de progression distingue texte, réflexion fragmentée et vrais outils :
les fragments de réflexion ne forcent pas une sauvegarde chacun et la clôture reste immédiate.
`app/agent/tests/test_message_contracts.py` conserve une occurrence par invocation dans
`tools_used`, même avec de nombreux fragments et plusieurs appels du même outil.
`app/task/tests/test_run_events.py` vérifie le même masquage des arguments et résultats
confidentiels dans les aperçus live et les snapshots Task sérialisés, dont `task.update`.
Le snapshot complet conserve les contenus métier volumineux et ne modifie pas la source.
Le scénario Chat d'inspection des outils vérifie les détails en direct, après rechargement
et après achèvement, sans exposer le secret synthétique.
`app/dataset/tests/test_datasets.py` vérifie l'édition depuis une lecture JSON partielle,
les fins de ligne LF/CRLF/CR, la conservation du contenu voisin, les conflits et les droits.
`test_inference_lifecycle.py` vérifie sur PostgreSQL que les boucles de suivi,
les leases et le journal ne retransfèrent pas les requêtes complètes ; les scénarios
de reprise et `test_protocol_inference.py` préservent ordre, erreurs et comptabilité.
Le même scénario impose zéro requête pendant une fenêtre de silence, puis une livraison
sur notification ; il couvre plusieurs lecteurs et un commit entre lecture et attente.
`core/tests/test_commit_notifications.py` vérifie commits, savepoints et rollbacks.
`tests/test_scheduler_wakeups.py` vérifie les réveils après mutations durables, les délais
de retry et l'absence de scans des files au repos malgré une maintenance périodique.
`app/task/tests/test_scheduler.py` protège la priorité des discussions devant les travaux
d’agenda et d’objectifs, avec ancienneté, équité, canal de livraison et reprise rapide,
ainsi que la capacité réservée aux demandes interactives. `test_task_service.py` vérifie
la provenance d’agenda des nouvelles sous-tâches et délégations, sans perte de leurs données.
Il vérifie aussi la prise en charge d'un round pendant une actualisation Chat qui
verrouille sa Room, sans rattrapage périodique. Le scénario de sérialisation dans
`app/conversation/tests/test_service.py` utilise des claims simultanés sur plusieurs
connexions et préserve les inputs du successeur.

Ces scénarios couvrent aussi l'arrêt propre pendant le dispatcher, l'historique, les pièces
jointes et la préparation d'une tâche, ainsi que plusieurs expirations successives sans
épuiser le budget des véritables erreurs. Les checkpoints confirmés sont conservés ; un ancien
token, un journal incertain ou illisible et une livraison sans reçu ne permettent aucun rejeu.
Un reçu Messenger déjà persisté est rattaché sans renvoi. Les suites Harness de cancellation,
checkpoints et interruption vérifient la reprise de l'historique et l'absence de double effet.
`test_runtime_cancellation.py` utilise aussi un vrai serveur/client FastMCP : l'annulation
avant ou après effet conserve l'appel en attente ; sa reprise idempotente précède toute
nouvelle décision du modèle, conserve arguments et identité, sans rejouer les résultats
achevés du lot. Une mutation non idempotente sans reçu reste bloquée.

La structure documentaire de la #168 est couverte par
`back/app/memory/tests/test_document_structure.py` : une mémoire par PJ, conservation obligatoire
des descriptions d'images, projection sans modèle, dossiers visibles récursivement depuis les
documents autorisés et classements personnels séparés. Les scénarios utilisent une vraie base,
y compris des connexions concurrentes et un ancien travail Dream rejoué. `memory.spec.mjs`
vérifie l'invalidation d'une vue ouverte et le rejet d'une réponse antérieure à la révocation.
Les mêmes scénarios couvrent une PJ dont le document n'a plus de référence graphe :
lecture sous les droits canoniques puis révocation, acquisition Dream texte/PDF/image/vidéo,
révision et reprise conservées sans recréer cette référence.

La [campagne du 12 septembre](../../../project/audits/2026-09-12-functional-regressions.md)
renforce les admissions et reprises de Process, la facturation et la livraison des médias,
la publication des évaluations, les sessions, les limites de ressources et la synchronisation
DbAdmin. Les défauts reproduits sont reliés à leurs scénarios et à des mutations exécutables
dans `project/regressions.json`.

Les chargements différés sont également vérifiés par `select-lifecycle.spec.mjs`
(fermeture/réouverture, réponses tardives, sélection enregistrée et révocation) et
`e2e/specs/deferred-tabs.spec.mjs` (onglets Connexions/Autorisations avec vraie API et DB,
sélection d'agent et conservation du filtre en revenant sur l'onglet, mobile et desktop).
Ce dernier reproduit aussi une réponse tardive de la bibliothèque Documents pendant le
chargement de la page suivante : la sélection automatique ne doit pas annuler la navigation.
Les répétitions E2E partagent une base isolée : les références créées portent des libellés
uniques, et les scénarios utilisent la recherche et la pagination pour retrouver leurs données.
Le driver local `internal`, quand sa définition est disponible, ne déclenche pas de
lectures d'état du superviseur. Les autres drivers restent inspectés, dont le driver
réseau commun aux runtimes Codex, Claude et DeepSeek. Une indisponibilité du catalogue
ne masque pas leur supervision ni sa reprise après erreur.
Les sélecteurs sans champ de recherche utilisent la pagination et les flèches natives,
puis Entrée lorsque l’option exacte est active, y compris leurs options virtualisées.
Chaque popup se ferme avant l’ouverture du suivant ; les civilités restent sélectionnables
au-delà des 500 premières références.
Les actions sur une page mobile ferment le tiroir de navigation optionnel même s’il
apparaît tardivement. Les gestionnaires sont limités à ces actions et retirés avant les dialogues suivants.
Le parcours réel des outils REST vérifie les groupes intégrés/personnalisés via le catalogue
des Connexions, ainsi que la protection des identifiants. Son scénario backend d’autorisation
conserve ce classement avec ou sans privilège d’administration des outils.
Le parcours d’isolation des rôles suit les anciens liens Dataset vers la bibliothèque des
documents Données avec les privilèges Document attribués par DbAdmin à la migration. Son
agent synthétique possède un avatar valide pour distinguer les images absentes des échecs
d’autorisation inattendus.
`app/agent/tests/test_selection.py` vérifie la lecture des avatars dans le périmètre du
lecteur authentifié, le refus hors périmètre, le catalogue des équipes et les refus d’écriture
et de suppression. Les parcours de courses de session vérifient les abonnements Document
propres aux pages et créent les ressources Memory et Document via leur API propriétaire avant de retarder
l’authentification au premier chargement direct.
`front/core/user/authStore.test.mjs` protège aussi une connexion explicite contre les
événements de stockage retardés du compte précédent. `front/app/console/storeConcurrency.test.mjs`
vérifie que la navigation déconnectée ne déclenche aucune lecture de disponibilité Console,
afin d’éviter une boucle de requêtes non autorisées et de renouvellement de session.
Les scénarios documentaires de `front/browser-tests/galaris-links.spec.mjs` tournent aussi
dans WebKit : un clic avec modificateur doit ouvrir la bonne référence même si le
déplacement natif du curseur reconstruit le lien. `document-browser-history.spec.mjs`
vérifie ensuite les visites dans la bibliothèque, les modales et Discussion.
`front/browser-tests/document-topics.spec.mjs` intercale une mise à jour de l’éditeur
pendant un transfert de propriétaire : la liste doit se réconcilier après l’opération.
`app/document/tests/test_document_read_performance.py` vérifie avec deux sessions réelles
qu’une sauvegarde concurrente ne sépare pas le texte natif de la révision déjà lue,
y compris lorsqu’une révision courante explicite est demandée.
Avant un rechargement volontaire, ils attendent les réponses HTTP concernées. Le collecteur
`e2e/page-errors.mjs` conserve les erreurs JavaScript et réseau ; il exclut une erreur XHR
native de WebKit uniquement si une annulation de la même requête est observée.
Son attente suit les événements de fin ou d'échec des requêtes en cours, puis les requêtes
déclenchées par leurs réponses, jusqu'à la fin de cette séquence. Elle exclut le long polling
Socket.IO et couvre aussi la navigation juste après connexion.
Lors d'une navigation complète, les requêtes du document quitté ne participent plus à
cette attente : une requête lancée pendant son remplacement peut disparaître sans événement
de fin. Les erreurs restent observées et les requêtes du nouveau document sont suivies.
Les parcours de crédits attendent chaque résultat visible ; ils n'attendent pas les lectures
de quota annulées au changement de fournisseur, tout en conservant l'observation des erreurs.
Les tests de push vérifient l'admission, la déduplication et les effets durables des réponses
du fournisseur (succès, abonnement disparu, refus et indisponibilité), avec une vraie DB.

| Usage | Garantie observable | Preuves principales |
|---|---|---|
| Message → tâche | La demande source et les pièces jointes survivent à une synthèse incomplète ; le contexte la complète sans historique aval. Une redelivery retrouve la tâche admise, sans doubler ni réécrire son objectif | `back/app/messenger/tests/test_journal.py`, `back/app/conversation/tests/test_task_admission.py`, `test_task_objective.py`, `test_service.py` |
| Approbation de dossier | La demande conserve la langue du chat ; le participant autorisé répond par numéro sans round LLM, ou par un choix interprété ; DbAdmin répare les anciens destinataires sans approuver | `back/app/dream/tests/test_topic_classification.py`, `back/app/messenger/tests/test_service_incoming.py`, `front/app/chat/services/chatService.test.mjs` |
| Tâche → conversation | Une fin durable livre son résultat une fois ; une reprise retrouve le message | `back/app/conversation/tests/test_service.py`, `e2e/specs/chat.spec.mjs` |
| Activité et reprise | Le résultat terminal du round prime sur les erreurs de tentatives ; une indisponibilité des choix ne révoque pas la sélection et une nouvelle recherche permet la reprise | `back/app/conversation/tests/test_monitoring_service.py`, `front/browser-tests/execution.spec.mjs`, `front/browser-tests/topics.spec.mjs` |
| Choix chargés à la demande | Les sélecteurs agents/sujets vides ne chargent rien avant ouverture ; une annulation, un changement d’agent ou une fermeture de formulaire ne produit pas de fausse erreur ; une panne réelle reste visible et permet une nouvelle recherche | `front/browser-tests/filter-loading.spec.mjs`, `front/browser-tests/goals.spec.mjs`, `front/browser-tests/topics.spec.mjs`, `front/core/api.test.mjs` |
| Process → tâche en attente | Un callback autorisé libère l’attente ; doublons et événements tardifs préservent résultat et erreur | `back/app/process/tests/test_recovery.py`, `test_worker_concurrency.py` |
| Process → humain → messagerie | Demande privée interne ou externe, réponse JSON simple convertie en valeurs typées, fichier seul avec URI source, échec de livraison repris, refus d'un autre auteur ou d'une réponse tardive ; aucun message sans rapport ne termine l'étape. Une activité IA attend sans tâche auxiliaire, reprend même après une réponse rapide et conserve une pause utilisateur ; anciennes attentes retirées, doublons idempotents, Dataset et message final conservés | `back/app/process/tests/test_human_messaging.py`, `back/app/process/tests/test_activity_controls.py`, `back/app/harness/tests/test_conversation_prompt.py`, `e2e/specs/native-processes.spec.mjs` |
| Document → fichier → agent | Le contenu, sa révision, ses URI et ses ACL restent cohérents entre lecture et écriture | `back/app/memory/tests/test_editorial_html.py`, `back/app/file_share/tests/test_resource_service.py`, `e2e/specs/editorial-html.spec.mjs` |
| Datasets et compatibilité documentaire | Création Texte/Données et bibliothèque commune filtrée par type, identité native `data://`, JSON source préservé et erreurs sans nouvelle ressource/révision ; droits et historique propres, copie/restauration et conflits ; anciens alias et brouillons invalides préservés. Les parcours Données utilisent l’éditeur Document commun | `back/app/memory/tests/test_dataset_documents.py`, `test_document_library.py`, `back/app/dataset/tests/test_datasets.py`, `front/browser-tests/dataset-documents.spec.mjs`, `e2e/specs/dataset-documents.spec.mjs`, `e2e/specs/datasets.spec.mjs` |
| HTML interactif dans un document | Formulaires HTML directs vers Dataset partagé, ACL et accords personnels liés à la révision ; révocation, copie non autorisée entre Datasets, validation JSON et quotas entre workers ; texte éditable et barre habituelle, sans vue Source documentaire ; impression et PDF statiques avec filtrage des ressources ; isolation, WebRTC, saturation du pont et réponses tardives | `back/app/document/tests/test_document_apps.py`, `front/browser-tests/document-apps.spec.mjs`, `e2e/specs/document-apps.spec.mjs` |
| Arrêt / reprise / concurrence | Un ancien worker ne remplace pas le propriétaire courant ; les effets ambigus ne sont pas rejoués aveuglément | `back/app/task/tests/test_active_lease.py`, `back/app/harness/tests/test_checkpoint.py`, `back/tests/test_durable_concurrency.py` |
| Accusé d’outil perdu | Une commande SSH reste unique après perte de réponse et relecture PostgreSQL ; un timeout MCP après effet bloque le rejeu ; le retry conserve le journal | `make tests-recovery`, `back/app/harness/tests/test_ssh_checkpoint_recovery.py`, `back/app/harness/tests/test_execution_evidence.py`, `back/app/console/tests/test_durable_operations.py` |

<a id="domains"></a>

## Domaines applicatifs

`app/harness/tests/test_conversation_interrupt.py` interrompt un vrai agent Pydantic AI
pendant une génération bloquée et vérifie qu'un outil déjà commencé termine une seule fois.
`test_conversation_prompt.py` couvre le branchement dans le contrôleur réel et la conservation
du brouillon dans sa trace. Les intégrations Conversation conservent les messages en rafale,
refusent un lease étranger et distinguent reprise sans effet et consommation après effet.
`app/services/tests/test_mcp.py` distingue les fonctions autorisées mais absentes du run des
fonctions montées, en FR/EN, sans exposer les fonctions refusées. Le test du serveur agrégé
dans `test_mcp_loader.py` vérifie que cette découverte observe bien le serveur du run.

`app/services/tests/test_tool_arguments.py` conserve la validation des arguments obligatoires,
types et objets imbriqués après retrait des clés inconnues d'un schéma fermé. Les tests MCP
du loader couvrent ce retrait sur les runtimes interne et Hermès, sans modifier la sortie
structurée ni exposer les valeurs ignorées. Les parcours d'autorisation et de Services
conservent l'accord avant effet, la révocation et la rotation des credentials sur un appel
corrigé, y compris externe. `app/harness/tests/test_execution_evidence.py` vérifie que
l'avertissement atteint un vrai agent Pydantic AI et son checkpoint sans réexécuter l'effet.

`app/harness/tests/test_runtime_cancellation.py` reprend un véritable agent Pydantic AI après
accord ou refus en conservant les arguments et les consignes actualisées. Le compactage préserve
les appels à réessayer et les mutations refusent les marqueurs d'omission (`test_agent_history_compaction.py`,
`app/file_share/tests/test_resource_service.py`, `test_mcp_paths.py`). La délégation vérifie
les droits documentaires avant création (`app/memory/tests/test_document_sharing.py`) ;
`app/task/tests/test_collab.py` conserve l'identité des enfants de même libellé, attend leur
résultat avant réussite et consomme une seule fois leurs résultats lors de réveils concurrents.
Les autorisations décidées par API résolvent aussi le choix Chat, même déjà en traitement
(`test_action_authorizations.py`), et ses réponses conservent la langue (`test_native_facade.py`).
Les parcours documentaires exercent les photos natives dans la sandbox, le réessai après
refus et l'annulation des chargements d'une ancienne révision (`document-apps.spec.mjs`).

`app/conversation/tests/test_service.py` couvre l'arrêt conversationnel répété d'une tâche
active, réussie ou en erreur : résultat, cause et révision terminaux sont conservés, et
la portée d'agent reste obligatoire. `app/services/tests/test_mcp_loader.py` distingue un
refus HTTP 403 distant d'un refus local dans le diagnostic français/anglais, sans changer
la catégorie d'erreur utilisée pour les effets ni exposer URL ou réponse du fournisseur.

Les tests `app/harness/tests/test_execution_evidence.py` font poursuivre ou arrêter un
véritable agent Pydantic AI après des erreurs MCP, sans arrêt terminal imposé ni répétition
des effets lors de la reprise. Le même parcours couvre une exception, un échec explicite
en JSON texte ou structuré, son enveloppe d’avertissement et une erreur dont le diagnostic
texte accompagne un JSON incomplet. Les issues externes déclarées ne prouvent jamais un
rejet avant effet. `test_agent_history_compaction.py` borne aussi les longues collections
et les retours récents dépassant le contexte, conserve les contrôles de pagination et
laisse les résultats originaux et arguments d’appels en erreur intacts ; les aperçus portent
un marqueur refusé avant écriture. Les consignes falsifiées d’un MCP imitant le schéma
d’erreur de Galaris ne remplacent pas ses consignes de vérification.
`test_runtime_guards.py` conserve leur visibilité comme
erreurs. `app/file_share/tests/test_path_normalization.py` vérifie les écritures SFTP
vers des dossiers absents et le confinement dans le home. Ce contrat remplace l’arrêt
automatique sur erreur observée ; les interruptions sans réponse restent réconciliées.

`app/agent/tests/test_dispatcher_contacts.py` et son corpus entièrement synthétique vérifient
la liste additive `contact_infos` : mails, téléphones internationaux et séparateurs Unicode,
adresses françaises/anglaises, blocs postaux et identifiants de messagerie. Les cas négatifs
couvrent dates, prix, références de commande, mails malformés, liens génériques et directives.
Un message contient simultanément deux mails, trois téléphones et cinq adresses. Les tests
exercent aussi les routes humaines sans LLM, les sorties IA `END`, les routes Task imposées
ou inférées, le texte visible HTML, les coordonnées après 500 caractères et la relecture des
anciens résultats. Ils n'imposent pas de seuil temporel instable en CI et ne prouvent pas
une couverture universelle des adresses. Les formats couvrent quinze pays téléphoniques,
les extensions, liens Matrix avec relais, pseudos explicites, liens courts et vCards.
Un générateur déterministe vérifie cinq cents messages : extraction attendue, normalisation,
positions Unicode, absence de chevauchement et déterminisme.

`app/contact/tests/test_discovery.py` suit le Dispatcher, le port, la file et la base réelle :
propriétaire nommé dans l'historique, création puis enrichissement, dix coordonnées sur une
fiche, coordonnées manuelles connues sans LLM, ambiguïté, propriétaire inventé, messages IA,
rounds regroupés, interruption, baux expirés, checkpoints entre appels et éditions humaines.
L'oubli annule les anciennes observations. `tests/test_contact_inference.py` traverse les vrais
profils, SDK et cycles durables texte/décision ; seul HTTP fournisseur est remplacé.
`app/dream/tests/test_contact_reconciliation.py` couvre la fusion canonique, ses références,
les homonymes, l'identité indéterminée, les seuils, l'isolation par agent, la relecture et les
décisions périmées. Le router protège aussi la consultation du journal par privilège et gestion
de l'agent. Les tests du panneau Dream utilisent ses privilèges fonctionnels `DREAM_EDIT` et
`DREAM_CONFIG_ACCESS` et conservent la sauvegarde, les erreurs et la lecture seule.

Le contrat dispatcher du 16 septembre est couvert par `test_dispatcher_planning.py` et
`back/tests/test_dispatcher_inference.py` : un round humain produit `EXEC standard` sans appel LLM,
les pairs IA gardent leurs limites et les inférences v1 gelées restent rechargeables. Dans
`test_conversation_prompt.py` et `test_executor_streaming.py`, une réponse réussie sans outil ou
répétitive ne provoque aucun jugement ni relance ; l'exécuteur peut toujours admettre le travail.
Les anciens tests de rejet d'action/artefact et de comparaison de formulations sont retirés avec
ces contraintes. `test_action_guard.py` conserve les garanties de reprise sur erreur et de
livraison idempotente ; `test_scheduler.py` vérifie qu'un ancien verdict de garde ne contourne
plus l'exigence de checkpoint après un effet.

`test_conversation_protocol.py` bloque avant effet un lancement issu d'un faux échange,
conserve la véritable réponse humaine et autorise les citations explicites. Les tests
du filtre dans `test_conversation_context.py` couvrent le découpage du stream et les blocs
de code ; `test_conversation_prompt.py` vérifie que le texte affiché et enregistré reste
dans le tour courant. `test_runtime_instructions.py` inspecte les payloads Chat et Responses.
`app/conversation/tests/test_process_admission.py` vérifie les permissions Process persistées :
réponse sans lancement, paramètres exacts, multiplicité, reprise, concurrence et décision tardive.
`test_process_start_events.py` vérifie la collecte séparée par événement de
début, la reprise d’un dossier lors d’un échange suivant et le refus d’un autre
début avec les mêmes valeurs. Les tests Chromium du panneau de run vérifient
que l’édition directe propose les champs du début choisi et lance le même run.
Les scénarios de `test_activity_controls.py` conservent le parcours complet question,
réponse humaine, reprise et activité suivante.
Le lot suivant ajoute la matrice des capacités de chaque provider et l'application distincte
d'EXEC standard, EXEC high et PLAN. `test_dispatcher_inference.py` prouve la persistance
d'une décision de tâche à choix unique sans appel LLM ; `test_registry.py` protège la reprise des
anciennes décisions. Le Lab contrôle les mêmes couples via `test_contracts_and_passes.py`.

Le corpus synthétique `back/app/lab/dispatcher_boundaries_corpus.json`, importable avec
`scripts/import_lab_reference.py --corpus dispatcher-boundaries --install`, oppose les lots
reprenables séparément aux documents uniques, chapitres liés, sites cohérents et petits lots
mécaniques. Il remplace l'ancienne assertion de formulation imposant toujours EXEC high en cas
de doute. La version v2 contient 15 cas, dont des objectifs globaux sans liste ni nombre
d'éléments : migration d'un carnet, restauration d'une bibliothèque et correction de périmètre
d'un fonds. Le routage attendu est PLAN lorsque ces demandes impliquent des livrables distincts
à découvrir. Les contre-exemples restent EXEC pour une synthèse unique issue de pages à découvrir
ou un petit renommage mécanique après inventaire. L'import crée un nouveau dataset v2 sans
écraser les campagnes v1 ; aucun prompt de dispatcher n'est modifié par ce corpus.
`test_reference_corpus.py` vérifie son import autorisé, sa persistance et ses contrats ;
ces tests ne mesurent pas le routage du modèle. Comparer les prompts avant/après dans le Lab avec
le même modèle et plusieurs répétitions, en examinant séparément les PLAN manqués et les PLAN
abusifs, notamment sur les documents uniques.

La matrice durable du dispatcher couvre FR/EN et Chat/Responses avec le SDK réel, une base
isolée et le seul transport fournisseur simulé. Une sortie sans route suivie d'une correction
valide conserve les deux sorties dans le journal, mais seule la correction fixe langue et
effort. Un pair IA conserve sa politique sans retry : une sortie invalide entraîne `END`
dans la langue du contexte. Une sortie valide sans champs facultatifs conserve les défauts
historiques `standard` et `en`. La relecture restitue le même résultat validé sans nouvel
appel, avec les coûts et corrélations de chaque tentative physique. Cela ne qualifie ni les
comptes réels ni plusieurs objets concurrents dans une même réponse fournisseur.

`back/app/agent/tests/test_prompt_tree.py` vérifie que la politique de révision documentaire
atteint les exécuteurs tâche, texte et voix, même avec une personnalité personnalisée et sans
compétence chargée, comme les consignes d'usage direct des URI et d'état réel des autorisations.
La même vérification couvre le rappel des souvenirs pertinents et des compétences personnelles
ou génériques, sans charger le guide complet dans le socle. Les tests de `core/params` couvrent
les sources canoniques et la conservation des personnalisations lors d'un changement de défaut.
Le scénario de jugement de `app/goal/tests/test_goal_runner.py` vérifie que le prompt configuré
atteint l'inférence et que le défaut est utilisé après réinitialisation. Le scénario de
`app/lab/tests/test_evaluation.py` vérifie que chaque nouveau dataset de suivi copie cette valeur
sans modifier les précédents. Les contrôles de droits des paramètres et le parcours partagé
d'édition de prompt couvrent aussi ce réglage dans **Préférences → Instructions**.
`app/conversation/tests/test_task_objective.py` vérifie leur transmission à la préparation
d'objectif sans imposer de méthode navigateur non demandée. Le scénario d'attente de
`app/task/tests/test_agent_run_trace.py` vérifie aussi, en base, le retrait des anciens UUIDs
de l'état courant après succès ou échec repris, en conservant la tentative historique.
Cette preuve porte sur la transmission des consignes ; elle ne mesure pas la
qualité éditoriale d'un modèle après plusieurs mises à jour du même document.

`test_plan_derives_intermediate_and_final_delivery_policies` vérifie aussi que le schéma
de génération exige les champs d'une étape exécutable tout en relisant les anciens plans.
Le Lab contrôle les outils de chaque feuille, y compris dans les groupes : avec un catalogue
fourni, une feuille sans outils ou avec une fonction absente ne peut pas être qualifiée.
Ces contrôles ne prouvent ni le choix du modèle ni un effet métier réel ; les comparaisons
avec un modèle réel conservent leurs sorties et leurs critères séparément des tests déterministes.

`back/app/lab/tests/test_executor_outcomes.py` protège les effets utiles : inventaire effectif,
arguments natifs valides, reçus correspondant aux appels, refus d'écriture, ordre causal,
révision et contributions conservées, valeurs JSON exactes et absence de création superflue.
Un scénario avec base et SDK réels impose un verdict d'échec malgré un juge à 100 % lorsque
l'effet demandé manque. `test_reference_corpus.py` importe et relit les 24 cas synthétiques
FR/EN et six contrôles de décision par les contrats HTTP authentifiés. Ces contrôles
distinguent choix humain indécidé, décision déjà enregistrée et fait à lire avant de poser
la question ; `test_synthetic_datasets.py` préserve la génération.
Huit scénarios de transfert ajoutent des formulations inédites et un préalable indisponible ;
deux cas de reprise préservent une réponse humaine reçue après l'ancien suivi.
L'import conserve `goal_referrer_type` ; les cas tâche explicitement liés à une Goal reçoivent
son contrat de cycle, sans l'injecter dans les autres tâches, la conversation ou la voix.
`app/goal/tests/test_goal_runner.py` protège aussi sa transmission aux tâches réelles avec
référent humain ou agent ; `test_referrer_wait.py` exerce l'attente, le rappel et la reprise.
`test_complete_referrer_journey.py` traverse sur PostgreSQL isolé la création de Goal,
le scheduler, le dispatcher, le harness interne, les outils MCP natifs, le journal du Chat,
la réponse humaine et le jugement final. Seul le HTTP fournisseur du modèle est simulé ;
les inférences et leurs appels comptabilisés restent réels. Les cas FR/EN couvrent une
réponse immédiate, une réponse après rappel et pause, et un droit de question révoqué
après annonce de l'outil. Un quatrième parcours traite une confirmation soumise à
autorisation : refus d'un tiers, consentement du responsable, worker de réconciliation,
reprise du checkpoint et envoi unique. Un cinquième lit la révision du Goal par `file_read`,
reprend après consentement pour modifier son suivi et vérifie l'écriture avant jugement.
Le parcours de reprise après erreur vérifie l’épuisement des relances sans pause du Goal,
la transmission de la réponse à un nouveau cycle et la conservation de l’échec initial.
Il vérifie également l’accusé de réception et l’état final dans le journal du Chat.
L'agent est créé par son service normal, avec ses connexions obligatoires.
Ils contrôlent les effets persistés : rejet d'un tiers, réponse
dupliquée admise une seule fois, pas de clôture pendant l'attente, un rappel maximum,
aucun document hors description/suivi et aucun nouveau cycle après réalisation du Goal.
Ce test ne mesure pas le choix spontané d'un modèle et n'exerce pas le navigateur.
Le [protocole de comparaison](lab-reference-corpus.md) distingue ces garanties du comportement
du modèle et de la qualité sémantique.

Les fichiers `test_*.py` ci-dessous se trouvent sous `back/app/<module>/tests/`, sauf chemin
explicite. Les fichiers `*.spec.mjs` se trouvent sous `front/browser-tests/`.

| Module | Usage et risques à protéger | Suites à conserver ou renforcer |
|---|---|---|
| `agent` | Choisir un agent autorisé, appliquer sa politique, produire un résultat terminal cohérent | `test_management_scope.py`, `test_facade.py`, `test_executor_lifecycle.py`, `agents.spec.mjs` |
| Attribution des historiques | Distinguer l'agent courant, un pair IA et un humain homonyme dans les projections interne, Hermes et OpenAI ; conserver auteurs sans date, citations et fichiers, sans promouvoir un rôle déclaré par un participant | `app/agent/tests/test_history_attribution.py`, `app/agent/tests/test_conversation_context.py`, `app/harness/tests/test_runtime_instructions.py`, `bridge/hermes/tests/test_executor_history.py`, `app/harnesses/tests/test_contracts.py` |
| `harness` | Exécuter outils et streaming, reprendre sans répéter les effets, libérer les ressources | `test_checkpoint.py`, `test_runtime_cancellation.py`, `test_executor_streaming.py` |
| Chargement des compétences | Charger les seules compétences autorisées selon leur configuration, indépendamment de l'identité de l'agent ; découvrir et charger les modèles associés en conversation texte et voix par tours, préserver les révocations et le repli sur configuration invalide | `app/harness/tests/test_skills.py`, `app/harness/tests/test_conversation_prompt.py`, `app/harness/tests/test_executor_streaming.py` |
| Frontière des harnais | Refuser les résultats et événements invalides avant publication, fermer les flux, respecter les capacités déclarées | `make tests-harness-contracts`, `app/agent/tests/test_driver_boundary.py` |
| Politique des harnais | Même configuration pour tous, conflits SQL, restriction des outils à l’appel, checkpoints opaques et retry sûr | `test_execution_configuration.py`, `test_checkpoint_contract.py`, `harness-policy.spec.mjs` |
| Réessai par driver | Journal d'effets interne conservé ; réessai réseau géré explicite avec nouvelle inférence, mêmes paramètres tâche et reçus archivés, pour tâches simples et plans ; arrêt ou observation de l'ancien acteur avant nouvelle autorité ; récupération automatique par observation du même acteur sans nouvelle soumission | `back/app/task/tests/test_task_service.py`, `back/app/harnesses/tests/test_checkpoint_recovery.py`, `back/app/agent/tests/test_checkpoint_contract.py`, `back/app/services/tests/test_action_authorizations.py` |
| SDK réels des harnais | Exécuter dans les quatre images épinglées avec modèle local ; vérifier la connexion MCP DeepSeek. Pour Codex et Claude, autorisation/refus du vrai SDK, annulation pendant l'attente, disparition du sous-processus avant `stopped`, accord tardif sans effet et relance du même contexte sans réouverture. Ces interactions remplacent l'ancien test AST imposant l'appel de fonction `query` de Claude ; l'entrée streaming et le callback de permission restent qualifiés par les SDK réels. | `make tests-harness-runtimes`, `artifacts/harness-runtimes/summary.txt` |
| `harnesses` | Changer de runtime sans perdre une tâche active ; révoquer/configurer selon les droits | `test_service.py`, `test_runtime_actions.py`, `test_router.py`, `configuration.spec.mjs` |
| `task` | Créer, suspendre, reprendre, terminer et supprimer une tâche ; préserver budget et propriété du lease | `test_task_service.py`, `test_workflow.py`, `test_active_lease.py`, `test_budget.py`, `task-panel.spec.mjs` |
| Nouvelle demande après échec | Conserver la relance conversationnelle délibérée et manuelle ; une création indépendante préserve l'état, l'erreur et le résultat de la tâche échouée et reste idempotente. Le choix sémantique entre relance et création relève des consignes du modèle | `back/app/services/tests/test_mcp_loader.py`, `back/app/conversation/tests/test_service.py`, `back/app/task/tests/test_task_service.py` |
| Working Set tâche | Conserver les ressources racine/enfants, checkpoints et première capsule lors de commits concurrents ; enregistrement idempotent et rollback avec l'appelant | `back/app/task/tests/test_working_set.py` (sessions PostgreSQL indépendantes) |
| Preuves de livraison tâche | Refuser les faux succès avec un autre fichier, une autre destination, une autre tâche ou un fichier périmé ; préserver les reçus natifs, la livraison Conversation, l'URI exacte sur place et la reprise sans envoi en double | `back/app/agent/tests/test_planner_service.py`, `back/app/agent/tests/test_executor_lifecycle.py`, `back/app/services/tests/test_resource_effects.py` |
| Amendement conversationnel | Tolérer les seules révisions techniques avec une définition connue ; refuser avant interruption un checkpoint incompatible ou une exécution sans point de reprise vérifiable, même apparus après lecture ; préserver la cible et permettre une création indépendante explicite et idempotente dans le même document | `back/app/task/tests/test_amendment_service.py`, `back/app/conversation/tests/test_service.py`, `test_task_admission.py`, `back/app/agent/tests/test_checkpoint_contract.py`, `back/app/agent/tests/test_realtime.py` |
| Remplacement explicite | Enregistrer un seul successeur texte/voix, attendre le nettoyage ou une preuve d'arrêt valide, reprendre après changement de worker, préserver les autres pauses et tâches ; bloquer sur une relance, une coordination ou un changement de contexte du prédécesseur | `back/app/task/tests/test_replacement.py`, `back/app/conversation/tests/test_service.py`, `back/app/agent/tests/test_driver_boundary.py` |
| Propriétaires et événements tardifs | Refuser le renouvellement d'un lease expiré ; ne pas remplacer le round affiché à partir d'un événement d'un autre round, demander une réconciliation serveur | `back/app/task/tests/test_replacement.py`, `back/app/conversation/tests/test_service.py`, `front/app/chat/runtimeState.test.mjs` |
| Rattrapage Chat | Préserver la conversation courante face aux succès/refus HTTP tardifs ; conserver une réponse utile si une requête plus récente échoue ; réarmer les trous de stream pendant HTTP et après changement de sélection ; une révocation courante purge toujours le contenu | `front/browser-tests/chat-recovery.spec.mjs` (page et store réels, frontière HTTP remplacée) |
| Caches client, avatars et catalogues | Mutualiser cinquante bulles et les écrans consommateurs ; borner le cache des avatars ; séparer les périmètres autorisés ; invalider après mutation ou changement de session ; préserver les autres lecteurs après annulation ; réutiliser les listes des sélecteurs et actualiser les libellés dès l’enregistrement | `front/browser-tests/chat-avatars.spec.mjs`, `front/browser-tests/avatar-cache.spec.mjs`, `front/browser-tests/select-lifecycle.spec.mjs`, `front/core/util/sessionReadCache.test.mjs` |
| Photos des utilisateurs | L'annuaire affiche les photos sur ordinateur et mobile ; remplacer ou supprimer la photo du compte l'actualise dans les vues ouvertes, même si leurs listes sont anciennes ; un refus conserve la photo ; un signal anonyme rafraîchit les projections autorisées sans perdre les filtres ni changer les messages ; le signal du profil ne va qu'aux sessions du compte | `front/browser-tests/avatar-cache.spec.mjs`, `front/browser-tests/user-administration.spec.mjs`, `front/app/chat/storeCatchUp.test.mjs`, `back/core/tests/test_websocket_subscriptions.py`, `back/app/chat/tests/test_native_facade.py` |
| Lectures et PJ du chat | Mutualiser les acquittements, avancer vers le dernier message visible sans parallélisme, permettre le réessai et isoler les sélections/sessions ; différer les PJ hors écran, partager deux transferts, conserver les aperçus chargés, annuler les anciens contextes et préserver ouverture, téléchargement et réessai | `front/app/chat/storeCatchUp.test.mjs`, `front/browser-tests/attachment-previews.spec.mjs` |
| Récupération des envois du chat | Conserver texte et PJ après coupure, réessayer un envoi inchangé avec la même identité et les mêmes URI de PJ, accepter un reçu canonique malgré la perte de réponse HTTP ; libérer la saisie après le POST sans attendre le rafraîchissement et préserver un nouveau brouillon ou une autre conversation lors d’un reçu tardif | `front/browser-tests/chat-recovery.spec.mjs`, `front/browser-tests/chat.spec.mjs`, `back/app/messenger/tests/test_journal.py` |
| Premier message en attente | Afficher immédiatement le premier message et ses liens ; conserver son identifiant temporaire côté client, puis charger Documents, Tasks, Process et aperçus avec l'identifiant persistant après réception du reçu, sans doublon | `front/browser-tests/chat-recovery.spec.mjs`, `e2e/specs/chat.spec.mjs` |
| Coût du fil de chat | Une rafale d’activité ne recharge pas la liste des conversations, mais une invalidation de message concurrente et une reconnexion le font ; les dates partagent leur formateur par langue ; les longs textes préservent Unicode, liens et code sans créer un nœud par caractère | `front/app/chat/storeCatchUp.test.mjs`, `front/browser-tests/chat-recovery.spec.mjs`, `front/browser-tests/presentation.spec.mjs` |
| Sélection des agents | Trier les réponses API par prénom puis nom avant pagination, conserver les droits ; reprendre le dernier choix non nul entre Mémoire et Contacts et dans le sélecteur partagé, sans remplacer un choix explicite ni restaurer un agent indisponible ; effacer la préférence au changement de session | `back/app/agent/tests/test_agents.py`, `test_selection.py`, `front/browser-tests/agent-selection.spec.mjs`, `select-lifecycle.spec.mjs` |
| Catalogues partagés | Réutiliser agents, titres, groupes et paramètres entre ouvertures ; relire après F5, expiration, sauvegarde ou rafraîchissement forcé ; isoler les brouillons et ignorer les réponses supplantées | `front/browser-tests/agents.spec.mjs`, `front/app/agent/agentStore.test.mjs`, `front/app/agent/services/agentService.test.mjs`, `front/core/params/paramsStore.test.mjs` |
| Interruption et reconnexion Chat | Une correction supplante le round en cours ; les deux entrées et une seule réponse finale restent visibles après fin hors ligne puis rechargement, sur les trois moteurs de navigateur | `e2e/specs/chat.spec.mjs` (stack complète, contrôleur scripté à son port public) |
| Commandes conversationnelles | Conserver la demande entière lorsque l'arrêt nécessite une interprétation ; arrêter immédiatement une cible unique sur commande simple ; les demandes de fichiers et le contexte documentaire passent au modèle sans envoi lexical ; une préparation supplantée conserve les entrées sans effet | `back/app/harness/tests/test_conversation_prompt.py`, `back/app/conversation/tests/test_service.py` |
| Préparation conversationnelle | Interrompre dispatcher/objectif sans consommer les entrées ni admettre une tâche obsolète ; arrêter l'inférence possédée et conserver les ressources utiles de reprise | `back/app/conversation/tests/test_service.py`, `test_scheduler.py`, `test_task_objective.py`, `back/app/harness/tests/test_conversation_interrupt.py`, `back/tests/test_structured_inference.py` |
| `goal` | Suspendre/reprendre un objectif, respecter son calendrier, juger les cycles et conserver leur filiation | `test_goal_runner.py`, `test_goal_settings.py`, `test_referrer_wait.py`, `goals.spec.mjs`, `schedule.spec.mjs` |
| Catégories d’objectifs | Créer, renommer, classer, retirer et filtrer ; isoler les catégories par créateur même entre administrateurs et dans les événements ; historiser la suppression sans perdre les objectifs ; conserver la saisie après une erreur ; trier par catégorie puis agent dans les deux sens, avant pagination | `back/app/goal/tests/test_categories.py`, `front/browser-tests/goals.spec.mjs` |
| `messenger` | Admettre, dédupliquer, router et livrer dans la bonne conversation et connexion | `test_journal.py`, `test_ingest.py`, `test_interactions.py`, `test_mcp_routing.py`, `test_mcp_files.py` |
| `conversation` | Préserver contexte, admissions, résultats, notifications et résolution sans renvoi d’effets | `test_service.py`, `test_task_admission.py`, `test_delivery_resolution_http.py`, `e2e/specs/reliability.spec.mjs` |
| `chat` | Envoyer, archiver/restaurer, retrouver le streaming, isoler salons/utilisateurs et répondre aux choix sans LLM (boutons, reprise, expiration) | `test_authorization.py`, `test_events.py`, `test_native_facade.py`, `chat.spec.mjs`, `chat-interactions.spec.mjs`, `e2e/specs/chat.spec.mjs` |
| Chat et document | Ouvrir et modifier dans l’éditeur complet ; enregistrer avant l’envoi et transmettre l’URL au prompt seulement si le document est affiché ; conserver sélection et curseur après passage au champ de message, transmettre un extrait borné de la zone visible et invalider les repères obsolètes, en HTML ; préserver le brouillon en cas d’échec ; réserver le panneau intégré au desktop (≥ 1024 px), avec ses commandes dans la barre du titre du document ; ouvrir une modale sur mobile ; redimensionner les deux dispositions desktop à la souris, au toucher et au clavier sans perdre l’édition ; garantir au document en colonne au moins 560 px, avec passage automatique en disposition empilée si la place manque ; garder la colonne de droite visible sur desktop et conserver contenu et discussion après reconnexion | `front/browser-tests/chat-document-workspace.spec.mjs`, `back/app/conversation/tests/test_service.py`, `back/app/chat/tests/test_native_facade.py`, `back/app/memory/tests/test_document_library.py`, `back/app/memory/tests/test_document_grants.py` |
| `voice` | Démarrer/annuler un appel, traiter le tour dans le bon canal, fermer les médias | `test_session.py`, `test_multichannel_routing.py`, `test_realtime_engine.py`, `voice.spec.mjs` |
| `memory` | Rechercher, créer et restaurer les souvenirs privés et les documents ; partager les documents sans perte de contenu, de révision ni de droits | `test_document_library.py`, `test_document_grants.py`, `test_editorial_html.py`, `test_semantic_search.py`, `memory.spec.mjs` |
| Séparation documents/mémoire | Sauvegarder avant expansion, vérifier l'archive immuable, transférer depuis celle-ci puis retirer les colonnes uniquement après validation ; conserver l'archive et ses ressources après oubli ; préserver contenus, URI, historiques et droits après rollback et rejeu ; distinguer contenu documentaire et synthèse, leurs révisions et l’ancienneté ; rechercher les deux dans un seul résultat et masquer les deux après révocation ; conserver les souvenirs autonomes privés sans titre éditable ; ouvrir, sauvegarder, supprimer et miniaturiser le contenu documentaire complet via son contrat distinct, même avec une synthèse vide | `back/app/memory/tests/test_document_split.py` (PostgreSQL et Atlas réels), `test_document_retrieval.py`, `front/browser-tests/memory.spec.mjs`, `document-deletion.spec.mjs`, `document-resources.spec.mjs`, `document-thumbnails.spec.mjs`, `execution.spec.mjs`, `e2e/specs/editorial-html.spec.mjs`, `file-indexing.spec.mjs`, `session-races.spec.mjs` |
| Retrait des types de mémoire | Nettoyer les champs système sans modifier mots-clés, contenus JSON, valeurs testées ou expériences Lab d'autres mécanismes ; préserver rollback et idempotence | `back/tests/test_memory_snapshot_normalization.py` |
| Actions Dream à la demande | Déclenchement manuel indépendant du scheduler ; propriété et droits ; brouillons et éditions concurrentes préservés ; régénération des miniatures existantes des fichiers, pièces jointes et documents HTML ; ancien cache conservé après échec ; résultats en toasts, relance et réponses tardives sur mobile/bureau | `back/app/memory/tests/test_manual_dream.py`, `test_file_catalogue.py`, `test_document_thumbnails.py`, `front/browser-tests/memory.spec.mjs`, `e2e/specs/memory-graph.spec.mjs` |
| Recherche mémoire unifiée | Liste réunit souvenirs sans date filtrés par pertinence et correspondances temporelles indépendantes ; les souvenirs datés hors période ne passent pas par le rappel ordinaire ; pagination et tri après filtrage ; ouverture et oubli des résultats, repli lexical explicite | `test_browse_filters.py`, `test_semantic_search.py`, `front/browser-tests/memory.spec.mjs` |
| Admission mémoire robuste | Chaque occurrence garde sa propre révision et son chemin : un résultat valide ne réadmet pas un extrait ou un chemin obsolète du même UUID, quel que soit l'ordre des pages ; les occurrences valides répétées gardent leur ordre d'entrée et chaque liaison du chemin doit rester acceptée ; la recherche paginée conserve l'extrait de la révision actuelle. Une collision des noms anonymes SQLAlchemy ne fait pas échouer le rappel ; les souvenirs propres et les documents partagés restent accessibles, les souvenirs privés d'un autre agent restent exclus | `test_recall_admission.py`, `test_document_structure.py`, `test_file_catalogue.py` |
| Benchmark mémoire apparié (opt-in) | Versions figées sur les mêmes fixtures synthétiques ; admission courante ou de référence cohérente jusqu'au brief ; état réinitialisé et ordre alterné ; rappel retrouvé/injecté, erreurs, latence et SQL ; lots jusqu'à 500 résultats sur 6 000 souvenirs, révisions et chemins invalidés volontairement | `back/tests/test_memory_benchmark_campaign.py`, `back/tests/test_memory_admission_benchmark.py`, protocole : `back/scripts/memory_benchmark/README.md` |
| Preuves du rappel conversationnel | Noms et surnoms avec accents composés/décomposés ou formes Unicode compatibles ; projection actualisée à l'édition ; nom complet distinct de mots répartis entre plusieurs personnes ; profils et événement présents dans un petit budget, jusque dans le contexte préparé ; rôles de plusieurs personnes conservés ; cible indirecte et relation en rappel lexical/hybride sans contourner accès, contact, validité ou temporalité ; répétitions rétrogradées sans perdre chiffres, dates ou contradictions | `test_document_retrieval.py`, `test_recall_admission.py` |
| Temporalité mémoire | Dates partielles dans le fuseau global Galaris et changements d'heure ; nettoyage des anciens fuseaux sans perte de dates, d'historique ni d'acquisition ; correction, droits et portée contact ; contexte sans requête, pagination et budget ; recherche à date cible combinée aux filtres, parcours HTTP et refus d'accès ; filtre obligatoire dès la première recherche, saisie et affichage indépendants du fuseau du navigateur, reprise après erreur sur mobile/bureau | `back/app/memory/tests/test_temporal.py`, `back/app/memory/tests/test_browse_filters.py`, `front/browser-tests/memory.spec.mjs`, `e2e/specs/memory-temporal.spec.mjs` |
| Agenda mémoire informatif | Occurrences récurrentes et périodes précises, identités stables, droits et contact, validité actuelle ; aucune création d’événement ni de déclencheur ; chronologie agent commune sans double injection, repli après erreur ; horizon et nombre d’événements configurables, sauvegarde et réouverture ; source sélectionnable et ouverture du souvenir sur mobile/bureau | `back/app/memory/tests/test_agenda.py`, `back/app/calendar/tests/test_context.py`, `front/browser-tests/calendar.spec.mjs`, `front/browser-tests/params-layout.spec.mjs`, `e2e/specs/calendar.spec.mjs` |
| Miniatures des documents | Réutiliser l’instantané d’impression et ses images pour la première page entière ; produire un WebP sans perte de 320 × 320 maximum, avec proportions conservées ; enregistrer `Document.thumbnail_id` et conserver un seul fichier courant, sans JSON ni historique de miniatures ; nettoyer les anciens caches ; invalider le pointeur après modification et refuser les captures tardives ; revérifier les droits sans relire le contenu ni l’historique ; différer les aperçus hors écran, borner les chargements et annuler les travaux obsolètes sans empêcher l’ouverture du document | `back/core/preview/tests/test_thumbnails.py`, `back/app/memory/tests/test_document_thumbnails.py`, `front/browser-tests/document-thumbnails.spec.mjs`, `front/core/util/previewQueue.test.mjs`, `browser-executor/pdf.test.mjs` |
| Miniatures Office et tableurs | Convertir la première page des fichiers Office et la première page imprimée des tableurs ; éviter OCR et extraction analytique ; séparer les checkpoints de l’analyse complète ; préserver l’original, les droits et le cache partagé ; reprendre après échec et nettoyer les temporaires après annulation ; afficher et télécharger sur desktop et mobile, y compris après réouverture ; proposer uniquement le téléchargement de l’original sans plein écran pour les formats sans lecteur, dans les pièces jointes, fichiers indexés et discussions | `back/app/memory/tests/test_document_thumbnails.py`, `front/browser-tests/document-thumbnails.spec.mjs`, `attachment-previews.spec.mjs`, `e2e/specs/office-thumbnails.spec.mjs` |
| `contact` | Périmètre agent et `CONTACT_EDIT` (oubli : aussi `MEMORY_EDIT`) ; nom unique, regroupement par sélection/fusion et scission atomique sans suppression d’identité, avec conservation de l’historique ; création de contacts mail indépendants des utilisateurs/agents, validation et doublons concurrents ; rollback des projections lors d’une erreur de scission ; rejet du rattachement direct par API ; Chat interne représenté uniquement par l’utilisateur Galaris et nettoyage idempotent ; brouillon, annulation, reprise et réponses tardives sur mobile/bureau | `test_service.py`, `test_router.py`, `app/memory/tests/test_messenger_contact.py`, `app/memory/tests/test_source_projection.py`, `front/browser-tests/contacts.spec.mjs` |
| `topic` | Classer et retrouver les sujets, rechercher au-delà de la première page, ignorer les réponses obsolètes | `test_service.py`, `test_router.py`, `test_sequential_detection.py`, `topics.spec.mjs` |
| `dream` | Extraire/relier des connaissances sans réécrire le contenu existant, reprendre les traitements | `test_memory_extraction.py`, `test_claim_timeout.py` |
| `skill` | Créer/lire une procédure, préserver fichiers et permissions ; MCP réel, isolation/budgets et homonymes ; nouvelles connexions actives avec portée personnelle par défaut, conservation des désactivations et portées explicites ; portée locale usage/personal/team/all, union des équipes et révocation, délégation humaine protégée et sauvegarde atomique ; migration, conversion rejouable et reprise après panne ; consultation humaine | `test_service.py`, `test_storage.py`, `test_learning.py`, `test_personal_packages.py`, `test_agent_reads.py`, `test_mcp.py`, `test_lifecycle.py`, `test_projection.py`, `app/services/tests/test_mandatory_services.py`, `skills.spec.mjs`, `service-parameters.spec.mjs` |
| `process` | Lancer, suivre, annuler et reprendre un traitement externe ; préserver ses états terminaux | `test_recovery.py`, `test_process_core.py`, `test_router_scope.py`, `test_worker_concurrency.py`, `execution.spec.mjs` |
| `tools` | Découvrir les outils autorisés, refuser les accès interdits, masquer les secrets ; révocation avant effet dans un serveur natif déjà monté, réactivation et isolation entre agents | `test_admin_access.py`, `test_agent_registry.py`, `test_secrets.py`, `test_resource_effects.py`, `test_live_authorization.py` |
| API REST des Services | Découverte du `service_code`, sélection par `account_email`, approbation de la requête exacte et refus après révocation. Envoi d’octets bruts et multipart, champs répétés, droits sur chaque fichier, limite cumulée et accord lié au contenu. Héritage et surcharge des identifiants, connexion active propre à l'agent, modes d'authentification, erreurs HTTP, redirections, limites de taille et timeout ; sauvegarde, réouverture et désactivation du formulaire desktop/mobile et parcours assemblé avec identifiants masqués | `app/services/tests/test_rest.py`, `front/browser-tests/system-services.spec.mjs`, `e2e/specs/tools-rest.spec.mjs` |
| Recherche Web | Préserver requête, encodage, ordre et langue configurée ; distinguer recherche vide, partielle, dégradée et échec ; conserver les sources valides, masquer les exceptions brutes et annuler le transport sans bloquer la boucle | `back/app/services/tests/test_search.py` (frontière HTTP remplacée, client et outil réels) |
| Paramètres d’indexation des Services | Configurer `services.fileindexing` par Service et par connexion avec héritage, surcharge, valeur imposée et limites du provider ; reprendre les anciennes préférences sans les réappliquer ; respecter la valeur effective dans les recherches et le parcours automatique ; enregistrer depuis la Console embarquée et reprendre après erreur ; traduire les libellés internes dans les trois langues | `back/app/services/tests/test_file_indexing.py`, `back/app/memory/tests/test_file_catalogue.py`, `front/browser-tests/service-parameters.spec.mjs`, `e2e/specs/service-parameters.spec.mjs` (desktop/mobile) |
| Administration Services | Tester/créer un candidat sans fuite de secret dans le modèle ou les checkpoints ; connexion initialement inactive, héritage, atomicité, conflits, dépendances et interdiction d’auto-délégation ; révocation et rotation sur les anciens clients FastMCP/Pydantic AI ; rafraîchissement massif retournant ses résultats directement, avec droits revérifiés et processus métier préservés | `back/app/services/tests/test_service_admin.py`, `test_admin_network.py` ; `e2e/specs/tool-admin.spec.mjs` (application assemblée, clavier, fermeture et réouverture, desktop/mobile) |
| Disponibilité de la recherche | Un HTTP 200 sans sources ne valide pas le diagnostic ; une dégradation conserve les sources et produit un verdict distinct | `back/app/services/tests/test_search.py` ; `make check-search` pour le corpus externe volontaire, avec relecture humaine de la pertinence |
| Mise à jour des images d'infrastructure | Récupérer les images déclarées, dont SearXNG, en dev et prod avant le build et le redémarrage ; un téléchargement échoué laisse les services actifs et fait échouer la commande | `make tests-update` (recettes Make réelles, frontière Docker remplacée) |
| `document_show` (Documents) | Exposer l'outil uniquement dans le chat interne autorisé, indépendamment de la connexion Memory, en appliquant les refus de fonction du service système ; vérifier l'accès au document et les révocations ; ouvrir et rouvrir la visionneuse sans perdre les brouillons ni appliquer une demande à une autre conversation | `back/app/document/tests/test_document_show.py`, `front/browser-tests/chat-document-workspace.spec.mjs` |
| `connection` | Activer/configurer une connexion et ses fonctions sans exposer ses secrets ou un autre agent | `test_connections.py`, `test_encryption.py`, `test_function_states.py` |
| OAuth MCP | Retour direct localhost, CIMD/DCR et négociation du secret client, client pré-enregistré en repli, PKCE, chiffrement, retour unique et expirant, isolation et refus HTTP ; code d’appareil avant le relais, intervalle/slow_down, refus terminal et jeton tardif après déconnexion ; clients HTTP/SSE réels ; relais téléchargé sur un vrai port HTTP, contrôles Host/state, expiration et port occupé ; parcours navigateur desktop/mobile, nouvel onglet, erreurs et annulation au changement de connexion | `app/connection/tests/test_mcp_oauth.py`, `app/connection/tests/test_oauth_loopback.py`, `front/browser-tests/mcp-oauth.spec.mjs` |
| `mcp` | Exposer les capacités et propager l’identité d’exécution dans les outils | `back/tests/test_realtime_security.py`, `back/app/services/tests/test_mcp.py`, `back/core/authorize/tests/test_guard_provider.py` |
| `file_share` | Lire/copier/modifier via URI canonique, respecter ACL et limites, nettoyer les temporaires | `test_resource_service.py`, `test_transport.py`, `test_web_transport.py`, `test_galaris_provider.py` |
| Comparaison File Share par harnais | Vérifier la vraie façade MCP sur un provider synthétique, les continuations, l'isolation des deux accès, la comptabilité et les décisions appariées ; distinguer erreurs d'infrastructure et réussite mesurée | `back/tests/test_file_share_navigation.py` ; [campagne réelle distincte](file-share-navigation.md) |
| Fichiers internes et migration | Déplacer uniquement les octets internes avec empreintes vérifiées et reprise après interruption ; préserver mémoire, documents, historiques, journal et anciens liens ; ne jamais ouvrir un fournisseur externe ; effacer une PJ devenue inutile sans supprimer un fichier encore référencé ; reprendre une purge interrompue sans réutiliser son UUID | `back/core/storage/tests`, `back/app/memory/tests/test_managed_files.py`, `test_service.py`, `back/app/file_share/tests/test_managed_http.py`, `e2e/specs/office-thumbnails.spec.mjs` |
| Nextcloud fichiers | Préserver les noms réservés, parcourir au-delà de 500 entrées, rejeter les écritures concurrentes, conserver une source modifiée pendant un déplacement, refuser les suppressions de dossiers et les faux succès OCS | `back/bridge/nextcloud/tests/test_file_share.py` : vraie façade et vrai client, serveur HTTP synthétique |
| Samba fichiers | Énumérer les partages accessibles, parcourir, lire, éditer et transférer des fichiers. Préserver les ETags, détecter les modifications entre pages, refuser les écritures non autorisées et confiner la racine. Lister 3 000 dossiers via les métadonnées groupées et ouvrir le dernier dossier dans Fichiers. | `back/bridge/samba/tests/test_file_share.py`, `test_share_rpc.py` et `front/browser-tests/file-browser.spec.mjs`. `make tests-samba` lance un vrai serveur Samba isolé. |
| `console` | Exécuter dans le périmètre autorisé et transporter les fichiers sans traversée de chemin | `test_console.py`, `make tests-executor` |
| `browser` | Naviguer et restituer une ressource avec sessions, limites et erreurs explicites ; codes publics bornés, expiration sans rejeu automatique et nouvelle ouverture possible | `test_service.py`, `test_mcp.py`, `make tests-browser` |
| `llm` | Résoudre fournisseur/modèle, préserver paramètres fonctionnels, budgets et droits, conserver trace et coûts ; pause/reprise, relecture et protection contre les écritures tardives | `test_subscription_policy.py`, `test_structured_service.py`, `test_call_lineage.py`, `back/tests/test_provider_catalog.py`, `back/tests/test_provider_parameters.py`, `back/tests/test_inference_lifecycle.py`, `back/tests/test_protocol_inference.py`, `back/tests/test_structured_inference.py`, `back/tests/test_dispatcher_inference.py`, `execution.spec.mjs` |
| Consommation et crédits fournisseurs | Lire fenêtres, budgets et soldes avec les droits fournisseur, sans exposer les identifiants ; afficher les crédits supplémentaires ChatGPT à côté des fenêtres sans jauge de solde ; préserver unités, portée compte/clé, zéro et dépassement ; ne pas fabriquer de jauge sans plafond ; ne pas afficher de panneau de solde ou de consommation Fireworks ; actualiser et ignorer les réponses obsolètes ; masquer les clés enregistrées, conserver une clé omise et supprimer explicitement chaque clé après confirmation ; désactiver le fournisseur si la clé supprimée est obligatoire ; préserver les saisies après une erreur ; chiffrer, remplacer et supprimer la clé de gestion OpenRouter sans changer la clé d’inférence | `back/bridge/openai/tests/test_quota.py`, `back/app/llm/tests/test_provider_quotas.py`, `front/browser-tests/provider-quota.spec.mjs`, `front/browser-tests/provider-autosave.spec.mjs`, `e2e/specs/provider-usage.spec.mjs` |
| `audio` | Lire/transcrire un média canonique et livrer son résultat sans perte ni fuite de fichier | `test_audio_mcp.py`, `test_audio_service.py`, `test_summary_service.py` |
| `image` | Générer/lire des images et conserver ressources et traçabilité de l’appel ; rendre une page PDF en PNG fidèle, préserver source et droits, puis lancer un processus exigeant une image ; refus des PDF invalides, pages inexistantes, accès refusés et destinations existantes, limites de taille/rendu et annulation drainée | `test_image_mcp.py`, `test_image_service_trace.py`, `test_pdf_conversion.py` |
| Export PDF | Convertir en tâche les images et leurs frames, les documents Office/OpenDocument et les textes/HTML via le renderer statique ; valider les PDF existants, préserver la source et les droits, et alimenter un processus exigeant un PDF ; refuser les formats non pris en charge et arrêter le groupe de conversion à l’annulation | `app/file_share/tests/test_pdf_export.py`, `tests/test_document_pipeline.py`, `app/document/tests/test_document_thumbnails.py`, `app/services/tests/test_mcp_loader.py` |
| Entrées multimodales natives | Fournir images, audio, vidéo et PDF uploadés ou joints par référence interne au modèle compatible ; sinon fournir une analyse/transcription textuelle spécialisée, y compris les pages visuelles des PDF ; conserver provenance, droits, budget et médias à la reprise ; valider la source vidéo avec FFprobe réel | `app/harness/tests/test_native_media.py`, `test_media_resource_policy.py`, `app/llm/tests/test_input_video.py`, `tests/test_pydantic_ai_internal_model.py`, `app/messenger/tests/test_ingest.py` |
| `multimedia` | Lancer et suivre les générations par les tools MCP, suivre les générations longues, authentifier les callbacks et publier les médias ; analyser une vidéo avec priorité aux sous-titres fournis/intégrés puis STT, préserver provenance, droits, limites, erreurs et nettoyage après annulation | `test_multimedia.py`, `test_callback_security.py`, `test_providers.py`, `test_video_read.py` |
| `lab` | Isoler les jeux/items, conserver les paramètres, appliquer droits et deux passes ; reprendre les répétitions sans doublon, arrêter au budget et conserver les revues indépendantes avant révélation du juge ; générer des jeux synthétiques complets, propres à chaque contrat et à relire, sans écraser un jeu ni une saisie en cours ; afficher les aperçus sans HTML en conservant les entrées originales, les pourcentages par résultat et la moyenne indépendante du filtre, en excluant les notes absentes et en comptant les zéros | `test_authorization.py`, `test_contracts_and_passes.py`, `test_run_publication.py`, `test_stability_and_review.py`, `test_synthetic_datasets.py`, `lab.spec.mjs`, `lab-access.spec.mjs`, `lab-insights.spec.mjs`, `lab-synthetic.spec.mjs` |
| Comparaison Lab | Lire deux évaluations de chacun des dix Labs avec les droits du mécanisme ; préserver scores nuls et absents, incompatibilités et manquants ; bilan global indépendant de la page distinguant cas/répétitions, jugements absents et erreurs ; ambiguïtés sur les deux runs complets ; retrouver les régressions critiques et par critère hors page malgré un meilleur score global ; médianes appariées et effectifs ; navigation sans réponse périmée | `app/lab/tests/test_comparison.py`, `app/lab/tests/test_mcp.py`, `lab-comparison.spec.mjs` |
| Campagne Lab délai/coût/qualité | Importer les quatre parcours synthétiques FR/EN sans appel de modèle ni écrasement ; exécuter leurs outils simulés ; mesurer la première sortie texte/outil en poursuivant le flux jusqu'au résultat ; préserver coût, durée et mesure après rejugement | `app/lab/tests/test_reference_corpus.py`, `app/llm/tests/test_structured_service.py`, `app/lab/tests/test_contracts_and_passes.py` |
| Comptabilité des appels et bilan économique | Distinguer tarif absent et coût nul, figer la provenance et les tarifs, conserver erreurs/reprises, dédupliquer les appels du lignage et des workers dépossédés, survivre à la suppression des traces, séparer juge et candidat, refuser un ratio sans preuve, respecter les droits et ignorer une réponse de coût périmée | `app/llm/tests/test_cost_accounting.py`, `app/task/tests/test_cost_report.py`, `app/lab/tests/test_cost_report.py`, `app/lab/tests/test_publication_guarantees.py`, `task-budget.spec.mjs`, `lab-comparison.spec.mjs` |
| Première sortie utile | Ignorer raisonnement, décisions internes et texte vide ; conserver les mesures initiales après reprise ; ne compter qu'une fois les appels simultanés ; preuve absente inconnue et portée agent conservée | `app/llm/tests/test_timing.py`, `app/task/tests/test_activity_snapshot.py`, `app/conversation/tests/test_monitoring_service.py`, `execution.spec.mjs` |
| Continuité documentaire ancienne | Retrouver l'URI après cinquante échanges sans document, avec titre/révision actuels et provenance ; exclure autre contact, document interdit, absent ou supprimé | `app/conversation/tests/test_context.py` |
| MCP Lab | Piloter les dix contrats avec le catalogue réel ; conserver les effets et reçus atomiques, les révisions, les autorisations courantes et la pagination ; publier une génération une seule fois, comparer les traitements et distinguer les avis d'agents ; attribuer et retirer la compétence dédiée | `app/lab/tests/test_mcp.py`, `app/skill/tests/test_storage.py`, `lab-insights.spec.mjs` |
| `incident` | Regrouper les échecs, diagnostiquer/résoudre selon les droits, conserver la preuve du correctif | `test_incident_service.py`, `test_router.py`, `test_retention.py`, `lab-access.spec.mjs`, `e2e/specs/incident.spec.mjs` |
| `dashboard` / frontend `index` | Montrer les indicateurs du périmètre autorisé avec des agrégations bornées ; réutiliser les mois consultés, actualiser et invalider le cache au changement de droits ; précharger tous les avatars une fois et partager leur cache ; annuler les lectures à la fermeture, libérer les URL Blob et suspendre les lectures périodiques masquées avec reprise immédiate | `test_dashboard_service.py`, `dashboardStore.test.mjs`, `dashboard.spec.mjs`, `shell.spec.mjs`, `preferences.spec.mjs` |
| `onboarding` | Initialiser sans écraser la configuration ; conserver Welcome même préconfigurée jusqu’à confirmation personnelle persistée ; erreurs, relance, changement de compte, mobile et réouverture | `test_services.py`, `front/browser-tests/onboarding.spec.mjs`, `e2e/specs/onboarding.spec.mjs` |
| `webhook` | Authentifier et identifier une livraison entrante sans admettre deux fois le même événement | `test_router.py`, `test_delivery_identity.py` |

`test_scheduler.py` vérifie l’admission d’une nouvelle tâche du harnais interne avec une ou
quatre tâches déjà actives du même agent ; le harnais externe conserve sa limite distincte.
`tests/test_document_pipeline.py` vérifie que le contexte d’un PDF de vingt pages contient la
dernière page et indique la couverture visuelle manquante avec la voie d’analyse reprenable.
Ces vérifications ne prouvent pas la compréhension sémantique de chaque page par un modèle réel.

### Sélection et création de sujets

`chat-recovery.spec.mjs` vérifie sur mobile et bureau le retour et l’avance du navigateur
entre conversations et vers l’accueil du Chat, sans doublon lors d’une resélection. Les réponses
tardives d’une conversation hors liste ne remplacent pas la conversation retrouvée.
`chat-document-workspace.spec.mjs` annule le changement si le document ouvert ne peut pas être
sauvegardé, puis permet le réessai. `e2e/specs/chat.spec.mjs` alterne clics et historique natif
pendant une réponse en cours, sans mélange entre conversations ni perte de la réponse achevée.

`front/browser-tests/chat-window.spec.mjs` compare le nombre de bulles montées pour
1 000 messages synthétiques et protège les extrémités, les réponses et la visibilité de lecture.
Le chat complet et le lecteur de discussions franchissent le seuil de virtualisation
en chargeant des pages de 50 messages, sur desktop et mobile, puis se rouvrent en bas.
Chaque page ancienne est demandée une seule fois ; les rafraîchissements légitimes de
la première page et sa relecture à la réouverture restent permis. La navigation pendant
la restauration initiale ne doit pas être perdue.
Les scénarios conservent l’ancre avec des hauteurs variables, des ajouts d’historique,
le streaming et le redimensionnement, y compris lorsqu’un contenu tardif agrandit le
message partiellement visible en cours de lecture ; ils couvrent aussi le focus, la sélection,
le clavier, la recherche native, le cache Markdown et la lecture audio hors écran.
La recherche native et les interactions actives peuvent conserver davantage de bulles.

`front/browser-tests/chat-performance.spec.mjs` mesure sur des données synthétiques les
relectures de l’historique pendant 20 fragments, les rendus Markdown pendant une rafale,
les lectures de cartes et miniatures au retour sur un message, et les octets de Blob
retenus après consultation de 40 pièces jointes. Il protège le texte final complet,
les réponses vides en pause, le relais vers le message durable, le rechargement après
éviction, l’expiration, l’invalidation hors écran, les réponses tardives et l’isolation
entre agents et sessions. Les médias visibles, ouverts ou en lecture sont protégés de
l’éviction ; les autres aperçus se partagent 32 entrées et 32 Mio par fil. Les caches
partagés des cartes et miniatures expirent après 30 secondes et sont invalidés lors
des modifications documentaires, reconnexions et changements de session ; ils ne stockent
pas les téléchargements originaux. `services/chatPreviews.test.mjs` vérifie le partage
des requêtes, les copies indépendantes et l’enrichissement des métadonnées après capture.

`file-indexing.spec.mjs` et `useTaskActivity.test.mjs` vérifient qu'une minute d'onglet
masqué ne relance aucune lecture périodique, puis que le retour réconcilie immédiatement
les données sans interrompre les messages temps réel. Le parcours E2E de streaming joint
des mesures locales de préparation, première sortie, relais durable et trafic par type ;
elles ne qualifient pas la latence d'un fournisseur distant.

`TopicSelect` centralise la recherche paginée et la sélection par identifiant de sujet.

`front/browser-tests/topic-detail.spec.mjs` vérifie sur desktop et mobile l’ouverture des
cibles d’un sujet en modale (tâches, conversations, documents, jeux de données et mémoires dans leur onglet dédié),
le clavier, la fermeture par l’arrière-plan, le réessai après refus et les réponses tardives.
L'accès direct aux rounds texte/audio depuis le sujet est retiré avec leurs onglets et compteurs ;
leur consultation reste couverte dans `execution.spec.mjs` et `voice.spec.mjs`.
`app/dream/tests/test_resource_topics.py` couvre les associations directes aux documents et
datasets : reprise du checkpoint, modes de création, contenu conservé, décisions tardives,
filtrage par droits, fusion et suppression du sujet.
`resource-topic-assignment.spec.mjs` exerce le badge partagé dans les éditeurs Documents et
Datasets sur mobile/bureau : première affectation, réaffectation, audit, droits, réessai après
erreur et conservation des brouillons, y compris du JSON invalide. Le test PostgreSQL couvre
également le verrou de métadonnées, les refus et la priorité de l'affectation manuelle sur
un ancien reçu Dream, sans nouvelle révision de contenu.
`e2e/specs/resource-topics.spec.mjs` vérifie l'affectation depuis les deux éditeurs dans
l'application assemblée, la persistance après rechargement et les ressources listées dans le sujet.
Il vérifie aussi les coûts et appels LLM de deux mois, leur infobulle et leur relecture
après rechargement. `app/topic/tests/test_usage_attribution.py` protège les priorités
distinctes de sujet et d'agent, les références archivées/supprimées, les connexions
désactivées et les mois disponibles. Son budget porte sur les blocs PostgreSQL consultés
par les métriques d'un historique synthétique de 1 201 appels ; il n'impose pas de délai fragile.
`tests/test_resource_creation_contracts.py` détecte les constructeurs Memory qui demandent
encore un ancien type Document dans les sources et fixtures, en conservant les alias
Document et les tests de rejet explicites. Les parcours de relations utilisent le contrat
Document actuel afin d'atteindre leurs assertions de droits et de contenu.
`front/browser-tests/room-discussion.spec.mjs` couvre le calage initial et à la réouverture,
le chargement automatique en haut avec conservation de la position, l’actualisation en bas,
la flèche de retour aux derniers messages, les requêtes bornées, les erreurs et les changements
de discussion pendant un chargement, sur desktop et mobile.
La projection documentaire (`app/conversation/tests/test_service.py`) retire les documents
supprimés avant le décompte et la pagination. `chat-document-workspace.spec.mjs` couvre aussi
une suppression reçue avant l’arrivée d’une liste HTTP ; `document-deletion.spec.mjs` vérifie
l’indication historique « Document supprimé » en français et en anglais, sans accès au contenu.
Les formulaires activent `allow-create` : nouvelle conversation, paramètres de conversation,
message avec `@topic`, réaffectation depuis un badge, éditeur d’affectation des tâches et
conversations texte/voix, et cible de fusion. Le bouton `+` exige `TOPIC_EDIT` et
`AGENT_MANAGE_ALL`, conformément à l’API de création des sujets globaux. Un champ `readonly`
ou désactivé ne permet pas la création. Les filtres de tâches et d’historiques texte/voix
conservent `allow-create=false` tout en restant sélectionnables.

Le filtre Mémoire est distinct : ses valeurs sont des identifiants de fiches `MemoryItem`
projetées depuis les sujets et autorisées pour l’agent sélectionné. Il conserve son catalogue
Mémoire et ne propose aucune création ; lui substituer des identifiants de sujets casserait
le contrat du filtre. Les sujets du laboratoire sont des données de jeux d’évaluation.

Garanties : le sujet créé devient la sélection du formulaire sans perdre son brouillon ;
annulation, erreur, révocation des droits ou changement de contexte ne remplacent pas la
sélection par une réponse obsolète. La fusion exclut le sujet source et utilise la recherche
paginée commune. Preuves : `topics.spec.mjs`, `chat.spec.mjs`, `select-lifecycle.spec.mjs`
et `filter-loading.spec.mjs` dans `front/browser-tests/`.

<a id="shared"></a>

## Infrastructure et interface commune

Pour les couleurs des barres système Android, les assertions DOM/CSS de
`front/browser-tests/presentation.spec.mjs` vérifient le thème du canevas web et l’indication
`theme-color`, y compris après changement de préférence, réouverture, `pageshow` et retour au
premier plan. Une indication absente est recréée. Le manifeste fournit un repli natif sombre
avec `theme_color` et `background_color` ; ce repli reste sombre en thème clair.
La compilation vérifie que ces deux champs sont explicitement présents et non vides dans le
manifeste généré ; `front/scripts/report-build.test.mjs` couvre leur suppression ou leur vidage.
Un viewport mobile émulé ne valide pas leur rendu natif. Vérifier la PWA installée sur Android
avec navigation à trois boutons, au lancement et après retour au premier plan, dans les thèmes
clair et sombre du système, y compris avec un thème Galaris opposé ; contrôler aussi une
installation existante après actualisation du WebAPK.

| Domaine | Garantie | Preuves |
|---|---|---|
| `core.user` | Connexion, MFA, renouvellement concurrent, révocation et dernier administrateur | `back/core/user/tests/test_user_flow.py`, `test_refresh_concurrency.py`, `test_admin_invariants.py`, `e2e/specs/session-races.spec.mjs` |
| Inscription publique | Premier compte administrateur unique même en concurrence ; inscriptions suivantes fermées par défaut et réglables sans octroyer de droits ; page fermée, erreurs réseau et réponses tardives | `back/core/user/tests/test_registration_policy.py`, `back/core/params/tests/test_runtime_preferences.py`, `front/browser-tests/registration.spec.mjs` |
| `core.authorize` | Les droits du router et des ressources refusent réellement les accès ; JSON, query et formulaire ne peuvent remplacer les règles serveur ni les identités du chemin, y compris pour la création de credentials MCP | `back/core/authorize/tests/test_route_security.py`, `test_resource_rules.py`, `test_assertions.py`, `test_guard_policy_parameters.py` |
| `core.params` | Conserver une personnalisation ou adopter explicitement un nouveau défaut ; retrouver tous les réglages après dépliage, préserver les brouillons et les droits dans les préférences sur ordinateur et mobile | `back/core/params/tests/test_services.py`, `test_dbadmin.py`, `front/browser-tests/preferences.spec.mjs`, `params-layout.spec.mjs` |
| `core.dbadmin` | Converger sans perte de données ; reprendre, respecter dépendances et contributions indépendantes ; contrôler les enums avant nettoyage, préserver défauts/propriétaires/droits, annuler le lot et reprendre après interruption ou expiration d'un verrou | `back/core/dbadmin/tests/test_postgresql_transitions.py`, `test_enum_safety.py`, `test_actions.py`, `test_registry.py`, `make tests-upgrade` |
| Civilités initiales | Peupler une base neuve une seule fois ; préserver ensuite renommages, genres, ajouts et suppressions, même de toutes les lignes | `back/app/agent/tests/test_dbadmin.py` |
| Civilités traduites | Traduire les clés initiales côté frontend, les conserver à l’enregistrement sans renommage et préserver les libellés personnalisés | `front/browser-tests/agents.spec.mjs` |
| DB / runtime | Sessions isolées, concurrence, timeout et arrêt sans abandon de ressources | `back/core/tests/test_database_context.py`, `test_runtime_timeouts.py`, `back/tests/test_durable_concurrency.py` |
| i18n / navigation / API | Catalogues cohérents, navigation selon les droits, réponses du bon compte et de la bonne requête | `make typecheck`, `front/core/api.test.mjs`, `front/browser-tests/lab-access.spec.mjs`, `e2e/specs/session-races.spec.mjs` |
| Contenu / aperçu / fichiers | Éditer, relire, imprimer sans altération ni exécution indue ; adapter automatiquement la largeur de page au conteneur, y compris en plein écran et en lecture seule, sans perdre le contenu ni le choix manuel ; libérer les pièces jointes | `back/core/util/tests/test_rich_text.py`, `back/core/preview/tests/test_conversion.py`, `front/browser-tests/rich-text.spec.mjs`, `document-print.spec.mjs`, `document-layout.spec.mjs`, `model3d.spec.mjs` |
| Raccourcis documentaires | Qualification dans Chromium, Firefox et WebKit : titres, alignements, exposants/indices, annuler/rétablir, listes, tableaux et caractères insécables ; distinguer Ctrl+Alt, AltGr et les caractères Option simulés ; préserver sélection, liens, navigation, focus et plein écran ; ouvrir l’aide et imprimer en lecture seule sans modifier le contenu ; faire défiler l’aide sans recouvrir le titre ; préserver les champs enrichis et Source ; enregistrer puis rouvrir le contenu. Les dispositions natives Windows/macOS restent hors du runner Linux | `front/browser-tests/document-shortcuts.spec.mjs`, `e2e/specs/editorial-html.spec.mjs` |
| PWA / livraison | Recharger automatiquement les onglets après un déploiement échoué en conservant la session et la conversation ; qualifier les images, sauvegardes et restaurations | `e2e/specs/pwa.spec.mjs`, `back/tests/test_release_qualification.py`, `make tests-release`, `make tests-restore` |
| Outillage documentaire hors ligne | Générer les cartes FR/EN depuis le checkout courant sans accès aux secrets, aux volumes applicatifs ni au réseau ; refuser lectures interdites, écritures des sources et connexion depuis le code exécuté ; ne publier que les sorties attendues et préserver le checkout en cas d'échec | `bin/test-documentation.sh`, `bin/test-documentation-confinement.sh`, `make tests-documentation` |

## Bridges : tester l’adaptation une fois par protocole

`app/messenger/tests/test_bridge_configuration.py` vérifie sur PostgreSQL, pour les six
messageries, que les tests de réception n'instancient que les transports des connexions
actives du bridge demandé : agents connectés ailleurs ou sans connexion, connexions inactives
et plateformes désactivées ne sont pas testés. L'appel agrégé historique reste couvert.
`core/authorize/tests/test_domain_authorization.py` vérifie la portée HTTP et le droit de
modification requis. `messaging-network.spec.mjs` exerce le choix de plateforme, l'absence
de connexion et les résultats tardifs après changement d'onglet ; le parcours E2E Telegram
confirme qu'un agent connecté au Chat n'est pas testé pour Telegram sans connexion Telegram.

`app/conversation/tests/test_contact_authorization.py` couvre la réception externe sans compte
Galaris dans un round en pause, le détail d'identité, la notification native au manager et la
décision commune de Permissions : accord, refus, doublons, isolation, révocation et changement
de manager. Les contrôles HTTP de privilèges de Conversation sont exercés par
`core/authorize/tests/test_domain_authorization.py` ; les anciennes attentes `TASK_ACCESS/EDIT`
du test de suivi sont remplacées par les droits Conversation déjà en vigueur.

Le contexte interlocuteur est également couvert par les tests Contact et Conversation : après
fusion, l’attribution au modèle suit le libellé et l’UUID du contact conservé, sans nom ni
identifiant distant ; les contacts absents ou d’un autre agent restent anonymes. Les tests
`app/agent/tests/test_history_attribution.py` exercent la même attribution dans les projections
Pydantic AI, OpenAI et Hermès, tout en préservant les rôles des agents et les pièces jointes.

`front/browser-tests/messaging-network.spec.mjs` couvre la création préconfigurée du Service
Telegram et Matrix, les paramètres secrets vides, le homeserver requis et repris pour Matrix,
la reprise après erreur, la réouverture sans doublon,
la conservation d’un outil existant incompatible et les droits du bouton. La création reste
masquée pendant le chargement, après une erreur de lecture ou dès qu’un outil exploite déjà
le bridge concerné sous un code quelconque ; la vérification est renouvelée avant création.
Le scénario Matrix vérifie aussi l’affichage de l’erreur de chiffrement et sa disparition
après un contrôle réussi. `bridge/matrix/tests/test_client.py` exerce le vrai client et le
bridge face à un homeserver synthétique : diagnostic des salons chiffrés, respect de la liste
de salons autorisés, exclusion des salons quittés et invités, absence de téléchargement des
messages et réévaluation sans modifier le curseur de réception. Le contrôle API conserve
le diagnostic du bridge et le parcours E2E vérifie son affichage dans la page assemblée.
Ces tests couvrent également les connexions simultanées par mot de passe : un appareil et
un jeton partagés par compte, des comptes isolés, la réutilisation de l’appareil nommé Galaris après
perte du jeton local et le motif du refus distant sans secret. Le test de démarrage du listener
vérifie son état indisponible et la fermeture du client en cas d’échec d’authentification.
`conversation-control.spec.mjs` vérifie aussi l’identifiant distant hors attente d’autorisation,
pour les messages reçus et les snapshots de rounds. `e2e/specs/contact-authorization.spec.mjs`
exerce la création réelle depuis la configuration, sa persistance et sa réouverture sur mobile,
ainsi que la réception externe et le refus du manager depuis Permissions.

Les suites propres aux bridges vivent dans `back/bridge/<module>/tests/`. Les règles de
messagerie et de processus restent testées dans leurs domaines canoniques : ne pas les copier
pour chaque provider. Les doubles réseau prouvent requêtes, conversions, refus et retries
locaux ; ils ne prouvent pas la réception sur un compte distant réel.

| Module(s) | Contrat d’adaptation | Preuves |
|---|---|---|
| `matrix` | Identités, envoi/réception et voix | `test_client.py`, `test_messenger.py`, `test_voice.py` |
| `nextcloud` | Talk, credentials, messages, appels et signalisation | `test_credentials.py`, `test_messenger.py`, `test_call_listener.py`, `test_signaling.py` |
| `one_bot` | Identifiants numériques, isolation des sockets et des connexions, envois incertains, reconnexion, trames invalides et file bornée ; consentement et réponse sur WebSocket local réel, historique paginé | `test_hub.py`, `test_router_routing.py`, `test_messenger_routing.py`, `test_messenger_search.py` ; parcours commun `app/conversation/tests/test_contact_authorization.py` |
| `telegram` | Réception et réponse avec token seul, restrictions historiques explicites, mention en groupe et reprise de livraison | `test_messenger.py`, `test_delivery_retry.py` |
| `whatsapp` | Webhooks signés, vérification malformée, réception sans liste historique, refus/accord du manager et déduplication, fenêtre de réponse et erreurs de médias bornées | `test_bridge.py`, `test_router.py`, `test_client.py`, `test_messenger_send.py` ; parcours commun `app/conversation/tests/test_contact_authorization.py` |
| `mail` | MIME, identités, connexion autorisée, messages, fichiers et validation privée Chat/journal ; réception avant lecture, contacts propres à l’agent, accord ponctuel/permanent, refus, doublons concurrents et reprise après interruption | `test_assertions.py`, `test_connection_resolution.py`, `test_mime.py`, `test_messenger.py`, `test_file_transport.py`, `test_chat_approvals.py`, `test_inbound.py` ; navigateur `mail-inbound.spec.mjs` ; E2E `mail-approval.spec.mjs`, `mail-inbound.spec.mjs` |
| `calendar` | Dates/récurrences, limites et opérations autorisées | `test_ical.py`, `test_calculation_limits.py`, `test_service.py`, `test_mcp.py` |
| `n8n` | Traduire démarrage, callback et annulation vers Process | `test_n8n_bridge.py` |
| `harness` | Manager, diagnostic et cycle de vie du conteneur | `test_manager.py`, `test_diagnostics.py`, `make tests-harness-manager` |
| `hermes` | Exécution, annulation, historiques, secrets et rattachement de session | `test_executor_cancellation.py`, `test_executor_history.py`, `test_session_binding.py`, `back/tests/test_driver_conformance.py` |
| `claude_agent`, `codex`, `deepseek_harness` | Contrat du provider et adaptation du runtime | leurs `test_harness_provider.py`, `test_stream_trace.py` pour Claude/Codex, `test_runtime_adapter.py` pour DeepSeek |
| `openai` | Ressources, authentification et protocole temps réel | `test_resources.py`, `test_runtime_auth.py`, `test_realtime.py` |
| Autres providers conditionnels | Enregistrement, configuration, découverte et adaptation dans le catalogue partagé | `back/tests/test_provider_catalog.py`, `test_provider_bridges_register_profiles_and_service_facades`, suites `app.llm` et `app.multimedia` |
| `youtube` (support) | Restituer la transcription et ses erreurs | `test_transcript_service.py` |

Les autres providers déclarés sont `openrouter`, `mammouth`, `anthropic`, `deepseek`,
`fireworks`, `groq`, `mistral`, `models_dev`, `together`, `cerebras`, `google`, `xai`, `nvidia`,
`huggingface`, `cohere`, `perplexity`, `elevenlabs`, `sunoapi`, `byteplus`, `azure_speech`,
`ollama`. La suite partagée ne qualifie pas exhaustivement toutes leurs opérations. Ajouter
un cas spécifique lorsqu’une différence de protocole le justifie, pas une copie du workflow
canonique. Leurs modules frontend de configuration suivent les mêmes contrats de formulaire.

<a id="documents"></a>

## Documents et interactions communes

- Les scénarios de raccourcis de `front/browser-tests/document-classification.spec.mjs`
  couvrent le survol, le focus, la création, la confirmation de suppression, les champs de
  saisie, les dialogues et les documents protégés ou occupés.
  `e2e/specs/document-library-shortcuts.spec.mjs` exerce création de sous-dossier et de
  document, renommage enregistré et suppression confirmée dans l’application assemblée.

- `front/browser-tests/document-bulk.spec.mjs` : sélection limitée à la page, filtres de dossier,
  pagination, ajout/retrait de mots-clés et de partages sans écraser les réglages hétérogènes,
  transfert de propriété et suppression avec bilan partiel.
- `e2e/specs/document-bulk.spec.mjs` : parcours Documents assemblé en bureau et mobile,
  récursion des dossiers, conservation des mots-clés et partages réels, non-classés et suppression.

### Préférence personnelle d’ouverture des documents du chat

Le profil enregistre par utilisateur le choix écran splitté ou modale, avec écran splitté
par défaut pour les comptes nouveaux et existants. Le réglage n’est visible que lorsque
la messagerie interne est activée et accessible. Le clic principal sur une PJ document
respecte ce choix sur desktop ; sur mobile, ou sans accès à la coédition, il ouvre une modale.
Les icônes permettent toujours de choisir explicitement une autre ouverture disponible.
Un échec de sauvegarde conserve le choix précédent.

Garanties : `back/core/user/tests/test_user.py`,
`front/browser-tests/preferences.spec.mjs` et `front/browser-tests/chat-document-workspace.spec.mjs`.

Revue de dépendance : `app/chat` consomme uniquement les exports publics `useAuthStore`
et `DocumentOpenMode` de `core/user` pour lire et enregistrer la préférence. Cette dépendance
applicative vers l’infrastructure utilisateur n’ajoute ni import privé ni cycle.

`front/browser-tests/dataset-dialog.spec.mjs` vérifie l’ouverture de l’éditeur Dataset depuis
le Chat, la confirmation de fermeture avec brouillon invalide, la réouverture, la conservation
du filtre de bibliothèque et la conversion des URI/URL Dataset collées en cartes persistantes
ouvrant la modale en lecture et en édition sans copier leur JSON. La bibliothèque ouvre
l'éditeur dans la page sur ordinateur et mobile ; le scénario vérifie le séparateur à la
souris et au clavier, puis le retour à la liste et la réouverture avec le filtre conservé.
Le parcours assemblé `e2e/specs/datasets.spec.mjs` conserve sauvegarde, historique,
restauration, partage et confirmation des brouillons dans l'éditeur intégré.

`dataset-navigation.spec.mjs` monte la route réelle et utilise l'historique du navigateur
sur mobile et bureau : visites, retours à la liste, filtres conservés, resélection sans doublon,
JSON invalide, annulation ou abandon du brouillon et réessai après échec de sauvegarde.
`e2e/specs/dataset-browser-history.spec.mjs` exerce ce parcours dans l'application complète
avec les vraies API, sur Chromium, Firefox et WebKit.

### Classement personnel des documents

Les Documents Données utilisent la bibliothèque Document commune. L'ancienne arborescence
Dataset inutilisée et ses assertions de présentation sont retirées.
`front/browser-tests/document-classification.spec.mjs` protège les dossiers, menus,
sous-dossiers, déplacements, erreurs, icônes et suppression avec retour aux non classés.
`front/browser-tests/dataset-library.spec.mjs` protège spécifiquement le classement personnel
d'un Document Données lisible sans droit d'écriture, les filtres communs et les réponses tardives.
Les tests backend Dataset conservent les garanties des API historiques : isolation, JSON,
droits, tri paginé, refus HTTP et cycles concurrents. Les parcours assemblés conservent
l'édition, la sauvegarde, l'historique et le partage des Documents Données.
Les tests de classement Document et Dataset couvrent aussi les images d’icônes sans plafond
de fichier dédié, les octets et formats reconnus, la conversion TIFF en PNG et le refus des
images invalides. Les parcours de composants couvrent l’import SVG/PNG/JPEG/WebP, le refus
d’enregistrement visible dans la palette, la conservation de l’ancienne icône et le réessai.
`e2e/specs/library-icons.spec.mjs` vérifie l’import et la persistance après rechargement dans
les deux bibliothèques assemblées, sur bureau et mobile, avec un grand SVG et un PNG.

`front/browser-tests/document-navigation.spec.mjs` couvre l’historique précédent/suivant
sur bureau et mobile : ouvertures depuis la bibliothèque ou une route documentaire,
activation au clavier, nouvelle branche après un retour, absence de doublon consécutif,
retrait des visites supprimées et préservation du brouillon et du curseur d’historique
après un refus de sauvegarde, puis sauvegarde et réouverture après reprise.
Les parcours Documents, Chat et modales utilisent aussi le véritable historique du navigateur :
retour/avance natifs alternés avec les flèches documentaires, URL et conversation conservées,
annulation du retour après un échec de sauvegarde et indépendance des modales imbriquées.
Ils retiennent aussi une réponse pendant des retours rapides et vérifient qu’une branche
créée dans une modale conserve la navigation du parent et sauvegarde son brouillon.
`e2e/specs/document-browser-history.spec.mjs` exerce les trois contextes dans le shell complet,
ainsi que les retours/avances après rechargement, sur Chromium, Firefox et WebKit.
Les liens et cartes documentaires naviguent dans le même onglet en lecture, édition et lecture
seule, pour les URI et les URL locales (`galaris-links.spec.mjs`) ; les autres ressources gardent
leur modale et les pièces jointes leur lecteur. `document-flows.spec.mjs` et
`e2e/specs/document-links.spec.mjs` vérifient le retour au document contenant la référence.
Le parcours E2E utilise les flèches avec le shell complet : le menu du compte ne doit pas
intercepter leur activation, un risque absent du montage de composant seul.
`document-dialog-navigation.spec.mjs` couvre l’historique propre à la modale, les liens et
cartes sans changement de route ni fenêtre imbriquée, la nouvelle branche et la réouverture,
la portée d’agent initiale conservée sans la transmettre aux documents privés liés, le clavier,
la sauvegarde refusée ou effectuée pendant un chargement, les droits refusés et les réponses
tardives après fermeture. Les consommateurs existants sont exercés dans
`chat-document-workspace.spec.mjs`, `topic-detail.spec.mjs` et `file-browser.spec.mjs`.

`test_topic_library.py` vérifie le catalogue topic/tag et les branches sur les droits réels,
le remplacement atomique d’un tag, la conservation du contenu et des dossiers, les conflits
et les refus HTTP sans l’un des droits d’édition. `front/browser-tests/document-topics.spec.mjs`
couvre le basculement, les tags communs à plusieurs topics, les non attribués, les erreurs et
le glisser-déposer sur mobile et desktop. `e2e/specs/document-topics.spec.mjs` exerce la
sauvegarde et le rechargement dans le shell complet, avec le document ouvert dans l’éditeur.

`front/browser-tests/document-flows.spec.mjs` retient les réponses annexes et de suppression :
contenu utilisable avant les catalogues, retrait anticipé et restauration de la ligne courante
en cas de refus, propagation d'un titre sauvegardé dans l'arbre et la liste avant relecture,
regroupement des notifications pendant une lecture lente et réutilisation des catalogues.
`test_library_performance.py` compare les lectures SQL avec/sans catalogues, à résultats identiques,
sur 100 puis 1 000 documents et jusqu'à 100 000 révisions ; le compteur inclut `WITH`.
Il couvre aussi le dépliage des dossiers et sous-documents sur 120 puis 960 documents synthétiques,
avec le contexte utilisateur et les périmètres d'agents limité ou global. Les résultats et les
droits restent vérifiés ; un budget d'accès aux pages PostgreSQL détecte les réévaluations
imbriquées des droits, même lorsque les données sont en cache. Les mesures sont écrites dans
`artifacts/memory-tree-benchmark*.json`. Le corpus synthétique est analysé avant ces mesures
pour ne pas dépendre des statistiques laissées par les autres tests ou du passage d'autovacuum.
Sur 600 puis 6 000 documents synthétiques, il borne aussi les lignes transférées par les
catalogues Sujets/Agents au nombre de groupes, les lectures des tranches nommées à celles
de la page autorisée et les relectures lors de vingt classements. Les résultats, les mots-clés
avec des casses différentes, les comptes sans étiquette et une révocation restent vérifiés.
Les mesures médianes et pics mémoire sont conservés sous `artifacts/document-optimization/`.
`test_bulk_moves.py` mesure aussi les modifications d’étiquettes et de propriétaire sur
40 documents avec des corps de 32 octets puis 400 ko. Il protège un coût mémoire des
étiquettes indépendant du corps, une vérification groupée des propriétaires et la conservation
exacte du contenu, de son empreinte et de sa révision. Les mesures SQL et mémoire restent
agrégées sous `artifacts/document-optimization/bulk-*.json`.
`test_topic_library.py` vérifie avec deux transactions PostgreSQL distinctes qu’un classement
attendant un verrou refuse une version modifiée entre-temps, sans écraser les données validées.
`librarySnapshot.test.mjs` protège l’identité des lignes inchangées et l’application des
modifications, de l’ordre et des suppressions lors des mises à jour incrémentales.
Les scénarios de classement vérifient que les filtres
« tous » et « classés » donnent les mêmes branches, avec les mêmes droits et la même pagination ;
le filtre « non classés » continue d'exclure ces documents.

Les contrats de calendrier de `test_temporal.py` sont exercés pour Memory et pour le noyau
partagé : dates partielles, années bissextiles et heures locales ambiguës ou inexistantes.
`tests/test_tts_service.py` vérifie aussi les contrôles de voix Azure, l'échappement du SSML
et le refus d'un résultat audio vide. Les erreurs SMB synthétiques complètent le pair Samba
réel : authentification, délai et statuts serveur gardent leur sens sans divulguer les diagnostics privés.

- `back/app/document/tests/test_goal_folders.py` : suivi présent dans la liste non classée,
  absent de l'arbre et de sa racine, classement manuel préservé après renommage du Goal,
  anciens jobs sans effet. Les garanties de classement automatique sont retirées.
- `back/app/memory/tests/test_document_classification.py` : tags privés, classement en lecture
  seule sans mutation du document, arbre sans cycles, suppression récursive avec confirmation
  conditionnelle et retour des documents parmi les orphelins sans toucher au classement d'autrui,
  filtres avant pagination et retrait effectif des documents dont l'accès est révoqué ; déplacement
  atomique remplaçant les tags de l'utilisateur, ordre personnel persistant des frères mixtes et
  de la liste, rejet des ancrages périmés, palette SVG privée durable et validation des SVG.
  Les dossiers précèdent toujours les documents ; le tri alphabétique dans les deux sens est
  persistant, privé, insensible à la casse et aux accents, sans modifier les documents.
  Les icônes personnelles des documents survivent au classement et ne modifient pas le contenu ;
  la révocation d'accès interdit leur lecture et leur modification.
  Les notifications de classement ne concernent que leur propriétaire et identifient les dossiers
  touchés ; elles ne déclenchent pas l'invalidation globale réservée aux changements d'accès.
  `test_goal_folders.py` vérifie que les anciens jobs ne recréent plus de dossiers.
  `test_document_structure.py` vérifie qu'une description de pièce jointe notifie seulement sa mémoire.
- `front/browser-tests/document-classification.spec.mjs` : déplacement par glisser-déposer,
  retour aux documents non classés par déplacement, création immédiate de dossiers et sous-dossiers suivie du renommage
  direct avec annulation, choix d'émojis
  Unicode, dossiers colorés, polices de pictogrammes et téléversement réutilisable, recherche
  française, filtres compacts, toggle des documents non classés activé par défaut et réinitialisable,
  branches chargées intégralement au dépliage et indépendantes de la recherche de liste,
  réordonnancement des dossiers et documents conservé à la réouverture,
  barre contextuelle au survol et au clavier, création d'un frère juste après le dossier,
  édition explicite remplaçant le double-clic, actions tactiles, tri A→Z/Z→A avec dossiers en premier,
  dépliage/repliage récursif limité à la branche et reprise après erreur de positionnement ou de tri,
  ouverture, repliage et réouverture des dossiers vides sans nouvelle requête,
  rafraîchissement limité aux dossiers concernés sans retirer les autres lignes pendant une réponse
  lente, renommage sans recharger les documents et effacement immédiat lors d'une révocation d'accès,
  réconciliation après reconnexion sans démonter les lignes, maintien du contenu en cas d'erreur
  de rafraîchissement et renouvellement du jeton sans perdre dossiers ouverts ni filtres,
  suppression vide immédiate ou confirmée avec annulation, réponses tardives et reprise après erreur.
  Les déplacements documentaires confirmés s'affichent sans attendre les lectures de
  rafraîchissement ; un second déplacement reste possible, une ancienne réponse ne rétablit
  pas le premier classement, et un refus conserve la position puis permet un réessai.
  Le choix d'icône se propage entre arbre et liste, persiste à la réouverture et ignore les réponses
  périmées après sauvegarde ou changement de session ; l'icône par défaut et les erreurs restent utilisables.
  Dans la liste et l'arbre, l'icône d'un document ouvre le document sans sélecteur d'icône ; le choix reste disponible dans l'éditeur et l'icône d'un dossier reste modifiable.
- `front/core/util/treePages.test.mjs` vérifie la couverture contiguë des tranches et la
  limite de 100 branches par niveau, jusqu’à un million d’entrées.
  `front/browser-tests/tree-pages.spec.mjs` exerce le maintien de la sélection dans les
  sélecteurs, la sélection directe des fichiers Skills, le filtrage des dossiers Mail sans
  perdre les choix précédents et l’ouverture des sous-documents par tranches.
  Les scénarios de tranches de `document-topics.spec.mjs`
  et `document-classification.spec.mjs` vérifient les offsets demandés, les reprises et
  l’absence de chargement de la collection complète.
- `front/browser-tests/document-batch-moves.spec.mjs` vérifie qu’une sélection de 210
  documents est soumise en une requête et continue après la fermeture de la vue dans les
  trois arbres. `back/app/document/tests/test_bulk_moves.py` couvre le lot complet, l’ordre,
  les droits, les conflits atomiques et les cycles, avec une mesure SQL avant/après.
  `e2e/specs/document-topics.spec.mjs` vérifie aussi le transfert groupé et la navigation
  avec le backend réel.
- `front/browser-tests/document-topics.spec.mjs` : conservation des lignes montées et des
  branches chargées après ajout/retrait d’étiquette et changement d’onglet ; aucune relecture
  des branches étrangères à la modification ; sélection multiple, déplacement par sujet ou
  propriétaire, fusion/suppression d’étiquettes avec conflit puis réessai et menus des sujets.
  `back/app/document/tests/test_topic_library.py` vérifie les lectures ciblées avec droits
  actuels et les lots d’étiquettes sans modification partielle après refus ou conflit.
- `e2e/specs/document-folder-create.spec.mjs` : création depuis un sous-dossier, classement
  personnel persisté, création de sous-documents et dépliage après rechargement de la bibliothèque assemblée.
  `test_document_classification.py` couvre aussi l'isolation personnelle, la lecture seule,
  les cycles, les ancres périmées, les déplacements de branches et les parents supprimés ou illisibles ;
  `document-classification.spec.mjs` vérifie le dépliage récursif, les erreurs/reprises,
  les déplacements et le changement de session sur ordinateur et mobile.
- `front/browser-tests/memory.spec.mjs` et `document-sharing.spec.mjs` : pagination à la demande,
  ouverture mobile, création et sauvegarde avec l'identité humaine.
  Le détail Mémoire est relu après invalidation : son brouillon autorisé revient après le contrôle,
  une révocation ferme la fiche, et une ancienne recherche ne rétablit pas les données.
  `front/app/memory/revisionPagination.test.mjs` couvre aussi l'invalidation pendant une ouverture,
  la reconnexion, les échecs périmés et les réponses d'un ancien agent.
- `e2e/specs/document-refresh.spec.mjs` : modification distante via l'API et les vrais événements
  websocket, requêtes limitées au dossier concerné et à la page visible, lignes conservées dans l'arbre et la liste.
- `e2e/specs/resource-sharing.spec.mjs` : partage Documents/Processus entre deux sessions,
  destinataire sans privilège administrateur, lecture puis écriture sans droit de repartager,
  rechargement mobile, réouverture et révocation. `app/share/tests/test_concurrency.py`
  vérifie les conflits entre connexions PostgreSQL et l'indépendance des ressources ;
  `test_upgrade.py` migre un ancien schéma peuplé, interrompt le transfert et vérifie sa reprise.
- `front/browser-tests/document-deletion.spec.mjs` : suppression confirmée retirée immédiatement
  de la bibliothèque desktop/mobile, même pendant une lecture lente ; les réponses capturées
  avant suppression ne réintroduisent pas le document et les notifications se regroupent en
  un seul rafraîchissement de la liste après suppression.

### Défilement des modales

`teams.spec.mjs` couvre aussi l’ajout de plusieurs humains et agents à l’équipe courante
depuis la page Agents, sur ordinateur et mobile : annulation sans écriture, reprise après
échec partiel sans rejouer les ajouts réussis, autres appartenances conservées et bouton
réservé aux droits de gestion des membres. La fiche commune s’ouvre sans modifier l’équipe.

Le contenu long défile sans déplacer le titre ni masquer sa fermeture, sur ordinateur et
mobile. Les actions de pied restent accessibles et les formulaires conservent leurs
brouillons, leur validation et leur sauvegarde après défilement. Garanties :
`front/browser-tests/dialogs.spec.mjs`, `teams.spec.mjs`, `lab-comparison.spec.mjs` et
`lab-insights.spec.mjs`. Les parcours `skills.spec.mjs`, `galaris-links.spec.mjs` et
`chat-document-workspace.spec.mjs` couvrent les panneaux, éditeurs et dialogues imbriqués.

Dans le chat, supprimer un document depuis l’éditeur ou en temps réel retire sa ligne et
ferme son panneau desktop ou sa modale, tout en conservant le brouillon du message.
Un refus laisse le document disponible ; une notification répétée ou une réponse de liste
tardive ne le réintroduit pas. Garantie : `chat-document-workspace.spec.mjs`.

### Barre d’édition mobile

Les modales et leur arrière-plan couvrent la barre d’outils du document ouvert en écran
partagé, y compris après défilement lorsque la barre devient flottante. La fermeture et la
réouverture préservent le document ; la mise en forme reste utilisable dans la modale.
Garantie : `front/browser-tests/chat-document-workspace.spec.mjs`.

Après défilement, la barre d’outils conserve toute la largeur de l’éditeur pendant le
redimensionnement du panneau, sans nouveau défilement ni perte de contenu. Elle reste
bornée par le document, y compris après perte du focus. Garanties :
`front/browser-tests/editor-toolbar.spec.mjs` et `chat-document-workspace.spec.mjs`.

Sous 1024 px, l’éditeur partagé aligne les icônes à leur largeur naturelle, avec retour à la
ligne selon la place disponible, sans groupes visuels ni défilement. L’ordre suit les fonctions :
édition, mise en forme, voix, liens, fichiers et partage, selon les capacités du champ. Toutes
les actions sont directement accessibles sans menu de débordement. Le changement de largeur
conserve le contenu et la dictée en cours.

Le partage prépare le contenu actuel en PDF puis ouvre le partage natif sur une action
explicite. L’URL Galaris accompagne le partage lorsqu’elle est acceptée, sans être ajoutée au
PDF. En l’absence de partage de fichiers, le dialogue propose l’enregistrement du PDF.
L’annulation et le changement de document empêchent de proposer un PDF devenu obsolète.

Garanties : `mobile-editor-toolbar.spec.mjs`, `document-voice.spec.mjs`,
`rich-text.spec.mjs` et `document-print.spec.mjs` dans `front/browser-tests/`.

Pour le profil `document` uniquement, la sous-barre centrée suit la sélection d'un
tableau, d'une image, d'un lien, d'une équation ou de code sur mobile et bureau. Elle
disparaît sans espace réservé lorsqu'il n'y a pas d'actions. Les commandes tactiles conservent
la sélection ; le clic droit, `Maj+F10` et l'appui long restent natifs, y compris en lecture seule.
Les champs `rich-text` gardent leurs menus. La sous-barre défile horizontalement
pour garder une hauteur stable lors des changements de contexte. Couverture : `mobile-editor-toolbar.spec.mjs`
et `editor-toolbar.spec.mjs`.

`document-flows.spec.mjs` vérifie les suppressions répétées pendant une réponse de sauvegarde
retardée, leur sauvegarde finale et la réouverture. Ce scénario détecte aussi l'erreur des
événements clavier synthétiques de ProseMirror, qui ne proposent pas `getModifierState`.
Les anciens parcours de mise en forme utilisaient des événements clavier natifs et ne
couvraient pas ce traitement d'effacement. Les simulations de composition et d'entrée
virtuelle dans `mobile-editor-toolbar.spec.mjs` complètent cette garantie sans qualifier
un clavier de téléphone réel.

<a id="files"></a>

## Catalogue privé de fichiers et maintenance

L'indexation se pilote dans **Préférences → Fichiers** (`/params/files`), avec ses droits
propres. Le sélecteur d'agent et les commandes restent dans le module File Sharing.
Dream conserve **Suivi** et **Historique**, sans charger le catalogue de fichiers.
Le parcours assemblé `e2e/specs/file-indexing.spec.mjs` vérifie l'ouverture depuis les
préférences, la réouverture et les erreurs/réessais sur ordinateur et mobile.
`front/browser-tests/domain-access.spec.mjs` protège l'accès délégué sans droit Fichiers,
Dream ou Paramètres, et la disparition des commandes après révocation.

`back/app/memory/tests/test_memory_urls.py` vérifie l'unique table de rattachement
des URL, le SHA-256 des octets texte et binaires sur le nœud, la colonne nullable
d'URL principale, sa stabilité et les déplacements/suppressions. La transition
PostgreSQL couvre rollback, rejeu et retrait de l'ancienne colonne du catalogue.
La disparition de la dernière ressource efface l'item mémoire, ses contenus et son
index vectoriel ; les autres URI, les pannes temporaires et les rollbacks préservent
la mémoire. `app/dataset/tests/test_datasets.py` couvre aussi l'effacement des projections
migrées sans perte de l'historique Dataset, et son annulation transactionnelle.

`back/app/memory/tests/test_file_catalogue.py` vérifie les observations, la séparation des
agents et bindings, les champs personnels éditables, les tombes et réponses tardives,
la réparation durable sans rejouer les effets, la reprise de pages de plus de 500 entrées,
les budgets/annulations, l'enrichissement versionné, les modifications externes et le RBAC.
Elle vérifie les fiches initialement vides et le nettoyage idempotent des anciennes descriptions
JSON techniques, avec conservation des notes, contenus personnels et révisions historiques.
Elle vérifie aussi l'identité SHA-256 par agent, le regroupement entre stockage et Messenger,
les notes et titres personnels, le résumé partagé historisé, les changements de copie,
le déplacement avec rattachement au nouveau répertoire et le refus d'un aperçu après
révocation ou modification des octets. `memory.spec.mjs` exerce miniatures et plein écran
depuis le détail du graphe, réouverture après un événement de plein écran tardif,
erreurs/reprises et réponses tardives lors d'un changement d'agent.
`e2e/specs/file-indexing.spec.mjs` vérifie avec les API réelles les miniatures, aperçus,
téléchargements originaux et réouvertures sur desktop et mobile, avec un provider synthétique.
La préparation attend la fin des projections documentaires de sa propre fixture avant
d'ouvrir l'interface : leurs invalidations de droits restent actives et les aperçus ne
sont pas préchargés pour masquer une fermeture tardive.
Elle exerce aussi le scheduler Dream réel : un répertoire par tour inactif, reçus et jauges,
absence d'appel LLM, checkpoint atomique et rejouable, reprise après conflit de révision,
reparcours hebdomadaire sans doublon, ajouts/retraits et minuit local avec changement d'heure.
`back/app/memory/tests/test_file_catalogue_scale.py` qualifie des catalogues synthétiques de
1 000, 10 000 et 100 000 entrées et compare les écritures avec/sans observation. Les résultats
sont des mesures locales avec provider synthétique, sans promesse de latence distante.
`front/browser-tests/file-indexing.spec.mjs` couvre le suivi, le lancement et l'annulation,
l'erreur/retry et le rejet de réponses tardives après changement d'agent sur desktop/mobile.
`front/browser-tests/memory.spec.mjs` compare les couleurs réellement rendues des fichiers et
répertoires à leur légende, après filtrage et changement de thème, sur desktop et mobile.
`front/browser-tests/thumbnail-fit.spec.mjs` compare les proportions des images décodées
aux rectangles des aperçus réellement affichés en 3D, sur desktop et mobile : paysage,
portrait, carré, panorama et document, au premier affichage, après dézoom/zoom et filtrage.
Il vérifie aussi les octets originaux et la limite des dimensions natives en pixels.
Les assertions des transformations ECharts sont retirées avec le moteur 2D ; ces parcours
3D conservent les garanties de proportions et de réutilisation du cache.
Le recadrage global conserve les branches déjà chargées sans nouvelle expansion ; son
nombre exact d'éléments masqués dépend de la caméra et ne constitue pas une garantie.
Le chargement différé initial, les populations cachées et leur légende restent couverts
par les scénarios 3D dédiés.
Un répertoire synthétique de 84 images vérifie aussi les miniatures simultanées et leur
réutilisation avec une estimation de mémoire navigateur réduite, sur desktop annonçant 2 ou
16 cœurs. Les miniatures chargées restent en cache après un déplacement complet hors champ,
sans être dessinées, puis reviennent sans nouvelle lecture. Les petits graphes précédents
ne détectaient pas le plafond erroné de 64 miniatures. Les rectangles des aperçus ne se
chevauchent pas en vue proche ; un zoom supplémentaire atteint leurs dimensions natives
en pixels et ne les dépasse pas.
`memory.spec.mjs` vérifie également l'ouverture et le zoom de graphes synthétiques de 500, 3 000 et 10 001 nœuds,
sans perte de nœuds lors de la pagination, puis leur dépliage complet sans nouvelle requête.
Les titres restent filtrés pour éviter les superpositions au zoom maximal ; les
racines anciennes restent identifiables par leur URI ou leur titre personnalisé dans les deux thèmes.
L'ancienne assertion imposant tous les titres au zoom maximal est retirée : elle protégeait
la superposition qui rendait les cartes denses illisibles. Les dimensions réellement dessinées
vérifient les deux tailles fixes, éloignée/proche, et l'absence d'agrandissement au-delà du seuil proche.
Un cas de 2 760 souvenirs liés à douze sujets et à un contact vérifie le regroupement,
la conservation des deux connexions, l'ouverture locale, l'accès à un enfant, la réorganisation
après masquage d'une nature et la restauration du cadrage initial,
sur desktop/mobile. Les anciens cas de branches exclusives ne reproduisaient pas ce voisinage partagé.
Le dézoom minimal garde tous les points dans la fenêtre et centre leur étendue ; les symboles
conservent leur taille proche jusqu'au zoom d'un million de fois le cadrage initial.
`graphBranches.test.mjs` reproduit l'absence de regroupement avant correction et protège les
voisins hors page, suggestions, types/directions des relations et natures distinctes.
Le cas de volume inclut 5 000 nœuds non repliables et 10 000 liens, au-delà des anciens plafonds.
Le test unitaire de proximité des communautés est aussi exercé sur 4 800 items : il détecte
un placement initial indépendant des relations que la stabilisation bornée ne peut pas corriger.
Une topologie mixte de
sujets, contacts transversaux, documents/items partagés et isolés vérifie le mouvement réel
des positions, la convergence naturelle, la proximité des communautés, les positions conservées
au zoom et au dépliage, le cadrage conservé et les niveaux de détail
au dézoom, avec maintien des liens entre nœuds affichés ; les captures desktop/mobile sont inspectées.
Les branches exclusives sont exercées sur desktop/mobile : compteur, zoom avec hystérésis,
commande clavier via les boutons de zoom, ouverture d'un enfant, cadrage au dépliage et positions conservées à la fermeture
du détail. Le clic ouvre directement la modale sur desktop et mobile ; les métadonnées
(nature, visibilité, dernière activité, nombre d'accès), le contenu, les voisins dossiers et
conversations, la fermeture par arrière-plan ou Échap et la réouverture sont exercés.
Les anciennes assertions sur le popover et son bouton Voir sont remplacées par ce parcours.
Les parcours du contrôle de dépliage global retiré sont remplacés par le zoom ; le repli
manuel d'une branche avec un enfant sélectionné ne fait plus partie de l'interface.
Le rendu réel vérifie le fondu intermédiaire des nouveaux symboles au zoom, puis leur
visibilité complète, ainsi que l'apparition immédiate avec réduction des animations.
La stabilité des coordonnées est vérifiée dans le mode de grande fenêtre de 3 000 items.
Les erreurs/reprises et une réponse retardée après changement d'agent sont couvertes.
Le scénario de réponse tardive attend la fin du serveur simulé et vérifie l'annulation de
la requête ; il n'attend plus un événement de réponse réseau après une annulation effective.
Les parcours desktop/mobile restaurent les coordonnées et natures masquées après
réouverture, ajoutent des nœuds visibles et masqués sans déplacer les anciens, puis
reprennent une sauvegarde échouée. `graphState.test.mjs` vérifie les lots incrémentaux,
les modifications pendant une requête, les conflits de révision, la reconstruction d'un
format incompatible et la reprise automatique après échec de restauration. Les parcours
3D vérifient aussi le réessai sans déplacement de caméra. Les tests DB
`test_graph_state.py` vérifient l'isolation entre utilisateurs/contextes, les droits,
les révocations et la conservation des coordonnées lors d'une sauvegarde partielle,
ainsi que la reconstruction des états/coordonnées invalides dans la seule vue privée concernée.
L'ancienne assertion imposant le mode interne `force` après repli est remplacée par
la conservation effective des coordonnées : une vue enregistrée utilise un placement explicite.
`front/app/memory/graphBranches.test.mjs` couvre les règles d'exclusivité, doublons, cycles,
isolés, positions survivantes et placement selon les liens ; ce dernier scénario échoue avec
la grille qui ignorait les relations.
`front/app/memory/graphVisibility.test.mjs` couvre la conservation et le partage du poids des
éléments masqués, les parents et représentants successifs, les doublons, cycles, suggestions,
enfants non chargés et le plafond de quatre fois le diamètre. Les parcours `memory.spec.mjs`
vérifient le masquage/réaffichage en 3D sur mobile et desktop ; `memory-3d.spec.mjs` vérifie
les compteurs d'enfants différés et d'items hors cadrage, la taille réelle des pixels de dossiers
avec 84 enfants non chargés et le maintien de tous leurs textes malgré le budget ordinaire et les chevauchements.
Les scénarios ECharts de simulation, de caméra et de repli 2D sont retirés avec ce moteur.
La navigation, le contenu, la pagination, les filtres et la réouverture restent couverts par
les scénarios 3D et HTTP réel cités ici ; le parcours de modales reste dans `memory.spec.mjs`. `graph3dCamera.test.mjs` protège le
cadrage des représentants agrandis sur un petit écran. Le test DB de pagination vérifie le voisin supplémentaire
hors page, confirmé ou suggéré, et les liens inaccessibles. `e2e/specs/memory-graph.spec.mjs`
exerce repli/dépliage, clavier, zoom, ouverture du contenu et retour au graphe dans l'application
assemblée, avec API réelle et base synthétique isolée ; les positions, natures masquées
et cadrage survivent aussi à une navigation complète. Les tests WebDAV vérifient que les lectures de
métadonnées suivent le nombre de dossiers pour 300 et 3 000 fichiers, avec repli individuel
et nouveaux contrôles après révocation. Le scénario fournisseur vérifie aussi la résolution
groupée des fichiers d'un Service combinant File Share et Messenger.
`e2e/specs/file-indexing.spec.mjs` exerce l'application assemblée et son API réelle.
Le navigateur **Connaissances → Fichiers** est couvert par
`bridge/mail/tests/test_browser.py` pour le parcours HTTP IMAP : hiérarchie, continuation,
500 messages par page acceptés, texte paginé, MIME original et pièces jointes, droits Mail,
périmètre agent, connexion désactivée, panne et UIDVALIDITY périmé. Seule la session IMAP
est remplacée ; le parseur MIME, l’API et la base sont réels. La consultation ne crée ni
réception ni autorisation agentique. `front/browser-tests/file-browser-mail.spec.mjs` exerce
le lecteur au clavier, la reprise sans perte après erreur, les pièces jointes, la fermeture,
la réouverture et les réponses tardives sur ordinateur/mobile, avec contenu inerte.
Le test de racine dans `bridge/mail/tests/test_file_transport.py` reproduit l’échec avant correction.
Le parcours général reste couvert par
`front/browser-tests/file-browser.spec.mjs` : navigation, chargement automatique des pages
de fichiers avec affichage des dossiers, puis des fichiers, puis des miniatures,
reprise après erreur sans perte des entrées, aperçu au clavier et changement d’agent
pendant une réponse tardive, menus de mutation, confirmations, refus d’accès et
renommage du répertoire ouvert.
`front/browser-tests/file-browser-skills.spec.mjs` couvre les catégories virtuelles, les skills
sans catégorie et personnels, les noms des propriétaires et l'ouverture des modales sur mobile
et bureau. `app/file_share/tests/test_skill_categories.py` protège pagination, recherche limitée
à la catégorie, droits vivants et conservation des URI après reclassement ou suppression.
Le parcours Goals vérifie l’ouverture directe des objectifs en modale, l’absence de cycles
dans Fichiers, le retour historique et les anciens liens de répertoires sur mobile et bureau.
Le contrat d’affichage des cycles numérotés dans Fichiers est retiré ; leurs URI et droits
restent couverts par les tests du fournisseur et du domaine Goal.
`app/goal/tests/test_resource_facade.py` couvre aussi les objectifs sans cycle, les titres
identiques, le renommage, les numéros supérieurs à `9999`, la recherche par numéro et les refus
de portée. `front/app/file_share/presentation.test.mjs` protège l’ordre fourni par la projection
sans changer le tri alphabétique habituel des autres fichiers.
Le même scénario utilise l’historique réel du navigateur sur mobile et bureau pour
restaurer agent et répertoire, sans doubler une sélection courante, après erreur ou
réponse tardive, et depuis une URL copiée. `internal-file-picker.spec.mjs` conserve
la sélection entre dossiers et recherches sans modifier la navigation de la page hôte.
Les scénarios d’historique montent la vraie route, afin d’exercer ses gardes : un
brouillon Dataset reste intact après l’annulation du retour, puis se ferme seulement
après confirmation d’abandon.
`app/file_share/tests/test_browser_mutations.py` protège les contrôles HTTP de portée,
les noms invalides, les collisions sans écrasement et la confirmation récursive explicite.
Les scénarios Nextcloud, Samba et SFTP vérifient les opérations sur répertoires,
la conservation du contenu et les racines protégées ; Samba et SFTP utilisent de vrais serveurs isolés.
`app/file_share/tests/test_managed_http.py` vérifie ses
routes HTTP assemblées, les refus de portée et de ressource, le contenu autorisé et
la continuation des fichiers indépendants. `app/memory/tests/test_managed_files.py`
vérifie que la liste et la recherche `file://` incluent les pièces jointes Document et
Chat autorisées, réappliquent les droits après révocation et continuent sans doublon
ni fuite à travers des pages de fichiers refusés. `app/console/tests/test_file_listing.py`
vérifie plusieurs pages SFTP non ordonnées, sans doublon ni omission, les curseurs
liés au répertoire et l’exclusion des symlinks et chemins extérieurs au home.
`e2e/specs/file-browser.spec.mjs` vérifie la page assemblée sur mobile et bureau
avec les vraies API : sélection d’agent, fichiers internes et pièces jointes depuis
`file://`, réouverture des aperçus
et modale documentaire sous le bon périmètre.

`app/document/tests/test_folder_resources.py` vérifie la navigation Document niveau par niveau :
répertoires à la racine, fichiers non classés, classements multiples à URI stable, pagination
d’une entrée, déplacement, visibilité déduite des documents et classements de plusieurs utilisateurs
sans divulgation des autres fichiers. `front/browser-tests/file-browser.spec.mjs`
vérifie le fil d’Ariane nommé depuis un lien direct, le retour et l’ouverture au clavier sur
mobile et bureau. La découverte exhaustive `document://folders/`, la recherche de branche et
la lecture JSON hiérarchique conservent leurs garanties existantes.

<a id="scope"></a>

## Portée et commandes durables

`app/conversation/tests/test_task_objective.py` et `test_service.py` couvrent aussi la
résolution d'un document de suivi pour une demande de continuation : provenance des extraits,
accord limité à l'écriture, admission durable et héritage sans élargissement par les enfants.

`app/agent/tests/test_execution_scope.py` et `app/task/tests/test_execution_scope.py`
vérifient héritage sans élargissement, amendement via le port, version inconnue, couverture
du plan et provenance des cibles. Le wrapper réel conserve un refus avant tout effet,
y compris après un amendement pendant l'autorisation. La décision survit au rollback
de l'outil et ne rend pas le checkpoint périmé ; l'activité la restitue après relecture.
`tests/test_inference_lifecycle.py` couvre préparation sans appel, départ concurrent,
reçu idempotent et révision périmée, échéance globale en préparation/exécution/pause et
journal partiel. `app/task/tests/test_replacement.py` fige les descendants et préserve
les autres travaux ; `app/process/tests/test_lifecycle_workflows.py` couvre arrêt demandé,
confirmation tardive et terminal incertain sans réécriture ni rejeu. PostgreSQL et les
façades sont réels, les fournisseurs et moteurs distants synthétiques.

Les mêmes tests de portée mesurent les deux préflights d'un appel de modification avec
1 et 30 tâches productrices : le nombre de lectures doit rester borné, sans requête par
ressource. `app/task/tests/test_activity_snapshot.py` vérifie qu'une longue demande ne
gonfle pas le résumé de portée renvoyé à chaque actualisation ; le contrat durable reste
complet. Les mesures locales sous `artifacts/` sont distinctes d'une qualification de
charge réelle ou de la latence des fournisseurs.

Le test de bornes du graphe admet les pages d'expansion de 500 nœuds et refuse 501,
en remplacement de l'ancienne limite de 100. Le scénario Lab d'inférence structurée
vérifie le contrat Dispatcher v5, ses valeurs d'organisation par défaut, ses retries
et ses coûts ; `test_dispatcher_planning.py` conserve la résolution des inférences v4
figées, sans leur ajouter les champs d'organisation.

## Règle de maintenance

Une garantie a une preuve principale et, si nécessaire, une preuve d’assemblage E2E.
Une nouvelle fonction interne n’exige pas automatiquement un nouveau test. Une nouvelle
branche métier, un refus, une perte de donnée possible ou un effet rejouable exige une preuve.
Un changement volontaire indique l’avant/après ; une suppression de test indique ce qui est
repris et ce qui ne constitue plus une exigence. Mesurer les régressions échappées, l’instabilité,
la durée et les mutations pertinentes, pas un objectif de nombre de tests.

## Rafraîchissement Chat et corrections ciblées

`front/core/websocket.test.mjs` exerce une rafale de 32 souscriptions, le retrait d'un
consommateur partagé, la reconnexion avec les intérêts courants et l'abandon des mises à
jour en attente après déconnexion. Le regroupement évite de multiplier les paquets du
transport polling pendant le montage ; les handlers locaux restent immédiatement actifs.

`front/app/chat/storeCatchUp.test.mjs` et `front/browser-tests/chat-recovery.spec.mjs`
vérifient le regroupement des signaux, la conservation d'une invalidation reçue pendant
une lecture, la reprise après erreur et les changements de conversation. Les messages,
les réponses en cours et le brouillon restent utilisables pendant le rafraîchissement.

`app/memory/tests/test_document_thumbnails.py` exerce les deux chemins de rendu PDF
avec la vraie bibliothèque dans un sous-processus concurrent. Un crash natif échoue
sans arrêter le worker pytest. `app/messenger/tests/test_link_preview.py` conserve
normalisation et déduplication pour les documents et fichiers gérés. Le scénario de
`app/connection/tests/test_encryption.py` protège les valeurs chiffrées, historiques,
vides ou indéchiffrables des dictionnaires de connexion.

### Références documentaires aux objets métier

`front/browser-tests/business-references.spec.mjs` exerce les URI et URL des tâches,
objectifs, sujets, discussions, rounds texte, appels et tours vocaux : collage titré,
cartes compactes réversibles, conservation du contenu, ouverture et réouverture en modale,
copie, fermeture par le fond, recherche avec reprise et réponses obsolètes. La page Activité
conserve aussi le détail Tâche pendant la normalisation de l'URL ; le retrait de son
identifiant, Échap, le fond et la révocation du droit ferment ce détail. Le contrôle
attend la fin des transitions Quasar pour détecter une fermeture différée.
Le lecteur exerce aussi le menu contextuel et le clavier. Les cartes de tâches et d'échanges ne
contiennent aucun corps d'exécution. Le parcours assemblé est dans
`e2e/specs/business-references.spec.mjs` : copie depuis Activité, collage, sauvegarde,
rechargement et fiches tâche/Topic. La validation des identités et la normalisation sont
couvertes par `back/core/util/tests/test_rich_text.py`. Le test des restrictions du menu
Tâche conserve les interdictions de mutation terminale sans figer le nombre d'actions
non destructives.

### Auto-apprentissage et packages personnels

`app/goal/tests/test_weekly_retrospective.py` couvre l’attribution hebdomadaire par défaut, le
renommage des objectifs existants, la cadence modifiable, la période de preuves, l’admission,
les outils MCP, l’écriture idempotente et le verdict. `goals.spec.mjs` exerce l’édition de la
cadence et la pause indépendante des deux onglets.

`app/skill/tests/test_learning.py` suit l’apprentissage jusqu'au catalogue personnel, au
fichier canonique, aux capacités du harnais et à la projection. Il couvre isolation du propriétaire,
seuils, affaiblissement, confirmations de tâches distinctes, rejeu, édition humaine concurrente,
désactivation conservée et échec de commit sans fichier ni preuve orpheline.
`test_learning_upgrade.py` vérifie le transfert des preuves et des suspensions, les collisions de
noms, la reprise après échec de stockage et la contraction DbAdmin avec le véritable Atlas.
Les anciennes assertions sur une troisième collection injectée et sur le Markdown des listes
`learned` sont retirées : ces garanties passent par les packages personnels, leurs tests de lecture
API et `front/browser-tests/skills.spec.mjs` (preuves et édition du même package sur mobile/bureau).

`chat-drafts.spec.mjs` protège le brouillon Chat : rechargement et navigation avec texte
et PJ, reprise hors ligne, récupération serveur, réponses tardives et saisie pendant
l'envoi. Les erreurs 409/503 et les requêtes d'autosauvegarde suspendues ne doivent ni
émettre d'erreur utilisateur ni empêcher l'envoi des octets locaux. Le local non vide
reste prioritaire et deux sessions de connexion du même compte sont isolées.
`app/chat/tests/test_attachment_http.py` vérifie sur HTTP et PostgreSQL réels l'isolation
par session validée, la reprise unique du brouillon historique, les PJ préchargées mélangées
aux fichiers locaux, les refus inter-sessions, les réessais idempotents et les effacements
périmés. La contrainte d'attendre tous les téléversements de brouillon avant Post est retirée :
la publication possède ses propres fichiers ; ses octets restent vérifiés.

### Client desktop Windows/Linux

`make tests-desktop` construit le client isolé, puis vérifie les origines HTTPS, les liens
externes, la persistance du serveur, les catalogues et les transitions de mise à jour.
Les parcours Electron de `desktop/tests/client.spec.ts` exercent connexion et relance avec
cookies/brouillons, isolation de deux origines, adresse invalide, erreur réseau et réessai,
téléchargement, aperçu isolé, presse-papiers, permission micro avec périphérique simulé et
retour OAuth avec conservation du state du même onglet. Le moteur réel de mise à jour
refuse des octets corrompus avant de réussir au réessai ; les diagnostics locaux couvrent
la cause, la suppression des secrets, la rotation et l’échec d’écriture.
Le parcours MCP desktop découvre une configuration Codex synthétique, vérifie le
partage explicite, appelle un vrai MCP `stdio` et suspend le relais après un changement
de configuration. `app/services/tests/test_desktop_relay.py` couvre l’inscription RBAC,
l’isolation des secrets, le passage des appels entre connexions PostgreSQL et la révocation.
Les changements non enregistrés empêchent de quitter ou de changer de serveur sans
perdre la session en cours ; le redémarrage d’installation passe par cette même fermeture.
Les onglets conservent leurs brouillons, partagent les cookies du serveur, ouvrent les liens
internes et respectent les raccourcis et le refus de fermeture d’une page modifiée.
Un rechargement automatique refusé par un éditeur préserve le brouillon sans ouvrir le
sélecteur de serveur. Le bouton de rechargement cible l’onglet actif.
`page-title.spec.mjs` vérifie les titres de navigation traduits, les en-têtes spécifiques,
leur réinitialisation et la révocation de droits ; Electron vérifie les titres d’onglets en arrière-plan.
La vérification orthographique contrôle les langues fr/en-US et le menu natif avec des
suggestions synthétiques ; l’ajout au dictionnaire passe par la session Electron réelle.
`editor-toolbar.spec.mjs` vérifie que les Documents conservent le menu natif et que
Maj+clic droit y donne accès dans les champs `rich-text`, sans altérer le contenu.
Les fenêtres distantes ne reçoivent ni Node ni l’API desktop. La chaîne de publication
reste couverte par `back/tests/test_release_publication.py`.
Les tests synthétiques ne qualifient pas les périphériques physiques, Web Push ou le passage
entre deux installateurs signés sur un poste réel ; voir le [guide desktop](desktop.md).

### Concurrence et cohérence du frontend

`front/browser-tests/request-lifecycle.spec.mjs` vérifie les filtres Voice pendant une
lecture, le polling Conversation lent sans chevauchement, la fermeture d'une purge en cours
et la préservation d'un formulaire Topic rouvert pendant son ancienne sauvegarde.
Le parcours Skills vérifie que deux ouvertures d'éditeur ne mélangent jamais identité et contenu.
Les tests de stores et de composables couvrent changements de session/rôle, indicateurs
concurrents, sélection des fichiers, invalidation des catalogues, arrêt des timers Task,
reconnexion Goal et contexte MCP Agent. `topicReferences.test.mjs` protège la fraîcheur,
l'invalidation, la coalescence et les lots supérieurs à 500 références.

Les tests du lint protègent centralement les conventions de boutons, les noms accessibles,
la fermeture des modales, la palette statique et l'observation des promesses en TypeScript
et Vue. Ils ne constituent pas une validation visuelle ni une preuve d'accessibilité complète.
