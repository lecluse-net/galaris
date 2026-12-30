//! Side-effect-free IF conditions over the simulation's filtered workspace.
use serde_json::{Value, json};
use syntax::{Expr, Program};

mod evaluator;

mod ops;
mod selected;
pub(in crate::app::process) use selected::Condition;
mod syntax;
#[cfg(test)]
#[path = "../tests/simulation/expressions/mod.rs"]
mod tests;

type Error = &'static str;
const FAILED: Error = "Expression cannot be evaluated for these inputs";
const UNSUPPORTED: Error = "Unsupported expression syntax";

pub(super) fn valid(condition: &str) -> bool {
    syntax::parse(condition).is_ok()
}

pub(super) fn evaluate(
    condition: &str,
    data: &Value,
    initial: &Value,
    results: &Value,
    decision: &Value,
) -> Result<(bool, Value), String> {
    let expression = syntax::parse(condition)?;
    let workspace = Workspace {
        data,
        initial,
        results,
        decision,
        result: &Value::Null,
        index: None,
    };
    let mut values = json!({});
    expression.evidence(&workspace, &mut values);
    let matched = expression.evaluate(&workspace)?.0;
    Ok((matched, values))
}

/// Evaluate a JSON template in exactly the caller's selected namespace.
/// Plain request arguments, typed activity inputs and raw provider output
/// never share a namespace. A computed value is data, not a second template.
pub(in crate::app::process) enum Projection<'a> {
    Input(&'a Value),
    Data(&'a Value),
    Result(&'a Value),
}

impl Projection<'_> {
    pub(in crate::app::process) fn resolve(&self, template: &Value) -> Option<Value> {
        let mut output = template.clone();
        let mut pending = vec![&mut output];
        while let Some(value) = pending.pop() {
            match value {
                Value::Object(fields)
                    if fields.len() == 1 && fields.get("$expr").is_some_and(Value::is_string) =>
                {
                    let expression = syntax::parse(fields["$expr"].as_str()?.trim()).ok()?;
                    if let Self::Input(inputs) = self {
                        // A direct reference must name an actual input port.
                        // Missing fields within an existing port still yield null.
                        let mut id = expression.root;
                        while let Expr::Access(parent, key, _) = &expression.nodes[id] {
                            if matches!(&expression.nodes[*parent],Expr::Name(namespace) if namespace=="input")
                                && let Expr::Constant(Value::String(name)) = &expression.nodes[*key]
                            {
                                inputs.get(name)?;
                            }
                            id = *parent;
                        }
                    }
                    let ctx = Workspace {
                        initial: if let Self::Input(inputs) = self {
                            inputs
                        } else {
                            &Value::Null
                        },
                        data: if let Self::Data(data) = self {
                            data
                        } else {
                            &Value::Null
                        },
                        result: if let Self::Result(result) = self {
                            result
                        } else {
                            &Value::Null
                        },
                        results: &Value::Null,
                        decision: &Value::Null,
                        index: None,
                    };
                    *value = expression.materialize(&ctx).ok()?;
                }
                Value::Object(fields) => pending.extend(fields.values_mut()),
                Value::Array(items) => pending.extend(items.iter_mut()),
                _ => (),
            }
        }
        Some(output)
    }
}

pub(in crate::app::process) fn valid_template(template: &Value) -> bool {
    let mut pending = vec![template];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(fields)
                if fields.len() == 1 && fields.get("$expr").is_some_and(Value::is_string) =>
            {
                if !valid(fields["$expr"].as_str().unwrap().trim()) {
                    return false;
                }
            }
            Value::Object(fields) => pending.extend(fields.values()),
            Value::Array(items) => pending.extend(items),
            _ => (),
        }
    }
    true
}

struct Workspace<'a> {
    result: &'a Value,
    data: &'a Value,
    initial: &'a Value,
    results: &'a Value,
    decision: &'a Value,
    index: Option<&'a Value>,
}

impl Workspace<'_> {
    fn lookup(&self, name: &str) -> &Value {
        match name {
            "data" => self.data,
            "input" => self.initial,
            "results" => self.results,
            "result" => self.result,
            "decision" => self.decision,
            "index" => self.index.unwrap_or(&Value::Null),
            "true" => &Value::Bool(true),
            "false" => &Value::Bool(false),
            _ => &Value::Null,
        }
    }
}

fn quoted(key: &str) -> String {
    let quote = if key.contains('\'') && !key.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut result = quote.to_string();
    for c in key.chars() {
        match c {
            '\n' => result.push_str("\\n"),
            '\t' => result.push_str("\\t"),
            '\r' => result.push_str("\\r"),
            _ if c == quote || c == '\\' => {
                result.push('\\');
                result.push(c);
            }
            _ if c.is_control() => result.push_str(&format!("\\x{:02x}", c as u32)),
            _ => result.push(c),
        }
    }
    result.push(quote);
    result
}

impl Program {
    // Explain references from every syntactic branch, including short-circuited
    // tests. Never include a whole workspace or a dynamic key in this evidence.
    fn evidence(&self, ctx: &Workspace<'_>, out: &mut Value) {
        for expr in &self.nodes {
            if matches!(expr, Expr::Name(name) if name == "decision") {
                out["decision"] = ctx.decision.clone();
            } else if let Expr::Access(root, key, attr) = expr
                && let (Expr::Name(name), Expr::Constant(Value::String(key))) =
                    (&self.nodes[*root], &self.nodes[*key])
                && matches!(name.as_str(), "data" | "input" | "results")
                && let Some(value) = ctx.lookup(name).get(key)
            {
                let path = if *attr {
                    format!("{name}.{key}")
                } else {
                    format!("{name}[{}]", quoted(key))
                };
                if out.get(&path).is_none() {
                    out[path] = value.clone();
                }
            }
        }
    }
}
