# Plan d’exécution des événements Galaris

Statut `partial` · 17 décembre 2026 · Les huit vagues ont une décision par identifiant et un contrôle pour chacun des 298 types raccordés. La capacité en production et les extensions conditionnelles restent hors pilote.

Ce document ordonne les livraisons et leurs contrôles. Le [contrat d’architecture](architecture-evenementielle.md) définit les garanties, les [règles Dream](declencheurs-evenementiels-et-dream.md) décrivent la configuration et le [catalogue](catalogue-evenements.md) recense les possibilités. Les cases restent ouvertes jusqu’à obtention d’une preuve sur la version concernée.

## Pilote actuel

La [décision 0341](../decisions/0341-dream-event-delivery.md) décrit le contrat installé. Le registre démarre vide. Les mécanismes de partage synchrones et les notifications existantes restent en place. Déployer le serveur et le client compatibles ensemble après convergence DbAdmin. Une instance antérieure ne connaît pas la souscription `file.invalidate`.

| Faits disponibles | Producteur et limite |
|---|---|
| `file.created`, `file.renamed` | Dépôt et renommage HTTP pour un agent, fichiers des tâches Projet |
| `file.deleted` | Suppression logique confirmée par le stockage lors du retrait du dernier lien sur les routes HTTP agent et Projet. La purge physique reste indépendante |
| `attachment.linked`, `attachment.unlinked` | Dépôt, rattachement, commentaire et retrait dans une tâche Projet |
| `share.granted`, `share.changed`, `share.revoked` | Destinataires humains explicites lors du remplacement du partage d’un projet |
| `file.access_gained`, `file.access_changed`, `file.access_lost` | Écarts nets du catalogue utilisateur et agent sur les mutations Projet raccordées. Le gain et la perte acceptent aussi la revalidation immédiate des sessions humaines. Le changement de provenance reste différé |
| `dream.slot_available` | Premier constat libre ou retour au créneau disponible. Un verrou occupé ne change pas le dernier constat |
| `mail.inbound.admitted` | Confirmation explicite d’un reçu autorisé par le propriétaire de l’agent. La règle `high` vise une seule connexion Mail et demande `refresh_dream` |
| `dream.candidate_ready` | Une commande a admis au moins une nouvelle action dans la file ou une relance manuelle a été acceptée |
| `dream.retry_due` | Dream a réservé une action différée après l’échéance de reprise automatique d’un échec |
| `dream.enabled`, `dream.disabled`, `settings.push_changed` | Paramètres confirme un changement effectif du scheduler, du délai ou du contact Web Push. Une règle de suivi différée sur la désactivation attend la réactivation |
| `dream.run.claimed`, `dream.run.started` et résultats | Réservation puis entrée dans le traitement d’un reçu autonome. Les livraisons de règles ne produisent aucun de ces signaux. Le reçu d’origine reste consultable avec les droits de suivi |
| Source `file_index` | [Quinze événements de la vague A](#e70-index) sur les observations, les dossiers, les réparations et le cycle des parcours |

Les appels HTTP et le relais Projet confirment les actions après le commit externe. Le transport MCP qui emprunte une transaction doit encore fournir cette confirmation. `revalidate_files` cible une session utilisateur, sans transmettre de contenu. `refresh_dream` demande une actualisation du suivi. `wake_dream` réveille la sélection qui revérifie ses conditions. Les actions sur un agent ne ciblent aucune session utilisateur par déduction.

### Essai sur une instance isolée

Avec `DREAM_ACCESS`, `AGENT_MANAGE_ALL` et `DREAM_CONFIG_ACCESS`, lire `GET /api/dream/events`. Utiliser la révision retournée. Le corps ci-dessous illustre un registre initial sur une instance vide.

```json
{
  "revision": 0,
  "rules": [
    {"key":"project.revoke","event":"share.revoked","source":"project","level":"immediate","enabled":true,"actions":["revalidate_files"]},
    {"key":"project.loss","event":"file.access_lost","source":"project","level":"high","enabled":true,"actions":["revalidate_files","refresh_dream"]},
    {"key":"project.grant","event":"file.access_gained","source":"project","level":"normal","enabled":true,"actions":["refresh_dream"]},
    {"key":"upload","event":"file.created","level":"low","enabled":true,"actions":["refresh_dream"]}
  ]
}
```

1. Simuler via `POST /api/dream/events/simulate` en plaçant ce registre dans `draft`, avec `event` et `source` à côté. La réponse liste les branches compatibles sans les exécuter.
2. Publier le registre complet via `PUT /api/dream/events` avec le droit d’édition `DREAM_EDIT`. Pour une seule règle, envoyer uniquement `{"revision":n}` à `POST /api/dream/events/rules/{key}/suspend` ou `/resume`. Relire le catalogue après un conflit de révision (409) ou une modification enregistrée dont la diffusion n’est pas confirmée (202). Attendre la révision voulue et `propagation.state=active` avant de conclure à son activation sur les serveurs inscrits.
3. Pour évaluer une règle sans l’exécuter, publier `"enabled": true, "observe_only": true`. Lire les compteurs par règle et action dans `observations` sur le serveur producteur, avant une autre publication ou un redémarrage. Ils comptent les décisions confirmées, sans journal ni rejeu. Les livraisons antérieures sont gelées tant que la règle reste en observation.
4. Lire `GET /api/dream/events/deliveries?page=1&page_size=50`. Le bilan `queue` regroupe par priorité les actions à échéance, futures, suspendues, en cours ou en erreur. Vérifier `suspended` sur chaque livraison en attente. Une action en état `error` peut être relancée isolément via `POST /api/dream/events/deliveries/{id}/retry`. Le direct ne possède que des compteurs locaux.

Le pilote PDF accepte ces quatre règles sur le même projet. Les actions de
contenu sont réservées aux destinataires humains d’un fichier géré de type
`application/pdf`. La simulation attend alors `media_type` et `recipient_kind`
avec les valeurs `application/pdf` et `user`. Les autres fichiers peuvent
toujours déclencher une relecture.

```json
[
  {"key":"pdf.open","event":"file.access_gained","source":"project","level":"immediate","enabled":true,"actions":["revalidate_files"]},
  {"key":"pdf.close","event":"file.access_lost","source":"project","level":"immediate","enabled":true,"actions":["revalidate_files"]},
  {"key":"pdf.content","event":"file.access_gained","source":"project","level":"normal","enabled":true,"actions":["classify_pdf","summarize_pdf"]},
  {"key":"pdf.preview","event":"file.access_gained","source":"project","level":"low","enabled":true,"actions":["thumbnail_pdf"]}
]
```

Les résultats locaux sont lisibles sur [la pièce jointe autorisée](../../docs/fr/architecture/flows/dream.md#partage-dun-pdf-dans-un-projet).

### Protocole reproductible du pilote

`make tests ARGS=--events` lance les tests Rust ciblés puis les parcours HTTP, WebSocket et Chromium dans un réseau Docker interne. Les données, les deux instances, le client compilé et le stockage sont jetables. Le résultat agrégé va dans `artifacts/events/` avec la révision Git de départ et l’empreinte de l’image de test.

Pour chaque taille de partage (1 et 100 personnes), alterner dix attributions et dix retraits du même projet avec un PDF. Comparer un registre vide, quatre branches en observation, le direct sur partage explicite, le direct sur accès effectif puis le direct avec une branche `normal` sur chaque fait. Pour les trois séries mixtes, garder les règles actives. Démarrer avec zéro action éligible, accumuler un retard pendant la pause, puis reprendre Dream et vérifier des succès pendant les commandes. Le direct actualise les fichiers et le différé actualise le suivi Dream pour distinguer leurs signaux. Les séries d’une même taille appliquent la même pause hors mesure, 100 ms pour une personne et une seconde pour 100 afin de respecter le quota HTTP avec les contrôles de lecture.

Les critères bloquants sont zéro accès après le dernier retrait, zéro signal hors périmètre, zéro requête SQL supplémentaire dans la transaction de partage explicite en direct ou en observation et une seule admission groupée par commande mixte, y compris pour 100 personnes.

Le temps SQL va du début de `BEGIN` au début de `COMMIT`, bornes incluses dans le nombre de commandes. Il exclut la fin du commit, les requêtes d’authentification hors transaction et les appels internes des triggers. Le temps HTTP inclut la réponse complète. Le temps du signal va du lancement de la requête à la seconde réception WebSocket locale. Il n’inclut ni relecture ni rendu. Les percentiles restent indicatifs sur une machine de développement partagée. Fixer un budget de latence sur une machine stable avant l’élargissement.

Pour la propagation du registre, publier sur le premier serveur une règle `share.changed`. Tenter une publication concurrente périmée depuis le second et attendre un conflit. La première modification sur le second serveur doit donner un signal en moins de deux secondes sans lecture préalable du catalogue. Figer ensuite le second serveur, suspendre la règle sur le premier et vérifier le passage de `pending` à `active` après son retour. Refuser enfin les renouvellements du second serveur. Après expiration, la modification doit être annulée avec une réponse HTTP 503. Le même changement doit réussir sur le serveur à jour avec la version métier initiale.

### Qualification du 15 décembre 2026

Essais réalisés par Codex sur données synthétiques, à partir de `a73f1244` avec les sources Rust du pilote isolées des autres modifications en cours.

- Deux synchronisations DbAdmin ont convergé sur PostgreSQL 17. La seconde n’a généré aucune opération de schéma. Les trois tables du pilote sont restées vides.
- Sept tests Rust ont vérifié le lancement sans base, le routage, la publication et la reprise par API, le scheduler, les droits sur les téléchargements et projets et le périmètre WebSocket. Le test Projet conserve deux chemins, puis vérifie la perte du dernier droit séparément pour l’agent et l’utilisateur.
- Sur le serveur isolé, deux connexions du destinataire ont reçu les signaux directs de partage et de retrait. Une troisième connexion témoin n’a rien reçu. Un travail actif a maintenu les deux actions `high` en attente sans tentative. Le projet était déjà inaccessible au destinataire. Une fois le travail suspendu, chaque action a réussi en une tentative. Un second essai à créneau libre a vérifié la réception du signal différé sur les deux connexions, sans contenu métier.
- Les 30 scénarios Chromium du navigateur de fichiers ont réussi. L’essai d’aperçu utilise des réponses HTTP simulées. Il vérifie la fermeture après refus au retour dans l’onglet sans recharger les octets. Les essais WebSocket et navigateur sont distincts.

### Observation et qualification sur deux serveurs

Codex a rejoué le parcours HTTP et WebSocket sur une copie figée des sources de développement avec PostgreSQL 17. Le cache Docker de la console ne permettait pas l’assemblage standard. L’image complète a été reconstruite en changeant le répertoire de compilation de la console dans une copie temporaire du Dockerfile. Deux essais après ajout du signal de publication ont reçu le premier signal sur le second serveur dès la première modification, en 17 ms chacun. Ce délai inclut la vérification du conflit de publication. Les deux serveurs peuvent encore utiliser des révisions différentes pendant la propagation.

Relevé de 160 commandes sur données synthétiques, vingt par ligne. Les délais sont exprimés en millisecondes. La machine était partagée avec d’autres compilations. Les valeurs illustrent un essai du protocole et ne fixent aucun engagement de latence.

| Bénéficiaires | Règles | Commandes SQL | Transaction p50 / p95 | HTTP p50 / p95 | Livraisons admises |
|---|---|---:|---|---|---:|
| 1 | Registre vide | 19 | 15 / 19 | 18,12 / 22,44 | 0 |
| 1 | Observation | 19 | 11 / 17 | 13,55 / 20,59 | 0 |
| 1 | Direct | 19 | 11 / 19 | 14,38 / 21,97 | 0 |
| 1 | Direct et Dream | 20 | 11 / 16 | 13,81 / 18,89 | 20 |
| 100 | Registre vide | 19 | 11 / 14 | 13,78 / 17,68 | 0 |
| 100 | Observation | 19 | 13 / 19 | 15,54 / 21,82 | 0 |
| 100 | Direct | 19 | 14 / 21 | 17,24 / 23,51 | 0 |
| 100 | Direct et Dream | 20 | 14 / 23 | 18,75 / 27,64 | 2 000 |

- Les 476 lectures autorisées ont renvoyé les octets du PDF et les 476 lectures après retrait ont été refusées. Pour chaque mode, la dernière paire attribution/retrait vérifie chaque bénéficiaire. Les témoins et la session non abonnée n’ont reçu aucun signal. Le relais différé a atteint les sessions abonnées sur les deux serveurs.
- Avec Dream en pause, une révocation confirmée retire immédiatement le droit. La resynchronisation DbAdmin conserve les quatre actions sans tentative. Après reprise, les trois actions de retrait réussissent une fois et l’ancienne attribution est ignorée pour perte d’accès.
- L’échec d’une admission pendant la révocation a renvoyé une erreur explicite. Le droit initial était toujours lisible. Aucun signal, aucune observation et aucune livraison partielle n’ont subsisté. La désactivation de la règle a permis la révocation. Son rétablissement après retrait de la panne a permis une nouvelle livraison.
- Un flux interrompu et un refus d’admission avant publication n’ont laissé aucun fichier. Le premier essai de refus au commit avait laissé des octets inaccessibles sans ligne dans le catalogue. Le scénario exige désormais que le stockage soit vide après un refus confirmé.

### Dépôts, suppression et concurrence

Codex a rejoué les scénarios suivants sur une copie de développement isolée, avec des fichiers synthétiques et un stockage jetable.

- Une contrainte différée de la base de test a rejeté le commit après publication d’un fichier pour un agent puis de deux pièces jointes dans une même commande Projet. Aucun des trois fichiers n’est resté sur disque. La tâche a conservé sa version et sa liste vide. Aucune action directe ou différée n’a été lancée.
- Le stockage garde ouverts le fichier et son répertoire jusqu’au commit. Une violation d’intégrité, un échec de sérialisation ou un interblocage confirmé permet de retirer les nouveaux liens après contrôle d’identité. Une réponse perdue ou une interruption pendant le commit impose de conserver les octets. Après interruption, réconcilier la commande à partir des données persistées avant de décider du sort des octets. Une transaction empruntée exige toujours la confirmation du propriétaire.
- Le renommage d’un fichier dans sa tâche d’origine a actualisé son nom dans une seconde tâche. Une ancienne version a reçu un conflit et un nom identique n’a déclenché aucun fait supplémentaire. Les deux retraits ont produit deux `attachment.unlinked` et un seul `file.deleted`. Le téléchargement est resté possible jusqu’au dernier retrait. Les routes de ce pilote ne proposent pas de remplacement des octets ou de restauration.
- La suppression pour un agent a été refusée à un témoin. Une panne d’admission a laissé le fichier lisible. Une fois la règle fautive désactivée, le retrait a réussi une seule fois. Un nouveau retrait ou un renommage tardif a reçu 404.
- Le remplacement à l’identique des droits d’un projet est resté silencieux. Le scénario de révocation a réactivé puis désactivé une seconde fois la règle en panne, avec contrôle du droit réel après chaque appel.
- Les onze tests Rust ciblés ont réussi, dont les parcours de dépôt Documents, brouillon Chat, Processus et Projet. Le test de stockage a simulé la perte de réponse au commit, le conflit sur le deuxième fichier et le remplacement d’un lien par un autre fichier. Dans les trois cas, les octets à préserver sont restés intacts. Le contrôle Projet a rejoué les chemins d’accès distincts pour un utilisateur et un agent. Après resynchronisation DbAdmin sur deux serveurs, les deux occurrences et quatre livraisons attendues sont restées inchangées, avec les compteurs d’observation à zéro.
- Pour inverser deux commits, le test verrouille uniquement la version initiale des règles dans PostgreSQL. Une seconde commande se termine sous une nouvelle version pendant que la première attend l’admission. Chaque livraison garde sa version et sa priorité. Le commit tardif laisse intact le nouveau compteur et ne lance pas l’ancienne action directe désactivée. Un nouveau renommage du même fichier est admis. Le rejeu d’une suppression après changement de règle conserve la seule admission initiale.
- Le premier serveur a enregistré deux actions de révocation avant son arrêt. Le second a repris les deux livraisons. Une contrainte de test a rejeté le passage à l’état réussi après la demande de notification. Aucun signal n’a atteint les sessions. Le suivi a réussi une fois. Le témoin n’a pas pu ordonner une reprise. La relance autorisée après retrait de la contrainte a livré le signal aux deux sessions du destinataire, sans répéter le suivi. L’envoi distant sans accusé reste à qualifier avant d’introduire des actions externes.

### Convergence du 16 décembre 2026

Codex a exercé le [client compilé dans Chromium](../../back/tests/events-browser.mjs) avec deux serveurs Rust et PostgreSQL jetables, sur des données synthétiques et les sources de travail issues de `3ff5868f`. Le premier retrait a fermé trois aperçus en 202 ms dans cet essai, dans deux onglets Fichiers (bureau et mobile) et une tâche Projet. Le second fichier est resté ouvert sans nouveau téléchargement. Le changement de compte a effacé son aperçu, y compris après rechargement.

Après un retrait sur l’autre serveur pendant une coupure, la fermeture a pris 177 ms à compter du retour en ligne. Sans reconnexion ni changement de visibilité, elle a pris 60 048 ms après le lancement de la commande. Ces délais mesurent un essai local. L’intervalle de secours est de 60 secondes dans une vue visible. Une vue masquée attend son retour au premier plan. La révocation empêche les nouvelles lectures côté serveur dès le commit. Elle ne peut pas effacer les octets déjà téléchargés.

Les tests de composants retiennent une réponse d’autorisation avant révocation et une lecture pendant une actualisation sans retrait. La première ne peut plus rouvrir des octets en cache et la seconde va au bout. Une tâche encore lisible conserve sa fiche au retrait de la dernière pièce jointe.

### Comparaison et reprise du 16 décembre 2026

Sur les 240 commandes de la première comparaison, le registre vide, l’observation et le direct ont demandé 19 commandes SQL par transaction. Avec Dream, chaque transaction en a demandé 20, même pour 100 bénéficiaires. Les 714 lectures autorisées ont renvoyé le PDF et les 714 lectures après retrait ont été refusées. Ces nombres excluent le témoin. Deux cycles d’injection d’une panne d’admission ont préservé le droit initial et empêché tout effet partiel. Après désactivation de la branche défaillante, chaque retrait a réussi.

La première reprise sur un serveur a terminé 20 actions pendant les 20 commandes à un bénéficiaire, puis 40 pendant les 20 commandes à 100 bénéficiaires. Un essai ciblé a mesuré deux fins d’action séparées de 73 ms avec une pause configurée à 1 000 ms. Les notifications d’admission interrompaient aussi la pause après traitement. Le scheduler réserve désormais ce réveil anticipé aux attentes sans traitement terminé ni erreur. La pause s’applique à chaque worker. Le bail reste partagé entre instances.

Après correction, le même protocole a mesuré un intervalle minimal de 1 008 ms puis de 1 010 ms sur un seul serveur. Les 240 commandes conservent les mêmes nombres de requêtes et les mêmes contrôles de lecture. Les délais ci-dessous sont en millisecondes sur la machine de développement partagée, avec le profil local Rust. Ces résultats ne fixent aucun seuil de production.

| Bénéficiaires | Mode | SQL par commande | Transaction p50 / p95 | HTTP p50 / p95 | Actions prêtes ou en cours au départ | Admissions | Actions terminées pendant la série |
|---:|---|---:|---:|---:|---:|---:|---:|
| 1 | Registre vide | 19 | 17 / 23 | 22,63 / 28,29 | 0 | 0 | 0 |
| 1 | Observation | 19 | 15 / 22 | 19,18 / 26,95 | 0 | 0 | 0 |
| 1 | Direct | 19 | 12 / 16 | 16,31 / 22,26 | 0 | 0 | 0 |
| 1 | Mixte, départ à vide | 20 | 13 / 17 | 18,20 / 21,77 | 0 | 20 | 0 |
| 1 | Mixte, retard | 20 | 13 / 19 | 18,88 / 25,38 | 20 | 20 | 0 |
| 1 | Mixte, reprise | 20 | 15 / 19 | 19,27 / 24,01 | 40 | 20 | 3 |
| 100 | Registre vide | 19 | 15 / 20 | 19,84 / 25,24 | 0 | 0 | 0 |
| 100 | Observation | 19 | 11 / 19 | 16,43 / 25,20 | 0 | 0 | 0 |
| 100 | Direct | 19 | 13 / 20 | 17,67 / 24,82 | 0 | 0 | 0 |
| 100 | Mixte, départ à vide | 20 | 18 / 22 | 23,34 / 28,70 | 0 | 2 000 | 0 |
| 100 | Mixte, retard | 20 | 18 / 26 | 22,37 / 36,02 | 2 000 | 2 000 | 0 |
| 100 | Mixte, reprise | 20 | 19 / 23 | 25,39 / 30,00 | 4 000 | 2 000 | 21 |

**Limite de débit initiale.** Avec une action différée par bénéficiaire, les 20 commandes à 100 personnes ont ajouté 2 000 actions pendant que Dream en terminait 21. Le retard éligible a augmenté de 1 979 actions.

### Reprise du suivi des partages du 16 décembre 2026

Codex a rejoué les deux tailles de partage sur les mêmes sources de travail, avec et sans le [regroupement du suivi Dream](../decisions/0341-dream-event-delivery.md). Les images utilisent le même profil Rust local, le même client et un PostgreSQL jetable par essai. Les rapports locaux `2839345` et `2875945` identifient les images et la base Git `b17f1686`. Les demandes en attente au départ et les nouvelles admissions s’additionnent.

| Bénéficiaires | Départ + admissions | Terminées avant → après | En attente avant → après | Signaux après | Intervalle minimal après |
|---|---|---|---|---|---|
| 1 | 40 + 20 | 3 → 56 | 57 → 4 | 3 | 1 007 ms |
| 100 | 4 000 + 2 000 | 21 → 5 900 | 5 979 → 100 | 21 | 1 012 ms |

Avec 100 personnes, 5 879 reçus supplémentaires ont été confirmés par les mêmes 21 opérations. Le p95 HTTP de la série en reprise est passé de 33,09 à 34,44 ms et le p95 en transaction de 24 à 27 ms. Ces essais locaux ne démontrent aucun gain de latence HTTP. La transaction de partage compte toujours 19 commandes SQL en direct et 20 en mode mixte. Les envois ciblés, les contrôles d’accès et les reprises individuelles restent séparés.

Dans un autre essai avec Dream en pause, la première demande est entrée en `low`, puis 5 999 demandes du même projet sont arrivées. Après réactivation, les 2 999 demandes `high` étaient terminées en 6,044 s, les 3 000 `normal` en 12,192 s et la demande `low` en 13,205 s, soit 14,834 s depuis son admission. Les 13 signaux respectent la limite de 500 reçus par opération et l’ordre des priorités. E80 reste ouvert pour les arrivées continues, les actions non regroupables, l’attente des recherches autonomes, la purge et la restauration.

**Arrivées régulières.** Dans deux essais complémentaires hors suite, placer une modification de partage en `low` puis six octrois et retraits en `high` sur le même projet. Réactiver Dream. Dès le premier succès, alterner 24 retraits et octrois en `high` toutes les 500 ms. À la dernière admission, il restait 18 demandes prioritaires avant regroupement et une après. Les 30 demandes `high` ont nécessité respectivement 30 et 13 signaux. Le délai de `low` depuis la réactivation est passé de 31,001 à 13,858 s (rapports locaux `3026613` et `3033945`). Dans les deux essais, `low` a attendu la fin du flux. Tant qu’une priorité supérieure reste éligible à chaque sélection, son attente reste sans borne.

Garder la généralisation en attente de la qualification de mise à niveau et des mesures sur machine stable. Les instances relisent le registre au signal PostgreSQL de publication, à la reconnexion et sur échéance de secours. La confirmation ne couvre que les serveurs dotés du protocole d’inscription. Les deux recherches autonomes historiques s’exécutent lorsqu’aucune livraison explicite n’est prête. La purge, l’écoute IMAP automatique, les effets distants, l’IHM et les vagues restantes demeurent ouverts.

### Règles et créneaux du 16 décembre 2026

Codex a vérifié E40 sur deux serveurs Rust et PostgreSQL 17 avec les sources de travail issues de `b17f1686`. Le parcours HTTP, WebSocket et Chromium du rapport local `3319704` a rejoué 240 commandes de partage. Avec 100 bénéficiaires, les 4 000 demandes en attente et les 2 000 nouvelles admissions ont abouti en 21 actualisations. Ces mesures précèdent la modification du scheduler E50.

Le parcours ciblé `3913168` a rejoué la propagation des règles et les créneaux après E50. Un autre client détient le verrou de sélection pendant cinq secondes. Le même créneau libre était annoncé deux fois avant correction et une seule fois après. Une demande admise pendant un travail et un appel simultanés reste à zéro tentative jusqu’à leur fin. Pour une deuxième demande mise en échec, le test fixe l’échéance à cinq secondes. La reprise a eu lieu une fois, dans les deux secondes suivant cette échéance, sans rejouer la première demande. Ce délai de test ne constitue pas un engagement en charge.

### Partage d’un PDF et admission d’un mail

Sur `file.access_gained`, la règle de revalidation reste immédiate. Pour un bénéficiaire humain, une règle `normal` peut suggérer jusqu’à six mots-clés et extraire trois passages au maximum de 400 caractères chacun avec leurs numéros de page. La miniature WebP relève d’une règle `low` indépendante. Ces actions locales ne font appel ni à un modèle externe ni à un OCR. Les résultats suivent le fichier et son empreinte. Les droits du lecteur sont contrôlés de nouveau à la publication et à la consultation.

Codex a vérifié E41 sur deux instances Rust, PostgreSQL 17 et Chromium (base `b17f1686` avec les modifications en cours, rapport local `3484`). Sur deux PDF synthétiques, une panne injectée après l’écriture du résumé a laissé uniquement le classement visible. Pour le premier fichier, la reprise a publié le résumé sans rejouer le classement. Pour le second, la révocation a rendu les résultats inaccessibles et arrêté le résumé et la miniature avec le motif `access_lost`. Le second serveur a retrouvé les mêmes reçus. La miniature est restée en attente jusqu’à la réactivation de sa règle.

Sur 280 commandes de partage, le cas à 100 bénéficiaires a demandé 19 requêtes SQL de premier niveau par ajout ou retrait en référence et en mode immédiat, 20 avec la file. Au point de mesure avec Dream actif, 5 900 des 6 000 demandes étaient terminées en 21 actualisations. Chromium a retiré le fichier en 203 ms localement, en 179 ms au retour du réseau et en 60 066 ms après une notification manquée sans interaction. Ces observations ponctuelles ne qualifient pas les seuils de charge.

La [commande Mail](../../back/bridge/mail/admission.rs) vérifie le compte, l’agent et le reçu, puis admet un travail ordinaire à la demande du propriétaire. La [recherche](../../back/bridge/mail/agent.rs), l’[autorisation](../../back/bridge/mail/agent/approval.rs) et la [lecture](../../back/bridge/mail/agent/read.rs) restent indépendantes de cette commande. La réservation du transport et les anciens liens [Messenger](../../back/app/messenger/inbound_work.rs) restent prioritaires. Le [parcours reproductible](../../docs/fr/architecture/flows/dream.md#admission-dun-mail) précise la portée du compte. L’écoute IMAP automatique de la référence Python reste hors de ce pilote.

Codex a vérifié E42 sur PostgreSQL 17 jetable avec les sources de travail issues de `b17f1686`. Les routes Rust de Mail et de Dream ont reçu des appels HTTP authentifiés. Une panne à l’insertion de la livraison a annulé ensemble le travail et la confirmation. Deux appels concurrents ont renvoyé le même travail (201 et 200). Deux comptes avec une référence identique ont donné une seule livraison pour le compte ciblé. Le changement de compte de la règle a suspendu cette livraison jusqu’au rétablissement du filtre. La révocation de `mail_process` après réservation d’un autre reçu a donné `skipped` avec `access_lost`. Le parcours a également refusé le reçu bloqué, la réservation déjà prise par le transport et la recréation d’un travail supprimé. Les travaux de cette recette étaient en pause. Le contrôle distinct de l’exécution native a utilisé un modèle synthétique.

Le rapport local `170135` de la même compilation reprend les 280 commandes de partage. Avec 100 bénéficiaires, 6 000 demandes ont abouti en 21 actualisations. Chromium a constaté le retrait en 192 ms localement, en 180 ms à la reconnexion et en 60 051 ms sans interaction après une notification manquée. La régression PDF, y compris la révocation avant reprise et le redémarrage sur le second serveur, a réussi.

## Calendrier indicatif et décisions de passage

Pour une personne à temps plein, développement et tests inclus. Les charges de ce tableau détaillent [l’estimation existante](architecture-evenementielle.md#charge-et-risque-de-régression). Elles ne s’y ajoutent pas.

| Jalon de livraison | Prérequis | Charge supplémentaire | Décision |
|---|---|---:|---|
| J1 · Essai isolé, lot 0 et début du lot 1 | Aucun | 3 à 5 jours | Le lancement direct est vérifiable sans PostgreSQL ni Dream |
| J2 · Admission et file, fin du lot 1 et lot 2 | J1 | 10 à 15 jours | Les quatre niveaux fonctionnent sur données synthétiques |
| J3 · Pilote Fichiers et partage, lot 3 | J2 | 7 à 10 jours | Poursuivre ou arrêter après 4 à 6 semaines cumulées |
| J4 · Règles et actions multiples, lot 4 | J3 | 8 à 13 jours | Les règles PDF et Mail sont vérifiées par API |
| J5 · Créneaux Dream, lot 5 | J4 | 4 à 7 jours | Un réveil concurrent ne lance pas deux traitements |
| J6 · Administration, lot 6 | J4, puis J5 pour la réception complète | 8 à 15 jours | Un administrateur configure les pilotes sans code |
| J7 · Généralisation, lot 7 | J5 et J6 | 40 à 120 jours | Une décision par candidat et une preuve par branche activée |
| J8 · Exploitation et retrait, lot 8 | J7 | 5 à 15 jours | Retour arrière répété sur un environnement isolé |

Réestimer après J1 et J3. Le total de 85 à 200 jours suppose le raccordement des capacités existantes. Une extension fonctionnelle absente conserve son propre chiffrage. Chaque livraison doit pouvoir rester désactivée sur les domaines non migrés.

<a id="budgets"></a>

### Seuils de recette locale

Le [protocole](#protocole-reproductible-du-pilote) s’applique à des bases
jetables sur une machine partagée. Les contrôles portent sur le même PDF et
les mêmes bénéficiaires pour chaque mode. Une erreur de droit, un double effet,
une perte de reçu ou le rejeu d’une observation bloque la recette, quelle que
soit la durée mesurée.

| Mesure | Limite pour ce scénario | Vérification |
|---|---|---|
| Coût de la commande | Écart nul en observation ou en direct, une seule requête groupée en mode mixte, même pour 100 personnes | Comparer les 20 transactions de chaque série à celles du registre vide. La [référence](#comparaison-et-reprise-du-16-décembre-2026) donne 19 puis 20 instructions |
| Propagation et retrait | Signal de la première modification sur le pair connecté en moins de 2 s. Les deux vues locales ferment l’aperçu dans le délai de test de 10 s. Sans signal, la relecture le ferme sous 70 s | [Client HTTP](../../back/tests/events.mjs) et [Chromium](../../back/tests/events-browser.mjs). Le dernier retrait interdit immédiatement une nouvelle lecture sur le serveur |
| Rattrapage | Après reprise à créneau libre avec une pause de 1 s, terminer le lot fini de 6 000 demandes en 60 tours de contrôle espacés d’une seconde | [Essai sur trois priorités](../../back/tests/events.sh). Six actualisations hautes, six normales puis une basse. Aucune borne de cette nature sous arrivées prioritaires continues |
| Stockage | Zéro ligne d’occurrence ou de livraison pour un lancement exclusivement direct ou observé. Au plus une occurrence par identité et une livraison par branche admise. Une purge retire au plus 500 livraisons par appel | Mesurer aussi la taille physique, index compris, avant admission, en attente puis après traitement. Vérifier la déduplication et la conservation des voisins après restauration |

Pour le [test de maintenance](../../back/tests/events-maintenance.sh), la
rétention vaut 30 jours et les reçus à purger ont 31 jours. Sur une installation,
l’exploitant choisit la rétention après sauvegarde, fixe le budget disque et les
seuils d’alerte par priorité, puis vérifie la croissance des clés conservées.
L’administrateur suspend les règles concernées et le propriétaire métier
réconcilie les effets externes. Le [guide d’exploitation](../../docs/fr/architecture/flows/dream.md#event-operations)
décrit la reprise. Avant extension, mesurer les débits, la taille et la latence
HTTP sur une machine dédiée à la charge visée.

## J1 — Prouver le lancement immédiat sans modifier les parcours

- [x] **E00 · Établir la référence.** Rejouer deux parcours distincts avec des PDF synthétiques. Déposer un fichier pour un agent, puis vérifier sa lecture. Dans un projet, publier une pièce jointe sur une tâche, partager le projet avec une deuxième personne et retirer son dernier droit. Ouvrir deux onglets pour cette personne. Relever les commandes, transactions, notifications et lectures qui matérialisent chaque résultat.
- [x] **E01 · Fixer les mesures.** Conserver sous `artifacts/` les résultats synthétiques et la révision testée. Mesurer nombre de requêtes par commande, temps de transaction et de réponse p50/p95, délai de mise à jour des vues et refus d’accès. Répéter avec 1 puis 100 bénéficiaires. Fixer les seuils admissibles avant de raccorder le pilote.
- [x] **E02 · Créer le contrat Rust isolé.** Dans le futur `core.events`, définir type versionné, contexte minimal, niveau obligatoire, filtre typé, identifiant stable de règle et liste de branches. Déclarer les mécanismes métier par ports au démarrage. Refuser les doublons, niveaux inconnus et traitements incompatibles. Tester une règle à deux actions et deux règles de niveaux différents pour le même fait.
- [x] **E03 · Exécuter en mémoire.** Sans pool SQL ni worker, émettre un signal autonome puis simuler confirmation et abandon d’une mutation. Faire échouer la première action. La seconde doit démarrer, le résultat métier confirmé reste acquis, aucune tentative différée ne doit apparaître. Vérifier également l’absence de lancement si le contexte d’autorisation manque.

**Pour passer à J2**, démontrer zéro accès SQL pour `immediate`, y compris dans le traitement de l’erreur, sans enregistrer le nouveau mécanisme sur une route applicative. Conserver les mesures de référence et les seuils retenus.

## J2 — Livrer une seule file Dream sur données synthétiques

- [x] **E10 · Préparer la persistance.** Ajouter via DbAdmin le fait différé, les branches, les tentatives et les contraintes de déduplication. Respecter les [états des reçus existants](../../back/app/dream/models.rs). Vérifier l’installation neuve, la mise à niveau avec historique et une seconde synchronisation sans émission.
- [x] **E11 · Coupler l’admission à la mutation.** Résoudre les règles une seule fois. Inscrire le fait et les seules actions différées dans la transaction du producteur. Accrocher les appels directs à sa confirmation finale. Tester un rollback, un échec d’insertion, deux commits inversés, une clé répétée après modification des règles et un même sujet modifié deux fois légitimement.
- [x] **E12 · Étendre le [scheduler Dream](../../back/app/dream/scheduler.rs).** Intégrer les actions éligibles, les reprises et les deux mécanismes autonomes existants à une sélection commune. Documenter la priorité de migration de chacun. Conserver un seul bail autonome valide et la [classification interactive](../../back/app/dream/live/scheduler.rs) indépendante. Interdire toute réservation anticipée d’un lot.
- [x] **E13 · Qualifier la reprise.** Injecter un arrêt avant réveil, après réservation, après effet local et après envoi distant sans accusé. Récupérer le retard au redémarrage, refuser les résultats d’un ancien bail, isoler les envois incertains et reprendre uniquement l’action en échec.
- [x] **E14 · Observer sans agir.** Activer sur un périmètre synthétique le calcul des actions attendues en laissant l’ancien parcours seul responsable des effets. Conserver les compteurs directs en mémoire. Aucune entrée d’observation ne doit devenir exécutable après une bascule.

| Essai de réservation | Résultat requis |
|---|---|
| Dream suspendu, arrivée de `low`, `normal`, `high A`, `high B`, puis `immediate` | L’appel direct part immédiatement. Les quatre entrées restent en attente. À la reprise, A puis B, puis `normal`, puis `low` |
| Un `high` est futur, un `normal` est prêt et un `low` est en reprise | Le `normal` démarre. Le `high` redevient prioritaire une fois éligible |
| Arrivée d’un `high` pendant un `low` | Le `low` en cours termine. Le `high` est examiné au prochain créneau |
| Deux workers concurrents, puis expiration du bail | Un seul détenteur valide. Le premier ne peut plus appliquer de résultat après la reprise |
| Une occurrence combine les quatre niveaux | Trois entrées différées. Une nouvelle tentative Dream ne reproduit jamais l’appel direct |

**Pour passer à J3**, réussir ces essais sur PostgreSQL isolé et vérifier que les traitements antérieurs conservent leurs résultats et leur historique. Aucun changement de priorité lié à une reprise.

## J3 — Migrer le parcours Fichiers et partage

### Points de raccordement à vérifier dans le code

| Tâche | Source et moment de confirmation | Erreur à éviter |
|---|---|---|
| E20 | [Dépôt pour un agent](../../back/app/file_share/uploads.rs), [fichier géré](../../back/app/file_share/managed.rs) et [pièce jointe de tâche](../../back/app/project/attachments.rs) | Les routes de dépôt agent et projet ont un premier commit de contrôle. Seule la transaction finale qui publie la ressource peut confirmer `file.created`. Le code appelé sous une transaction empruntée laisse la confirmation à son propriétaire |
| E21 | [Pièces jointes](../../back/app/project/attachments.rs), [modifications de tâche](../../back/app/project/write.rs) et [renommage ou retrait](../../back/app/file_share/downloads.rs) | Distinguer création du fichier, `attachment.linked`, remplacement, renommage et `attachment.unlinked`. Le retrait d’un lien ne prouve ni la disparition du fichier ni sa purge physique |
| E22 | [Projet](../../back/app/project/projects.rs), [politique de partage](../../back/app/share/policy.rs), [droits effectifs](../../back/app/share/cache.rs) et [accès au fichier](../../back/app/file_share/file_access.rs) | Distinguer `share.revoked` de `file.access_lost`. Le retrait d’un chemin parmi deux peut modifier la provenance sans fermer l’accès restant |
| E23 | [Relais WebSocket](../../back/core/websocket.rs), [client](../../front/core/websocket.ts), [Fichiers](../../front/app/file_share/pages/index.vue) et [tâche](../../front/app/project/components/TaskDialog.vue) | Le relais existant utilise PostgreSQL. Pour `immediate`, envoyer en mémoire une demande locale de revalidation sans contenu ni identifiant de ressource. Conserver les contrôles d’accès des lectures et des projections protégées |

### Recette avant activation

- [x] **E20 · Dépôts.** Couper l’upload après le premier contrôle, refuser l’écriture finale puis réussir le dépôt. Attendre respectivement zéro, zéro et un fait de création. Vérifier séparément le devenir des octets déjà publiés sur disque après échec SQL. Un rollback ne doit rendre aucun fichier orphelin accessible.
- [x] **E21 · Cycle de vie.** Rejouer ajout, renommage, remplacement, retrait, suppression et restauration lorsque le domaine les permet. Vérifier les liens historiques et les noms visibles dans les parents. Une action sur l’ancienne version ne doit jamais écraser la nouvelle.
- [x] **E22 · Partage.** Donner au destinataire deux chemins valides, retirer le premier puis le dernier. Tester séparément l’agent et l’utilisateur. Vérifier le refus serveur dès le dernier retrait, y compris Dream arrêté. Un retrait suivi d’un ajout identique dans la même transaction et une reconstruction DbAdmin ne produisent aucune fausse attribution.
- [x] **E23 · Convergence.** Vérifier les deux onglets, une connexion sur une autre instance, une déconnexion, une réponse tardive et un changement de session. Les vues ferment l’aperçu révoqué à la revalidation et conservent les autres ressources. Mesurer le retard en cas de perte du signal local.
- [x] **E24 · Comparaison et retour arrière.** Rejouer E00 à charge identique, d’abord en observation puis sur le périmètre pilote. Comparer les mesures E01 avec file vide, en retard puis en reprise. Simuler un défaut d’écriture dans la file pendant une révocation. Montrer l’échec explicite, désactiver la branche concernée et réussir une nouvelle révocation. Répéter la bascule inverse.

**Arrêt avant généralisation** en cas de lecture interdite encore possible, de doublon d’effet, de livraison durable perdue ou de dépassement des seuils. Maintenir les contrôles synchrones de la [décision 0339](../decisions/0339-effective-sharing-access.md). La sortie de J3 n’active aucune règle configurable dans les autres domaines.

## J4 à J6 — Règles, Dream et administration

- [x] **E40 · API de règles du pilote.** Consultation, simulation sans effet, publication et suspension ou reprise ciblée. Le registre bascule en bloc sur chaque serveur. La réponse distingue la validation en base et la confirmation de tous les producteurs inscrits. La qualification sur deux serveurs du 16 décembre a vérifié le changement de filtre pendant une admission, la suspension avec retard, une instance figée, un accusé refusé et le retour après expiration. Les producteurs antérieurs au protocole doivent être mis à niveau avant activation.
- [x] **E41 · Pilote PDF.** Sur `file.access_gained`, revalider en `immediate` et exécuter classement et résumé en `normal`. Faire réussir le classement puis échouer le résumé. Vérifier la reprise du seul résumé, puis répéter avec révocation avant reprise et vérifier l’abandon. Ajouter la miniature via une règle `low` indépendante.
- [x] **E42 · Pilote Mail.** Brancher `mail.inbound.admitted` en `high` pour un seul compte autorisé. Tester une réception bloquée, une admission dupliquée et le retrait de l’autorisation. Le [journal Mail](../../back/bridge/mail/journal.rs) conserve l’autorité sur l’admission et la preuve d’envoi. Ne jamais admettre un second travail pour le même reçu.
- [x] **E50 · Créneau Dream.** Le premier constat libre et le retour au repos actualisent l’indicateur local et émettent `dream.slot_available`. Une nouvelle admission et une reprise automatique à échéance produisent respectivement `dream.candidate_ready` et `dream.retry_due`. Les trois signaux acceptent uniquement `wake_dream` en mémoire. Le scheduler revérifie les conditions sous verrou. Le créneau Agenda reste une extension distincte de l’admission des rappels.
- [x] **E60 · Administration.** Après validation des API, présenter la liste et le graphe à partir du même registre. Montrer la disponibilité réelle, les quatre niveaux, les actions compatibles, les filtres et l’identité d’exécution. Réserver l’historique individuel aux actions différées. Vérifier les droits côté serveur, les traductions, le clavier et le mobile.
- [x] **E61 · Réception métier.** Un administrateur reproduit E41 et E42 sans modification de code, suspend une seule règle, explique une exécution et relance une seule action en échec. Un utilisateur non habilité ne voit aucune donnée de suivi protégée.

## J7 — Migrer les huit vagues

<a id="e70-index"></a>
### E70 · A — Fichiers et partage, 17 décembre 2026

Le registre démarre vide. Les identifiants ci-dessous correspondent aux 43 candidats de la vague A du [CSV](catalogue-evenements.csv). Le registre contient des types disponibles, leur activation dépend des règles publiées dans [Dream](../../docs/fr/admin/README.md).

| Domaine et état | Identifiants | Niveaux et vérification ou limite |
|---|---|---|
| Fichiers et Projet · pilote | `file.created`, `file.renamed`, `file.deleted`, `attachment.linked`, `attachment.unlinked` | Direct et trois priorités différées. [Parcours HTTP](../../back/tests/events.mjs) de dépôt, renommage et dernier lien |
| Projet · pilote | `share.granted`, `share.changed`, `share.revoked`, `file.access_gained`, `file.access_lost`, `file.access_changed` | Même parcours, partage explicite et droits effectifs. Trois priorités différées, direct sauf pour `file.access_changed` |
| Fichiers · index distant | `file.observed`, `file.metadata_changed`, `file.external_change_confirmed`, `file.external_move_confirmed`, `file.external_deletion_confirmed`, `file.index.stale`, `file.observation_failed` | [Réparations](../../back/app/file_share/indexing/repair/tests.rs) et [relecture](../../back/app/file_share/indexing/known/tests.rs). Une perte de droits, une réservation remplacée ou une réponse tardive ne justifient aucune suppression |
| Fichiers · dossiers | `file.folder.listed`, `file.folder.renamed`, `file.folder.moved`, `file.folder.deleted` | Réparations, liste tronquée et doublons. Renommage sur Samba. Changement de dossier parent exercé à l’entrée de la projection avec des descripteurs synthétiques. Aucune absence dans une liste ne vaut suppression |
| Fichiers · parcours | `file.index.started`, `file.index.completed`, `file.index.failed`, `file.index.cancelled` | [Réservation Dream](../../back/app/dream/scheduler/directory.rs), [projection de page](../../back/app/file_share/indexing/traversal.rs), [annulation HTTP](../../back/app/file_share/indexing/tests.rs), refus et répétition sur état terminal |
| Fichiers · à instruire | `file.viewed`, `file.downloaded` | Distinguer consultation, requête partielle et téléchargement terminé avant de proposer un audit |
| Fichiers et stockage · à raccorder | `file.content_replaced`, `file.moved`, `file.copied`, `file.restored`, `file.purged`, `attachment.replaced`, `file.folder.created` | Exiger la confirmation de la commande propriétaire. Une première observation ne prouve ni création ni restauration |
| Fichiers · à instruire | `file.source_unreachable`, `file.source_recovered` | Une erreur sur une URI ne prouve pas l’état de la source |
| Fichiers · PDF | `file.index.derivative_ready` | La publication du résultat et le reçu parent sont atomiques. Le cache reste silencieux. Dream vérifie le dérivé, la version et les droits à la livraison |
| Partage · projets | `share.policy_changed` | Changement du niveau ou de l’écriture de la politique du projet. Les modifications de bénéficiaires conservent leurs événements propres |
| Propriétaires métier · à instruire | `resource.owner_changed`, `access.gained`, `access.changed`, `access.lost` | Définir les transitions propres à chaque ressource et éviter de doubler les faits spécifiques aux fichiers |

Les quinze types de source `file_index` acceptent un filtre facultatif `connection_id`. Le direct demande uniquement `wake_dream` en mémoire. Les niveaux `high`, `normal` et `low` demandent `refresh_dream`. Dream revérifie l’agent, la connexion active et son empreinte avant livraison. L’événement ne contient ni chemin ni contenu.

**État du 17 décembre.** La vague A compte 28 types raccordés sur 43. Les quinze autres candidats sont détaillés dans le [suivi par identifiant](couverture-evenements.csv). Aucune règle n’est activée par défaut.

**Qualification initiale.** Avant le raccordement des pages, la suite `make tests ARGS=--events` a réussi avec PostgreSQL jetable, deux serveurs et Chromium. Après une première livraison réussie, une modification des paramètres a fait abandonner les livraisons restantes des trois priorités avec le motif `access_lost`. Le parcours de révocation Projet a fermé l’aperçu en 200 ms en local, 179 ms à la reconnexion et 60 048 ms lors de la relecture périodique sans signal local. Aucun téléchargement déclenché. Les contrôles de types, de documentation et d’architecture ont réussi. Une couche Docker locale absente a nécessité de recréer temporairement le répertoire de compilation de Console dans les deux images de test.

**Renommage distant.** Le [parcours Samba](../../back/tests/events.mjs) de `make tests ARGS=--events-files` utilise le client SMB du serveur installé et un partage jetable. Le client HTTP configure la connexion, liste le dossier, renomme le fichier puis son dossier. Une destination occupée renvoie 409. Après la nouvelle tentative, les octets et l’identité du fichier sont conservés. Une livraison réussit pour chacun des faits `file.observed`, `file.external_move_confirmed` et `file.folder.renamed`. Le renommage du dossier réveille Dream une seule fois en direct. Aucun fait de suppression. La route HTTP de renommage conserve le parent. Le même scénario a réussi sur le second serveur après reprise Dream avec `make tests ARGS=--events`.

**Parcours explicite.** Le [dépôt de la demande](../../back/app/file_share/indexing/start.sql) crée un parcours `queued` ou renvoie le parcours actif. Dream émet le démarrage lors de la première réservation, puis traite une page par tour disponible. Un résultat partiel, annulé ou exclu ne déclenche aucune fin réussie. Seul l’épuisement des tentatives produit un échec. Aucun balayage automatique des racines ni retrait déduit d’une liste.

Le test Samba isolé vérifie deux fichiers reliés à Mémoire dans deux dossiers, les limites de profondeur et de nombre d’entrées, puis une reprise en deux pages de 500 et 1 entrée. Un dossier absent et un refus SQL après projection produisent chacun un échec. Le refus ne laisse aucune entrée du dossier rejeté. Pendant deux lectures SMB suspendues, le client HTTP annule deux fois le premier parcours et modifie la liaison du second. Les réponses tardives ne produisent aucune écriture au catalogue. Une seule annulation est livrée et la notification de démarrage de la liaison remplacée est écartée avec le motif `access_lost`.

Les [tests de l’ordonnanceur](../../back/app/dream/scheduler/tests.rs) vérifient le remplacement d’une réservation expirée, la conservation de la page en attente, l’épuisement du budget et la clôture des reprises devenues inutiles. Le [test du curseur](../../back/app/file_share/indexing/traversal.rs) rejette une liste modifiée.

**Nextcloud.** Le client WebDAV de Galaris a parcouru deux fois une arborescence synthétique. Le second inventaire omettait un fichier dont le nom contient une espace. Les deux fichiers sont restés présents et reliés à Mémoire. Deux premières observations, deux démarrages, deux fins et aucune suppression. Le serveur HTTP simule les réponses de Nextcloud. Aucun fournisseur externe contacté.

### Suivi des vagues

Le [tableau de couverture](couverture-evenements.csv) recense les 763 identifiants
du catalogue. Le scénario HTTP `domains` vérifie la correspondance avec le serveur
par identifiant, source et niveau. Le statut « raccordé » indique qu’au moins une
commande possède un producteur. Il ne garantit ni la couverture de toutes les
entrées HTTP et MCP, ni l’activation d’une règle, ni la qualification du parcours.
Les chemins indiqués délimitent l’implémentation actuelle.

<a id="autorites"></a>

### Autorités et chemins conservés par famille

Les dix familles du [catalogue](catalogue-evenements.csv) décrivent des usages.
Les huit vagues classent les mêmes identifiants par préfixe. Pour retrouver
une commande, joindre la colonne « Événement candidat » à la colonne « Identifiant »
du [suivi](couverture-evenements.csv). La source, le chemin raccordé et le
contrôle de ce dernier font foi pour le pilote. Un chemin suggéré dans le
catalogue ne prouve aucune émission.

| Famille | Qui confirme le fait | Voie indirecte et consommateur à préserver | Contrôle du parcours |
|---|---|---|---|
| Agenda et Mail | Agenda valide série, exception, synchronisation et admission d’une action. Mail valide admission et décision d’envoi sous verrou du journal | Une synchronisation distante peut rencontrer une révision locale. Les échéances restent chez Agenda. L’admission Mail confie un travail à Work, le transport reste seul responsable de la remise | [Synchronisation](../../back/app/calendar/sync/tests.rs), [admission et restrictions de compte](../../back/app/dream/receipts/tests/mail.rs), [envoi incertain](../../back/bridge/mail/administration/tests.rs) |
| Projets, tâches et objectifs | Projet applique la commande versionnée et journalise ses conséquences. Objectifs confirme les transitions du cycle | Changer une sous-tâche peut terminer le parent. Une échéance peut admettre Work ou Process. Ni le réveil ni le calendrier ne certifient l’exécution | [Commandes Projet](../../back/tests/events-commands.mjs), [récurrence et verdict](../../back/app/goal/calendar/tests.rs) |
| Agents, Skills et services | La création, l’édition et l’archivage appartiennent à chaque domaine. Connexions confirme l’état du compte et les politiques locales. Services confirme la définition et les paramètres globaux | Un changement de harnais ou d’équipe peut modifier les capacités. Les politiques d’outil et la résolution de compte restent obligatoires à l’emploi | [Gestion d’agent](../../back/app/agent/edit/tests.rs), [services et comptes](../../back/app/services/administration/tests.rs), [contrôles des producteurs](../../back/tests/events-producers.sh) |
| Dream et disponibilité | Paramètres valide l’activation. Dream distingue observation du créneau, sélection, entrée dans le traitement et fin d’une tentative | L’appel vocal ou un Work peut occuper le créneau entre deux vérifications. Le balayage récupère les baux. La publication du suivi ne réserve rien | [Pause et réactivation](../../back/tests/events-commands.mjs), [exclusion et reprise](../../back/app/dream/scheduler/tests.rs), [reprise du suivi](../../back/app/dream/scheduler/publisher/tests.rs) |
| Documents, fichiers et partage | Documents possède les versions, les références et les consentements, Stockage les objets immuables, Projet les liens et commandes de partage, Fichiers les observations distantes | Les triggers cumulent les lecteurs des tâches, documents, conversations et processus. Les API de lecture restent responsables du droit. Un inventaire incomplet ne confirme aucune suppression | [Accès indirects](../../back/tests/dbadmin/file-access.sql), [navigation à plusieurs sessions](../../back/tests/events-browser.mjs), [versions, PDF et fournisseurs](../../back/tests/events.mjs) |
| Conversations, messagerie et voix | Chat confirme salons, préférences personnelles, brouillons et commandes Deep. Voix confirme les transitions de session | Les passerelles rejoignent le journal Messenger. Un message, un envoi ou un acquittement ne peut être déduit d’une notification WebSocket | [Commandes Chat](../../back/tests/events-commands.mjs), [passerelles, approbations et voix](../../back/tests/events-producers.sh) |
| Processus | Process confirme les métadonnées et révisions natives, le propriétaire, l’archivage, le lien externe et la suppression d’une exécution | Les timers, signaux et callbacks restent corrélés à l’attente dans le moteur. Une rediffusion ne doit pas produire de deuxième transition | [Édition](../../back/tests/events-commands.mjs), [signaux](../../back/app/process/signal_deliveries/tests.rs), [callbacks](../../back/app/process/external_callback/tests.rs) |
| Personnes, sécurité et administration | Comptes, Autorisations, Équipes, Contacts et Paramètres confirment chacun leurs écritures | Les appartenances et suspensions modifient les lectures effectives. Le journal d’audit, la révocation de session et la vérification des privilèges demeurent indépendants des règles | [Équipes](../../back/core/team/tests.rs), [paramètres](../../back/core/params/routes/tests.rs), [comptes et rôles](../../back/tests/events.mjs) |
| Mémoire, IA et contenus | Mémoire valide les opérations privées, LLM les profils, Harnais les affectations et Lab les jeux et cas | Les appels physiques et le coût restent chez LLM. Le suivi Dream ne publie aucun souvenir ni donnée de cas. La restauration garde les droits du propriétaire | [Mémoire et Lab](../../back/tests/events-commands.mjs), [profils, affectations et restauration](../../back/tests/events-producers.sh) |
| Extensions, environnements et intégrations | Le registre Plugin confirme installation, activation, désactivation et retrait | Les outils MCP, la Console et les exécuteurs gardent leurs propres autorisations et journaux. Une prévisualisation ne vaut pas installation | [Isolation et sélection](../../back/app/plugin/provider_tests.rs), [registre](../../back/app/plugin/registry.rs) |

Les notifications, échéances et reçus mentionnés ci-dessus existaient avant
le routage. Le pilote ajoute les décisions du registre et les reçus de ses
seules branches différées. Pour chaque future bascule, identifier le propriétaire
qui cessera d’agir, observer les deux décisions sur la même commande puis
compter les effets réellement obtenus, y compris après un rejeu. Aucun
déclencheur historique n’est retiré par la publication d’une règle.

### Commandes et transactions du 17 décembre 2026

Codex a exécuté les [douze parcours HTTP](../../back/tests/events-commands.mjs)
avec PostgreSQL jetable et Dream en pause. Les règles de chaque parcours
partagent une révision dédiée. Pour 77 types, le client compare la liste
complète des livraisons attendues, répétitions comprises, à celle des
livraisons sans tentative. Les vérifications couvrent les commandes Projet,
les sujets, les comptes et invitations, les connexions, les processus
externes, les souvenirs, le Lab, les fonctions des agents, les documents,
les compétences, le Chat et l’Agenda. Le serveur SMTP est interne au test.

Le test de routage seul laissait passer quatre doublons. Sur un sujet,
un souvenir, un jeu de données du Lab et un lien de processus externe,
modifier puis enregistrer à l’identique produisait deux livraisons de mise
à jour. Les quatre commandes s’appuient désormais sur le résultat de
l’écriture. Le même scénario a produit une seule livraison dans chaque cas.
Le contrôle inclut aussi les refus de révision périmée lorsque la commande
prend une révision. La preuve porte sur l’admission en file. Une règle de
réveil immédiat ou un effet externe demande son propre contrôle.

**Extension du contrôle HTTP.** Un second relevé avec 15 parcours et
91 types distincts couvre les paramètres de l’instance, les Services et
les définitions Process natives. Deux sauvegardes identiques de la connexion
après modification produisaient trois signaux `connection.updated` au total.
Le rejeu d’une modification de Service en produisait deux. Les mêmes essais
donnent désormais une seule mise à jour par changement. Deux modifications
concurrentes du même paramètre ont produit un seul fait. Le rejet de
l’admission a laissé la valeur précédente lisible. Imposer une valeur globale
déjà présente a été compté, conserver son masque et saisir à nouveau le même
secret ont laissé les compteurs inchangés.

La maintenance manuelle a livré une demande avec le lien vers son reçu,
sans étape de réservation autonome. Un compte témoin a reçu 403 à la lecture
du reçu. Le scénario de paramètres a relancé Dream pour vérifier les cinq
livraisons en attente, puis l’a remis en pause. Le contrôle des autres
parcours s’arrête à l’admission. Le journal de cette exécution se trouve
dans `artifacts/events/application-commands.log`.

**Contrôle étendu aux documents et au Chat.** Sur les sources issues de
`0accc2ad`, les 16 parcours HTTP ont vérifié 102 types distincts. La création
et la modification de Service figurent aussi dans les contrôles SQL. Un échec
d’admission n’a laissé ni pièce jointe visible, ni classement partiel, ni
notification Chat désactivée. Les sauvegardes identiques de préférences,
y compris deux écritures concurrentes, ont laissé une seule transition par
changement. Le journal local est `artifacts/events/extended-commands.log`.

**Reprise de Dream.** Le [parcours de reprise](../../back/tests/events.sh)
injecte un reçu dont le premier bail a expiré et dont la projection est
invalide. Dream a livré une expiration, une reprise et une nouvelle tentative
planifiée. Le reçu était alors en attente après deux essais, sans bail actif.
Le test a avancé son échéance. Le troisième essai a épuisé le budget et livré
un seul échec. La lecture de PostgreSQL confirme l’état final et la libération
du bail. Chaque livraison de suivi a réussi au premier essai.
Après retrait des règles, la recherche par reçu retrouve les huit livraisons
dans l’ordre de l’historique, avec leurs actions et leur source d’origine.
Le filtre des livraisons en erreur est vide, car l’échec porte sur le
traitement source. Les parcours Samba et WebDAV de cette même recette ont
vérifié la reprise de page, l’annulation, la réponse tardive et la liste
incomplète sur l’image serveur `562de6b7c138`.

**Émissions après validation.** Les 34 premiers [scénarios Rust](../../back/tests/events-producers.sh)
ont réussi séparément sur PostgreSQL jetable. Le binaire de test consigne
uniquement le nom des signaux du port commun après validation de la transaction.
La suite contrôle les quantités attendues pour 77 types distincts. Elle couvre
75 des émissions en attente et complète les contrôles de dates locales pour
les exceptions et déplacements d’occurrences d’Agenda. Les parcours avec et
sans moteur de livraison utilisent le même critère de validation de la transaction.
Ce comptage ne prouve pas l’exécution d’une règle chez un destinataire.

Le [parcours CalDAV](../../back/app/calendar/sync/tests.rs) a simulé une
indisponibilité, répété l’enregistrement de l’échec puis réussi une reprise
avec découverte d’un second agenda. La réception répétée du même contenu
après conflit a produit une seule résolution. Le [scénario Mail](../../back/bridge/mail/administration/tests.rs)
a compté une seule soumission en présence d’une réponse SMTP finale perdue.
Les 16 scénarios de `--events-consumers` ont également réussi. Certaines
commandes figurent dans les deux suites.

### État du catalogue

**Bilan des contrôles métier.** Sur l’image du dernier pilote, les 40 scénarios
Rust ont confirmé les 116 quantités attendues pour 110 types distincts. Dans
le Chat, par exemple, les deux comptes ont changé leur libellé. Seul le compte
lié a changé l’affichage du dernier message, que le membre natif masquait déjà.
Les 16 parcours HTTP couvrent 102 types, dont 16 communs aux deux séries.
Le tableau répartit les 196 types distincts entre les deux séries en ne
comptant chacun qu’une fois. Les 16 scénarios de consommation et le contrôle
SQL des droits hérités ont également réussi. Les journaux locaux sont
`artifacts/events/qualified-producers.log`, `artifacts/events/trace-commands.log`
et `artifacts/events/final-consumers.log`.

| Vague | A | B | C | D | E | F | G | H | Total |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Raccordés | 28 | 79 | 49 | 16 | 46 | 53 | 23 | 4 | 298 |
| Dont contrôles des commandes HTTP | 1 | 38 | 15 | 7 | 10 | 18 | 11 | 0 | 100 |
| Dont émissions après validation SQL | 0 | 22 | 25 | 9 | 6 | 25 | 5 | 4 | 96 |
| Dont contrôles Objectifs et reprise de Dream | 0 | 0 | 0 | 0 | 7 | 0 | 0 | 0 | 7 |
| Dont autres parcours du pilote | 27 | 19 | 9 | 0 | 23 | 10 | 7 | 0 | 95 |
| Conditionnels | 10 | 22 | 57 | 71 | 82 | 56 | 11 | 32 | 341 |
| Écartés | 5 | 14 | 14 | 3 | 27 | 11 | 27 | 9 | 110 |
| Extensions | 0 | 1 | 2 | 0 | 0 | 1 | 0 | 10 | 14 |
| Candidats initiaux | 43 | 116 | 122 | 90 | 155 | 121 | 61 | 55 | 763 |

Les 267 signaux du [port commun](../../back/core/events/facts.rs) offrent le
réveil local et l’actualisation différée du suivi. Leurs règles ne reçoivent
aucune donnée métier. Le test de routage traite chaque type. Les [scénarios
HTTP](../../back/tests/events.mjs) exercent un sous-ensemble des commandes,
dont l’annulation de la tâche en cas de refus d’admission, le rejeu, la
progression des parents et le changement d’état d’une connexion.
Sur les routes HTTP natives, la configuration Projet distingue la création
et la modification. Une sauvegarde identique ne réémet rien. Le parcours
Objectifs change la cadence et le référent, reprend, demande deux fois
le même lancement, suspend deux fois, termine puis vérifie le refus d’une
nouvelle suspension. Chaque transition effective est observée une fois.

**Équipes et rôles.** Dans le parcours HTTP `make tests ARGS=--events-files`,
la création de l’équipe compte une adhésion pour son responsable.
L’ajout et le retrait d’un humain puis d’un agent comptent chacun une fois,
malgré les répétitions. Le retrait du responsable a renvoyé 409 et l’ajout
par un utilisateur sans droit a renvoyé 403. Le scénario vérifie aussi
l’affectation et le retrait d’un rôle, deux changements du rôle par défaut
et deux modifications de privilèges. Sur la fiche agent, les quatre sauvegardes
produisaient quatre mises à jour et aucune adhésion. Après correction, seuls
l’ajout et le retrait effectifs émettent une modification et le signal d’équipe
associé. Pour les compétences, l’échec d’admission a laissé la clé du paquet
réutilisable et seule une modification réelle de la politique est comptée.

**Coût des associations.** Sur PostgreSQL jetable, dix consultations du
catalogue avec une règle active ont produit dix relectures des règles avant
la mise en cache et zéro après, hors changement de révision. Le test autorise
le renouvellement périodique indépendant de chaque serveur. Les vérifications
des droits et de la révision restent actives. Les 280 transactions de partage
mesurées n’ont pas relu le registre. Pour 1 comme pour 100 destinataires,
le scénario compte 19 instructions SQL sans règle, en observation et en
direct, puis 20 en différé avec l’écriture groupée. Ces mesures concernent
la transaction métier. Dream contrôle de nouveau la règle à la livraison.

**Décisions et activation.** Les 763 identifiants ont un statut, 298 sur 763
sont proposés à la configuration et 0 sur 763 sont actifs à l’installation.
Les [465 indisponibilités](../../back/app/dream/events/unavailable.json) apparaissent
par motif dans Dream. Une simulation ou une publication ne peut pas les activer.
Le rapprochement vérifie la partition complète, y compris les motifs.

- Les 341 cas conditionnels exigent la confirmation du propriétaire de la
  transaction (49), une capacité du fournisseur (45), le journal du domaine
  (79), le contrôle des tentatives et des états terminaux par le moteur (106),
  une preuve distincte de la projection (24) ou l’isolation du contexte (38).
- Les 110 exclusions du périmètre courant protègent les lectures sans audit
  automatique (42), les échéances déjà gérées par un planificateur (26), les
  contrôles d’accès (16), les opérations de reprise et diagnostics (14) et
  les mécanismes susceptibles de se redéclencher (12).
- Les 14 extensions exigent une nouvelle commande ou un nouveau signal.
  Les créneaux d’Agenda, notamment, ne se déduisent pas du repos de Dream.

Sur les 255 premiers types raccordés, 158 disposaient initialement du seul
test de routage. Les douze parcours HTTP initiaux ont apporté un contrôle
complémentaire à 77 de ces lignes, les transactions Rust à 75, les commandes
Objectifs à 3 et la reprise de Dream à 3.
Le tableau affecte chaque type à une seule preuve principale, même si plusieurs
scénarios l’exercent. Le CSV précise la portée de chaque contrôle. Avant une
activation, vérifier la commande ciblée, son rejeu, les droits du destinataire
et l’effet obtenu. Un parcours MCP qui emprunte une transaction doit obtenir
la confirmation du propriétaire au moment de la validation finale.

**Cycles d’Objectifs.** Le [test de récurrence](../../back/app/goal/calendar/tests.rs)
vérifie l’absence de livraison quand le référent est indisponible. Deux exécuteurs
concurrents puis une nouvelle tentative ont créé un seul cycle, une liaison et
une admission Work. Le même test a rapproché les trois cycles Process suivants
de deux décisions de poursuite et d’un arrêt. Le refus de démarrer un processus
archivé produit un échec d’objectif sans cycle supplémentaire. Une admission
Process reste distincte d’une preuve d’exécution chez un fournisseur.

Appliquer le [découpage exhaustif par préfixe](architecture-evenementielle.md#vagues). Les pilotes déjà livrés entrent dans le décompte. Pour chaque vague, comparer l’existant à la nouvelle décision en observation, migrer un périmètre, vérifier l’effet puis répéter le retour arrière avant d’élargir.

| Suivi | Périmètre | Preuve complémentaire avant extension | Contrôle du périmètre actuel |
|---|---|---|---|
| E70 · A | Fichiers et partage | Un inventaire distant incomplet ne déclenche aucune suppression | [Parcours HTTP](../../back/tests/events.mjs) avec Samba et WebDAV, droits de lecture vérifiés à nouveau à la livraison |
| E71 · B | Documents, projets, tâches et équipes | Révision devenue obsolète, héritage, archivage et deux équipes communes | [Archivage](../../back/app/document/manager_projection/tests.rs), refus, partage et progression des parents via HTTP |
| E72 · C | Services, connexions, Mail et Agenda | Séparation des comptes, envoi incertain, récurrence déplacée et rappel unique | [Accusé SMTP perdu](../../back/bridge/mail/administration/tests.rs), [révisions et baux Agenda](../../back/app/calendar/sync/tests.rs) et modification HTTP de l’horaire |
| E73 · D | Chat, conversations et voix | Un seul message canonique dans Chat autonome et intégré, quel que soit le canal | [Message et réponse](../../back/app/chat/message_router/tests.rs), [sauvegardes concurrentes du brouillon](../../back/app/chat/message_router/tests/draft_http.rs). Aucun nouvel envoi multicanal |
| E74 · E | Dream, Work, Goal et Process | Un seul démarrage par cycle. Un timer et un callback concurrents ne terminent pas deux fois une attente | [Cycles](../../back/app/goal/calendar/tests.rs), [callbacks concurrents](../../back/app/process/external_callback/tests.rs), [attentes armées](../../back/app/process/run_router/tests/control/events.rs) et [priorité à l’échéance](../../back/app/process/signal_deliveries/tests.rs). Le timer et le callback externe ont été vérifiés séparément |
| E75 · F | Agents, Skills, mémoire, modèles et médias | Préserver le flux de la [façade agentique proposée](facade-execution-agentique.md). Reconnecter un observateur ne répète aucun effet | [Modification de la fiche](../../back/app/agent/edit/tests.rs), [propriété des compétences](../../back/app/skill/router/tests.rs) et comptage HTTP des changements effectifs |
| E76 · G | Comptes, rôles, contacts et administration | Une session révoquée ne reçoit plus de données protégées | [Relecture des identifiants](../../back/core/user/session_reads.rs), refus HTTP et retrait de l’onglet sans les droits nécessaires |
| E77 · H | Extensions et environnements | Une capacité absente reste indisponible avec motif explicite | [Isolation des extensions](../../back/app/plugin/provider_tests.rs), refus d’un type indisponible à la simulation et [recherche dans Dream](../../front/browser-tests/dream-events.spec.mjs) |

**Suivi de couverture.** À chaque vague, rapprocher par identifiant le [CSV](catalogue-evenements.csv) du registre testé. Consigner le domaine propriétaire, le statut, les niveaux compatibles, le scénario et la preuve ou le motif d’écart. Publier séparément le nombre de candidats instruits et le nombre actif. À la clôture, les 763 candidats initiaux doivent tous avoir une décision. Les nouveaux candidats sont suivis séparément.

## J8 — Exploiter et retirer les anciens chemins

### Qualification locale du 17 décembre 2026

Les 16 scénarios Rust de `make tests ARGS=--events-consumers` et le
[contrôle SQL des droits effectifs](../../back/tests/dbadmin/file-access.sql)
ont réussi sur PostgreSQL. Un humain et un agent sont restés lecteurs après
leur départ de la première équipe. Le retrait de la seconde leur a fait
perdre la lecture. Le propriétaire est resté autorisé.
Le [serveur SMTP synthétique](../../back/bridge/mail/administration/tests.rs)
a reçu le message avant la perte de la réponse finale. Le journal Mail a
conservé `uncertain` et une nouvelle approbation a renvoyé 409.
Le [parcours Chat](../../back/app/chat/interaction_router/tests/mail.rs)
a conservé la décision et l’état incertain. Les contrôles Process ont vérifié
la rediffusion d’un callback et la protection des attentes. Le timer a eu
priorité sur un signal émis à l’échéance. Deux signaux antérieurs suivis
d’un rejeu ont laissé un seul reçu de réveil. Les contrôles de
session ont relu les droits et identifiants. Le rapport local
`artifacts/events/consumers.log` distingue ces preuves sur les propriétaires
existants du routage des nouvelles règles. Ces scénarios ne réalisent aucun
envoi à un compte externe.

Codex a exercé les sources de développement non commitées à partir de
`b17f1686` avec PostgreSQL 17 jetable. Les [contrôles de maintenance](../../back/tests/events-maintenance.sh)
sont inclus dans `make tests ARGS=--events-admin`. Une image du schéma sans les
tables événementielles conserve un reçu antérieur après deux synchronisations.
La seconde ne modifie pas le schéma. Ce cas synthétique ne couvre pas toutes
les migrations depuis une distribution antérieure.

Dans Chromium, un administrateur a simulé puis publié le classement, le résumé,
la revalidation et la miniature PDF, puis une règle Mail. Seule la règle Mail a
été suspendue. La relance au clavier a remis une seule branche en attente.
Les requêtes de consultation d’un autre compte sans privilège ont reçu 403.
Le test de restauration a transféré la base vers une base vide par `pg_dump`.
Après publication d’une révision compatible, la branche sélectionnée a réussi
à sa deuxième tentative, sa voisine est restée en erreur à la première. La
[purge explicite](../../back/app/dream/events/prune.sql) a retiré 500, puis 1,
puis 0 reçu en 337 ms lors du dernier essai isolé, contrôles et trajets Docker
compris. La branche relancée était prête avec un âge mesurable. Après retrait
des règles, l’âge est revenu à `null` et le total est resté inchangé. La voisine en
erreur a protégé l’autre livraison ancienne. Les clés des occurrences restent
en base. Le stockage des clés et des versions reste à surveiller.

Le relevé local `531725` mesure la reprise de 6 000 livraisons. Les 2 999
`high` se terminent en 10 012 ms, les 3 000 `normal` avant 17 359 ms et la
dernière `low` en 18 370 ms. L’attente totale de cette dernière atteint
20 307 ms. Les 13 actualisations ont conservé les 6 000 reçus. Deux onglets
ont fermé l’aperçu en 192 ms en local, 178 ms à la reconnexion et 60 278 ms
sur le serveur distant sans signal local, sans téléchargement. Ces étapes
ont précédé une collision de données de test sur la connexion Chat. Ce relevé
partiel ne certifie pas la suite complète et ne fixe pas de budget de production.

**Nouvelle mesure sur le relevé local `903497`.** Pour 100 bénéficiaires,
chaque ligne représente dix attributions et dix retraits du même partage.

| Configuration | HTTP p50 (ms) | HTTP p95 (ms) | Instructions SQL par mutation |
|---|---:|---:|---:|
| Registre vide | 19,25 | 26,66 | 19 |
| Observation | 15,36 | 24,28 | 19 |
| Direct sur le partage | 29,97 | 34,46 | 19 |
| Direct sur l’accès effectif | 23,16 | 40,08 | 19 |
| Direct et différé, file vide au départ | 23,41 | 37,63 | 20 |
| Accumulation | 24,97 | 31,73 | 20 |
| Rattrapage | 22,54 | 34,23 | 20 |

Pendant le rattrapage, les 4 000 livraisons initiales et les 2 000 nouvelles
ont abouti. Dream a conservé les 6 000 reçus pour 21 actualisations du suivi.
Dans l’essai séparé par priorité, les 2 999 livraisons hautes ont abouti
en 6 006 ms, les 3 000 normales avant 12 154 ms et la dernière basse en
13 186 ms, soit 14 206 ms depuis sa création. Les 13 actualisations ont
respecté les trois priorités. Ces échantillons sur poste partagé permettent
de compter les écritures et de contrôler le rattrapage. Ils ne suffisent
pas à fixer un objectif de latence en production.

**Interruption du suivi sur deux serveurs.** Le relevé `849192` a reproduit
quatre réponses HTTP 503 de `/api/dream/overview` après arrêt du second
serveur. Le premier avait quitté définitivement sa boucle de publication
dès son remplacement. Le scénario à une instance ne changeait jamais
de publieur. Le [contrôle PostgreSQL](../../back/app/dream/scheduler/publisher/tests.rs)
couvre maintenant la perte des publications, l’arrêt explicite et un calcul
tardif. Le [parcours à deux serveurs](../../back/tests/events.sh) exige une
nouvelle observation sur le serveur restant avant de rouvrir Dream dans Chromium.

**Résultat après correction.** Le 17 décembre, Codex a rejoué
`make tests ARGS=--events` jusqu’à sa sortie avec le code 0 sur l’arbre de
travail issu de `b17f1686` (image serveur `2490672afa13`). Les 17 tests Rust
et la reprise du suivi ont réussi. L’administration PDF et Mail a fonctionné
sans erreur HTTP 5xx après arrêt du pair. Le retrait d’accès a fermé les
aperçus en 202 ms localement, 179 ms à la reconnexion et 60 060 ms via la
relecture de secours sur le pair, sans téléchargement. Les parcours Samba
et Nextcloud avec serveur WebDAV synthétique, les 255 correspondances du
registre, la restauration et la purge des 501 reçus (412 ms) ont réussi.
Le journal local `artifacts/events/takeover.log` complète les mesures de
`artifacts/events/galaris-rust-tests-903497.jsonl`. Les contrôles ciblés des
consommateurs et de l’interface sont distincts de cette exécution.

**Contrôle des 298 types et des statistiques.** Sur l’image de développement
`7540cd83b76f`, Codex a rejoué le pilote complet avec deux serveurs et
PostgreSQL 17 jetable. Les 17 tests Rust et le rapprochement des 763 lignes
avec l’API ont réussi. Les 280 commandes de partage respectent les
[limites du scénario](#budgets) avec 1 puis 100 bénéficiaires. La première
modification est arrivée sur le pair en 18 ms. Après révocation, Chromium a
fermé les aperçus en 384 ms en local, 199 ms à la reconnexion et 60 327 ms sur
le pair privé de notification, sans téléchargement.

Le [test de charge](../../back/tests/events.mjs) génère 6 000 demandes
d’actualisation du tableau de bord Dream sur un seul projet fictif. Il modifie
un droit d’écriture, le retire, puis attribue et retire le partage 30 fois,
d’abord à 99 comptes synthétiques, puis à 100. Chaque changement de droit
pour un compte crée une demande. Les 2 999 attributions ont la priorité haute,
les 3 000 retraits la priorité normale et la modification initiale la priorité
basse. L’action `refresh_dream` émet un signal interne. Ce scénario n’envoie
aucun message ou fichier à un destinataire externe.

| Priorité | Livraisons réussies | Actualisations | Délai médian depuis l’admission (ms) | p95 (ms) | Fin depuis la reprise (ms) |
|---|---:|---:|---:|---:|---:|
| Haute | 2 999 | 6 | 9 128 | 13 049 | 12 178 |
| Normale | 3 000 | 6 | 19 600 | 22 151 | 20 629 |
| Basse | 1 | 1 | 25 540 | 25 540 | 21 654 |

Les 5 987 demandes regroupées conservent chacune leur reçu. Le lot terminé
ne laisse aucune erreur, attente ou reprise. La ligne basse est une observation
unique. Les quatre tables, index compris, occupaient 5 120 000 octets avant
le lot, 7 872 512 en attente et 9 281 536 après traitement. Les lectures des
statistiques ont pris respectivement 39, 52 et 57 ms. Le stockage inclut les
essais antérieurs de la même base. Ces mesures sur machine partagée ne fixent
aucun seuil de production.

Après restauration, la branche reprise conserve une expiration de bail et
deux tentatives. Sa voisine reste en erreur, avec une seule tentative et
aucune expiration. La purge a retiré 501 reçus en 464 ms. Le relevé
`artifacts/events/galaris-rust-tests-3254618.jsonl` et le journal
`artifacts/events/current-pilot-298.log` sont locaux. Cette image précède
le contrôle complémentaire du droit de configuration et la recherche par reçu.

**Contrôle des accès sur l’application assemblée.** Un compte ayant conservé
`DREAM_EDIT` après retrait de `DREAM_CONFIG_ACCESS` pouvait publier une nouvelle
version bien que la lecture lui soit déjà refusée. Le contrôle précédent
vérifiait la consultation seule sans le droit d’édition. Après correction,
les deux commandes ont renvoyé 403 et le registre est resté vide. Le
[parcours Rust](../../back/app/dream/receipts/tests/event_rules.rs) vérifie
aussi la suspension, la réactivation et la relance sans droit de configuration.

Dans Chromium, un second compte synthétique a retiré `AGENT_MANAGE_ALL` au
premier via l’administration des rôles. Le refus sur le reçu laissait les
anciennes règles visibles. Le [scénario de composant](../../front/browser-tests/dream-events.spec.mjs)
contrôle désormais le refus sur le reçu et celui sur ses livraisons.
Avec l’interface `3ee44679e429` et le serveur `562de6b7c138`, Codex a observé
trois réponses 403 sur la synthèse, la liste et le détail. Les données chargées
ont disparu et le même reçu s’est rouvert après rétablissement du droit puis
nouvelle lecture. La consultation sur mobile a aussi distingué la branche
sélectionnée de sa voisine et retrouvé les deux depuis leur occurrence.
Les journaux locaux sont `artifacts/events/permission-corrected.log`,
`artifacts/events/latest-ui-live-access.log` et `artifacts/events/trace-files-298.log`.

**Nouvel essai avec la recherche par reçu.** Sur le serveur `562de6b7c138`,
les 17 tests Rust et le parcours à deux serveurs ont réussi. Les 280 commandes
de partage ont conservé les mêmes nombres de requêtes SQL. Le lot de 6 000
demandes fictives a de nouveau produit 13 signaux internes, en 12 643 ms
après la reprise. La première modification est arrivée sur le pair en 25 ms.
Chromium a fermé les aperçus en 203 ms localement, 176 ms à la reconnexion
et 60 062 ms après perte de la notification sur le pair, sans téléchargement.
Après restauration, la purge a retiré 501 reçus en deux lots en 367 ms,
vérification comprise. Les mesures du poste partagé sont consignées dans
`artifacts/events/galaris-rust-tests-3623473.jsonl` et
`artifacts/events/final-pilot-trace.log`.

**Retour arrière.** La suspension et la réactivation ont conservé les identités
et priorités initiales. Une erreur de livraison a annulé l’effet local, puis
la reprise sur le pair a réussi sans répéter la branche déjà confirmée. Les
contrôles de droits, l’admission Mail, les effets externes, les échéances et
les journaux existants gardent leurs propriétaires. Aucun ancien producteur
d’effet n’a été supprimé faute de preuve de substitution. Le [guide d’exploitation](../../docs/fr/architecture/flows/dream.md#event-operations)
détaille le gel, la réconciliation et la conservation.

### Critères de réception

- [x] **E80 · Charge et maintenance.** Mesurer âge et débit par priorité, attentes prolongées de `low`, délais des appels directs, volume des reçus et coût de purge. Répéter restauration et reprise avec des versions de règles encore référencées.
- [x] **E81 · Retour arrière.** Couper les nouveaux départs de la branche concernée, laisser finir ou réconcilier ses baux et conserver les résultats acquis. Restaurer l’ancien propriétaire pour les futures commandes uniquement. Traiter le retard explicitement. Les appels directs ne sont jamais rejoués.
- [x] **E82 · Clôture.** Retirer uniquement les anciens déclencheurs dont le remplacement a été prouvé. Actualiser les parcours FR/EN, le guide d’exploitation et la cartographie. Archiver les preuves et les limites encore ouvertes par domaine.

## Vérifications à mobiliser pendant l’implémentation

Ces commandes sont des points de départ ciblés. Étendre les scénarios existants aux garanties nouvelles. Vérifier les tests réellement exécutés et conserver les résultats de la révision testée.

| Parcours | Contrôles existants à compléter |
|---|---|
| Pilote complet côté serveur | [Parcours de partage et de reprise](../../back/tests/events.mjs) via `make tests ARGS=--events` |
| Administration et maintenance | [Chromium](../../back/tests/events-browser.mjs), [mise à niveau et restauration](../../back/tests/events-maintenance.sh) via `make tests ARGS=--events-admin` |
| Propriétaires des effets | [Scénarios PostgreSQL par domaine](../../bin/test-back-rust.sh) via `make tests ARGS=--events-consumers` |
| Commandes et admissions | [Parcours HTTP](../../back/tests/events-commands.mjs) via `make tests ARGS=--events-commands` |
| Émissions après validation | [Comptages par scénario Rust](../../back/tests/events-producers.sh) via `make tests ARGS=--events-producers` |
| Expiration des baux, objectifs et inventaires distants | [Parcours Dream](../../back/tests/events.sh) via `make tests ARGS=--events-files` |
| Scheduler et baux | [Test de reprise](../../back/app/dream/scheduler/tests.rs) avec `make tests ARGS=postgres_dream_scheduler_pauses_reclaims_and_projects_once` |
| Partage et mise à niveau | [Projections d’accès](../../back/tests/dbadmin/file-access.sql) via `make tests-rust-dbadmin`, puis `make tests-rust-project` |
| Téléchargement | [Lecture des octets et isolation](../../back/app/file_share/downloads/tests.rs) avec `make tests ARGS=postgres_managed_file_download_keeps_owner_scope_and_streams_existing_bytes` |
| Temps réel | [Périmètre autorisé](../../back/core/websocket/tests.rs) avec `make tests ARGS=postgres_websocket_long_work_projection_uses_a_bounded_notice_and_live_room_scope`, puis [tests du client](../../front/core/websocket.test.mjs) |
| Deux sessions | [Scénario Chromium sur application assemblée](../../back/tests/events-browser.mjs) avec `make tests ARGS=--events`. Les [tests de pièces jointes](../../front/browser-tests/project-attachments.spec.mjs) et [Fichiers](../../front/browser-tests/file-browser.spec.mjs) contrôlent séparément les réponses tardives |
| Contrats et frontières | Selon le lot, `make typecheck`, `make project-context`, `make architecture-check` et `git diff --check` |
