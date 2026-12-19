---
type: story
title: "Conversations Deep sur un dépôt Code"
status: draft
refined: false
documentation: true
---

# Conversations Deep sur un dépôt Code

Le [contrat de session](../decisions/0305-deep-harness-sessions.md) et la
[continuité Claude](../decisions/0333-claude-deep-continuity.md) décrivent le dialogue
et le suivi d’activité. Les [harnais managés ont été retirés](../decisions/0337-retire-managed-harnesses.md).
Distinguer les capacités de Rig, de Claude Agent et des endpoints OpenAI Messages.

## Reste à qualifier

1. **Dépôt ouvert.** Reprendre les scénarios [Claude avec SSH](../../back/app/conversation/execution/tests/claude_checkout.rs)
   et [redirection en cours de réponse](../../back/app/conversation/execution/tests/steering.rs).
   Vérifier leur combinaison avec les outils soumis à accord, les notes persistantes
   chiffrées et les branches contenant une pièce jointe. Contrôler à nouveau les
   droits avant le départ d’un tour mis en file. Un remplacement du dépôt au même
   chemin doit invalider le contexte.
2. **Terminal natif.** Depuis le même dépôt autorisé, éditer un fichier synthétique
   dans le terminal, suivre la commande et son résultat dans le Chat puis retrouver
   le changement dans Code. Vérifier l’arrêt, la déconnexion, la reprise du flux
   et le refus après retrait des droits. Une interruption ne doit pas répéter
   une commande dont l’effet est incertain.
3. **Terminal existant.** Distinguer la reprise de l’historique d’un harnais du
   rattachement à une session déjà ouverte. Vérifier l’identité du terminal,
   du compte et du dépôt. Une session indisponible ne doit jamais conduire à
   piloter un autre terminal. Qualifier chaque adaptateur sur ses capacités réelles.

## Garanties à conserver

Le [contrôle du dépôt](../../back/app/conversation/deep_checkout.rs) lie le tour
à son contexte d’admission. Conserver l’identité de la demande, le rôle et la
provenance des appels LLM lors d’une reconnexion. Changer de dépôt ne doit pas
transmettre les consignes, les reçus ou les octets d’une autre session.
Une branche reprend les échanges autorisés jusqu’à la réponse choisie.
L’arrêt de la session native et la fermeture du flux d’affichage restent distincts.
