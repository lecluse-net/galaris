//! Run the same closed expression language as simulation with a smaller
//! workspace. Restrict references to the node's declared inputs at compile
//! time. An absent value must never select the fallback by accident.
use super::*;
use std::collections::BTreeSet;

pub(in crate::app::process) struct Condition {
    expression: Program,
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
        if matches!(&expression.nodes[expression.root], Expr::Constant(value) if !value.is_boolean())
        {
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
            result: &Value::Null,
            decision: &Value::Null,
            index: Some(&index),
        };
        self.expression.evaluate(&workspace).ok()?.1
    }
}

fn bind(
    program: &mut Program,
    selected: &[String],
    index: bool,
    fields: &mut BTreeSet<String>,
) -> Option<()> {
    // A name used as the root of data.foo or input.foo is a namespace,
    // never a request to expose the full plain or typed workspace.
    let mut roots = BTreeSet::new();
    for expr in &program.nodes {
        if let Expr::Access(root, key, _) = expr
            && matches!(&program.nodes[*root], Expr::Name(name) if matches!(name.as_str(), "data" | "input"))
        {
            let Expr::Constant(Value::String(name)) = &program.nodes[*key] else {
                return None;
            };
            if !selected.contains(name) {
                return None;
            }
            fields.insert(name.clone());
            roots.insert(*root);
        }
    }
    for (id, expr) in program.nodes.iter_mut().enumerate() {
        let Expr::Name(name) = expr else { continue };
        if roots.contains(&id)
            || matches!(name.as_str(), "true" | "false" | "null")
            || name == "index" && index
        {
            continue;
        }
        if !selected.contains(name) {
            return None;
        }
        fields.insert(name.clone());
        *expr = Expr::Input(std::mem::take(name));
    }
    Some(())
}
