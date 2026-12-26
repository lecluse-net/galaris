//! Run the same closed expression language as simulation with a smaller
//! workspace. Restrict references to the node's declared inputs at compile
//! time. An absent value must never select the fallback by accident.
use super::*;
use std::collections::BTreeSet;

pub(in crate::app::process) struct Condition {
    expression: Expr,
    fields: BTreeSet<String>,
}

impl Condition {
    pub(in crate::app::process) fn parse(
        text: &str,
        selected: &[String],
        index: bool,
    ) -> Option<Self> {
        let mut expression = syntax::parse(text.trim()).ok()?;
        let mut fields = BTreeSet::new();
        bind(&mut expression, selected, index, &mut fields)?;
        if matches!(&expression, Expr::Constant(value) if !value.is_boolean()) {
            return None;
        }
        Some(Self { expression, fields })
    }

    pub(in crate::app::process) fn decide(&self, data: &Value, index: u64) -> Option<bool> {
        let mut typed = json!({});
        let mut plain = json!({});
        for name in &self.fields {
            let value = data.get(name)?;
            typed[name] = value.clone();
            plain[name] = crate::app::process::execution_plan::data::plain(value)?;
        }
        let index = json!(index);
        let workspace = Workspace {
            data: &typed,
            initial: &plain,
            results: &Value::Null,
            decision: &Value::Null,
            index: Some(&index),
            remaining: Cell::new(WORKSPACE_BYTES),
        };
        self.expression.visit(&workspace).ok()?.as_bool()
    }
}

fn bind(
    expr: &mut Expr,
    selected: &[String],
    index: bool,
    fields: &mut BTreeSet<String>,
) -> Option<()> {
    let mut visit = |e: &mut Expr| bind(e, selected, index, fields);
    match expr {
        Expr::Constant(_) => (),
        Expr::Name(name)
            if matches!(name.as_str(), "true" | "false" | "null") || name == "index" && index =>
        {
            ()
        }
        Expr::Name(name) => {
            if !selected.contains(name) {
                return None;
            }
            fields.insert(name.clone());
            *expr = Expr::Access(
                Box::new(Expr::Name("input".into())),
                Box::new(Expr::Constant(json!(name))),
                true,
            );
        }
        Expr::Access(root, key, _) => {
            if matches!(root.as_ref(),Expr::Name(name) if matches!(name.as_str(),"data" | "input"))
            {
                let Expr::Constant(Value::String(name)) = key.as_ref() else {
                    return None;
                };
                if !selected.contains(name) {
                    return None;
                }
                fields.insert(name.clone());
            } else {
                visit(root)?;
                visit(key)?;
            }
        }
        Expr::Array(items) | Expr::Logic(_, items) => {
            for item in items {
                visit(item)?;
            }
        }
        Expr::Object(items) => {
            for (key, value) in items {
                visit(key)?;
                visit(value)?;
            }
        }
        Expr::Binary(left, _, right) => {
            visit(left)?;
            visit(right)?;
        }
        Expr::Compare(left, items) => {
            visit(left)?;
            for (_, right) in items {
                visit(right)?;
            }
        }
        Expr::Unary(_, value) => visit(value)?,
    }
    Some(())
}
