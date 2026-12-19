---
type: initiative
title: "Galaris"
status: in-progress
documentation: true
---

# Initiative Galaris

Suivre les cinq chantiers engagés et les propositions encore à instruire.
Le découpage BMAD reprend les travaux ouverts au 19 décembre 2026.
Les fiches portent leur propre statut. Les références CAP identifient les
capacités de l’initiative et ne fixent aucune priorité produit.

## Capabilities

| Capacité | Épopée | Résultat à vérifier |
|---|---|---|
| CAP-1 | [Intégration VNC pour le contrôle des PC distants](tickets/epic-controle-distant-vnc/epic-controle-distant-vnc.md) | Pilote Wayland et contrôle RFB raccordés dans les sources. Compiler, tester le portail et vérifier la réception des JPEG par le modèle. |
| CAP-2 | [Conversation — identité, qualité des contenus et qualification du parcours](tickets/epic-fiabilisation-conversationnelle/epic-fiabilisation-conversationnelle.md) | Vérifier l’attribution des messages, la reprise après interruption et les effets distants pour chaque harnais pris en charge. Constituer une réserve indépendante. |
| CAP-3 | [Mémoire — extensions et expériences restantes](tickets/epic-amelioration-globale-memoire/epic-amelioration-globale-memoire.md) | Comparer le rappel sur des pièces jointes, des analyses incomplètes et des PDF scannés. Mesurer l’apport des embeddings et des rattachements aux sujets. |
| CAP-4 | [Lab IA — étalonnage, comparaisons et gardes](tickets/epic-lab-evaluation-mecanismes-ia/epic-lab-evaluation-mecanismes-ia.md) | Étalonner les juges sur des cas annotés et distinguer leurs variations de celles des candidats. Qualifier les comparaisons de modèles et les simulations Process. |
| CAP-5 | [Fluidité, droits effectifs et montée en charge](tickets/epic-fluidite-droits-et-montee-en-charge/epic-fluidite-droits-et-montee-en-charge.md) | Mesurer sous Rust la charge mixte à 30 puis 50 comptes, la résorption des files, la reprise et la restauration des droits. |

## Backlog

Les extensions partent de fonctionnalités déjà présentes. Les études conservent
les questions ouvertes. Chaque fiche reste à préciser avant sa mise en œuvre.

### Extensions

- [Événements et Dream après le pilote](../backlog/story-execution-evenements.md) — Mesurer la capacité sur la machine cible, vérifier chaque nouvelle vue et qualifier les extensions du registre Dream avec leur domaine.
- [Carte mémoire 3D — navigation multiechelle et placement précalculé](../backlog/story-graphe-memoire-multiechelle.md) — Préparer les générations en amont et lire par région. Distinguer les emplacements d’un même fichier et mesurer le passage aux grands volumes.
- [Conversations Deep sur un dépôt Code](../backlog/story-conversations-deep.md) — Qualifier les outils et les branches avec pièces jointes sur le dépôt ouvert, puis l’édition dans le terminal et le rattachement à une session existante.
- [Appels LLM — extensions de l'admission par fournisseur](../backlog/story-ordonnancement-llm-par-fournisseur.md) — Vérifier la provenance et les limites par transport et sur plusieurs serveurs. Mesurer l’attente sous charge et étudier les priorités par opération.
- [Petites applications intégrées à Galaris, créées par les agents](../backlog/story-programmes-documentaires-json.md) — Définir comment le lecteur autorise l’accès aux données, puis vérifier création, partage, persistance et modification par un agent.
- [Cartes mentales documentaires](../backlog/story-cartes-mentales-documentaires.md) — Préciser la création de thèmes et l’intégration des révisions dans Texte. Qualifier les échanges externes et les contenus complexes.
- [Lecteurs et exports des références documentaires](../backlog/story-affichage-des-references-documentaires.md) — Étendre les lecteurs spécialisés et vérifier les captures et exports par format, y compris après retrait d’un plugin ou d’un droit.
- [Extensions des plugins et publication du catalogue](../backlog/story-infrastructure-plugins-galaris.md) — Qualifier le montage des éditeurs, les nouveaux protocoles, l’isolation du code tiers, les schémas propres et la publication du catalogue officiel.

### Études

- [Actualisation des nomenclatures entre onglets et sessions](../backlog/spike-actualisation-nomenclatures-frontend.md) — Comment actualiser les catalogues Pinia entre onglets et rattraper les changements distants avec les signaux existants ?
- [Travaux et fusion des Objectifs](../backlog/spike-travaux-et-fusion-des-objectifs.md) — Quel suivi confier aux tâches Projet, aux Travaux et aux cycles d’Objectifs ? Comment reprendre les attentes et conserver les coûts et historiques ?
- [Répartition des modèles entre conversation, supervision et exécution](../backlog/spike-supervision-execution-llm.md) — Quel serait le coût de la répartition des rôles entre modèles sur un même corpus expérimental ?
- [Consolidation paramétrique — conception LoRA](../backlog/spike-consolidation-parametrique-lora.md) — Un adaptateur personnel apporte-t-il un gain mesurable tout en permettant la révocation et l’oubli ?
- [Cible prospective de Galaris](../backlog/spike-cible.md) — Quelles conditions de maturité pour la distribution publique, la collaboration, l’interopérabilité et l’exploitation à grande échelle ?

## Qualifications ouvertes

Le [serveur Rust](../decisions/0343-retire-python-server.md) assure désormais
l’ensemble du cycle de vie. Pour les vérifications restantes, partir du
[catalogue fonctionnel](../../docs/fr/dev/functional-tests.md) et des tests du domaine.
Les anciennes comparaisons avec le serveur Python ne mesurent plus la couverture actuelle.

- **Mise à niveau et restauration.** Sur une installation historique synthétique, vérifier
  deux convergences, les secrets, les droits révoqués, les fichiers et leurs versions.
  Après restauration, rouvrir les ressources via le proxy et examiner les diagnostics d’échec.
- **Exécution.** Vérifier les accords, les délégations et les notifications depuis
  le Chat et une tâche Projet sur les [parcours pris en charge](../decisions/0340-agent-execution-journal.md).
  Distinguer une tentative Rig historique d’un nouveau départ. Couper après
  écriture et avant réception du reçu, puis vérifier les coûts et l’unicité de
  l’effet après reprise. Pour Process et n8n,
  rejouer une annulation suivie de retours tardifs ou répétés.
- **Canaux et médias.** Vérifier les comptes externes, la perte d’accusé OneBot,
  les groupes Talk, les appels Matrix, le multimédia Telegram et les réponses WhatsApp.
  Conserver l’URI d’origine, les droits actuels et une seule livraison après reprise.
  Pour les [messages vocaux](../../back/app/mcp/native/audio_message.rs), vérifier
  séparément le choix du salon externe et du compte destinataire.
- **Éditeurs distants.** Reconnecter une session après mise à niveau ou interruption
  en conservant les modifications et en revérifiant les droits sur le dépôt.
- **Droits et reprise.** Rejouer l’expiration d’une session navigateur pendant
  un accord, le retrait d’une autorisation OAuth ou MCP, la révocation d’un
  partage hérité et la reprise de l’indexation documentaire. Vérifier les
  accès au moment de livrer le résultat.
- **Performance.** Les mesures SQL encore ouvertes figurent dans
  l’[audit d’optimisation](../audits/optimisation-generalisee/README.md#travaux-ouverts).

### Observation de la première mission

Sur un compte de démonstration, proposer à une personne qui découvre Galaris
« Demandez à un agent de préparer une liste pour un pique-nique. Quittez la conversation,
puis retrouvez sa réponse. » La laisser choisir son chemin. Consigner anonymement
si elle retrouve la réponse sans aide et, le cas échéant, la première difficulté
observée et le moyen de la reproduire.

## Périmètre des campagnes

La [campagne de novembre](../audits/2026-11-16-improvement-continuation.md)
couvre les qualifications, les corrections démontrées et les simplifications
de l’existant. Tout nouveau mécanisme applicatif demande un accord explicite.
Les expérimentations du Lab ne donnent aucune autorisation de déployer une
supervision automatique des Travaux.

### Essai sur deux chantiers indépendants

Pour deux demandes livrables séparément, consigner le résultat attendu et le lien
vers chaque compte rendu. Comparer les dépendances qui ont retardé la livraison,
les vérifications qui ont permis de trancher et les causes de reprise. Après la
seconde réception, noter la décision dans son compte rendu et retirer ce suivi.
