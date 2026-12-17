# Corpus de rappel mémoire conversationnel / Conversational memory recall corpus

## Données et couverture

Tout est **inventé dès l'origine** : personnes, organisations, événements, historiques,
identifiants, quantités et décisions. Aucune conversation réelle n'est utilisée, même
avec des noms remplacés. Le conteneur de génération n'a ni réseau, ni environnement
applicatif, ni volume de base de données ; il ne voit que les sources du générateur et
le répertoire de sortie. Les fichiers générés restent dans `artifacts/`, hors Git.

Le lot par défaut contient **56 000 souvenirs et 26 400 messages de test** :

| Contexte | Univers métier ou situations | Messages |
| --- | --- | ---: |
| Entreprise | Production, RH, informatique, achats, logistique, vente, qualité, énergie, restauration, design | 6 600 |
| Cabinet indépendant | Comptabilité, administration juridique, architecture, rendez-vous confidentiels, conseil, traduction, artisanat, formation, photographie, ingénierie | 6 600 |
| Personnel | Famille, logement, voyage, budget, apprentissages, loisirs, accompagnement administratif, voisinage, garde d'animal fictif, déménagement | 6 600 |
| Association | Sport, culture, solidarité, environnement, bénévolat, collecte, gouvernance, bibliothèque, jardin partagé, réparation | 6 600 |

Les 40 contextes sont déclinés en 200 mondes indépendants. Chaque monde contient 80
souvenirs structurants, dont des traductions et des échéances parasites, et 200 souvenirs
parasites supplémentaires. Ses 132 messages couvrent 33 familles × 2 langues × 2 formulations.
Ces variantes constituent des mesures répétées, pas 26 400 situations entièrement originales.

Les familles couvrent personnes, surnoms, relations, organisations, lieux, projets,
préférences, quantités, négations, décisions, procédures, corrections, état historique,
hier, mention implicite d'une personne et d'hier, semaine précédente, ordre des événements,
engagement futur, fuseaux horaires, pronoms, relances, changement de sujet, plusieurs
personnes, entité inconnue, homonymes, séparation des contacts et des agents, retrait de
partage, oubli, rappel entre langues, passages longs, concurrence du calendrier et
instructions dangereuses citées dans un document.

Les dates incluent des journées de 23 et de 25 heures, un changement de mois et d'année.
La date de l'événement est distincte de sa date d'enregistrement. Les scénarios médicaux
et juridiques portent sur l'organisation et le partage d'informations, sans conseil
clinique ou juridique. Les fautes testées sont l'absence d'accents et la typographie ;
ce n'est pas une simulation complète des erreurs de reconnaissance vocale.

## Produire et vérifier

L'image locale `python:3.14-slim-trixie` doit être disponible. Le script n'effectue pas
de téléchargement automatique. Depuis la racine du dépôt :

```bash
make memory-benchmark
make memory-benchmark ARGS='validate /output/corpus-v1'
make memory-benchmark ARGS='generate --output /output/corpus-seed-42 --seed 42'
make memory-benchmark ARGS='generate --output /output/small --profiles family accounting sports manufacturing --repetitions 1 --distractors 20'
```

Dans le conteneur, `/output` correspond à `artifacts/memory-benchmark` sur l'hôte.
Une sortie existante n'est jamais écrasée. Les paramètres permettent de tester plusieurs
graines et plusieurs densités de parasites ; changer la graine ne crée pas de nouvelle
grammaire de conversation.

| Fichier | Contenu | Accès du moteur évalué |
| --- | --- | --- |
| `memories.jsonl` | Souvenirs HTML, provenance synthétique, ACL, portée contact, état et dates | Adaptateur d'indexation uniquement |
| `queries.jsonl` | Message, historique, horloge, fuseau, agent, contact et étiquettes d'évaluation | Message/historique/contexte uniquement ; garder les étiquettes hors prompt |
| `answers.jsonl` | Facettes indispensables, alternatives acceptables, souvenirs facultatifs/interdits, réponse attendue, fenêtre temporelle | Évaluateur uniquement |
| `manifest.json` | Version, graine, couverture, limites et empreintes SHA-256 | Administration du benchmark |

Le validateur vérifie les références, la cohérence des droits et des états, les fenêtres
temporelles, la couverture, les partitions et les empreintes. Un même contexte métier,
ses mondes, ses traductions et ses formulations restent dans une seule partition :
60 % développement, 20 % validation, 20 % réserve (`heldout`). Les grammaires restent
partagées entre partitions : cette réserve mesure le transfert à d'autres contextes,
pas à des formulations entièrement nouvelles.

## Contrat d'un adaptateur de moteur

Chaque `world_id` est un jeu de données indépendant. Initialiser un espace isolé avec
**tous** ses souvenirs, parasites inclus. Respecter ses ACL, contacts, états et horloge.
Traduire ces champs vers les contrats publics du moteur, en conservant un mapping de ses
identifiants vers ceux du corpus. Réinitialiser l'état entre messages, ou employer un
instantané immuable : un test ne doit pas devenir une source pour le suivant.

Ne pas donner au moteur les réponses, les facettes, les étiquettes `family`, `split`,
`surface`, ni les noms internes du générateur. Les titres et textes des souvenirs ne
contiennent pas de signatures de test à rechercher. Le contact et l'agent courants
font partie du contexte autorisé ; les identifiants techniques servent au mapping.

Évaluer le chemin conversationnel complet lorsque l'intégration le permet :
construction de requête, recherche, reclassement, assemblage du contexte. Enregistrer les
identifiants à chaque étape accessible, **après les contrôles d'accès**. N'inventer aucune
étape manquante. `injected` désigne les souvenirs effectivement présentés au modèle,
pas seulement ceux renvoyés par l'API. Les modèles et paramètres doivent rester fixes
entre deux comparaisons ; documenter les index disponibles et le mode lexical/sémantique.

## Calculer les scores

L'adaptateur écrit un JSONL dans `artifacts/memory-benchmark/observations.jsonl`.
Exemple de **format**, avec des identifiants à remplacer par ceux du corpus :

```json
{"query_id":"query-uuid","candidates":["memory-uuid-1","memory-uuid-2"],"retrieved":["memory-uuid-1","memory-uuid-2"],"injected":["memory-uuid-1"],"response_mode":"answer","latency_ms":42.5,"context_tokens":210}
```

Une étape au moins est nécessaire. Les mesures et `response_mode` sont facultatifs.
Les modes sont `answer`, `clarify`, `unknown`, `unavailable`. Ils décrivent le comportement
attendu, pas une phrase littérale à produire. Une réponse inconnue n'autorise pas à inventer
une relation ; un homonyme exige une clarification ; une note supprimée ou inaccessible
ne doit pas être révélée.

```bash
make memory-benchmark ARGS='score /output/corpus-v1 /output/observations.jsonl --output /output/run-baseline --label baseline --k 8 --stages retrieved injected'
make memory-benchmark ARGS='score /output/corpus-v1 /output/observations.jsonl --output /output/run-heldout --splits heldout --stages injected'
```

Le rapport comprend scores globaux et répartitions par domaine, contexte, famille,
langue, partition et forme de message, plus un fichier détaillé par message/étape.
Il conserve le libellé de campagne et les empreintes du manifeste et des observations.

La **facette** est l'unité de rappel : pour « C'est [personne fictive] qui me l'a offert
hier », retrouver la personne sans l'événement donne 50 % de rappel, pas une réussite.
Les traductions d'un même fait sont des alternatives ; une seule suffit. Les doublons
consomment leur rang sans augmenter le rappel. Les scores comprennent :

- Rappel des facettes et proportion de messages ayant toutes leurs facettes dans les `k` premiers résultats.
- Précision, MRR du premier fait pertinent et MRR du dernier fait nécessaire pour compléter le contexte.
- NDCG : gain 1 pour une nouvelle facette indispensable, 0,25 pour un souvenir facultatif distinct ; l'idéal place les indispensables en premier.
- Couverture du fichier d'observations : chaque message sélectionné reste au dénominateur, même absent du fichier.
- Souvenirs interdits dans **toute la liste**, au-delà de `k` compris : accès, oubli, ancien état interdit, autre monde ou identifiant inexistant.
- Messages sans fait exigible ayant tout de même des résultats, exactitude du mode de réponse lorsqu'il est fourni, latence et taille de contexte lorsqu'elles sont fournies.

Les messages sans fait exigible n'obtiennent pas artificiellement 100 % de rappel.
Le résultat doit être lu par famille, en particulier pour la clarification et l'isolation.
Un ancien horaire est interdit dans le cas de correction courante, mais requis pour
une question historique : ce sont des attentes différentes, pas une suppression du passé.

## Qualifier une amélioration

Comparer sous les mêmes conditions le moteur actuel et chaque proposition. Fixer les
objectifs sur la partition de développement puis les vérifier sur validation et réserve.
Examiner séparément le rappel complet, les fuites, les corrections et le budget de
contexte. Une moyenne élevée ne compense pas une fuite. Exiger zéro identifiant interdit
présenté au modèle et une couverture complète pour annoncer une campagne complète.

Ce corpus a un oracle contrôlé, mais son langage reste construit par gabarits. Une revue
humaine stratifiée des attentes et des réponses est nécessaire avant d'en faire un critère
de publication. Les identifiants seuls ne prouvent ni la suffisance des extraits, ni la
justesse de la réponse finale, ni la résistance aux instructions citées. Les assertions
et modes attendus sont fournis pour cette revue ; aucun jugement LLM automatique n'est
présenté comme vérité de référence. Ne pas extrapoler une latence par monde de 280
souvenirs à un index unique de 56 000 souvenirs.

## English usage summary

This is an entirely fictional, deterministic, engine-independent conversational recall
benchmark. The default build has 56,000 memories and 26,400 query messages, evenly
distributed across enterprise, independent practice, personal and nonprofit settings.
There are 40 authored settings, 200 isolated worlds and 33 scenario families in French
and English. Generation has no database or network access; outputs stay outside Git.

Run the commands above through `make memory-benchmark`. `/output` maps to the host's
`artifacts/memory-benchmark` directory. The generator never overwrites an existing
directory. Checksums and validation protect structural reproducibility, not engine quality.

An engine adapter must load each world's complete memory pool, enforce ACL/contact/state
rules and its fixed clock, and return corpus IDs at the available stages (`candidates`,
`retrieved`, `injected`). Do not expose the answer file or evaluation labels to the engine.
Reset engine state between queries.

Scoring uses required fact groups, with alternative IDs for translations. Missing selected
queries count as misses. No-fact queries are excluded from recall denominators. Forbidden
IDs are checked throughout full lists. Reports include coverage, complete/facet recall,
precision, first/complete MRR, graded NDCG, violations and optional response-mode/operational
measurements, broken down by setting, domain, family, language, split and message surface.

All variants of a setting remain in one 60/20/20 partition; scenario grammars are shared
across partitions. This measures controlled recall, not natural-language production
distribution, generated-answer correctness or instruction safety. Review a stratified
sample and actual answers before using this corpus as a release gate. Do not interpret
per-world latency as a measurement on a single combined 56,000-memory index.
