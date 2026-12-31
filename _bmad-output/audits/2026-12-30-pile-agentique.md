# Audit à mener sur la pile agentique

Demande recueillie dans la nuit du 29 au 30 décembre 2026. Prévoir une
journée pour suivre la pile complète, module par module, sur données synthétiques.
Pour chaque module, relever ses dépendances et la possibilité de le compiler
séparément avant de décider de son découpage. Les modifications de la pile
sont reportées à cette revue.

1. Suivre une demande Chat avec plusieurs images puis une exécution Work.
   Relever les responsabilités réelles depuis le choix du profil et du modèle
   jusqu’au prompt système, au message utilisateur et aux déclarations transmises.
2. Comparer les listes d’outils et de skills à froid puis à chaud pour un même
   agent. Vérifier les changements de configuration, la séparation Chat et Work
   et le partage VNC activé puis désactivé entre deux conversations.
3. Recenser les appels directs à Rig et Claude Agent en dehors de la pile.
   Vérifier que seule la couche haute choisit et appelle l’adaptateur du moteur
   et que Chat et Work utilisent le même contrat de flux et de résultat.
   Identifier chaque dépendance au salon, aux droits et au stockage dans le
   pilote et dans la boucle d’inférence. Distinguer la préparation de haut
   niveau, l’exécution du modèle et la validation des effets.
4. Suivre les blocs diffusés, le résultat terminal, les erreurs, les reprises,
   les annulations et la publication. Vérifier les pilotes Rig et Claude,
   y compris Deep. Rejouer les accès concurrents et les refus réels.

Pour chaque écart, conserver le point d’entrée, la preuve reproductible et
l’effet visible. Séparer les constats des changements proposés.

Points de départ dans le code

- [Choix du modèle et prompt de conversation](../../back/app/conversation/text_admission.rs)
- [Préparation du catalogue](../../back/app/agent/execution/catalogue.rs)
- [Outils et skills configurés](../../back/app/services/tools.rs)
- [Liaison des opérations MCP](../../back/app/mcp/native.rs)
- [Admission et flux](../../back/app/llm/worker.rs)
- [Pilote Rig](../../back/app/llm/rig.rs)

Deux appels directs à `ClaudeExecution::configured` sont déjà identifiés dans
[Conversation](../../back/app/conversation/execution/claude_queue.rs) et
[Work](../../back/app/orchestration/work/native_text/runtime.rs). Suivre ces chemins séparément
et repérer les lectures qui contournent encore les services de référentiels.
