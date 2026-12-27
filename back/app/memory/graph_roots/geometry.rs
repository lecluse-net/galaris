//! Private, incremental geometry. Only admitted page nodes can be created or returned.
//! Old clients continue reading and writing the same lateral anchors.
mod layout;

use super::{Context, Graph, id};
use crate::core::http::ApiError;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub(super) const VERSION: i32 = 2;
type Points = HashMap<Uuid, [f64; 3]>;

pub(super) async fn page(
    db: &mut PgConnection,
    user: i32,
    context: &Context,
    graph: Graph,
) -> Result<Value, ApiError> {
    let keys: Vec<_> = graph.nodes.iter().map(|node| id(&node["id"])).collect();
    let points = if keys.iter().all(|key| graph.points.contains_key(key)) {
        graph.points
    } else {
        resolve(db, user, context, &graph).await?
    };
    // Index local endpoints once. Cross-page endpoints keep their canonical UUID.
    let indices: HashMap<_, _> = keys.iter().enumerate().map(|(i, key)| (*key, i)).collect();
    let endpoint = |key: &Value| {
        indices
            .get(&id(key))
            .map_or_else(|| key.clone(), |i| json!(i))
    };
    let links = graph
        .edges
        .into_iter()
        .map(|mut edge| {
            Value::Array(vec![
                edge["id"].take(),
                endpoint(&edge["source_item_id"]),
                endpoint(&edge["target_item_id"]),
                edge["relation_type"].take(),
                edge["confidence"].take(),
                edge["suggested"].take(),
            ])
        })
        .collect();
    let xyz = keys.iter().map(|key| json!(points[key])).collect();
    // Move the large arrays into the response without serializing them through json! again.
    let mut response = json!({"next_cursor":graph.next_cursor,
        "has_more":graph.has_more,"edges_truncated":graph.edges_truncated});
    response["nodes"] = Value::Array(graph.nodes);
    response["links"] = Value::Array(links);
    response["xyz"] = Value::Array(xyz);
    Ok(response)
}

async fn resolve(
    db: &mut PgConnection,
    user: i32,
    c: &Context,
    graph: &Graph,
) -> Result<Points, ApiError> {
    // Serialize cold pages with reset and legacy writes, then reread anchors in case another page won the lock.
    // Creating a cache does not edit preferences or advance their revision.
    let key = c.key();
    let lock = "SELECT id FROM public.memory_graph_views WHERE user_id=$1 AND agent_id=$2 AND context_key=$3 FOR UPDATE";
    let view: Option<Uuid> = sqlx::query_scalar(lock)
        .bind(user)
        .bind(c.agent_id)
        .bind(&key)
        .fetch_optional(&mut *db)
        .await?;
    let view = match view {
        Some(view) => view,
        None => {
            let inserted: Option<Uuid> = sqlx::query_scalar(
                "INSERT INTO public.memory_graph_views(id,user_id,agent_id,context_key)
                 VALUES(gen_random_uuid(),$1,$2,$3)
                 ON CONFLICT(user_id,agent_id,context_key) DO NOTHING RETURNING id",
            )
            .bind(user)
            .bind(c.agent_id)
            .bind(&key)
            .fetch_optional(&mut *db)
            .await?;
            match inserted {
                Some(view) => view,
                // Re-read in a new statement if another transaction won.
                None => sqlx::query_scalar(lock)
                    .bind(user)
                    .bind(c.agent_id)
                    .bind(&key)
                    .fetch_one(&mut *db)
                    .await?,
            }
        }
    };
    let keys: Vec<_> = graph.nodes.iter().map(|n| id(&n["id"])).collect();
    let rows: Vec<(Uuid, f64, f64, Option<f64>)> = sqlx::query_as(
        "SELECT node_key,x,y,CASE WHEN layout_version=$3 AND abs(z)< 'Infinity'::float8 THEN z END
        FROM public.memory_graph_positions WHERE view_id=$1 AND node_key=ANY($2)",
    )
    .bind(view)
    .bind(&keys)
    .bind(VERSION)
    .fetch_all(&mut *db)
    .await?;
    let mut anchors = HashMap::new();
    let mut ready = Points::new();
    let mut corrupt = Vec::new();
    for (node, x, y, z) in rows {
        if !(x.is_finite() && y.is_finite()) {
            corrupt.push(node);
            continue;
        }
        anchors.insert(node, [x, y]);
        if let Some(z) = z {
            ready.insert(node, [x, y, z]);
        }
    }
    if !corrupt.is_empty() {
        // Repair only corrupt rows, never discard neighboring anchors.
        sqlx::query("DELETE FROM public.memory_graph_positions WHERE view_id=$1 AND node_key=ANY($2)")
            .bind(view)
            .bind(corrupt)
            .execute(&mut *db)
            .await?;
    }
    if ready.len() == keys.len() {
        return Ok(ready);
    }
    let missing: Vec<_> = keys
        .iter()
        .copied()
        .filter(|k| !ready.contains_key(k))
        .collect();
    let nodes = graph.nodes.iter().map(layout::Node::from).collect();
    let edges: Vec<_> = graph.edges.iter().map(layout::Edge::from).collect();
    // An earlier page can supply fixed neighbors, never unverified node metadata.
    let page: HashSet<_> = keys.iter().copied().collect();
    let adjacent: HashSet<_> = edges
        .iter()
        .flat_map(|e| [e.source, e.target])
        .filter(|k| !page.contains(k))
        .collect();
    let mut levels = HashMap::new();
    if !adjacent.is_empty() {
        let rows:Vec<(Uuid,f64,f64,f64,i32)> = sqlx::query_as(
            "SELECT p.node_key,p.x,p.y,p.z,
            CASE WHEN m.managed_source_kind IN ('topic','messenger_contact')
                OR (m.node_kind='directory' AND m.primary_url ~* '^[a-z][a-z0-9+.-]*:///?$') THEN 0
                WHEN m.node_kind IN ('folder','directory') THEN 1 WHEN m.node_kind='document' THEN 2 ELSE 3 END
            FROM public.memory_graph_positions p LEFT JOIN public.memory_items m ON m.id=p.node_key
            WHERE p.view_id=$1 AND p.node_key=ANY($2) AND p.layout_version=$3
              AND abs(p.x)< 'Infinity'::float8 AND abs(p.y)< 'Infinity'::float8 AND abs(p.z)< 'Infinity'::float8")
            .bind(view).bind(adjacent.into_iter().collect::<Vec<_>>()).bind(VERSION).fetch_all(&mut *db).await?;
        for (k, x, y, z, level) in rows {
            anchors.insert(k, [x, y]);
            ready.insert(k, [x, y, z]);
            levels.insert(k, level);
        }
    }
    let prior = if keys.iter().any(|k| !anchors.contains_key(k)) {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.memory_graph_positions WHERE view_id=$1",
        )
        .bind(view)
        .fetch_one(&mut *db)
        .await? as usize
    } else {
        0
    };
    let points = tokio::task::spawn_blocking(move || {
        layout::place(nodes, edges, anchors, ready, levels, prior)
    })
    .await
    .map_err(|_| ApiError::internal())?;
    let mut x = Vec::new();
    let mut y = Vec::new();
    let mut z = Vec::new();
    for key in &missing {
        let point = points[key];
        if !point.iter().all(|n| n.is_finite()) {
            return Err(ApiError::internal());
        }
        x.push(point[0]);
        y.push(point[1]);
        z.push(point[2]);
    }
    sqlx::query("INSERT INTO public.memory_graph_positions(id,view_id,node_key,x,y,z,layout_version)
        SELECT gen_random_uuid(),$1,k,x,y,z,$6 FROM unnest($2::uuid[],$3::float8[],$4::float8[],$5::float8[]) AS p(k,x,y,z)
        ON CONFLICT(view_id,node_key) DO UPDATE SET x=excluded.x, y=excluded.y, z=excluded.z, layout_version=excluded.layout_version")
        .bind(view).bind(missing).bind(x).bind(y).bind(z).bind(VERSION).execute(db).await?;
    Ok(points)
}
