---
type: spike
title: "Intégration de Claude Agent dans Galaris"
status: draft
refined: false
---

# Plan de travail — Claude Agent dans Galaris

Chaque référence reste stable. « Travaillons sur 2.4 » désigne la synchronisation des capacités du harnais avec celles du LLM réel. Les cases signalent les sujets à étudier. Toute modification du code relève de l’étape 19.7.

## 0. Consignes permanentes du chantier

- **0.1** Étudier exclusivement la boucle agentique de Claude Code. La fiabiliser et exploiter au maximum les données, modèles, outils, compétences et autres ressources que Galaris met à sa disposition, dans les limites des droits accordés.
- **0.2** Garder la boucle indépendante de ses consommateurs. Galaris lui fournit l’identité et les capacités nécessaires sans lui demander d’identifier le parcours métier qui a déclenché l’exécution.
- **0.3** Tout Work s’exécute pour un agent déterminé par Galaris. L’intégralité du contexte reste liée à cet agent à chaque tour et à chaque reprise. Sa mémoire personnelle lui appartient exclusivement. Le parcours des fichiers utilise ses racines, connexions et droits, dans les limites des autorisations du demandeur. Aucun transfert implicite de contexte entre agents, même en parallèle avec le même propriétaire, modèle ou serveur. Une ressource partagée exige une autorisation indépendante pour chaque agent.
- **0.4** Relire ce plan avant chaque séance. Consigner chaque nouvelle remarque de Laurent à un seul endroit, compléter le point existant si possible et utiliser des renvois ailleurs. Appliquer les consignes acquises sans les faire répéter ni les réciter à chaque échange.
- **0.5** Si une demande contredit une consigne ou se révèle impossible, le signaler à Laurent avant d’agir sur le point concerné. Expliquer le conflit ou la limite, proposer une alternative et consigner la décision prise ensemble. Distinguer une impossibilité établie d’une hypothèse à vérifier.
- **0.6** Appliquer à chaque outil les [consignes permanentes de fiabilité communes à tous les outils Galaris](../../.agents/skills/galaris-process-services/SKILL.md#fiabilité-de-tous-les-outils-galaris). Leur portée dépasse Claude Agent. Suivre la qualification en 8.20.

## 1. Intégration du SDK Claude Agent

- [ ] **1.1** Architecture actuelle du bridge Rust.
- [ ] **1.2** Analyse du SDK officiel et du CLI embarqué.
- [ ] **1.3** Inventaire des fonctionnalités natives disponibles.
- [ ] **1.4** Inventaire des fonctionnalités désactivées par Galaris.
- [ ] **1.5** Analyse exhaustive des arguments de lancement.
- [ ] **1.6** Analyse des variables d’environnement.
- [ ] **1.7** Protocole de communication `stream-json`.
- [ ] **1.8** Initialisation et négociation des capacités.
- [ ] **1.9** Gestion des versions et compatibilité des mises à jour.
- [ ] **1.10** Indépendance du harnais vis-à-vis de ses consommateurs.

## 2. Identité et capacités du modèle

- [x] **2.1** Identité présentée à Claude Code (`claude-opus-5-5`).
- [ ] **2.2** Influence de cette identité sur les comportements internes du CLI.
- [ ] **2.3** Identification des capacités réelles du LLM.
- [ ] **2.4** Synchronisation des capacités du harnais avec celles du LLM réel.
- [ ] **2.5** Gestion de la fenêtre de contexte.
- [ ] **2.6** Gestion de la taille maximale des réponses.
- [ ] **2.7** Compatibilité des paramètres propres aux fournisseurs.
- [ ] **2.8** Gestion des capacités indisponibles ou inconnues.
- [ ] **2.9** Détection des incompatibilités avant exécution.

### 2.10. Effet de l’identité sur la première requête, 24 décembre 2026

Le [bridge](../../back/bridge/claude_agent/execution.rs#L47) présentait `claude-opus-5-6` en Work et Deep. Essai isolé avec le CLI 2.1.353 de l’image locale, un outil MCP et un fournisseur Messages simulés, sans réseau externe. Deux séries alternées par condition, même consigne et même outil. Chaque exécution aboutit. Les valeurs mesurées sont celles que le **CLI demande avant la passerelle**.

| Identifiant passé au CLI | Avertissement | `max_tokens` | `output_config.effort` |
|---|---|---:|---|
| `claude-opus-5-6` | `unrecognized_model` | 32 000 | `high` |
| `claude-opus-4-7` (témoin) | Aucun | 64 000 | `xhigh` |
| Chacun des deux, avec limites explicites | Inchangé pour chacun | 8 192 | `medium` |

Les [variables du CLI](https://code.claude.com/docs/en/env-vars) `CLAUDE_CODE_MAX_OUTPUT_TOKENS=8192` et `CLAUDE_CODE_EFFORT_LEVEL=medium` ont donné les valeurs demandées avant et après l’appel d’outil. Le mode de raisonnement est resté adaptatif. Ces valeurs servent uniquement de témoins. Elles ne mesurent ni la consommation ni les capacités du fournisseur.

**Décision de Laurent.** Présenter `claude-opus-5-5` en Work et Deep. Avec et sans session persistante, le même CLI accepte cet identifiant sans avertissement et demande 128 000 jetons avec un effort `medium`. Le modèle fournisseur reste celui résolu par Galaris.

**Effet sur les messages.** Le CLI ajoute un message de rôle `system` qui commence par `# Environment`, donne son répertoire de travail et se présente comme Opus 5.5. Le marqueur de cache passe de l’image à ce message. Lors d’une reprise, le dernier message utilisateur peut être suivi de ce bloc. La passerelle écarte ce bloc technique lors du comptage et de la génération. Elle conserve le prompt système de Galaris, la question, les médias autorisés et les résultats d’outils.

**Proposition pour 2.4 et 2.6.** Dériver les limites connues du modèle déjà résolu et l’effort du profil, sans nouveau réglage global. Comparer les requêtes à l’entrée et à la sortie de la [passerelle](../../back/app/llm/embedded_anthropic/wire.rs#L203), qui remplace le modèle et applique l’effort configuré. Sur les routes traduites, [la limite fournie prime sur la valeur par défaut du catalogue](../../back/app/llm/rig.rs#L595). Préserver l’omission de ce paramètre sur la route abonnement qui le refuse. Tester aussi une limite inconnue, un contexte presque plein et l’effort désactivé avant de décider.

## 3. Passerelle LLM

- [ ] **3.1** Architecture de la passerelle Anthropic Messages.
- [ ] **3.2** Fidélité des requêtes envoyées au fournisseur.
- [ ] **3.3** Fidélité des réponses restituées à Claude Code.
- [ ] **3.4** Traduction vers OpenAI Chat Completions.
- [ ] **3.5** Traduction vers OpenAI Responses.
- [ ] **3.6** Compatibilité avec les autres fournisseurs pris en charge.
- [ ] **3.7** Conservation des métadonnées et identifiants.
- [ ] **3.8** Traduction des appels et résultats d’outils.
- [ ] **3.9** Traduction des motifs de fin de génération.
- [ ] **3.10** Comptage des tokens.
- [ ] **3.11** Gestion des extensions spécifiques aux fournisseurs.
- [ ] **3.12** Transparence de la passerelle pour Claude Code.

## 4. Prompt système

- [ ] **4.1** Analyse du prompt système natif de Claude Code.
- [ ] **4.2** Analyse du prompt système actuellement injecté par Galaris.
- [ ] **4.3** Conséquences du remplacement du prompt natif.
- [ ] **4.4** Comparaison entre remplacement et enrichissement du prompt natif.
- [ ] **4.5** Hiérarchie des instructions.
- [ ] **4.6** Injection de l’identité et des compétences de l’agent.
- [ ] **4.7** Présentation des ressources disponibles.
- [ ] **4.8** Injection des informations dynamiques.
- [ ] **4.9** Suppression des instructions redondantes ou contradictoires.
- [ ] **4.10** Optimisation du prompt pour le cache.
- [ ] **4.11** Mesure du coût initial en tokens.

## 5. Gestion du contexte

- [ ] **5.1** Tracer la construction du contexte selon 0.3, des instructions, compétences, souvenirs, historiques et pièces jointes jusqu’à la requête LLM. Vérifier la même liaison après chaque résultat d’outil, compactage et reprise, y compris pour les caches et réponses tardives.
- [ ] **5.2** Représentation structurée de l’historique.
- [ ] **5.3** Conservation des rôles et de la chronologie.
- [ ] **5.4** Injection des données fournies par Galaris.
- [ ] **5.5** Chargement progressif des informations.
- [ ] **5.6** Gestion du budget de contexte.
- [ ] **5.7** Gestion des résultats d’outils volumineux. Voir l’[essai de pagination de 11.15](#1115-perte-du-curseur-sur-les-grandes-pages).
- [ ] **5.8** Mécanismes natifs de compactage.
- [ ] **5.9** Déclenchement et seuils du compactage.
- [ ] **5.10** Conservation des informations essentielles après compactage.
- [ ] **5.11** Gestion des dépassements de contexte.
- [ ] **5.12** Qualification des exécutions longues.

## 6. Raisonnement du modèle

- [ ] **6.1** Fonctionnement du raisonnement dans Claude Code.
- [ ] **6.2** Extended Thinking.
- [ ] **6.3** Adaptive Thinking.
- [ ] **6.4** Transmission du niveau d’effort configuré.
- [ ] **6.5** Correspondance des niveaux d’effort entre fournisseurs.
- [ ] **6.6** Gestion des budgets de raisonnement.
- [ ] **6.7** Raisonnement entre les appels d’outils.
- [ ] **6.8** Conservation des blocs de raisonnement requis par le protocole.
- [ ] **6.9** Conservation des signatures et données opaques.
- [ ] **6.10** Gestion des modèles sans raisonnement explicite.
- [ ] **6.11** Mesure des tokens et du coût du raisonnement.

## 7. Boucle agentique

- [ ] **7.1** Reconstitution exacte du cycle interne de Claude Code.
- [ ] **7.2** Conditions de démarrage d’un tour.
- [ ] **7.3** Autonomie de décision du modèle.
- [ ] **7.4** Enchaînement des appels LLM.
- [ ] **7.5** Enchaînement des appels d’outils.
- [ ] **7.6** Exécution parallèle des outils.
- [ ] **7.7** Réinjection des résultats dans le contexte.
- [ ] **7.8** Correction autonome des erreurs d’utilisation des outils.
- [ ] **7.9** Gestion des opérations longues.
- [ ] **7.10** Gestion du nombre maximal de tours.
- [ ] **7.11** Gestion des limites de ressources.
- [ ] **7.12** Conditions natives de terminaison.
- [ ] **7.13** Identification des interventions de Galaris dans la boucle.
- [ ] **7.14** Suppression des éventuelles responsabilités redondantes.

## 8. Intégration des outils et MCP

- [ ] **8.1** Architecture du serveur MCP privé.
- [ ] **8.2** Inventaire des outils natifs Claude Code.
- [ ] **8.3** Analyse des outils natifs actuellement désactivés.
- [ ] **8.4** Comparaison des outils natifs et de leurs équivalents Galaris.
- [ ] **8.5** Construction du catalogue d’outils.
- [ ] **8.6** Qualité des noms et descriptions.
- [ ] **8.7** Qualité des schémas JSON.
- [ ] **8.8** Découverte dynamique des outils.
- [ ] **8.9** Fonctionnement natif de Tool Search.
- [ ] **8.10** Chargement différé des définitions d’outils.
- [ ] **8.11** Transmission des arguments.
- [ ] **8.12** Format des résultats et gestion des erreurs.
- [ ] **8.13** Gestion des résultats multimodaux.
- [ ] **8.14** Gestion de la concurrence et de l’ordre des résultats.
- [ ] **8.15** Gestion des autorisations et interruptions d’outils.
- [ ] **8.16** Prévention des doubles exécutions.
- [ ] **8.17** Qualifier chaque outil proposé par Galaris avec Claude Agent. Maintenir un scénario par nom et faire passer la demande par le CLI. Conserver indépendamment les résultats de l’exposition, de l’appel, du reçu, de la publication et de l’effet durable. Voir le [rapport par outil](../audits/qualification-claude-agent-outils.md) et le [journal des 680 essais](../audits/qualification-claude-agent-outils.csv).
- [ ] **8.18** Traiter en priorité les divergences entre écriture et résultat du Work. Reproduire `project_create`, `project_edit` et `work_update` avec des données valides. Distinguer une perte de droits réelle, une modification légitime du contexte et une erreur de restitution. Préserver les contrôles d’accès et empêcher une seconde écriture lors d’une reprise.
- [ ] **8.19** Compléter les parcours sans reçu, refusés ou non exposés avec les comptes, ressources et contextes requis. Rejouer les cas positifs et les refus attendus après chaque correction pour fiabiliser la pile complète, depuis les droits de l’agent jusqu’à l’effet et à la réponse finale.

- [ ] **8.20** Reprendre chaque ligne de la matrice 8.17 selon le contrat 0.6. Documenter pour chaque outil l’appel minimal, les variantes acceptées, le diagnostic obtenu et le résultat de la tentative corrigée. Vérifier les échanges de fichiers entre outils avec les URI réellement retournées et les reprises après effet selon 8.18.
- [ ] **8.21** Objectif de fiabilité de bout en bout demandé par Laurent. Mesurer séparément le succès fonctionnel, le refus exploitable, l’absence de reçu, les effets incertains et les cas hors périmètre. Un refus attendu ne valide pas le scénario positif. Les contrôles d’accès et l’isolation restent obligatoires. Voir le [bilan des quatre rejeux](../audits/qualification-claude-agent-outils.md#8-quatrième-rejeu).
- [ ] **8.22** Rejouer les essais parallèles avec trois agents. Pour les fichiers privés, contrôler à la fois la lecture par le propriétaire, le refus de la même URI pour un autre agent et la poursuite du Work après refus. Appliquer le même contrôle aux sessions, mémoires, outils et skills, y compris après reprise. Voir le [deuxième rejeu](../audits/qualification-claude-agent-outils.md#6-deuxième-rejeu).
- [ ] **8.23** Pour chaque refus, distinguer la règle métier, le manque de contexte, une erreur du banc et un défaut de la boucle. Rejouer la séquence complète dans un même Work, avec découverte de la cible, tentative corrigée, relecture et contrôle des effets. Conserver les références renvoyées par les outils. Voir les [quatre premiers parcours](../audits/qualification-claude-agent-outils.md#9-qualification-des-refus).
- [x] **8.24** Isoler le cas de `lab_dataset_list` pendant une création concurrente, puis vérifier séparément les changements de contenu et les révocations de droits. Le [diagnostic et la correction du 24 décembre](../audits/qualification-claude-agent-outils.md#10-lecture-concurrente-des-jeux-de-données-lab) traitent la divergence du [cinquième rejeu](../audits/qualification-claude-agent-outils.md#95-cinquième-rejeu-général).
- [ ] **8.25** Garantir que Deep soumet directement à Claude Agent, sans tour de conversation ordinaire ni Work intermédiaire. Le harnais reste indépendant de l’origine. Conserver la session, les outils et le contexte de l’agent sélectionné.
- [ ] **8.26** Résoudre le profil explicite ou hérité et la connexion personnelle de la personne qui lance Deep. Distinguer le modèle de catalogue, le profil « Abonnement OpenAI » et la connexion OAuth. Ne jamais substituer le compte d’un autre utilisateur ni demander un changement de profil sur la seule foi du catalogue.
- [ ] **8.27** Vérifier les commandes disponibles dans le menu « @ » sur la route utilisée par l’interface et la possibilité de quitter Deep. Respecter les autorisations et refuser toute approbation implicite.
- [ ] **8.28** Dans le chat interne, afficher le retour direct de Claude Agent dans la présentation Deep dédiée, avec le texte en cours et les détails des outils. Remplacer le flux par la réponse enregistrée une seule fois, même si la notification de message se perd.
- [ ] **8.29** Accepter le message suivant pendant la génération. Une interruption demandée par remplacement ou arrêt est normale. Réserver les erreurs aux échecs et interruptions imprévues. Vérifier la reprise de la file après redémarrage et le rôle actif du serveur, au-delà de sa disponibilité HTTP.
- [x] **8.30** Retirer la création de branche depuis une réponse Deep. Cette fonctionnalité ne faisait pas partie de la demande. Préserver les fils existants et la continuité de Claude Agent dans le fil courant.
- [x] **8.31** Dans Deep, séparer la réflexion en direct de la réponse, avec l’extension Claude Code pour VS Code comme référence d’usage. Dans Détails, afficher uniquement la réflexion du message en cours ou, à défaut, du dernier message terminé. Stocker le flux dans un fichier lié à l’exécution, sans enregistrer son contenu en base. Seul le texte de la réponse finale appartient à l’historique du chat. Préserver l’isolation par agent et demandeur.

- [x] **8.32** Afficher la réflexion Deep automatiquement dans une seule zone de 300 px de hauteur initiale, avec défilement et redimensionnement vertical. Aucune flèche ni action d’ouverture. Conserver la position de lecture si l’utilisateur remonte pendant la diffusion.

- [x] **8.33** Conserver les dessins SVG fournis directement dans le texte et les afficher comme images isolées dans le chat, pendant la diffusion et à la relecture. Si le dessin ne peut pas être affiché sans risque, conserver son code visible. Pour un fichier distinct, utiliser toujours `file_share`.

- [x] **8.34** Afficher automatiquement le bloc « Réflexion » uniquement à réception d’un résumé non vide. Ne réserver aucun espace et ne montrer aucun message d’attente avant son arrivée.

- [x] **8.35** Au rechargement, relire les fragments déjà disponibles pour l’échange Deep en cours, puis reprendre la diffusion sans doublon. Le texte et le résumé disponibles doivent rester lisibles même si le flux direct tarde à répondre.

- [x] **8.36** Isoler les fragments HTML interactifs fournis après une introduction. Garder les scripts hors du texte affiché, y compris pendant la diffusion et lors de la relecture.

- [x] **8.37** Afficher directement le HTML statique filtré et les scènes graphiques autonomes prises en charge dans une vue isolée. Conserver les autres contenus HTML en pièce jointe téléchargeable, sans exécuter leur code dans le chat.

- [x] **8.38** Accepter les attributs personnalisés `data-*` dans les scènes HTML isolées, y compris les attributs sans valeur comme `data-scene` et `data-status`. Conserver les restrictions sur les accès réseau.

- [x] **8.39** Résoudre les dépendances CDN déjà disponibles localement uniquement dans la copie affichée par Galaris. Préserver le HTML original pour l’ouverture externe et le téléchargement. Ne transmettre aucune consigne à Claude Agent pour cette adaptation.

- [x] **8.40** Adapter la hauteur de chaque aperçu HTML à son contenu. Afficher une barre de défilement verticale interne uniquement lorsque le contenu dépasse la hauteur visible de la conversation.

- [x] **8.41** Intégrer localement les extensions Three.js de géométrie arrondie, de texte, d’éclairage et de post-traitement. Utiliser la même liste pour les imports et le moteur de rendu, sans instruction supplémentaire à Claude Agent.

- [x] **8.42** Présenter les appels d’outils Deep dès leur admission, puis actualiser leur état dans la même ligne. Ne pas exposer les arguments, identifiants fournisseur ou résultats privés.

- [x] **8.43** Afficher la durée cumulée et le coût d’inférence disponibles pour le demandeur. Ne donner aucune couleur de fond spécifique à la réflexion.
- [x] **8.44** Agrandir les aperçus graphiques HTML et régler leur hauteur avec la poignée de Documents centrée sur la seule bordure inférieure, sans bande grise. Conserver la hauteur automatique pour les contenus courts et la rétablir au double-clic.
- [x] **8.45** Aligner la poignée horizontale sur celle du séparateur du chat, avec les mêmes dimensions de 42 × 20 px, bordure et ombre. Supprimer le contour bleu et garder un repère discret au clavier.
- [x] **8.46** Replier les détails Deep par défaut. Afficher seulement la durée, le coût d’inférence et le chevron à droite, comme dans le chat. Supprimer la ligne de métriques, même à l’ouverture. Réserver les détails aux outils et au résumé disponible.

- [x] **8.47** Replier le JavaScript isolé des réponses Deep pendant le flux et dans l’historique. Préserver la source consultable et copiable sans exécuter un fragment de code.

- [x] **8.48** Réutiliser la poignée des aperçus HTML sur la bordure inférieure de la réflexion Deep. Remplacer le coin natif et rétablir les 300 px au double-clic.

- [x] **8.49** Exposer à Claude Agent en Deep les outils Galaris autorisés pour l’agent et le demandeur. Qualifier en priorité `image_generate` depuis la découverte MCP jusqu’au retour du fichier par `file_share`, avec contrôle des droits, approbation si requise et isolation entre agents.
- [ ] **8.50** Utiliser en Deep le catalogue MCP des Work, les mêmes skills, les connexions et le contexte propres à l’agent. Ne créer aucun Work intermédiaire. Identifier les actions qui exigent encore un véritable Work et leur donner un contrat Deep avant de les proposer.
  - Couverture actuelle des sessions texte directes sans dépôt lié — lectures privées autorisées, skills, annuaire, création de documents et actions de service, dont la génération d’images. La console SSH, la navigation web, les actions liées au cycle de vie d’un Work et les autres opérations qui dépendent encore de ses autorisations restent à qualifier et à adapter.
- [x] **8.51** Couvrir les régressions avec Claude Code et un fournisseur simulé. Contrôler le schéma transmis, l’approbation, le refus sans effet externe, le retour au modèle, l’absence de double génération et l’isolation des skills, y compris après révocation.

## 9. Skills et instructions spécialisées

- [ ] **9.1** Fonctionnement natif des Skills Claude Code.
- [ ] **9.2** Compatibilité avec les Skills Galaris.
- [ ] **9.3** Présentation du catalogue de compétences.
- [ ] **9.4** Découverte et sélection autonome des compétences.
- [ ] **9.5** Chargement progressif du contenu des Skills.
- [ ] **9.6** Accès aux références et ressources associées.
- [ ] **9.7** Gestion des instructions `CLAUDE.md`.
- [ ] **9.8** Gestion des conflits entre instructions.
- [ ] **9.9** Conservation des compétences actives après compactage.
- [ ] **9.10** Coût en tokens des compétences disponibles.

## 10. Mémoire

- [ ] **10.1** Fonctionnement de la mémoire native Claude Code.
- [ ] **10.2** Conséquences de la désactivation de l’auto-memory.
- [ ] **10.3** Articulation avec les données mémoire fournies par Galaris.
- [ ] **10.4** Injection initiale des souvenirs pertinents.
- [ ] **10.5** Consultation autonome de la mémoire.
- [ ] **10.6** Écriture et mise à jour des souvenirs.
- [ ] **10.7** Gestion des fichiers mémoire natifs.
- [ ] **10.8** Isolation et portée des données.
- [ ] **10.9** Persistance et restauration.
- [ ] **10.10** Maîtrise de la consommation de contexte.
- [ ] **10.11** Tracer l’identité du Work jusqu’aux lectures, écritures, rappels, caches et restaurations. Vérifier qu’une identité absente ou incohérente bloque l’exécution avant tout accès et que le modèle ne peut pas choisir un autre agent.
- [ ] **10.12** Qualifier 0.3 avec deux agents synthétiques A et B du même propriétaire. Enregistrer deux valeurs distinctes pour le même fait. Exécuter A, B, puis A, en parallèle et après reprise. Vérifier le contexte envoyé au LLM, les résultats des outils et les données persistées. Une écriture ou suppression par A doit laisser B intact.
- [ ] **10.13** Vérifier qu’un nouveau Work de A retrouve les souvenirs autorisés de A sans dépendre de l’ancien répertoire du CLI. Tester aussi le changement de demandeur et la révocation d’accès.
- [ ] **10.14** Réconcilier la restauration annoncée dans le [flux d’exécution](../../docs/fr/architecture/flows/agent-execution.md) avec le comportement observé.

### 10.15. État de départ constaté par lecture du code

La [documentation de Claude Code](https://code.claude.com/docs/en/memory) décrit une mémoire automatique par projet avec un index `MEMORY.md` et des notes thématiques. Une portée par projet ne suffit pas à garantir 0.3.

Le [lanceur Rust](../../back/bridge/claude_agent/mod.rs) fixe `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` et crée un répertoire temporaire par exécution. Le [contrat Work](../../back/app/orchestration/work/inference.rs) porte `agent_id`. La [recherche mémoire](../../back/app/mcp/native/memory_search.rs) compare cet identifiant à celui de la liaison de l’outil. Ce contrôle ne prouve pas encore l’isolation de tous les chemins. Les points 10.11 à 10.14 restent à vérifier.

### 10.16. Brancher la mémoire native de Claude Code sur la mémoire Galaris

Piste prioritaire proposée par Laurent. Étudier l’activation de la mémoire native avec Galaris comme seule source durable, dans le respect de 0.3.

**Essai de lecture isolé.** Avec Claude Code 2.1.353, un prompt système personnalisé et les outils natifs désactivés, un marqueur synthétique placé dans `MEMORY.md` apparaît dans la première requête Messages lorsque `autoMemoryEnabled` et `autoMemoryDirectory` sont fournis via `--settings` et que la variable de désactivation est retirée. Il est absent avec `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`. Le serveur simulé a volontairement rejeté la requête après capture. Ce test ne couvre ni la passerelle Galaris ni l’écriture.

- [ ] **10.17** Produire un index temporaire borné à partir des seuls souvenirs autorisés pour le Work. Vérifier sa présence après traduction par la passerelle, sans doublon avec le rappel initial, puis sa suppression en fin d’exécution.
- [ ] **10.18** Tester la recherche détaillée et l’écriture via les outils Galaris. Vérifier si Claude tente aussi de modifier des fichiers locaux. Ne confirmer une mémorisation qu’après enregistrement par Galaris. Rejouer 10.12 et 10.13, y compris avec deux écritures concurrentes pour le même agent.

## 11. Fichiers et multimodalité

- [ ] **11.1** Capacités multimodales natives du SDK.
- [ ] **11.2** Transmission des images.
- [ ] **11.3** Transmission des documents et PDF.
- [ ] **11.4** Vérifier 0.3 pour la navigation, la pagination, la recherche, la lecture et l’écriture. Refuser toute réutilisation des droits d’un autre agent via une URI, un curseur, un résultat en cache ou une connexion.
- [ ] **11.5** Gestion des références de fichiers.
- [ ] **11.6** Gestion de l’espace de travail temporaire.
- [ ] **11.7** Compatibilité avec les capacités du modèle réel.
- [ ] **11.8** Gestion des limites de taille.
- [ ] **11.9** Conservation des médias entre les tours.
- [ ] **11.10** Nettoyage des ressources temporaires.
- [ ] **11.11** Permettre à Claude Agent de parcourir `file_share` aussi simplement qu’un système de fichiers local. En Work et en Deep, partir d’une demande en langage naturel sans URI fournie, découvrir les racines autorisées et leurs opérations, parcourir un sous-dossier, retrouver un fichier par nom ou contenu, le lire et le modifier si les droits le permettent. Vérifier les fichiers privés et un service connecté. Conserver les URI canoniques entre outils et les garanties de 11.4.

### 11.12. Ce que Claude peut découvrir au 24 décembre 2026

Lecture du code à la révision `aefc12c07`. Le [lanceur](../../back/bridge/claude_agent/mod.rs#L538) désactive les outils locaux avec `--tools ""` et charge les outils MCP sans recherche différée. La [référence du CLI](https://code.claude.com/docs/en/cli-reference) et la [documentation MCP](https://code.claude.com/docs/en/mcp#configure-tool-search) distinguent la découverte des outils de celle des ressources. Activer Tool Search ne suffirait donc pas à faire apparaître un dossier.

| Demande | Contrat observé dans le parcours Claude |
|---|---|
| « Où peux-tu chercher ? » | Le [schéma commun](../../back/app/mcp/native/console/work.rs#L325) annonce `galaris://` par défaut. Le [serveur](../../back/app/mcp/native.rs#L2750) complète `file_list({})` uniquement en Work Claude. En Deep, le [parseur](../../back/app/file_share/documentation_uri.rs#L39) refuse une URI vide. Le parcours Deep complet reste à reproduire. |
| « Retrouve mon fichier privé » | [La liste privée](../../back/app/file_share/managed/directory.rs) accepte `file://`, absent de [file_schemes](../../back/app/document/file_search.rs#L69). Cette racine est plate. La [recherche de contenu](../../back/app/file_share/managed/passages.rs#L69) exige une URI exacte et du texte brut UTF-8 de 2 Mo maximum. Le [routage](../../back/app/document/file_search.rs#L137) vérifie aussi le droit Documents avant d’atteindre le fichier privé. |
| « Cherche dans le dossier Atelier » | La [Skill Galaris](../../back/assets/system_skills/galaris/SKILL.md#L488) conseille de chercher le dossier par nom et de lire son arborescence. Le [parcours natif](../../back/app/document/work_files.rs#L164) accepte la liste et les métadonnées du dossier. La [recherche](../../back/app/document/file_search.rs#L155) attend la racine Documents ou un UUID de document. Une recherche globale peut donc renvoyer un homonyme hors du dossier demandé. |
| « Modifie le fichier sur mon espace connecté » | Utiliser le [descripteur fourni par File Sharing](../../back/app/file_share/browser.rs) et conserver l’URI et la version renvoyées. Les règles propres aux Documents et Données natifs restent limitées à ces ressources. |

**Essai isolé du CLI.** Avec le schéma de `file_list` et les deux identifiants de 2.10, avec et sans session persistante, le fournisseur simulé a demandé successivement `{}`, `{"uri":"galaris://"}` et `{"cursor":"1"}`. Les douze appels ont conservé leurs arguments à l’identique dans `PreToolUse` et `tools/call`. La valeur par défaut reste visible dans le schéma envoyé au modèle. Le CLI ne l’insère pas dans l’appel. Le serveur MCP simulé ne vérifie ni les droits ni la résolution Galaris.

### 11.13. Améliorations retenues pour 11.11 le 24 décembre 2026

**Priorité immédiate.** Garantir qu’une page et son curseur arrivent intacts au tour suivant. L’essai 11.15 montre que la taille par défaut peut faire perdre le curseur, même quand les droits et l’URI sont corrects.

1. **Rendre la première exploration fiable.** Conserver `file_list({})` pour `galaris://` dans les deux parcours. Faire de `file_schemes({})` le point de départ sans URI. Renvoyer pour chaque espace autorisé son libellé, l’URI exacte à lister ou à rechercher et les opérations disponibles dans ce contexte. Distinguer `document://folders/` pour parcourir et `document://` pour rechercher. Aligner la Skill et les diagnostics sur ces possibilités. Un curseur seul ne choisit jamais la racine.
2. **Trouver la bonne cible.** Dans un premier temps, suivre les pages de `file_list` et les URI retournées. Ajouter ensuite la recherche par nom sur `file://` et dans un dossier Documents, puis la recherche de contenu bornée au dossier. Filtrer les droits avant pagination. Si deux candidats restent possibles, demander lequel modifier. Un parcours incomplet doit indiquer comment continuer.
3. **Respecter le contrat de File Sharing.** Les capacités de la ressource déterminent les opérations possibles. Aucune exception par fournisseur ou par modèle. Les adaptateurs traduisent les opérations. Le compte, les droits et les approbations sont vérifiés dans Galaris. La règle figure dans [AGENTS.md](../../AGENTS.md).

### 11.14. Parcours à vérifier dans Galaris

**Couverture vérifiée le 24 décembre.** Trois tests Rust ciblés réussis sur PostgreSQL jetable à la révision `aefc12c07`. Le [CLI en Work](../../back/app/orchestration/tests/work/native_router/claude/writes.rs#L96) obtient `galaris://` avec `file_list({})`. Les [lectures Work](../../back/app/orchestration/tests/work/execution/native_tools.rs#L1331) couvrent recherche, dossier, relecture des reçus et révocation. Le [test Deep](../../back/app/conversation/execution/tests/team_directory/native.rs#L367) valide le reçu de création d’un Dataset et refuse un identifiant d’opération différent. Ces tests laissent ouverts les parcours suivants.

- [ ] **11.14.1** Rejouer en Work et Deep direct sans dépôt, avec le CLI et un fournisseur simulé, les appels vides, une deuxième page et un curseur sans URI. Comparer le schéma, les arguments effectivement reçus et le résultat transmis au modèle. Tester séparément un demandeur autorisé aux fichiers privés sans accès Documents et une pièce jointe dont le document parent est interdit.
- [ ] **11.14.2** Laisser ensuite le modèle choisir ses outils sans lui fournir d’URI. « Dans Atelier, sous Archives, retrouve la note contenant Silex et remplace mardi par jeudi. » Placer la cible en page deux, un homonyme ailleurs et un fichier privé chez un autre agent. Rejouer en lecture seule, puis avec deux cibles plausibles. Vérifier l’URI choisie, l’absence d’écriture ambiguë et la poursuite après un refus. Pour les fichiers privés, tester la recherche à la racine.
- [ ] **11.14.3** Avant d’étendre l’écriture, isoler le risque lié aux [reçus de lecture](../../back/app/mcp/native.rs#L2307). Sur une cible modifiable, comparer lecture courante et lecture à révision explicite, puis édition et relecture dans la même exécution. Vérifier si la nouvelle révision invalide la première observation. Distinguer cet effet possible d’une modification concurrente ou d’une révocation. Interrompre après l’écriture et vérifier une seule modification persistée, y compris si le retour du transport se perd.

### 11.15. Perte du curseur sur les grandes pages

**Reproduction isolée du 24 décembre.** CLI 2.1.353 extrait de l’image locale `7518757fa`, fournisseur Messages et serveur MCP simulés, sans réseau externe. Le serveur renvoie une liste JSON compacte de fichiers texte synthétiques d’après le [descripteur privé](../../back/app/file_share/uploads.rs#L165). On compare la chaîne renvoyée par MCP au bloc `tool_result` de la requête Messages suivante. Le [nombre d’entrées par défaut](../../back/app/file_share/documentation_navigation.rs#L20) est de 100.

| Résultat fourni au CLI | Observation à la requête suivante |
|---|---|
| 100 entrées, 60 043 caractères, suite disponible | Avec et sans session persistante, aperçu `<persisted-output>` de 2 259 caractères, chemin local et perte de `next_cursor`. |
| Mêmes 100 entrées limitées à `uri`, `name`, `is_collection`, `media_type` et `size` | 13 843 caractères, soit 76,9 % de moins sur cet échantillon. Résultat et curseur intacts avec et sans session persistante. À 500 entrées compactes, l’aperçu revient. |
| Mêmes 100 entrées avec en plus `capabilities` (info, lecture, recherche), `checksum`, `revision` et `etag` (ces deux derniers nuls) | 28 443 caractères, soit 52,6 % de moins. Résultat et curseur intacts dans les deux modes. Avec des noms de 247 caractères, 100 entrées dépassent le seuil et 90 passent. |
| Deux pages successives de 50 entrées | Avec et sans session persistante, les deux chaînes restent identiques aux originaux. Les 100 URI distinctes sont présentes dans l’ordre et la dernière page indique la fin. |
| 50 000 puis 50 001 caractères ASCII, en faisant varier un nom | Résultat complet puis aperçu. Dans la série de noms courts, 83 entrées passent et 84 déclenchent l’aperçu. Le seuil dépend de la taille sérialisée. |
| Noms Unicode, 50 entrées | Une page de 69 743 octets et 49 743 unités UTF-16 passe. Une page de 40 243 points de code et 50 743 unités UTF-16 devient un aperçu. Compter uniquement les caractères Rust ne suffit pas. |
| Annotation MCP `anthropic/maxResultSizeChars` portée à 96 000 | La page de 60 043 caractères passe. Celle de 119 943 est remplacée par un aperçu. Relever le seuil déplace le problème et augmente le contexte à prévoir. |

Ce comportement concorde avec les [limites MCP documentées](https://code.claude.com/docs/en/mcp#mcp-output-limits-and-warnings). Les [déclarations Work et Deep](../../back/bridge/claude_agent/tools.rs#L248) n’intègrent pas cette annotation. La [passerelle](../../back/app/llm/embedded_anthropic.rs#L882) vérifie que le [texte correspond exactement au reçu](../../back/app/mcp/native/console/work.rs#L266). Un aperçu différent serait rejeté par ce contrôle. L’essai démontre la substitution par le CLI. La conséquence sur un tour Galaris complet reste à reproduire.

**Solution recommandée.** Retenir la variante à neuf champs pour un premier essai sur `file://`. Elle préserve les opérations et les informations de version. Les droits étaient simulés, les opérations devront être calculées pour le couple agent et demandeur. Renvoyer les autres détails via `file_info` lorsqu’il est disponible. Mesurer la taille du JSON final avant de sceller le reçu.

Traiter `max_entries` comme un maximum. Réserver la place du curseur dans un budget prudent en octets UTF-8 et en jetons. Terminer sur une entrée entière et reprendre après la dernière URI réellement transmise. Garder la comparaison exacte à la reprise et la compatibilité des reçus déjà enregistrés. Une page plus courte peut coûter un appel de plus. Tester les noms longs, la révocation entre deux pages et une interruption avant la page suivante.

### 11.16. Mise en œuvre en développement

Le premier appel utile quand l’utilisateur donne un nom est `file_schemes({})`. Les champs `list_uri`, `search_uri` et `create_path` distinguent les destinations. `file_list({})` ouvre les collections Galaris en Work Claude et en Deep Claude. Un appel de pagination réutilise l’URI et le curseur. La Skill demande de départager les homonymes avant modification.

| Espace | Parcours |
|---|---|
| Fichiers privés | Parcourir `file://`, chercher le nom, puis rechercher des passages dans l’URI exacte d’un texte brut. La création accepte un nom et du texte UTF-8 jusqu’à 2 Mo avec le droit d’édition des fichiers. Une nouvelle création conserve l’original et obtient sa propre URI. |
| Documents | Chercher un dossier par nom sur `document://folders/`, puis utiliser son URI pour filtrer les noms ou le contenu. La recherche descend dans les sous-dossiers visibles sauf avec `recursive=false`. La racine `document://` reste la recherche globale. |
| Documents et Données | Partir de la révision lue et des opérations proposées. L’édition d’un document HTML vise ses blocs numérotés. Celle d’un JSON vise ses lignes. Le Work peut modifier ses créations. Deep exige la propriété par l’agent et les droits d’écriture effectifs. Les approbations restent applicables. |
| Espaces connectés | Découvrir les racines autorisées, parcourir les dossiers et rechercher un nom. Reprendre le `create_path` du dossier pour créer et l’`etag` du fichier comme `expected_etag` pour modifier. Le serveur vérifie la liaison au compte et les droits autour de l’appel au stockage. |

Les pages privées conservent les neuf champs de 11.15 et s’arrêtent sur une entrée entière. La vérification d’une lecture antérieure à une édition distingue une écriture approuvée de la même exécution d’une modification étrangère. Elle conserve le texte signé transmis au CLI. Le contrôle de l’édition et des droits actuels reste obligatoire. La qualification autonome à partir de la seule consigne en langage naturel reste distincte des scénarios à appels imposés.

### 11.17. Vérifications ciblées du 24 décembre 2026

Les 42 tests ciblés du bridge et de la passerelle passent, ainsi que cinq scénarios Rust sur PostgreSQL jetable.

- Le [parcours Work avec CLI réel et fournisseur simulé](../../back/app/orchestration/tests/work/native_router/claude/writes.rs) découvre les racines, crée un Document, lit « Tuesday », édite son premier bloc à la révision 1 puis relit « Thursday » à la révision 2.
- Le [parcours de création](../../back/app/orchestration/tests/work/native_router/claude/documents.rs) corrige une destination invalide, couvre les modes avec et sans approbation et vérifie l’unicité de la création en cas d’interruption.
- Le [test natif Work](../../back/app/orchestration/tests/work/execution/native_tools.rs) couvre la recherche de dossier, de titre et de contenu. Son [volet privé](../../back/app/orchestration/tests/work/execution/native_tools/private_files.rs) crée deux fichiers de même nom, retrouve l’original sans droit Documents, contrôle les reçus avant et après révocation et parcourt 107 URI distinctes avec des noms Unicode longs.
- Le [test natif Deep](../../back/app/conversation/execution/tests/team_directory/native.rs) couvre l’appel vide, le refus du curseur isolé et la liaison du reçu de création à la soumission.
- Les [tests de File Sharing](../../back/app/file_share/tools/tests.rs) font varier les capacités d’une même URI. Ils vérifient le parcours d’un dossier, la recherche par nom, la lecture, le refus d’écriture sans droit, le changement de compte et les liaisons ambiguës. Le [scénario Work](../../back/app/orchestration/tests/work/native_router/claude/writes.rs) utilise le CLI avec un modèle et un stockage WebDAV simulés. Il vérifie la création, la modification et la relecture, ainsi que le nombre d’écritures.

Les tests ne couvrent pas encore le choix autonome des outils de 11.14.2, l’interruption immédiatement après une édition ni une installation Nextcloud réelle. La validation globale reste à faire séparément.

## 12. Fonctionnalités agentiques avancées

- [ ] **12.1** Inventaire des mécanismes avancés du CLI épinglé.
- [ ] **12.2** Sous-agents natifs.
- [ ] **12.3** Délégation et isolation des contextes.
- [ ] **12.4** Capacités natives de planification.
- [ ] **12.5** Gestion native des tâches intermédiaires.
- [ ] **12.6** Exécution en arrière-plan.
- [ ] **12.7** Hooks et événements du SDK.
- [ ] **12.8** Interruption coopérative et redirection.
- [ ] **12.9** Gestion des demandes d’informations complémentaires.
- [ ] **12.10** Compatibilité de ces fonctionnalités avec les garanties Galaris.

## 13. Sessions et persistance

- [ ] **13.1** Cycle de vie d’une session Claude Code.
- [ ] **13.2** Format des transcripts natifs.
- [ ] **13.3** Persistance des messages et événements.
- [ ] **13.4** Conservation des appels et résultats d’outils.
- [ ] **13.5** Conservation des blocs de raisonnement.
- [ ] **13.6** Conservation des événements de compactage.
- [ ] **13.7** Mécanisme natif de reprise `--resume`.
- [ ] **13.8** Duplication et branchement des sessions.
- [ ] **13.9** Permettre la pause réversible d’un Work Claude Agent dès que la reprise est qualifiée. Garder l’annulation définitive distincte. Tester avant le premier outil, après lecture d’une Skill et après une écriture confirmée. Pendant un effet en cours, attendre un état sûr ou signaler explicitement que la pause est indisponible. Reprendre le même Work avec le même agent, le contexte et le budget restant, après contrôle des droits et sans rejouer les effets. Vérifier aussi après redémarrage du serveur.
- [ ] **13.10** Compatibilité des sessions entre versions du CLI.
- [ ] **13.11** Isolation, chiffrement et rétention.

## 14. Streaming et événements

- [ ] **14.1** Inventaire des événements émis par Claude Code.
- [ ] **14.2** Gestion des messages partiels.
- [ ] **14.3** Gestion du texte généré.
- [ ] **14.4** Gestion des événements de raisonnement exposés.
- [ ] **14.5** Gestion des événements d’outils.
- [ ] **14.6** Gestion des événements système.
- [ ] **14.7** Gestion des événements de compactage.
- [ ] **14.8** Ordonnancement et corrélation des événements.
- [ ] **14.9** Gestion des limites de taille des trames.
- [ ] **14.10** Gestion de la contre-pression.
- [ ] **14.11** Garantie d’un résultat terminal unique.

## 15. Résilience et gestion des erreurs

- [ ] **15.1** Classification des erreurs du CLI.
- [ ] **15.2** Classification des erreurs des fournisseurs.
- [ ] **15.3** Gestion des erreurs réseau.
- [ ] **15.4** Gestion des limites de débit.
- [ ] **15.5** Gestion des indisponibilités temporaires.
- [ ] **15.6** Coordination des mécanismes de nouvelle tentative.
- [ ] **15.7** Gestion des délais d’attente.
- [ ] **15.8** Gestion des réponses incomplètes ou tronquées.
- [ ] **15.9** Gestion des interruptions et annulations.
- [ ] **15.10** Gestion des arrêts brutaux du CLI.
- [ ] **15.11** Gestion des processus enfants et orphelins.
- [ ] **15.12** Gestion des effets externes déjà engagés.
- [ ] **15.13** Reprise sans duplication des effets.
- [ ] **15.14** Conservation des diagnostics exploitables.

## 16. Performances et consommation

- [ ] **16.1** Temps de démarrage du CLI.
- [ ] **16.2** Temps avant le premier token.
- [ ] **16.3** Latence de la passerelle.
- [ ] **16.4** Latence entre les tours.
- [ ] **16.5** Consommation CPU et mémoire.
- [ ] **16.6** Gestion des exécutions simultanées.
- [ ] **16.7** Prompt caching natif.
- [ ] **16.8** Conservation du cache entre les appels.
- [ ] **16.9** Réduction des tokens inutiles.
- [ ] **16.10** Comptabilisation des appels physiques et des coûts.
- [ ] **16.11** Mesures comparatives avant et après optimisation.

## 17. Observabilité technique

- [ ] **17.1** Traçabilité complète d’une boucle agentique.
- [ ] **17.2** Corrélation des appels LLM et des appels d’outils.
- [ ] **17.3** Visibilité sur les capacités effectivement activées.
- [ ] **17.4** Visibilité sur l’occupation du contexte.
- [ ] **17.5** Visibilité sur les opérations de compactage.
- [ ] **17.6** Visibilité sur les erreurs et nouvelles tentatives.
- [ ] **17.7** Diagnostic des blocages.
- [ ] **17.8** Protection des données sensibles dans les traces.

## 18. Qualification et non-régression

- [ ] **18.1** Banc de tests avec le véritable CLI Claude Code.
- [ ] **18.2** Fournisseurs LLM synthétiques et déterministes.
- [ ] **18.3** Tests de fidélité du protocole.
- [ ] **18.4** Tests de boucles comportant plusieurs outils.
- [ ] **18.5** Tests de raisonnement entre les tours.
- [ ] **18.6** Tests de saturation et de compactage du contexte.
- [ ] **18.7** Tests d’interruption et de reprise.
- [ ] **18.8** Tests d’erreurs fournisseurs.
- [ ] **18.9** Tests d’exécution prolongée.
- [ ] **18.10** Lancer simultanément trois inférences Claude Agent pour A, B et C, avec le même propriétaire et le même modèle. Utiliser des marqueurs privés distincts dans les instructions, les souvenirs et trois fichiers de même chemin logique. Synchroniser les appels pour garantir leur chevauchement et rendre les résultats d’outils dans le désordre. Vérifier chaque requête LLM, parcours de fichiers, résultat et écriture. Mettre B en pause puis le reprendre selon 13.9 pendant que A et C poursuivent leur exécution. Tester séparément l’annulation de B et le rejet de ses réponses tardives. Aucun marqueur étranger ne doit apparaître. Contrôler aussi un fichier partagé autorisé à A et C et refusé à B.
- [ ] **18.11** Matrice de compatibilité des fournisseurs.
- [ ] **18.12** Qualification systématique des nouvelles versions du SDK.

### 18.13. Qualification de 18.10 du 23 décembre 2026

**Résultat partiel.** Aucun mélange détecté dans les cas exécutés. Garder 18.10 ouvert pour la pause réversible.

**Protocole.** Image locale Galaris `af7216651be0`, CLI Claude Code 2.1.353, serveur HTTP, passerelle, outils et PostgreSQL jetable réels, fournisseur Anthropic Messages simulé sur réseau interne. Trois agents synthétiques du même propriétaire utilisent le même profil et le même modèle. Le fournisseur attend les trois premières requêtes avant de répondre dans un ordre différent. Les horodatages SQL confirment le chevauchement pour les 13 séries. Les totaux incluent les essais de mise au point et les refus provoqués.

| Point | Observation |
|---|---|
| 18.13.1 | 39 Works, 40 tentatives Claude et 40 répertoires distincts. Sur 193 requêtes, aucun marqueur privé étranger dans les requêtes ou les résultats. Aucune discordance entre agent, Work, tentative et identifiant d’exécution dans les appels persistés. Aucun répertoire résiduel à la fin. |
| 18.13.2 | Catalogues respectifs de 23, 26 et 36 outils. Les trois propositions d’outils absents du catalogue de l’appelant ont échoué sans exécution. La lecture de Skills privées de même nom a renvoyé le contenu de leur propriétaire. Les demandes par identifiant de Skill étrangère ont été refusées. |
| 18.13.3 | Trois écritures de valeurs distinctes pour le même prédicat via `memory_remember`. Propriétaires et valeurs vérifiés en base. Les recherches ultérieures ont restitué uniquement l’URI attendue. Les lectures croisées de mémoire et de documents privés ont été refusées. |
| 18.13.4 | Trois répétitions avec les mêmes identifiants d’appels d’outils entre agents, le même dossier et trois documents homonymes. Chacun a vu son propre document. Seuls A et C ont vu et lu le document partagé. Sur 63 appels d’outils, 42 succès et 21 refus attendus. |
| 18.13.5 | Annulation de B après lecture d’une Skill pendant que A et C poursuivent leur exécution. Tentative B annulée, connexion fermée, réponse tardive écartée. A et C ont terminé. Dans un essai distinct, une erreur fournisseur avant tout outil a permis une relance de B avec ses propres données pendant l’exécution de A et C. |

**Limite constatée avant 18.15.** La pause active de B après lecture d’une Skill a renvoyé HTTP 409. Le [sélecteur de reprise](../../back/app/orchestration/work/native_recovery.rs) et la [mise en attente](../../back/app/orchestration/work/native_text/runtime/pause.rs) exigeaient le pilote `internal`. Le [traitement des outils Claude](../../back/app/mcp/native/console/work/dispatch.rs) conservait leurs reçus sans fournir le [contenu de reprise](../../back/app/orchestration/work/execution/checkpoint.rs) attendu. Après annulation, `resume` a laissé le Work en erreur et `retry` a renvoyé 409.

**Portée.** Qualification ponctuelle sur l’image indiquée. Elle ne couvre pas le stockage interne d’un fournisseur réel, les connecteurs de fichiers externes, la mémoire automatique native désactivée, ni toutes les révocations et combinaisons de droits. Aucun test automatisé permanent ajouté.

### 18.14. Pourquoi la reprise après annulation ne démarre pas

Dans le scénario 18.13.5, [l’annulation](../../back/app/orchestration/work/native_control.rs#L606) clôt le Work en `ERROR`, retire la pause et efface `native_retry`. La tentative devient `CANCELLED`. La route `resume` utilise le [lancement existant](../../back/app/orchestration/work/native_text.rs#L280) et peut donc renvoyer le Work inchangé sans nouvelle inférence. Pour une tentative `CANCELLED`, [la relance](../../back/app/orchestration/work/native_text/retry.rs#L140) exige une pause identifiée par `native_pause_by` et une référence à la tentative précédente en état `DISPATCH`. L’annulation ordinaire ne remplit pas ces conditions. Le refus intervient dans Galaris avant tout nouvel appel au CLI.

### 18.15. Mise en œuvre de 13.9

**18.15.1.** Pour un Work direct autonome, Galaris accepte la pause pendant une génération Claude active avec du budget restant. Une opération en cours, une attente d’autorisation ou un effet non confirmé excluent cette voie. La reprise devient disponible après clôture de la tentative et libération du bail.

**18.15.2.** Galaris ouvre un nouveau processus Claude Code avec le même agent, le même identifiant d’exécution, la requête validée et le budget restant. Il rouvre les reçus chiffrés de la tentative précédente, vérifie les droits et fournit au modèle les échanges d’outils dans leur ordre d’origine. La génération interrompue recommence. Le texte partiel et l’état privé du processus CLI ne sont pas restaurés.

**18.15.3. Qualification partielle du 23 décembre 2026.** Le [test de reprise Claude](../../back/app/orchestration/tests/work/native_router/claude/pause.rs) passe avec le CLI réel, un fournisseur simulé et PostgreSQL jetable. Trois pauses sur un Work direct, avant le premier outil, après lecture d’une Skill privée et après écriture mémoire. Redémarrage du worker pendant la dernière pause. Sur sept appels physiques, un seul agent, un seul identifiant d’exécution, un plafond de requêtes inchangé, une seule écriture mémoire et un coût cumulé conforme. Les résultats d’outils sont transmis dans l’ordre et le Work se termine en succès.

**18.15.4.** La qualification complémentaire de 18.16 couvre la concurrence, le redémarrage du serveur et la révocation d’une Skill.

### 18.16. Qualification avec un LLM réel du 23 décembre 2026

**18.16.1. Protocole.** Serveur Galaris reconstruit en environnement de test, PostgreSQL jetable, CLI Claude Code réel, données synthétiques. Le modèle configuré par défaut a renvoyé HTTP 404. Utilisation de DeepSeek V4.1 Flash (`accounts/fireworks/models/deepseek-v4p1-flash`) via Fireworks. Un relais contrôle les délais, vérifie les marqueurs et retient les requêtes à interrompre avant leur envoi au fournisseur. Les décisions d’outils et les réponses finales viennent du modèle réel.

**18.16.2. Concurrence et reprise.** Deux séries de trois Works directs, même propriétaire, même profil, même modèle et trois Skills personnelles de même nom. Chevauchement des trois premiers appels confirmé en SQL dans les deux séries. B est mis en pause après lecture de sa Skill, puis repris pendant que A et C ont chacun un appel ouvert. Deuxième pause de B après écriture mémoire. Après la fin de A et C, arrêt et recréation complète du conteneur serveur en conservant la base et les fichiers de run. B reste en pause, reprend sur demande et restitue sa valeur dans les deux séries. Une seule écriture par Work B, même identifiant d’exécution sur les trois tentatives.

**18.16.3. Résultats.** Dans la première série, A et C ont refusé de mémoriser une valeur qualifiée de privée. Cinq appels ont atteint la limite de 1 024 jetons du relais. Dans la seconde série, autorisation explicite de mémoriser une préférence synthétique et plafond du relais porté à 4 096 jetons. Trois réponses exactes, trois écritures distinctes sous les bons propriétaires. Aucun marqueur étranger détecté dans les requêtes contrôlées, les réponses finales ou les contenus mémoire. Aucune discordance observée entre agent, tentative et identifiant d’exécution.

**18.16.4. Révocation.** Sur un septième Work, désactivation de l’affectation de la Skill de B pendant la pause après lecture. La reprise a été acceptée par l’API, puis refusée par le worker avant tout appel modèle. Le Work passe en erreur d’autorisation et ne reste pas en pause.

**18.16.5. Limites.** La campagne ne démontre pas une isolation absolue. Restent à tester pour 13.9 la pause au dernier appel autorisé, pendant un effet externe et en plein flux de jetons du fournisseur. Les essais de parcours des fichiers partagés de 18.13 restent distincts de cette campagne.

### 18.17. Qualification de Deep et du menu « @ » du 23 décembre 2026

**18.17.1.** Sur PostgreSQL jetable, la soumission HTTP « @deep » a obtenu une réponse via le CLI Claude Code réel et un fournisseur OpenAI simulé. La fiche de catalogue était inactive. La connexion personnelle d’un autre utilisateur a été refusée. Celle du demandeur a permis la réponse. Aucune inférence sur un abonnement réel pour ce test.

**18.17.2.** Vérification HTTP des commandes disponibles avant et pendant Deep, du remplacement de demande et de la continuité de la session. Le serveur refuse explicitement « @approve », qui reste absent du menu. Le rendu est qualifié en 18.18.

### 18.18. File et affichage Deep du 23 décembre 2026

**18.18.1.** En développement, un serveur en veille pouvait répondre aux requêtes HTTP sans prendre les inférences. Après une relève, contrôler que le serveur désigné est actif via le proxy. La demande existante a abouti, sans renvoi manuel, avec un message sortant non vide et sans tour ordinaire.

**18.18.2.** Dans le chat interne et le panneau éditeur, vérifier le flux et la réponse finale unique. Sur mobile, enchaîner deux messages avant la première réponse. Un arrêt demandé reste visible comme interruption neutre. Conserver les erreurs HTTP et interruptions imprévues. Récupérer la réponse finale même en cas de perte de la notification de message.
## 19. Méthode de travail pour chaque sous-partie

| Étape | Travail |
|---|---|
| **19.1** | Étudier le fonctionnement natif de Claude Code et sa documentation officielle. |
| **19.2** | Examiner l’implémentation réelle dans Galaris. |
| **19.3** | Identifier les différences, limitations et dysfonctionnements. |
| **19.4** | Vérifier expérimentalement les hypothèses lorsque nécessaire. |
| **19.5** | Présenter les possibilités d’amélioration et leurs conséquences. |
| **19.6** | Décider ensemble de la solution à retenir. |
| **19.7** | Implémenter après demande explicite de Laurent. |
| **19.8** | Qualifier le résultat et conserver les garanties de non-régression. |

## 20. Ordre de travail recommandé

| Priorité | Parties | Objectif |
|---|---|---|
| **20.1** | 1 | Comprendre précisément ce que nous exécutons. |
| **20.2** | 2, 3 | Garantir la fidélité entre Claude Code et le LLM réel. |
| **20.3** | 4, 5, 6 | Optimiser les instructions, le contexte et le raisonnement. |
| **20.4** | 7, 8 | Fiabiliser le cœur de la boucle agentique. |
| **20.5** | 9, 10, 11 | Exploiter les ressources fournies par Galaris. |
| **20.6** | 12 | Exploiter les fonctionnalités natives avancées. |
| **20.7** | 13, 14, 15 | Garantir la continuité et la robustesse. |
| **20.8** | 16, 17 | Mesurer et optimiser le fonctionnement. |
| **20.9** | 18 | Consolider la qualification engagée dès le début. |
