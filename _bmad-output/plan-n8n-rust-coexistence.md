---
title: 'Servir les diagnostics HTTP n8n avec Rust dans le pilote'
type: feature
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: 'f6dc3bda27754ff5bbcba89309817350cc08ee49'
route: oneshot
route_source: auto
risk: low
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem.** Le pont `bridge.n8n` possède deux routes HTTP de réglages et diagnostic déjà portées par le serveur Rust complet. Le pilote de coexistence continue de les envoyer au backend Python.

**Approach.** Réutiliser le routeur Rust existant et filtrer strictement `GET /api/n8n/settings` et `POST /api/n8n/test`. La sauvegarde des préférences et la gestion du cycle des Process restent sur Python. Ne modifier aucun réglage n8n sur les deux piles de reprise existantes.

**Success.** Les deux routes sont actives dans `fresh` et `upgrade` et conservent leurs droits distincts. Sur une troisième pile isolée, un faux n8n confirme les diagnostics de succès et d'erreur, les lectures paginées, l’absence de lancement de workflow ou d’écriture distante, la non-divulgation du jeton et le repli explicite sans rejeu automatique.

</frozen-after-approval>

## Implementation Notes

Oneshot. Le port du bridge est déjà composé dans le serveur complet. Aucune modification du schéma, du moteur Process, de la découverte, des workers ni du démarrage standard. L'adresse distante réelle ne sera jamais utilisée pour la recette.

Le témoin HTTP avec un n8n factice reproduit deux écarts. La réponse de succès Python suit la langue française de l’instance quand Rust suit `Accept-Language: en`. Une redirection sans réponse de catalogue donne `invalid_response` sur Python et `unexpected_redirect` sur Rust sans visite de la cible. La correction cible seulement le diagnostic et sa réponse, conserve le refus de suivre la redirection et le classement du transport, et renforce le test Rust existant.

Les deux piles réutilisées passent sans modifier leur configuration n8n. Le succès paginé en français et anglais, la non-divulgation du jeton synthétique écrit par Python, six erreurs fournisseur, la redirection non suivie et la panne sans rejeu sont vérifiés sur une nouvelle pile au réseau privé, avec le même jeton de session utilisé pour le repli. Aucun workflow ni run Process ajouté. `cargo check --tests --locked --offline --jobs 1`, `APP_ENV=dev make docs-prepare` et `git diff --check` passent. Les tests `cargo test` n’ont pas été exécutés, le scénario HTTP a réellement traversé les deux backends.

Le rejeu final détecte toute méthode fournisseur autre que GET. Avec deux pages de 0,7 s et un budget de 1,1 s, Rust classe `engine_timeout` (environ 1,12 s), alors que Python répond `healthy` en 1,42 s. La garde de délai global est conservée. L’image active dans le pilote est `sha256:d79946bcb178b845c7fcff0ccf0be71b01b3cbfee4914343a528950372268041`.

## Plan Change Log

## Review Triage Log

- Revue rapide par `n8n_review`, pas de revue approfondie. Un oracle corrigé, trois limites ou différences déclarées, un parcours navigateur hors de la preuve HTTP.
- Limite HTTP d’entrée (medium, différé). Python rattache le `429` à sa limite globale par IP. Le pilote Rust n’a pas encore cette politique. Le `429` du faux fournisseur teste seulement la classification de la réponse n8n. La documentation conserve cette limite avant ouverture réelle.
- Délai paginé (medium, conservé). Rust borne la lecture complète, là où Python applique le délai à chaque page. Garder la borne Rust évite une forte multiplication du délai du diagnostic. La différence est documentée et exercée avec deux pages lentes.
- Locale chinoise (low, écart conservé). Le texte chinois préexistant de Rust est préférable à la clé brute que renvoie Python faute de traduction Process. La parité du texte vérifiée en recette concerne l’anglais et le français.
- Oracle des méthodes sortantes (patch). Le serveur factice signale maintenant toute méthode autre que GET, même si sa classe ne fournit aucun handler pour cette méthode. L’oracle continue de contrôler le chemin de catalogue et le nombre de lectures.
- Preuve navigateur (scope). Les essais portent sur Nginx et les deux API assemblées, sans manipulation du panneau Vue. Les tests ne constituent pas une qualification du bundle SPA.

## Verification

- Compiler le pilote dans Docker, valider la documentation FR/EN et `git diff --check`.
- Comparer les routes effectives sur les deux piles existantes, puis qualifier une nouvelle pile et un serveur n8n factice connectés uniquement au réseau Docker de test. Vérifier les seuls GET fournisseurs autorisés, les droits et le repli avec la même session.
