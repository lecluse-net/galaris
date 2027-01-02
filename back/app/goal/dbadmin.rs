use crate::core::dbadmin::{
    ddl::Kind,
    module_actions::{Contraction, ModuleAction, Phase, Requirement},
};

pub(super) const RETIRE_CYCLE_MEMORY_POINTER: ModuleAction = ModuleAction {
    key: "app.goal.retire_cycle_memory_pointer",
    phase: Phase::AfterExpand,
    required: true,
    contractions: &[
        Contraction::Column {
            table: "goal_cycles",
            column: "memory_item_id",
        },
        Contraction::Object {
            table: "goal_cycles",
            kind: Kind::RefConstraint,
            name: "fk_goal_cycles_memory_item_id",
        },
        Contraction::Object {
            table: "goal_cycles",
            kind: Kind::Index,
            name: "ix_goal_cycles_memory_item_id",
        },
    ],
    requires_schema: &[Requirement {
        table: "goal_cycles",
        column: Some("id"),
    }],
    predicate: |delta| delta.column_removed("goal_cycles", "memory_item_id"),
    // The report lives on the cycle. Memory retires derived copies by source kind.
    apply: |_, _| Box::pin(async { Ok(()) }),
    postcondition: |db, _| {
        Box::pin(async move {
            Ok(sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_catalog.pg_attribute
                 WHERE attrelid='public.goal_cycles'::regclass AND attname='memory_item_id'
                   AND atttypid='uuid'::regtype AND NOT attisdropped)",
            )
            .fetch_one(db)
            .await?)
        })
    },
};

#[cfg(test)]
#[path = "tests/dbadmin.rs"]
mod tests;
