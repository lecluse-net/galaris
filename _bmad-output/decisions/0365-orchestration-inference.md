# 0365 — Gestion, orchestration agentique et inférence

**Décision adoptée le 30 décembre 2026.**

La gestion des agents, des travaux et des modèles doit rester indépendante
de leur exécution. Une application doit pouvoir demander une inférence
simple sans créer d’agent ni démarrer de tour. Les deux parcours partagent
le suivi des appels physiques aux modèles.

## Propriétaires des responsabilités

| Module | Responsabilité |
|---|---|
| `app.agent` | Gérer les fiches des agents, leurs équipes, droits et paramètres. |
| `app.llm` | Gérer les fournisseurs, connexions, catalogues, capacités, tarifs et profils de modèles. |
| `app.work` | Gérer les travaux, leur état métier, leurs échéances et leur persistance. |
| `app.orchestration` | Conduire les tours agentiques, choisir le moteur et le modèle selon la configuration, préparer le contexte, les instructions, les compétences et les outils autorisés, coordonner les agents, les approbations et la reprise du tour. |
| `app.inference` | Recevoir les demandes simples et les demandes issues des moteurs, autoriser et exécuter les appels physiques, gérer la concurrence, le flux, l’annulation, les coûts constatés et le journal `llm_calls`. |
| `bridge.rig`, `bridge.claude_agent` | Adapter les moteurs Rig et Claude Agent aux contrats de Galaris. |
| Bridges fournisseurs | Traduire les protocoles et les particularités de chaque fournisseur, y compris pour les catalogues et les paramètres de génération. |

## Sens des dépendances

Précision du 30 décembre 2026. Pour conserver une gestion indépendante
de tout moteur, `app.work` et `app.llm` ne dépendent ni de `app.inference`
ni de `app.orchestration`. Les profils de gestion ne contiennent aucun
adaptateur d’appel. La composition lie les deux contrats au même fournisseur.
La conduite des travaux et la reconstruction des résultats à partir du
journal relèvent de `app.orchestration`. Les lectures de gestion et les
droits sur les travaux restent dans `app.work`.

## Construction des prompts

Précision du 30 décembre 2026. Quand les deux parcours ont besoin de la
même préparation, la conserver dans `app.orchestration`. Cela comprend
les instructions de domaine, l’ajout d’un schéma au texte et la construction
de l’historique de correction. `app.inference` transmet la requête préparée,
vérifie son autorisation et conserve le texte effectif pour le journal.
Un consommateur qui fournit déjà son texte peut appeler l’inférence directement.
La préparation partagée ne crée ni agent ni tour.

Pour une analyse documentaire, `app.orchestration` prépare les lots et leur
consolidation et possède leur état dans `llm_document_analyses`. Chaque
requête déjà préparée passe par `app.inference` et son journal `llm_calls`.

## Deux parcours, un journal commun

**Appel simple.** Le consommateur demande directement à `app.inference`
une opération, par exemple une transcription ou un calcul de vecteurs.
Il garde la maîtrise de la suite. Un flux, une nouvelle tentative ou une
proposition d’outil renvoyée au client ne suffisent pas à créer un tour agentique.

**Exécution agentique.** Le consommateur s’adresse à `app.orchestration`.
Le moteur peut solliciter plusieurs fois le modèle au cours du tour.
Les appels physiques passent par `app.inference`, y compris ceux que
Claude Agent émet via sa passerelle. Les domaines propriétaires des outils
conservent leurs autorisations et leurs effets. L’orchestration reprend le
tour avec leurs résultats.

**Journal.** `app.inference` possède `llm_calls`. Chaque ligne représente
un appel physique journalisé. Un nouvel essai peut produire une autre ligne
pour la même demande. Les liens vers un agent, un travail ou une conversation
dépendent de l’origine réelle de l’appel. Un appel simple ne requiert aucun
agent fictif. Le journal reste commun aux deux parcours, sans module dédié.

## Conséquences pour le code existant

Cette décision remplace l’attribution de l’exécution à `app.agent` et
`app.llm` dans les consignes antérieures. Elle précise les décisions
[0360](0360-ollama-provider.md) et [0362](0362-llm-provider-adapters.md).
Les modules de gestion restent les points d’entrée de la configuration.
Les domaines consommateurs utilisent les interfaces applicatives des deux
modules d’exécution. Le serveur assemble les adaptateurs.

Supprimer `app.harness` après transfert de ses contrats de requête et de flux
vers l’inférence, des responsabilités de conduite et de reprise des tours
vers l’orchestration et des adaptations de moteurs vers leurs bridges.
`app.harnesses`, au pluriel, est un module distinct de configuration des
moteurs. Sa suppression ne fait pas partie de cette décision.

L’[inventaire initial](../audits/2026-12-30-isolation-agents-inference.md)
décrit les fichiers avant migration. Conserver les contrôles d’accès, les
transactions, l’annulation, la reprise, la protection contre les effets en
double et un résultat terminal unique par flux. Vérifier les deux parcours
et leur comptabilisation, notamment après une reprise ou un appel d’outil.
