# 0356 — SeaORM et SQLx

Décision du 30 décembre 2026.

SeaORM devient l’ORM du backend Rust. Cette décision remplace la réserve sur
un ORM universel de la [décision 0349](0349-domain-entity-stores.md).
Chaque domaine conserve la responsabilité de ses lectures et écritures.
DbAdmin reste responsable du schéma et des migrations.

SeaORM réutilise le pool PostgreSQL de SQLx. Depuis Axum, le service peut
recevoir une `DatabaseConnection` extraite de `AppState`. Hors HTTP, la conversion
`DatabaseConnection::from(pool.clone())` utilise le même pool. Partager le pool
ne partage pas une transaction en cours. Les opérations atomiques restent
sur la transaction de leur appelant.

L’introduction de SeaORM ne déclenche aucune conversion générale des requêtes
ou des caches. L’utilisateur décide module par module quelles données charger
intégralement en RAM et lesquelles interroger en base. Les référentiels déjà
partagés conservent le fonctionnement de la [décision 0354](0354-instance-reference-catalogues.md).
