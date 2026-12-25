//! Resolve only the routes Messenger found reachable. Search alone must never
//! create contacts, grant access, or match a name from a different directory.
use std::collections::{BTreeMap, BTreeSet};

use caseless::Caseless;
use sqlx::PgConnection;
use uuid::Uuid;

use super::directory;

pub(crate) struct Route {
    pub(crate) connection_id: i32,
    pub(crate) service_id: i32,
    pub(crate) platform: String,
    pub(crate) messenger_user_id: Uuid,
    pub(crate) external_id: String,
    pub(crate) display_name: String,
    pub(crate) galaris_user_id: Option<i32>,
    pub(crate) is_ai: bool,
    pub(crate) agent_id: Option<i32>,
}

pub(crate) struct Human {
    pub(crate) connection_id: i32,
    pub(crate) service_id: i32,
    pub(crate) platform: String,
    pub(crate) user_id: String,
    pub(crate) display_name: String,
    #[cfg(test)]
    pub(crate) contact_item_id: Option<Uuid>,
    pub(crate) galaris_user_id: Option<i32>,
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
enum Identity {
    Canonical(Uuid),
    Account(i32),
    Remote(Uuid),
}

fn folded(name: &str) -> String {
    name.chars().default_case_fold().collect()
}

pub(crate) async fn list_reachable_humans(
    db: &mut PgConnection,
    owner: i32,
    mut routes: Vec<Route>,
) -> Result<Vec<Human>, sqlx::Error> {
    routes.retain(|route| !route.is_ai && route.agent_id.is_none());
    for route in &mut routes {
        if route.display_name.is_empty() {
            route.display_name.clone_from(&route.external_id);
        }
    }
    routes.sort_by_cached_key(|route| {
        (
            folded(&route.display_name),
            route.platform.clone(),
            route.connection_id,
            route.messenger_user_id,
        )
    });
    let mut by_channel = BTreeMap::new();
    let mut by_user = BTreeMap::new();
    for batch in routes.chunks(500) {
        let (platforms, external): (Vec<_>, Vec<_>) = batch
            .iter()
            .map(|r| (r.platform.as_str(), r.external_id.as_str()))
            .unzip();
        let users = batch
            .iter()
            .filter_map(|r| r.galaris_user_id)
            .collect::<Vec<_>>();
        let contacts = sqlx::query_scalar::<_, Uuid>(
            "SELECT i.contact_item_id FROM public.memory_contact_identities i
             JOIN unnest($2::text[], $3::text[]) AS route(platform,external)
               ON i.namespace=route.platform AND i.external_id=route.external
             WHERE i.owner_agent_id=$1 AND i.identity_kind='messenger'
             UNION SELECT contact_item_id FROM public.memory_contact_identities
             WHERE owner_agent_id=$1 AND identity_kind='galaris_user' AND galaris_user_id=ANY($4)",
        )
        .bind(owner)
        .bind(platforms)
        .bind(external)
        .bind(users)
        .fetch_all(&mut *db)
        .await?;
        for page in contacts.chunks(500) {
            for contact in directory::selected_cards(db, owner, page).await? {
                for identity in contact.identities {
                    let canonical = (contact.memory_item_id, contact.display_name.clone());
                    if identity.kind == "messenger" {
                        by_channel.insert((identity.namespace, identity.external_id), canonical);
                    } else if let Some(user) = identity.galaris_user_id {
                        by_user.insert(user, canonical);
                    }
                }
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut humans = Vec::new();
    for route in routes {
        let pair = (route.platform, route.external_id);
        let canonical = by_channel
            .get(&pair)
            .or_else(|| route.galaris_user_id.and_then(|id| by_user.get(&id)));
        let identity = match (canonical, route.galaris_user_id) {
            (Some((id, _)), _) => Identity::Canonical(*id),
            (None, Some(id)) => Identity::Account(id),
            _ => Identity::Remote(route.messenger_user_id),
        };
        if seen.insert(identity) {
            humans.push(Human {
                connection_id: route.connection_id,
                service_id: route.service_id,
                platform: pair.0,
                user_id: pair.1,
                display_name: canonical.map_or(route.display_name, |(_, name)| name.clone()),
                #[cfg(test)]
                contact_item_id: canonical.map(|(id, _)| *id),
                galaris_user_id: route.galaris_user_id,
            });
        }
    }
    humans.sort_by_cached_key(|human| {
        (
            folded(&human.display_name),
            human.platform.clone(),
            human.connection_id,
            human.user_id.clone(),
        )
    });
    Ok(humans)
}
