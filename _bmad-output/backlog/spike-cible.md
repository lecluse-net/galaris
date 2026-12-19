---
type: spike
title: "Cible prospective de Galaris"
status: draft
refined: false
documentation: true
---

# Cible prospective de Galaris

- Perspective à long terme. Les chantiers engagés figurent dans [l’index](../initiative-galaris/initiative-galaris.md).

Ce document conserve la direction produit et les dépendances de maturité.
Le code, les tests et les décisions décrivent le fonctionnement actuel. Les ambitions ci-dessous ne sont pas toutes des prérequis à une
première bêta et ne valent pas autorisation d'implémentation.

## Principes

Étendre les propriétaires existants : Agent pour exécution/résolution, Work pour
persistance/reprise, Goal pour autonomie, Messenger pour admission, Memory pour
connaissances, Lab pour mesures, Services/MCP/File Share/Process pour effets.
Nouveau domaine seulement si responsabilité durable distincte démontrée.
Aucun second moteur de Work/conversation, domaine d'évaluation concurrent ou routine générique.

Distinguer intention → décision → identité/délégation → exécution/simulation →
observation → vérification/compensation/escalade.
Acceptation distante sans preuve ne vaut pas effet ; issue inconnue sans rejeu aveugle.
Profil éditable, release immuable et deployment sont distincts, corrélables aux travaux.
Généralisation après comparaison Lab étalonnée, avec provenance et télémétrie expurgée.

## Livraison publique

Le dépôt possède CI, guides d'installation/exploitation et artefacts de release :
[workflows](../../.github/workflows/) et
[exploitation](../../docs/fr/dev/reliability-operations.md).
Organiser leur distribution publique pérenne et qualifier les artefacts exacts.

Vérifier sur les artefacts publiés les droits des jetons, les accès MCP externes,
la reprise des consommateurs Messenger et la résistance aux interruptions.
Préciser les garanties de provenance et de signature par architecture. Documenter
trois parcours reproductibles avec qualité, coût, latence et limites.

Appliquer les critères de publication du [guide du dépôt](../../AGENTS.md). Vérifier que
chaque entrée acceptée survit à une interruption sans double effet ni second résultat terminal.
Démontrer installation, mise à niveau et restauration des artefacts publiés.

## Gouvernance des effets

Le contrôle générique de portée est réalisé dans
[0170](../decisions/0170-execution-scope-and-durable-controls.md), complété pour les
cibles d'écriture contextuelles par [0206](../decisions/0206-contextual-task-write-targets.md).
La qualification élargie et les pannes entre effet et livraison relèvent du
[plan conversationnel](../initiative-galaris/tickets/epic-fiabilisation-conversationnelle/epic-fiabilisation-conversationnelle.md).
L'autorisation ponctuelle réalisée relève de
[0153](../decisions/0153-common-action-authorizations.md).

Extensions de ce socle : résolution des cibles exprimées par libellé au-delà du contrat
d'écriture contextuelle et enrichissement des descripteurs des catalogues externes.
Une cible ambiguë demande une résolution sourcée ; un libellé, un profil ou une découverte
n'accorde aucun droit. Les outils sans descripteur conservent leurs contrôles existants,
sans être présentés comme couverts par une description d'effet exhaustive.

Extension prospective : intercepteur commun aux surfaces à effet, taxonomie versionnée,
`ActionIntent/Decision/Observation`, politiques par portée, identité effective/délégation,
budgets/rate limits atomiques, registre causal, vérification différée et compensations saga.
Modes candidats : OBSERVE, SIMULATE, SUGGEST, APPROVE_EACH, SUPERVISED, AUTONOMOUS ;
approbations expirables et éventuellement multiples.

Chaque adaptateur déclare idempotency key, reçu, lecture après écriture, compensation
ou absence assumée de garantie. Aucun exactly-once universel.
Réception : effet risqué corrélé à politique/identité/stratégie et observation vérifiée,
sinon attente, ambiguïté ou escalade.

## Releases d'agents et promotion

Concevoir `AgentProfileVersion` (mandat/capacités/enveloppes), `AgentRelease`
(snapshot prompts/modèles/driver/skills/outils/politiques/contrats) et
`AgentDeployment` (environnement/bindings/trafic/canari/rollback).

Sceller/signer, diff et inspection sans secrets ; rattacher Work/run/LLMCall/action à
l'empreinte exacte ; travaux engagés inchangés lors d'une activation.
Canari, suspension et rollback ciblent une version, sans réécrire l'historique.

Le [Lab](../initiative-galaris/tickets/epic-lab-evaluation-mecanismes-ia/epic-lab-evaluation-mecanismes-ia.md) porte étalonnage, incertitude, comparabilité,
gardes et exports CI. Relier ensuite les gardes aux releases/deployments,
évaluer permissions/pannes/injections/effets et détecter les dérives par environnement.
Release non qualifiée sans trafic de production ; garde franchie → rollback/suspension
ou décision humaine selon politique. Incidents avec reproduction entièrement synthétique.

## Autonomie événementielle

Les fréquences et cycles parents de Goal existent ; l'inbox métier générique reste à concevoir.
Événements durables, abonnements typés/filtrés/scopés, déduplication/curseur,
réveil déterministe, priorités urgence/échéance/coût, portefeuille borné,
budgets concurrence/coût/fréquence, backpressure/file morte/reprise administrative.
Le [plan événementiel](story-execution-evenements.md) précise les conditions d’extension du pilote Dream. Le [plan Travaux](spike-travaux-et-fusion-des-objectifs.md) traite leur
usage pour satisfaire une attente et la reprise des cycles Goal. Une livraison répétée conserve
un seul passage et les mêmes politiques d’exécution.

## Connaissances gouvernées

Le [plan mémoire](../initiative-galaris/tickets/epic-amelioration-globale-memoire/epic-amelioration-globale-memoire.md) porte rappel/acquisition/organisation.
Extension prospective : confiance/autorité/sensibilité, détection d'empoisonnement et
conflits de sources, consolidation de procédures, évaluation et promotion gouvernée,
cycle brouillon/revue/publication/dépréciation/retrait, rétention par portée.
Projection Markdown canonique éventuelle sans vault transactionnel, adapters documentaires
avec conflits/révisions/reprise ; aucun domaine documentaire sans responsabilité distincte.
Publication sourcée/versionnée/approuvée, zéro fuite ACL ; aucune promotion automatique
avant étalonnage du Lab.

## Collaboration et interopérabilité

Registre de capacités avec preuves/fraîcheur, contrats de contribution,
affectation selon droits/disponibilité/coût/confidentialité et `CollaborationRun`.
Rôles coordinateur/contributeur/reviewer ; consultation, délégation, parallèle et revue.
DAG borné, fan-in, réaffectation/échec/compensation, profondeur/fan-out/durée/coût/trafic.
Work conserve chaque unité ; aucun scheduler/planner concurrent.
Comparer au solo : cibles de maturité proposées +5 points qualité, -15 % coût ou
-20 % temps de cycle, avec non-infériorité et aucune borne dépassée.

Interopérabilité : profil MCP et conformité, OAuth/protected resource metadata/audience,
mapping A2A vers Work/Messenger/File Share/Process, Agent Cards/stream/artifacts/annulation/reprise,
AG-UI sans autorité métier, OpenTelemetry et politique de contenus sensibles.
SDK minimal et TCK publics pour drivers/bridges/process/outils, adaptateur de référence
hors monorepo, profils/compatibilités/déviations versionnés.
Réception : extension conforme sans import privé ni fuite de causalité/données.

## Supervision, entreprise et élasticité

Carte releases/deployments/capacités/dépendances ; vue Goal/Work/collaboration/Process/action ;
approbations/effets non vérifiés/alertes/prise de contrôle ; exploitation Messenger
(listeners, curseurs, reconnexions, erreurs, files mortes).
Suspension, réduction d'autonomie, rollback ; organisations/environnements/quotas/rétention/audit ;
OIDC/SAML, SCIM, comptes de service et KMS/Vault.
Arrêter isolation par deployment ou multi-tenancy ; API/workers/pools/multi-instance,
backpressure/circuit breakers, backup/failover/restore industrialisés et bruit de voisinage.
Cible de maturité : soak ≥24 h et 10 000 WorkItems, error budget et RPO/RTO publiés,
aucune fuite entre portées dans la matrice adverse.

## Écosystème signé

Le [plan plugins](story-infrastructure-plugins-galaris.md) possède bundle, activation,
conservation de données, SDK/TCK et frontend distribué.
Étendre ensuite aux releases d'agents/skills/outils/templates : registre personnel/fédéré,
signature/SBOM/provenance, compatibilité/permissions, bindings locaux sans secrets embarqués,
révocation/dépréciation/rollback. Audit aligné sur les référentiels applicables,
à revalider lors de conception.
Bundle altéré/révoqué/incompatible ou permissions non acceptées refusés.

### Extension — carte mémoire préparée côté serveur

La [géométrie 3D persistante](../decisions/0344-memory-graph-geometry.md) est disponible.
Le [plan multiéchelle](story-graphe-memoire-multiechelle.md) conserve le placement précalculé,
les générations et ajouts en direct, la lecture régionale et les très grands volumes.
Cette extension conserve les ACL et ne bloque pas la livraison publique.

## Dépendances et preuves de maturité

Activer dans l'ordre : durcissement/distribution → gouvernance d'effets →
releases et gardes → autonomie/collaboration → interopérabilité/flotte/écosystème.
Préparer les corpus et contrats en amont sans dupliquer les plans spécialisés.

Conserver comme ambitions de référence, distinctes de la première publication :
première mission <15 minutes hors téléchargement ; trois parcours et études de cas publics ;
audit indépendant du contrôle d'effets ; ≥10 000 injections crash/retry/redelivery sans perte
ni double effet ; trois contributeurs réalisant un adapter conforme en moins d'une journée
médiane ; dix deployments indépendants et deux extensions tierces maintenues ;
processus public de contribution/divulgation de sécurité.

Chaque chantier sort de ce plan lorsque repris par un plan borné ou une décision acceptée.
Les preuves appartiennent aux guides, tests, campagnes et audits.
