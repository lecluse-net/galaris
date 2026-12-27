---
type: spike
title: "Actualisation des nomenclatures entre onglets et sessions"
status: draft
refined: false
documentation: true
---

# Actualisation des nomenclatures entre onglets et sessions

## Résultat attendu et limite

Une modification enregistrée actualise le store Pinia propriétaire et les vues qui l'utilisent.
Le catalogue reste chargé au premier usage et les projections soumises à des droits différents
restent séparées. La présente conception est **front uniquement**. Le serveur Rust, le protocole WebSocket et la base de données restent inchangés.

**Choix proposé** — propager les écritures confirmées entre onglets du même profil de navigateur
via `BroadcastChannel`, écouter les événements WebSocket déjà disponibles quand ils correspondent
à la donnée modifiée, et garder un seuil de 15 minutes comme filet de rattrapage à l'usage.
Sans événement émis par le serveur, un front ne peut pas apprendre instantanément qu'un autre
navigateur, un autre appareil, une autre session isolée ou un appel direct à l'API a modifié
un catalogue. Le cas d'un paramètre ajouté depuis un autre appareil relève donc du rattrapage,
pas du temps réel. Aucun nouvel émetteur serveur n'est prévu dans ce chantier.

Le [contrat des caches bornés](../decisions/0142-bounded-client-read-caches.md) reste le point
de départ. Réutiliser le [socle Pinia](../../front/core/util/sessionStore.ts), le [client WebSocket
existant](../../front/core/websocket.ts) et la [génération de session](../../front/core/api.ts).
Le [signal photo](../../front/core/util/composition/people/userAvatarEvents.ts) montre le modèle de relecture autorisée.
L'événement `goal_settings.update` correspond aux [réglages des objectifs](../../front/app/goal/stores/goalStore.ts),
pas à leur liste de catégories. Ne pas étendre un événement à un domaine que son contrat ne couvre pas.

## Flux proposé

1. Une action de store confirme une mutation dans la session courante. Elle continue à appliquer
   sa réponse locale comme aujourd'hui, puis publie uniquement les clés de catalogue touchées sur
   un canal d'invalidation de la même origine. Le message porte la génération de session, sans
   jeton, données, identifiant métier ni URL. Une liste fermée de clés couvre les catalogues existants.
2. Seuls les onglets connectés traitent les signaux. Un autre onglet ignore les clés inconnues,
   les messages d'une ancienne génération et les catalogues qu'il n'a jamais utilisés.
   Pour les autres, un seul coordinateur regroupe les signaux
   de même clé pendant une fenêtre fixe de **250 ms**. Un flux continu ne repousse pas sans fin
   le premier rafraîchissement. Une réception ne republie pas le message.
3. Le store relit sa projection via le chemin API et les autorisations ordinaires. Une clé de
   domaine telle que « connexions » ne rafraîchit que les calendriers et schémas de fichiers
   par agent déjà chargés et que la mutation peut affecter. Ne pas transmettre de références d'agents
   sur le canal et ne pas ouvrir de deuxième connexion Socket.IO.
4. Une invalidation pendant une lecture rend son résultat obsolète et laisse au plus une relecture
   en attente pour la clé et la session. À la prochaine utilisation, une lecture normale attend
   la même requête. Une erreur réseau conserve la dernière projection lisible et permet une
   nouvelle tentative, sans boucle automatique. Un refus d'accès retire la projection concernée.
   Un changement de compte, de rôle ou une déconnexion annule les rafraîchissements en attente.
5. Pour les domaines couverts par un événement WebSocket existant, la reconnexion revalide les
   seules projections déjà utilisées, même si elles ont moins de 15 minutes. Pour les autres,
   vérifier l'âge depuis la dernière lecture complète réussie à la prochaine utilisation, au
   retour au premier plan et au retour en ligne. Relire si l'âge dépasse **15 minutes**. Pas de
   minuterie de lecture en continu. Un écran laissé ouvert et visible ne bénéficie donc pas d'un
   délai maximal de 15 minutes pour une écriture distante non signalée. Si ce délai devient une
   exigence, arbitrer séparément une lecture périodique limitée aux vues visibles.

Le rafraîchissement ne réinitialise pas un formulaire en cours. Les champs non modifiés suivent
le store. Les saisies locales, les sélections et les conflits de version restent sous le contrôle
de l'éditeur et des contrats de sauvegarde existants. Un environnement sans `BroadcastChannel`
conserve la mise à jour locale et le rattrapage à l'usage.

## Lots et réception

| Lot | Périmètre | Preuve attendue |
|---|---|---|
| 1 — Paramètres | Piloter l'invalidation entre onglets avec le store des paramètres. Couvrir les écritures des écrans d'accueil et de réglages sans modifier leurs API. | Deux onglets synthétiques de la même session. Après plusieurs écritures rapprochées dans l'un, l'autre affiche la dernière valeur après une seule relecture groupée. Sans activité, aucune lecture périodique. |
| 2 — Catalogue par catalogue | Agents et sélecteurs, civilités, équipes, rôles, privilèges et listes, catégories d'objectifs, skills et catégories, Services, connexions, fournisseurs/modèles/profils LLM, harnais, plugins, formats documentaires, calendriers et schémas de fichiers par agent, configuration et descripteurs du Lab. Pour chaque famille, inventorier les écritures et leurs projections dépendantes. | Chemins représentatifs de création, édition et suppression. Une liste jamais ouverte n'est pas chargée. Les lectures avec des droits différents restent distinctes. Les événements photo et réglages d'objectifs existants gardent leur fonctionnement. |
| 3 — Reprise et isolement | Réutiliser les événements serveur déjà émis et prouvés pour la projection concernée. Qualifier la perte de notification, le changement de session et le rattrapage sans événement. | Deux contextes de navigateur indépendants. Une modification distante non signalée apparaît au retour sur la vue après le seuil. Pour un signal existant, déconnecter le socket, modifier la donnée puis vérifier le rattrapage à la reconnexion. Vérifier également l'échec réseau, le refus, la réponse tardive, le formulaire en cours et l'absence de fuite entre rôles. |

Les tags, dossiers personnels, sujets, contacts, personnes, processus, recherches et listes
opérationnelles restent hors périmètre. Mesurer les requêtes réelles et le délai d'actualisation
avant et après le pilote, avec la même navigation et des données synthétiques. Le chantier ne
se déclare pas « temps réel partout ». Si une diffusion globale est
retenue, le signal générique sera diffusé à toutes les sessions WebSocket authentifiées, sans
filtre par rôle ni donnée métier. Le client ne réagira que pour les catalogues déjà utilisés,
et l'API continuera de contrôler leurs droits de lecture. Ce futur émetteur est hors de ce plan.
