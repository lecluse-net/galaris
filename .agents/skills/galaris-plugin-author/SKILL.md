---
name: galaris-plugin-author
description: Concevoir ou créer un plugin Galaris. À utiliser pour préparer une archive signée de fiches de Service, modèles JSON, éditeurs PNG, fournisseurs IA, aperçus UTF-8 ou protocoles de fichiers en lecture seule.
---

# Créer un plugin Galaris

Lire le [guide auteur](../../../docs/fr/dev/plugin-authoring.md) pour choisir la famille
et son Sample. Besoin et frontière du domaine déterminent la façade. Vérifier dans le
code le mode de chargement disponible avant de choisir la structure du livrable.
Les Samples se trouvent dans `plugins/sample`. Garder les points d’entrée backend et
frontend ainsi que les données dans le même dossier de plugin et la même archive
de version.

- **Archive signée.** Copier REST ou MCP pour une fiche. Utiliser Dessin (ZIP), Fournisseur IA, Conversion, Partage ou Données avec le même manifeste 1. Garder le code de plugin stable et
  qualifié par l'éditeur. Déclarer chaque contribution et sa version de contrat. Les
  réglages d'un compte et ses secrets passent par les paramètres standard de Connexion.
  Utiliser `python -m plugins.sample.package build CLE.pem DOSSIER SORTIE.zip`
  dans l’environnement de signature pour calculer les empreintes et signer. La clé
  privée reste chez le signataire. Présenter l'archive, son origine et les actions
  administratives séparément.
  Déclarer les capacités Rust dans `backend/<code>.json`. Les documents PNG ajoutent
  `frontend/<code>.mjs` dans le même ZIP. Les modules web, fournisseurs, protocoles
  de fichiers et aperçus exigent un éditeur autorisé dans `PLUGIN_EXECUTABLE_PUBLISHERS`.
  Le serveur lit ces déclarations sans exécuter de script du ZIP. Un nouveau codec ou
  transport nécessite une évolution de l’hôte. Vérifier les [contrats par famille](../../../docs/fr/dev/plugin-bundles.md).
- **Éditeur PNG.** Compiler Dessin avec `node plugins/sample/drawing/build.mjs DOSSIER`
  depuis le conteneur frontend. Signer le dossier produit. Le module exporte
  `createFormat(host)` et s’exécute dans l’origine de Galaris. Examiner son code avant
  de lui accorder cette confiance. L’éditeur reçoit `DocumentContentSource`, envoie la révision
  lue et garde le brouillon après un échec. Le lecteur historique et la capture sont
  en lecture seule. Documents possède les révisions, les droits et la source originale.
- **Façade à ouvrir.** Décrire le port manquant, son propriétaire et un scénario
  d'intégration avant de proposer une extension du SDK. Éviter d'exposer les services
  ou modèles internes et de simuler une capacité installable.

Conserver une arborescence montrant le lien entre le manifeste, les ressources, les
points d'entrée et les tests. Lancer le skill
[galaris-plugin-qualification](../galaris-plugin-qualification/SKILL.md) pour vérifier le
mode réellement livré, les refus, la compatibilité et le retrait.
