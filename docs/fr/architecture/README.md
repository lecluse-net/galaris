<p align="right"><strong>Français</strong> · <a href="../../en/architecture/README.md">English</a></p>

# Architecture de Galaris

Ce répertoire complète le [guide développeur](../dev/README.md) avec deux formes de
connaissance : les invariants expliqués par des humains et une cartographie reconstruite
automatiquement depuis le code.

Le serveur installé est `back`. Ses modules sont déclarés dans
`back/modules.rs`.

## Parcours conseillé

| Besoin | Document |
|---|---|
| Comprendre les règles non négociables | [Invariants](invariants.md) |
| Suivre un travail et son driver | [Exécution agentique](flows/agent-execution.md) |
| Suivre un message et son bridge | [Messagerie](flows/messaging.md) |
| Intégrer une conversation et ses outils | [Conversations intégrées](flows/conversations.md) |
| Auditer le Messenger interne | [Validation architecture et données](chat-validation.md) |
| Comprendre session, rappel et consolidation | [Mémoire](flows/memory.md) |
| Comprendre l’entretien opportuniste en arrière-plan | [Dream](flows/dream.md) |
| Suivre un workflow métier et son moteur | [Processus](flows/process.md) |
| Suivre une génération média ou une opération du Lab | [Multimédia](../components/multimedia.md) et [Lab IA](ai-lab-evaluation.md) |
| Comprendre les calendriers et leurs déclenchements | [Calendriers](flows/calendar.md) |
| Comprendre les sessions et sorties du navigateur | [Navigateur](flows/browser.md) |
| Comprendre les fichiers, médias et ressources | [Médias et ressources](flows/media-resources.md) |
| Comprendre les scores, rubriques et biais du Lab IA | [Évaluation du Lab IA](ai-lab-evaluation.md) |
| Vérifier les états durables | [Machines d’état](state-machines.md) |
| Trouver modules, routes, tables et outils | [Cartographie générée](generated/project-map.md) |
| Relier menus, écrans, routes et droits du frontend | [Navigation frontend](frontend-navigation.md) et [carte des menus](generated/navigation.md) |
| Comprendre pourquoi une frontière existe | [Décisions](../../../_bmad-output/decisions/) |
| Évaluer une proposition encore non livrée | [Initiative BMAD](../../../_bmad-output/initiative-galaris/initiative-galaris.md) |

## Ce qui fait foi

La cartographie générée est un index statique, pas une spécification métier. L’ordre de
confiance reste : contrats et tests, configuration, guide développeur et décisions acceptées,
cartographie générée, puis fiches BMAD.

Les fichiers de `generated/` ne sont jamais édités à la main :

```bash
make project-context
make project-context-check
make architecture-check
```

Le premier reconstruit les sorties JSON et Markdown. Le deuxième détecte une dérive. Le
troisième vérifie également les frontières de dépendances, les compétences, les documents requis
et les liens entre l’initiative BMAD, ses épopées et le backlog.

Les capacités de module sont déduites des fichiers source. Les répertoires vides et caches
locaux ne changent pas la cartographie : un instantané Git doit produire les mêmes résultats.

La cartographie estime les dépendances, les cycles directs et les composantes
fortement connexes de Rust et TypeScript/Vue. Le contrôle Rust vérifie les frontières
de `core` et la dépendance d’Agent envers Work. Après réduction des dépendances ou
cycles du frontend, `make architecture-baseline` met à jour `front/architecture-baseline.json`.
Une augmentation ne doit être acceptée qu'avec une justification d'architecture explicite dans
la revue et, si la frontière durable change, une décision.

## Maintenir cette connaissance

- Modifier un état ou une transition : mettre à jour `state-machines.md` et son test de matrice.
- Modifier un flux inter-domaines : mettre à jour le fichier de `flows/` correspondant.
- Changer une frontière durable : ajouter ou amender une décision dans `_bmad-output/decisions/`.
- Ajouter un module, une route, un modèle, un outil MCP, un setting ou une page : régénérer la
  cartographie.
- Retirer une dépendance ou un import privé : réduire le manifeste et la baseline, sans rétablir
  leur ancien plafond.
- Pour suivre une évolution, mettre à jour sa fiche BMAD. Chaque fiche publiée avec `documentation: true` doit figurer dans l’initiative.
