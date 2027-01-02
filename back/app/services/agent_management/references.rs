use super::*;
use std::{collections::BTreeMap, sync::{LazyLock, OnceLock}};

struct Input {
    schema: Value,
    validator: OnceLock<Option<jsonschema::Validator>>,
}

fn input(change: Reference) -> Option<&'static Input> {
    static INPUTS: LazyLock<BTreeMap<String, Input>> = LazyLock::new(|| {
        serde_json::from_str::<BTreeMap<String, Value>>(include_str!("reference_inputs.json"))
            .expect("Agent reference schemas")
            .into_iter()
            .map(|(name, schema)| (name, Input { schema, validator: OnceLock::new() }))
            .collect()
    });
    INPUTS.get(change.tool().name)
}

pub(super) fn schema(change: Reference) -> Value {
    input(change).map_or(Value::Null, |definition| definition.schema.clone())
}

fn validate_schema(change: Reference, arguments: &Value) -> Result<(), DirectoryError> {
    let definition = input(change).ok_or(DirectoryError::Storage)?;
    if !definition.validator
        .get_or_init(|| jsonschema::validator_for(&definition.schema).ok())
        .as_ref()
        .ok_or(DirectoryError::Storage)?
        .is_valid(arguments)
    {
        return Err(INVALID);
    }
    Ok(())
}

pub(crate) fn reference_target(
    change: Reference,
    arguments: &Value,
) -> Result<Option<i32>, DirectoryError> {
    validate_schema(change, arguments)?;
    if let Some(action) = change.connection_change() {
        crate::app::connection::agent_change::validate(action, arguments)?;
        return positive_id(arguments, "agent_id").map(Some);
    }
    management::reference_target(agent_change(change)?, arguments)
}

fn agent_change(op: Reference) -> Result<Change, DirectoryError> {
    Ok(match op {
        Reference::GroupCreate => Change::GroupCreate,
        Reference::GroupDelete => Change::GroupDelete,
        Reference::GroupUpdate => Change::GroupUpdate,
        Reference::TitleCreate => Change::TitleCreate,
        Reference::TitleDelete => Change::TitleDelete,
        Reference::TitleUpdate => Change::TitleUpdate,
        Reference::TeamSet => Change::TeamSet,
        Reference::AvatarDelete => Change::AvatarDelete,
        Reference::ProfileUpdate => Change::ProfileUpdate,
        Reference::Archive => Change::Archive,
        Reference::AgentCreate => Change::AgentCreate,
        Reference::AvatarSet => Change::AvatarSet,
        Reference::AvatarGenerate => Change::AvatarGenerate,
        Reference::AccountCreate | Reference::AccountDelete | Reference::AccountFunction
        | Reference::AccountRemoveParam | Reference::AccountParams | Reference::AccountUpdate => {
            return Err(DirectoryError::Forbidden);
        }
    })
}

fn positive_id(arguments: &Value, key: &str) -> Result<i32, DirectoryError> {
    arguments[key]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
        .ok_or(INVALID)
}

impl Permit {
    /// Bind the human decision to the exact row. Check indirect changes to
    /// the caller again even if the decision was already recorded.
    pub(crate) async fn reference_state(
        &self,
        tx: &mut Tx<'_>,
        id: Option<i32>,
        arguments: &Value,
    ) -> Result<Value, DirectoryError> {
        let AgentReference::Change(op) = self.query else {
            return Err(DirectoryError::Forbidden);
        };
        if let Some(action) = op.connection_change() {
            let agent = id.ok_or(INVALID)?;
            self.target(tx, agent).await?;
            if op == Reference::AccountFunction {
                let required: &[&str] = if matches!(arguments["state"].as_str(), Some("disabled" | "ask")) {
                    &["PERMISSION_DECIDE", "PERMISSION_REVOKE"]
                } else {
                    &["PERMISSION_DECIDE"]
                };
                if !has_all(tx, self.scope().0, required).await? {
                    return Err(DirectoryError::Forbidden);
                }
            }
            return crate::app::connection::agent_change::snapshot(tx, agent, action, arguments).await;
        }
        self.scope.reference_state(tx, agent_change(op)?, id, arguments).await
    }

    pub(super) async fn persist_reference(
        &self,
        tx: &mut Tx<'_>,
        op: Reference,
        arguments: Value,
        encryption: Option<&crate::core::crypto::Encryption>,
    ) -> Result<Value, DirectoryError> {
        if let Some(action) = op.connection_change() {
            let id = reference_target(op, &arguments)?;
            let previous = self.reference_state(tx, id, &arguments).await?;
            return crate::app::connection::agent_change::apply(
                tx,
                id.ok_or(INVALID)?,
                action,
                &arguments,
                &previous,
                encryption.ok_or(DirectoryError::Forbidden)?,
            )
            .await;
        }
        validate_schema(op, &arguments)?;
        self.scope.persist_reference(tx, agent_change(op)?, arguments).await
    }

    pub(crate) async fn verify_reference(
        &self,
        tx: &mut Tx<'_>,
        arguments: &Value,
        result: &Value,
    ) -> Result<(), DirectoryError> {
        let AgentReference::Change(op) = self.query else {
            return Err(DirectoryError::Forbidden);
        };
        if !op.account() {
            if matches!(op, Reference::AvatarSet | Reference::AvatarDelete | Reference::ProfileUpdate | Reference::TeamSet) {
                validate_schema(op, arguments)?;
            }
            return self.scope.verify_reference(tx, agent_change(op)?, arguments, result).await;
        }
        let id = result[if op.deletion() { op.key() } else { "id" }]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(DirectoryError::Forbidden)?;
        let row = self.reference_state(tx, Some(id), arguments).await?;
        if if op.deletion() {
            row.is_null() && result["deleted"] == true
        } else {
            row == *result
        } {
            Ok(())
        } else {
            Err(DirectoryError::Forbidden)
        }
    }
}
