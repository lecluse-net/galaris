# 0337 — Retirer les harnais managés

Statut : accepté — 10 décembre 2026.

Galaris conserve les harnais embarqués Pydantic AI (Python), Rig (Rust) et Claude Agent,
ainsi que les endpoints OpenAI Messages exploités indépendamment. Il n’installe ni ne
supervise de runtime d’agent distant. Le manager hôte, ses API et pages de paramètres, les
bridges Codex, DeepSeek Harness, Hermès et l’ancien bridge Claude conteneurisé sont retirés.
Codex OAuth et DeepSeek restent des fournisseurs LLM, indépendamment de l’exécution agentique.

`app.agent` garde la façade d’exécution. `app.harnesses` maintient le catalogue des endpoints
externes, leur sélection et les politiques d’exécution. Une sélection ne déclenche aucun effet
sur l’hôte. Les règles qui empêchent un changement pendant un travail non terminal demeurent.

Les deux moteurs embarqués partagent une politique de limites numériques, stockée sous
`internal` et versionnée ensemble. Si cette politique n’existe pas encore, la configuration
Claude sert de valeur de reprise. Les restrictions de capacités déjà enregistrées restent
propres à chaque moteur, et les harnais externes conservent leurs propres limites.

DbAdmin réaffecte les agents des harnais retirés au moteur interne. Un choix de moteur embarqué
déjà enregistré et les affectations externes valides sont conservés. Une sélection externe en
attente de destruction de l’ancien runtime peut être utilisée sans cette étape. Les autorisations
d’exécution encore actives des anciens runtimes sont révoquées. Les travaux, résultats, checkpoints
et historiques ne sont pas convertis en exécutions d’un autre driver. Les deux tables propres à
Hermès sont copiées et vérifiées avant d’être retirées du schéma public, dans le schéma d’archive
`galaris_retired_harnesses`.

La mise à niveau ne touche ni aux services ni aux volumes de l’ancien hôte. Leur arrêt et leur
archivage relèvent de l’opérateur. Les décisions antérieures portant sur le manager ou les
contrats des harnais managés restent des références historiques.
