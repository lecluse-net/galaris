---
name: front-ui-conventions
description: Modifier les interfaces Galaris dans front/core, front/app et front/bridge avec Vue et Quasar, les services API, la navigation, les droits et les traductions.
---

# Écrire l’interface Galaris

## Charger les références spécialisées

Appliquer les [directives d’interface](../general/references/directives.md#interface).
Pour les interactions métier, consulter la section concernée du référentiel
([Chat et médias](../general/references/directives.md#chat),
[Documents et Memory](../general/references/directives.md#ressources),
[Processus](../general/references/directives.md#processus) ou
[Services et droits](../general/references/directives.md#services)).

Charger les guides complémentaires selon le comportement modifié.

- `vue-skilld` pour les mécanismes Vue ;
- `quasar-skilld` pour les composants Quasar ;
- `pinia-skilld` pour un store Pinia ;
- `vue-router-skilld` pour le routage ;
- `vue-i18n-skilld` pour les catalogues ou appels i18n.

## Respecter les responsabilités

- Page : orchestration de l’écran, chargement et composition des composants.
- Composant : interaction ou présentation focalisée avec props et événements typés.
- Service : types du contrat et appels à l’API Galaris.
- Store Pinia : état partagé ou durable côté interface, pas tout état local.
- `presentation.ts` : libellés/icônes de présentation partagés lorsqu’un domaine le prévoit.

Éviter les composants monolithiques. Extraire une unité quand elle possède son propre état,
cycle de vie, contrat de props ou comportement testable.

## Routes basées sur les fichiers

Les pages sous `front/<layer>/<module>/pages/` sont découvertes automatiquement. Le préfixe
du module vient de `front/modules.ts`; `index.vue`, `[id].vue` et `[...all].vue` définissent
ensuite les segments. Ne pas ajouter une seconde configuration manuelle sans nécessité du
routeur central.

## Services et état

Les documents Texte (HTML) et Données (JSON, `data://`) appartiennent à `app.document` et
`front/app/document`, avec une bibliothèque et une enveloppe d'édition communes.
Les contributions `text` et `data` sélectionnent l'éditeur ; `app.dataset` ne conserve
que la compatibilité historique. Les souvenirs privés restent dans Memory.
Utiliser RichTextEditor (Tiptap) pour Texte et CodeEditor JSON pour Données, y compris dans l'historique.
Ne jamais convertir le JSON en HTML. Une autosauvegarde attend un JSON valide et préserve
le brouillon invalide. Les jeux de données n'ont pas de schéma associé. Les variables des
processus utilisent le codec typé partagé, avec leurs propres règles de définition et validation.
Voir `docs/fr/dev/datasets.md` pour les limites actuelles et la transition des projections.
Les blocs de code des documents (`RichTextEditor`/`RichText`, `richCode.css`) et le champ
de saisie autonome `CodeEditor.vue` sont deux surfaces distinctes. Identifier le consommateur
concerné avant toute correction ; ne pas appliquer `rich-content` ni les styles documentaires
à `CodeEditor`. Une primitive de coloration peut être partagée, sans coupler leurs présentations.
Les documents acceptent directement formulaires HTML, CSS et JavaScript. Conserver la barre
d'outils et l'édition habituelles, sans mode lecture/édition ni démarrage supplémentaire.
Les documents n'ont pas de vue Source ; les champs `rich-text` hors documents la conservent.
Tiptap conserve les portions
interactives comme objets opaques internes ; leur rendu isolé n'ajoute aucun habillage.
Les anciens `language-galaris-app` restent compatibles. Les autres lecteurs masquent le code
et restent inertes. Les Datasets déclarés exigent les droits du lecteur et son accord personnel
enregistré côté serveur pour la révision courante. L'icône et la modale Permissions ont été
retirées ; préserver le rendu et la saisie lors d'un refus d'accord sans renvoyer vers cette interface.
Voir `docs/fr/dev/document-apps.md` pour les règles de CSP, révisions et révocation.

- Typer les requêtes et réponses ; ne pas propager `any` depuis Axios.
- Centraliser l’URL et la sérialisation d’une ressource dans son service.
- Dans Pinia, typer l’état, les retours d’actions et les erreurs attendues.
- Nettoyer listeners websocket, timers et abonnements dans le cycle de vie approprié.
- Ne pas dupliquer dans le store une donnée dérivable par un getter.

## Quasar et expérience utilisateur

### Prendre la référence graphique comme point de départ

- Avant toute modification d'interface ou création d'écran, consulter en développement
  **Développeurs → Référence graphique** (`/graphic-reference`) et les exemples concernés.
  Réutiliser leurs composants réels, tokens, espacements et motifs d'interface ; une page
  voisine ne fait pas référence lorsqu'elle s'en écarte. La palette Solaire reste obligatoire.
- Vérifier ensuite le rendu de l'écran concerné dans l'application, en clair, en sombre et
  sur mobile. Pour une correction de dimensions ou d'espacement, mesurer les styles calculés
  dans le shell réel : ses sélecteurs et règles mobiles peuvent écraser les styles locaux.
  Un montage isolé sans `MainLayout` ne vérifie pas cette cascade. La galerie seule ne prouve
  pas la cohérence du consommateur. Si elle est inaccessible, examiner son implémentation et
  signaler la limite de vérification visuelle.
- Lors d'une harmonisation de plusieurs écrans, présenter le rendu final de chaque écran
  et attendre la validation de l'utilisateur avant de passer au suivant. Reporter les motifs
  communs validés dans la référence graphique et vérifier les consommateurs affectés par
  toute modification partagée.

### Conserver les interactions et les styles natifs

- Suivre les [contrôles partagés](../general/references/frontend.md) pour les boutons,
  modales et listes. Garder les [actions de page](../../../AGENTS.md#frontend) sous le titre.
  Pour les boutons d’action standard, utiliser le `QBtn` natif rempli avec sa légère ombre
  et faire varier uniquement `color` (`primary` pour une action ordinaire, `negative` pour
  supprimer). Les actions dans les cartes, notamment Agents et Services, peuvent être
  `flat` et sans bordure. Dans la dernière colonne des tableaux, conserver les actions
  sous forme d’icônes `flat`, sans bordure et avec un libellé accessible.
- Afficher explicitement chargement, état vide et erreur.
- Préserver clavier, focus, libellés accessibles et comportement responsive.
- Tester les libellés longs sur écran étroit. Autoriser le retour à la ligne dans les
  listes et tableaux sans faire déborder la page. Pour les montants en dollars,
  utiliser [formatDollars](../../../front/core/util/dollars.ts) dans toutes les langues.
- Confirmer une action destructive et ne mettre à jour l’état optimiste que si son rollback
  est défini.

### Normaliser toutes les modales

- Donner à chaque `q-dialog` une barre de titre bleue avec la classe partagée
  `galaris-dialog-title`, un titre explicite et un bouton de fermeture `close` en haut à
  droite (`flat`, `round`, `dense`, `v-close-popup` et libellé accessible).
- Laisser systématiquement le clic sur l’arrière-plan fermer la modale. Ne jamais utiliser
  `persistent`, `no-backdrop-dismiss` ni une option équivalente.
- Regrouper tous les boutons placés en bas d’une modale dans un seul pied standard
  `<q-card-actions align="right" class="galaris-dialog-actions">`, sous le corps
  défilant `galaris-dialog-body`. Utiliser les marges partagées de « Nouvel événement »,
  reprises dans la Référence graphique, et laisser la feuille de style commune gérer
  l’espacement. Placer Annuler avant l’action principale s’ils sont tous deux présents. Si un `q-form`
  englobe le corps et le pied, lui donner la classe partagée `galaris-dialog-form`.
- Préférer un `q-dialog` applicatif explicite au plugin Dialog lorsque le plugin ne permet pas
  d’afficher la barre de titre et le bouton de fermeture normalisés.

## RBAC et traductions

La navigation peut masquer un élément selon les privilèges, mais l’API reste l’autorité.
Respecter la langue du profil, puis celle du navigateur avec repli sur l’anglais.
Toute chaîne visible utilise une clé i18n. Les objets `en`, `fr` et `zh` d’un module doivent avoir
les mêmes clés, types de valeurs et paramètres nommés. Ne pas concaténer des fragments dont
l’ordre dépend de la langue.

## Validation

Appliquer la section « Frontend coverage decisions » d’`AGENTS.md` avant d’ajouter un test.
Les retouches visuelles et les allers-retours du premier jet se vérifient au rendu ; les
comportements durables et les guidelines communes se protègent par une couverture réutilisable.
Pour choisir la couche et centraliser ces contrôles, consulter
`docs/fr/dev/testing.md`, section « Décider de la couverture frontend ».

Adapter les contrôles à la modification. Pour les types et les catalogues, utiliser
`make typecheck`. Si les pages, modules ou éléments de
navigation changent, régénérer aussi la cartographie avec `make project-context`.

Lors du remplacement d’une bibliothèque d’interface, conserver aussi la présentation et les
interactions de ses consommateurs. Comparer un même contenu synthétique avant/après sur les
vues concernées, notamment les thèmes, la largeur de page et les commandes contextuelles.
Des tests de conservation des données ne vérifient pas cette continuité visuelle ; inspecter
le rendu avant de déclarer la migration terminée, sans figer chaque détail dans un test.

Pour reproduire une référence graphique précise, comparer des exemples côte à côte au même
zoom et à la même densité de pixels. En cas d'écart, mesurer les styles calculés : une bordure
CSS fractionnaire peut être arrondie avant le zoom, contrairement à un trait SVG. Copier la
valeur déclarée ne suffit donc pas à vérifier l'épaisseur réellement dessinée.
Pour une correction d'alignement seule, comparer aussi la hauteur, les marges et les adaptations
au contenu avant/après : les conserver sauf demande contraire, en tenant compte des voisins
qui étirent le composant. Vérifier les transitions entre contenu court et long dans les deux sens.
Pour les sélecteurs multiples, inclure plusieurs tags et un libellé dépassant la largeur
disponible ; les styles compacts du parent doivent préserver leur hauteur automatique.
