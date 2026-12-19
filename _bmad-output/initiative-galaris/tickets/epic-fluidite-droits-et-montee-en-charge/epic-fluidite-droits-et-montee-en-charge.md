---
type: epic
title: "Fluidité, droits effectifs et montée en charge"
status: in-progress
refined: false
documentation: true
parent: initiative-galaris
covers: ["CAP-5"]
---

# Fluidité, droits effectifs et montée en charge

Pendant qu’une mission lance plusieurs agents et outils, une autre personne doit pouvoir ouvrir un document, envoyer un message, suivre la progression et demander un arrêt. Le travail admis reste identifiable pendant une panne et retrouve une issue explicite après redémarrage. La capacité se juge au nombre de missions correctement terminées, à la réactivité de l’interface et au coût serveur par réussite.

## Mesurer la capacité du serveur Rust

Les mesures de novembre portaient sur l’ancien serveur. Refaire la référence
sur la même machine et le même jeu de données avant de comparer deux configurations
Rust. Distinguer les sessions Chromium des clients API et relever séparément
l’attente avant admission, avant exécution et avant le premier texte.

Construire un parcours combinant conversation et délégation, appels MCP concurrents, recherche documentaire, lecture de pièces jointes, suivi temps réel et annulation. Comparer un utilisateur avec 1, 4 et 8 travaux, puis 10, 30 et 50 utilisateurs actifs. Distinguer des agents différents et plusieurs travaux du même agent. Exercer un stockage synthétique ancien, une bibliothèque densément partagée et un serveur au repos. Fixer matériel, quotas, volume, taux d’arrivée et durée. Alterner témoin et candidat sur plusieurs répétitions. Un fournisseur simulé à latence fixe isole Galaris, puis un fournisseur réel sur une campagne autorisée qualifie le bout en bout.

| Question | Mesures à conserver par palier |
|---|---|
| L’interface répond-elle pendant les travaux ? | p50/p95/p99 de navigation, lecture, envoi et accusé d’arrêt. Mesurer séparément premier texte, arrêt effectif, erreurs et reconnexion |
| Où part le temps d’une mission ? | Attente d’admission, préparation MCP et contexte, premier appel modèle, outils, checkpoints, livraison et durée totale. Succès métier, qualité sur corpus identique, coût et jetons par réussite |
| Quelle ressource sature ? | CPU et retard de boucle par processus, RSS pendant la charge et après retour au repos, attente du pool SQL, requêtes et lignes par opération, verrous, I/O, octets HTTP/WebSocket et recalculs côté navigateur |
| La capacité est-elle durable ? | Débit d’arrivée et de sortie, âge du plus ancien travail par classe et propriétaire, taux de reprises, mémoire et temps de vidange après le pic |

Cibles initiales à calibrer avec la référence sur l’hôte retenu : à 30 utilisateurs actifs, p95 des lectures interactives ordinaires sous 300 ms et des accusés d’envoi ou d’arrêt sous 500 ms. Fixer à partir du pilote un budget de propagation des droits, de reprise après panne et de mémoire par worker. Tenir une charge stable pendant au moins une heure et répéter plusieurs vagues avec retour au repos. Publier dispersion et saturation observée à 50 utilisateurs. Toute mesure de gain inclut la qualité des résultats et le travail effectivement terminé. [Contrats fonctionnels](../../../../docs/fr/dev/functional-tests.md)

## Parcours à comparer

- **MCP et fichiers.** Comparer le premier montage et la réouverture avec huit
  démarrages simultanés. Vérifier la liste des outils, les limites par agent et
  la révocation d’une connexion entre découverte et exécution.
- **Partage.** Comparer les [droits effectifs](../../../decisions/0339-effective-sharing-access.md)
  et les sources de droits lors d’un changement d’équipe, d’une restauration et
  d’une suppression. Inclure les [pièces jointes](../../../../back/tests/dbadmin/file-access.sql)
  accessibles par plusieurs ressources et leur dernière révocation.
- **Chat et Travaux.** Avec un observateur lent puis déconnecté, vérifier le retour
  des connexions PostgreSQL au pool, la reprise par curseur, les commandes d’arrêt
  et la réception du résultat. Mesurer les relectures de listes et les notifications
  hors du salon affiché.
- **Traitements de fond.** Mesurer la progression de Dream, de l’indexation et des
  autres files sous charge interactive. Suivre la [campagne événementielle](../../../backlog/story-execution-evenements.md)
  pour les priorités et les baux. Vérifier les plafonds partagés lors d’une reprise
  sur un autre exécuteur avant de décider d’une éventuelle séparation des workers.

Exemple de réception de bout en bout. Une utilisatrice dispose d’un accès direct en lecture et peut aussi éditer grâce au partage du dossier avec son équipe. Elle quitte l’équipe pendant qu’un document est ouvert. Sa prochaine sauvegarde est refusée, le document reste lisible et sa ligne projetée passe à `can_write = false`. La suppression ultérieure du partage direct le retire de la liste et de la recherche. Répéter avec un agent déjà engagé dans un travail et un appel d’outil préparé avant la révocation.

## Qualifier les pannes avant chaque bascule

| Injection en environnement isolé | Résultat observable exigé |
|---|---|
| Arrêt brutal d’un worker avant prise, après prise ou pendant l’attente d’un enfant | Une demande acquittée reste retrouvable. Reprise au bon checkpoint après libération ou expiration du bail. Une pause utilisateur et une annulation restent effectives |
| Perte du worker entre appel externe, effet et reçu, ou après commit avant réponse | Utiliser la clé d’idempotence ou rechercher le reçu distant. En cas d’effet indéterminé, suspendre pour réconciliation. Vérifier avec un compteur d’effets distant que la reprise conserve les effets acquis |
| Fournisseur LLM, bridge ou MCP indisponible, lent ou intermittent | Délai borné, attente explicite et retries maîtrisés. Une panne d’un fournisseur laisse l’interface et les autres fournisseurs utilisables. La reprise produit au plus un résultat terminal, sans événement ultérieur |
| PostgreSQL indisponible, commit d’issue inconnue, puis retour | Aucune admission ou révocation annoncée avant preuve durable. Retrouver la commande par son identité avant toute nouvelle tentative. Contrôler connexions, reprise des files et cohérence des droits |
| Arrêt complet du serveur avec missions, reconstructions et autorisations en cours | Redémarrer à froid depuis les sources durables. Perdre les caches mémoire reste supporté. Rétablir settings, catalogues, leases, contrôles et notifications dans un ordre vérifié. Contrôler l’absence de doubles listeners et de tempête de reconstructions |
| Sauvegarde puis restauration sur une instance vierge | Restaurer base, données et sauvegarde séparée des fichiers au point de cohérence documenté. Vérifier contenus, références binaires, droits et journaux. Réconcilier les effets externes survenus après le point restauré avant de rouvrir les exécuteurs |

Chronométrer l’indisponibilité de l’interface, la reprise du premier travail et la résorption de la file. Fixer des objectifs de reprise et de perte admissible selon le scénario : redémarrer sur stockage intact et restaurer une sauvegarde datée ont des garanties distinctes. Vérifier les signaux de santé, le motif précis d’un blocage et la conservation locale des preuves d’échec même si la télémétrie est coupée. N’utiliser que des jeux synthétiques et des services de test pour les injections.

## Bascule, retour et décision de capacité

Pour chaque lot, conserver une référence reproductible, documenter les consommateurs et exécuter les tests ciblés du contrat modifié, puis le parcours assemblé. Introduire les lectures optimisées progressivement par domaine ou rôle. Prévoir le retour au calcul de droits canonique, la reconstruction à froid des catalogues et le retour à un exécuteur unique après drainage et transfert des baux. Répéter ce retour pendant une mission et après une révocation.

Étendre un lot après vérification des résultats métier, des permissions, de la tenue sous charge et de la reprise. Consigner une divergence de droits, un double effet, une perte de commande acquittée, un état terminal modifié ou une file qui croît durablement comme cause de suspension de la bascule. Publier pour le matériel qualifié le nombre d’utilisateurs actifs, les missions/minute, les limites de chaque fournisseur, le coût par réussite, les délais de reprise observés et le premier point de saturation. Ces données détermineront quel rôle renforcer ensuite.
