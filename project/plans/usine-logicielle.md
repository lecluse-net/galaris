# Usine logicielle pour l’amélioration de Galaris

Statut `design` · 2 décembre 2026.

**Reprise après la fin de la [réécriture Rust](migration-progressive-rust.md).** Pendant
la migration, ce plan conserve la conception. Aucun prototype, essai ni chantier
d’implémentation n’est engagé. À la reprise, vérifier les contrats et les capacités
effectives du backend migré avant de choisir le raccordement. Le premier résultat à
obtenir sera un dossier synthétique traité de bout en bout, du Chat au verdict consultable.

## But et périmètre

Faire de Galaris le pilote d’une petite chaîne de service qui traite seule ses dossiers
courants et sollicite un humain pour une question ou une décision précise. L’usine
logicielle est le premier cas d’usage envisagé. Elle doit d’abord qualifier une
régression de Galaris, puis, dans des lots distincts, préparer un correctif, le faire
vérifier indépendamment et proposer une pull request (PR).

Le pilote porte sur **une famille de régressions non critiques**, avec un lancement
depuis le Chat en développement. La génération de correctifs, le déclenchement
automatique depuis un backlog, les PR, la fusion et le déploiement n’en font pas partie.
L’auto-apprentissage des procédures personnelles des agents reste distinct de
l’évolution du logiciel Galaris.

## Socle à requalifier après le portage

| Capacité repérée pendant la migration | Rôle proposé dans le pilote |
|---|---|
| [Processus natifs](../../docs/fr/user/internal-processes.md) | Admettre le dossier, garder ses variables et son historique, enchaîner les activités, appliquer la règle de verdict et attendre une réponse humaine si nécessaire. Ne pas envelopper une commande seule dans un Processus. |
| [Tâches et exécution agentique](../../docs/fr/architecture/flows/agent-execution.md) | Interpréter le ticket et proposer un scénario autorisé. La tâche conserve sa progression et son résultat, sans pouvoir certifier elle-même la reproduction. |
| [Console](../../back/app/console/mcp.py) et [reprise d’exécution](../../back/app/console/tests/test_durable_operations.py) | Candidat de départ pour exécuter un test sur une cible dédiée. `console_start` lance une commande durable si le helper le permet et `console_poll` suit le même `run_id`. Vérifier les droits, la distinction entre lancement et observation et la récupération après réponse perdue. |
| [Lab IA](../../docs/fr/architecture/ai-lab-evaluation.md) et [workflow Quality](../../.github/workflows/quality.yml) | Plus tard, le Lab pourra compléter les contrôles de comportement agentique. Les contrôles rapides d’une PR ne valent pas exécution de la suite fonctionnelle complète ou du parcours touché. Vérifier les jobs réellement exécutés. |

Le maillon à démontrer est le rattachement **du résultat du bon scénario sur le bon
commit au bon dossier**, y compris après interruption. Un reçu Console peut attester
l’exécution d’une commande et son code de sortie. Il ne prouve pas à lui seul que le
test a observé le défaut attendu. Partir d’un script de test approuvé qui produit un
résultat structuré. N’ajouter un adaptateur que si le parcours révèle une lacune du
contrat existant. Ne pas introduire de nouveau moteur, d’exécuteur générique ou de
nouveau module pour le pilote sans besoin démontré.

## Parcours pilote — qualifier une régression

1. **Admettre le dossier.** Recevoir une référence de ticket, le comportement attendu,
   le symptôme et la révision à qualifier. Si une donnée indispensable manque, la
   demander dans le Chat et reprendre la même exécution lorsqu’elle arrive.
2. **Choisir le scénario.** L’agent sélectionne un identifiant dans un catalogue borné
   de tests synthétiques approuvés. Commencer par un cas du
   [registre des régressions](../regressions.json), par exemple une réponse tardive de
   lancement qui ne doit pas écraser le résultat d’un Processus déjà terminé. Sans
   correspondance, demander un arbitrage au lieu d’inventer une commande.
3. **Exécuter et corréler.** Lancer le test sur le commit exact dans un environnement
   isolé, sans secrets de production. Corréler l’activité, le scénario, la révision du
   scénario, le commit et l’identifiant durable d’exécution. Le script rend un résultat
   structuré et une référence aux journaux. Si la réponse se perd, rechercher
   l’exécution d’origine. Si elle reste incertaine, ne pas la relancer aveuglément.
4. **Décider et restituer.** Le Processus vérifie la provenance et le contenu du reçu,
   puis rend un verdict déterministe. Une assertion qui observe le défaut attendu donne
   **reproduit**. Un scénario valide exécuté jusqu’au bout sans observer le défaut donne
   **non reproduit sur ce scénario et ce commit**. Une panne, un reçu absent ou incohérent
   et une exécution incomplète donnent **inconclusif**. L’humain n’est sollicité que si
   une information ou un choix lui revient. Sa réponse poursuit le dossier existant et
   ne remplace jamais une preuve d’exécution.

Le **Processus** possède le dossier et le verdict. La **Task** possède le travail de
l’agent. La **Console ou le Service d’exécution** possède l’identité et les preuves du
test. Le dossier référence ces preuves sous les droits existants. Un compte rendu de
l’agent ou une Task réussie ne suffit pas à clôturer positivement le dossier.

## Lots et réception après la migration

| Lot | Périmètre | Réception observable |
|---|---|---|
| 1 — Parcours assemblé | Définition native en développement, un scénario synthétique, exécuteur simulé uniquement à la frontière du Service. | Depuis le Chat, le cas nominal se termine sans aide. Un dossier incomplet réclame la donnée manquante et reprend le même run. Une preuve invalide ne donne jamais *reproduit*. |
| 2 — Exécution réelle et reprise | Un vrai test de régression borné sur deux révisions connues, avec puis sans le défaut. Injecter une coupure après le lancement et avant l’enregistrement du résultat. | Les deux révisions donnent les verdicts attendus. Après coupure, on retrouve le même dossier, une seule exécution de test et le bon verdict. Une panne ne devient jamais *non reproduit*. Une réponse répétée ou tardive ne rouvre ni ne réécrit un dossier clos. |
| 3 — Préparer un correctif | À partir d’un dossier *reproduit*, fournir à l’agent le commit, le scénario et la preuve. Travailler dans un environnement isolé avec un budget borné et sans pouvoir de fusion ou de déploiement. | L’agent rend un correctif candidat avec l’observation avant et après. Il s’arrête si les preuves manquent, si le changement sort du périmètre ou si le budget est épuisé. |
| 4 — Vérifier et proposer une PR | Exécuter les contrôles nécessaires sur la révision candidate. Faire tourner des scénarios de validation hors de l’espace d’écriture de l’agent, puis ouvrir une PR brouillon si la validation le permet. | La PR lie le ticket, la révision testée, les preuves et les limites de validation. L’humain décide de la fusion dans un premier temps. La publication et le déploiement restent des décisions séparées, hors de ce pilote. |

À la reprise, choisir les vérifications dans le [catalogue des tests fonctionnels](../../docs/fr/dev/functional-tests.md#processus-métier-internes).
Les qualifications ciblées déjà référencées sont des points d’appui, pas des preuves que
ce parcours complet fonctionne après le portage. Consigner, pour chaque essai, la
révision, le résultat visible dans l’application, les identifiants corrélés et la première
garantie manquante. Les données de test restent synthétiques.

## Mesurer avant d’élargir

Comparer au traitement manuel le **temps humain par dossier ou correctif accepté**.
Suivre aussi la part de dossiers menés sans intervention avant la décision humaine
prévue, les motifs d’escalade, les doublons, les verdicts erronés et le coût par résultat
accepté. Ne pas déduire une autonomie de livraison du nombre de tests ou de PR lancés.

Pour les correctifs, la validation indépendante reprend l’idée des scénarios réservés de
[StrongDM](https://factory.strongdm.ai/). L’agent peut écrire ses propres tests et itérer, mais
pas modifier les scénarios ni les règles qui statuent sur son candidat. Privilégier les
preuves déterministes quand elles sont possibles et utiliser le Lab pour compléter,
non pour remplacer, la validation des comportements agentiques.

L’extension à d’autres usines à services viendra après l’observation de plusieurs
dossiers réellement traités. Réutiliser alors ce qui a démontré son utilité — une entrée
claire, une preuve vérifiable et des exceptions précises — avant de généraliser la
configuration, les déclencheurs ou les règles d’approbation.
