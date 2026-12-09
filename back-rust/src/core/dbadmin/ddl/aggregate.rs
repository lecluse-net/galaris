use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{Kind, Object, acl, literal, qualified};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    /// GRANT uses the routine's ordinary signature, even for an ordered aggregate.
    pub arguments: String,
    pub grants: BTreeSet<acl::Grant>,
}

impl Access {
    pub fn valid(&self, owner: Option<&str>) -> bool {
        self.grants.iter().all(|grant| grant.privilege.is_none())
            && owner.is_some_and(|owner| acl::valid(&self.grants, owner))
    }

    pub fn statement(&self, schema: &str, name: &str, owner: &str) -> Option<String> {
        let signature = format!("{}({})", qualified(schema, name), self.arguments);
        acl::replace(
            &self.grants,
            owner,
            &format!("FUNCTION {signature}"),
            &format!(
                "SELECT DISTINCT a.grantee FROM pg_proc p
                 CROSS JOIN LATERAL aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                 WHERE p.oid = {}::regprocedure",
                literal(&signature)
            ),
        )
    }
}

#[derive(sqlx::FromRow)]
struct Definition {
    name: String,
    arguments: String,
    identity: String,
    plain_arguments: String,
    owner: String,
    comment: Option<String>,
    grants: Json<BTreeSet<acl::Grant>>,
    callbacks: Json<BTreeMap<String, String>>,
    state_type: String,
    state_size: i32,
    initial: Option<String>,
    moving_type: Option<String>,
    moving_size: i32,
    moving_initial: Option<String>,
    final_extra: bool,
    final_modify: String,
    moving_final_extra: bool,
    moving_final_modify: String,
    sort_operator: Option<String>,
    hypothetical: bool,
    parallel: String,
}

fn signature(arguments: String) -> String {
    if arguments.is_empty() {
        "*".into()
    } else {
        arguments
    }
}

impl Definition {
    fn into_object(self, schema: &str) -> Object {
        let name = qualified(schema, &self.name);
        let mut options = vec![
            format!("STYPE = {}", self.state_type),
            format!("PARALLEL = {}", self.parallel),
        ];
        if self.state_size != 0 {
            options.push(format!("SSPACE = {}", self.state_size));
        }
        if let Some(initial) = &self.initial {
            options.push(format!("INITCOND = {}", literal(initial)));
        }
        if let Some(state_type) = &self.moving_type {
            options.push(format!("MSTYPE = {state_type}"));
        }
        if self.moving_size != 0 {
            options.push(format!("MSSPACE = {}", self.moving_size));
        }
        if let Some(initial) = &self.moving_initial {
            options.push(format!("MINITCOND = {}", literal(initial)));
        }
        if let Some(operator) = &self.sort_operator {
            options.push(format!("SORTOP = {operator}"));
        }
        if self.hypothetical {
            options.push("HYPOTHETICAL".into());
        }
        for (prefix, extra, modify) in [
            ("FINALFUNC", self.final_extra, self.final_modify.as_str()),
            (
                "MFINALFUNC",
                self.moving_final_extra,
                self.moving_final_modify.as_str(),
            ),
        ] {
            if self.callbacks.0.contains_key(prefix) {
                options.push(format!("{prefix}_MODIFY = {modify}"));
                if extra {
                    options.push(format!("{prefix}_EXTRA"));
                }
            }
        }
        options.extend(
            self.callbacks
                .0
                .into_iter()
                .map(|(key, value)| format!("{key} = {value}")),
        );
        Object {
            kind: Kind::Aggregate,
            name: self.name,
            parent: None,
            identity_arguments: Some(signature(self.identity)),
            definition: format!(
                "CREATE AGGREGATE {name}({}) ({})",
                signature(self.arguments),
                options.join(", "),
            ),
            owner: Some(self.owner),
            comment: self.comment,
            aggregate_access: Some(Access {
                arguments: self.plain_arguments,
                grants: self.grants.0,
            }),
            routine_access: None,
            routine_language: None,
            type_access: None,
            base_type: None,
            range_dependencies: None,
            text_search: None,
            sequence_owner: None,
            trigger_mode: None,
            materialized_unpopulated: false,
            access_method: None,
            storage_options: None,
            view_metadata: None,
            tablespace: None,
            statistics_target: None,
            parent_schema: None,
        }
    }
}

pub async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<Object>, DbAdminError> {
    let rows: Vec<Definition> = sqlx::query_as(
        "SELECT p.proname::text AS name,
            pg_get_function_arguments(p.oid) AS arguments,
            pg_get_function_identity_arguments(p.oid) AS identity,
            oidvectortypes(p.proargtypes) AS plain_arguments,
            pg_get_userbyid(p.proowner)::text AS owner,
            obj_description(p.oid, 'pg_proc') AS comment,
            coalesce((
                SELECT jsonb_agg(jsonb_build_object(
                    'grantor', pg_get_userbyid(x.grantor),
                    'grantee', CASE WHEN x.grantee <> 0 THEN pg_get_userbyid(x.grantee) END,
                    'grantable', x.is_grantable
                ))
                FROM aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) x
                WHERE x.privilege_type = 'EXECUTE'
            ), '[]'::jsonb) AS grants,
            (
                SELECT jsonb_object_agg(f.option_name, format('%I.%I', fn_ns.nspname, fn.proname))
                FROM (VALUES
                     ('SFUNC', a.aggtransfn), ('FINALFUNC', a.aggfinalfn),
                     ('COMBINEFUNC', a.aggcombinefn), ('SERIALFUNC', a.aggserialfn),
                     ('DESERIALFUNC', a.aggdeserialfn), ('MSFUNC', a.aggmtransfn),
                     ('MINVFUNC', a.aggminvtransfn), ('MFINALFUNC', a.aggmfinalfn)
                ) f(option_name, oid)
                JOIN pg_proc fn ON fn.oid = f.oid
                JOIN pg_namespace fn_ns ON fn_ns.oid = fn.pronamespace
            ) AS callbacks,
            format_type(a.aggtranstype, NULL) AS state_type,
            a.aggtransspace AS state_size, a.agginitval AS initial,
            CASE WHEN a.aggmtranstype <> 0 THEN format_type(a.aggmtranstype, NULL) END AS moving_type,
            a.aggmtransspace AS moving_size, a.aggminitval AS moving_initial,
            a.aggfinalextra AS final_extra, a.aggmfinalextra AS moving_final_extra,
            CASE a.aggfinalmodify WHEN 'r' THEN 'READ_ONLY' WHEN 's' THEN 'SHAREABLE' ELSE 'READ_WRITE' END AS final_modify,
            CASE a.aggmfinalmodify WHEN 'r' THEN 'READ_ONLY' WHEN 's' THEN 'SHAREABLE' ELSE 'READ_WRITE' END AS moving_final_modify,
            CASE WHEN op.oid IS NOT NULL THEN format('OPERATOR(%I.%s)', op_ns.nspname, op.oprname) END AS sort_operator,
            a.aggkind = 'h' AS hypothetical,
            CASE p.proparallel WHEN 's' THEN 'SAFE' WHEN 'r' THEN 'RESTRICTED' ELSE 'UNSAFE' END AS parallel
         FROM pg_proc p JOIN pg_aggregate a ON a.aggfnoid = p.oid
         JOIN pg_namespace n ON n.oid = p.pronamespace
         LEFT JOIN pg_operator op ON op.oid = a.aggsortop
         LEFT JOIN pg_namespace op_ns ON op_ns.oid = op.oprnamespace
         WHERE n.nspname = $1 AND NOT EXISTS (
            SELECT FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass
            AND d.objid = p.oid AND d.deptype = 'e'
         )",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| row.into_object(schema))
        .collect())
}
