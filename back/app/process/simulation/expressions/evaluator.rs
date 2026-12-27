//! Evaluate operands on demand. A list or dictionary literal holds indices,
//! so repeating a large workspace field does not replicate the field.
use super::{
    Error, FAILED, UNSUPPORTED, Workspace, ops,
    syntax::{Expr, Id, Program},
};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::BTreeMap};

enum Item<'a> {
    Data(Cow<'a, Value>),
    List(&'a [Id]),
    Object(BTreeMap<String, Id>),
    Alias(Id),
}

#[derive(Clone, Copy)]
enum View<'a> {
    Json(&'a Value),
    List(&'a [Id]),
    Object(&'a BTreeMap<String, Id>),
}

impl<'a> View<'a> {
    fn truth(self) -> bool {
        match self {
            Self::Json(value) => ops::truth(value),
            Self::List(items) => !items.is_empty(),
            Self::Object(items) => !items.is_empty(),
        }
    }

    fn scalar(self) -> Result<&'a Value, Error> {
        match self {
            Self::Json(value) => Ok(value),
            _ => Err(FAILED),
        }
    }

    fn len(self) -> Option<usize> {
        match self {
            Self::List(items) => Some(items.len()),
            Self::Json(Value::Array(items)) => Some(items.len()),
            _ => None,
        }
    }

    fn at(self, values: &'a Values<'_>, index: usize) -> Self {
        match self {
            Self::List(items) => values.get(items[index]),
            Self::Json(Value::Array(items)) => Self::Json(&items[index]),
            _ => unreachable!(),
        }
    }
}

struct Values<'a>(Vec<Option<Item<'a>>>);

impl<'a> Values<'a> {
    fn item(&self, id: Id) -> &Item<'a> {
        self.0[self.target(id)].as_ref().expect("evaluated operand")
    }

    fn target(&self, mut id: Id) -> Id {
        loop {
            match self.0[id].as_ref().expect("evaluated operand") {
                Item::Alias(next) => id = *next,
                _ => return id,
            }
        }
    }

    fn get(&self, id: Id) -> View<'_> {
        match self.item(id) {
            Item::Data(value) => View::Json(value),
            Item::List(items) => View::List(items),
            Item::Object(fields) => View::Object(fields),
            Item::Alias(_) => unreachable!(),
        }
    }

    fn index(&self, id: Id, key: Id) -> Result<Item<'a>, Error> {
        let key = self.get(key).scalar()?;
        let found = match self.item(id) {
            Item::Data(Cow::Borrowed(value)) => return ops::index(value, key).map(Item::Data),
            Item::Data(Cow::Owned(value)) => {
                return Ok(Item::Data(Cow::Owned(ops::index(value, key)?.into_owned())));
            }
            Item::List(items) => ops::position(key, items.len()).and_then(|i| items.get(i)),
            Item::Object(_) if key.is_object() || key.is_array() => return Err(FAILED),
            Item::Object(fields) => key.as_str().and_then(|k| fields.get(k)),
            Item::Alias(_) => unreachable!(),
        };
        Ok(found
            .copied()
            .map(Item::Alias)
            .unwrap_or(Item::Data(Cow::Borrowed(&Value::Null))))
    }

    fn equal<'s>(&'s self, left: View<'s>, right: View<'s>) -> Result<bool, Error> {
        let mut pending = vec![(left, right)];
        while let Some((a, b)) = pending.pop() {
            match (a, b) {
                (View::Json(a), View::Json(b)) => {
                    if !ops::compare(a, "==", b)? {
                        return Ok(false);
                    }
                }
                (View::Object(a), View::Object(b)) if a.len() == b.len() => {
                    for (key, &id) in a {
                        let Some(&other) = b.get(key) else {
                            return Ok(false);
                        };
                        pending.push((self.get(id), self.get(other)));
                    }
                }
                (View::Object(a), View::Json(Value::Object(b)))
                | (View::Json(Value::Object(b)), View::Object(a))
                    if a.len() == b.len() =>
                {
                    for (key, &id) in a {
                        let Some(other) = b.get(key) else {
                            return Ok(false);
                        };
                        pending.push((self.get(id), View::Json(other)));
                    }
                }
                _ => {
                    let Some(n) = a.len().filter(|n| Some(*n) == b.len()) else {
                        return Ok(false);
                    };
                    pending.extend((0..n).map(|i| (a.at(self, i), b.at(self, i))));
                }
            }
        }
        Ok(true)
    }

    fn compare(&self, left: Id, op: &str, right: Id) -> Result<bool, Error> {
        let (mut a, mut b) = (self.get(left), self.get(right));
        if matches!(op, "==" | "!=") {
            return Ok(self.equal(a, b)? == (op == "=="));
        }
        if matches!(op, "in" | "not in") {
            if let Some(n) = b.len() {
                for i in 0..n {
                    if self.equal(a, b.at(self, i))? {
                        return Ok(op == "in");
                    }
                }
                return Ok(op == "not in");
            }
            if let View::Object(fields) = b {
                let key = a.scalar()?;
                if key.is_array() || key.is_object() {
                    return Err(FAILED);
                }
                return Ok(key.as_str().is_some_and(|k| fields.contains_key(k)) == (op == "in"));
            }
        }
        'lexicographic: while let (Some(m), Some(n)) = (a.len(), b.len()) {
            for i in 0..m.min(n) {
                let x = a.at(self, i);
                let y = b.at(self, i);
                if !self.equal(x, y)? {
                    (a, b) = (x, y);
                    continue 'lexicographic;
                }
            }
            return ops::compare(&json!(m), op, &json!(n));
        }
        ops::compare(a.scalar()?, op, b.scalar()?)
    }
}

impl Program {
    // The second field distinguishes a real boolean result from the
    // truthiness of a literal used only by the simulator.
    pub(super) fn evaluate(&self, ctx: &Workspace<'_>) -> Result<(bool, Option<bool>), Error> {
        let values = self.operands(ctx)?;
        let value = values.get(self.root);
        Ok((value.truth(), value.scalar().ok().and_then(Value::as_bool)))
    }

    pub(super) fn materialize(&self, ctx: &Workspace<'_>) -> Result<Value, Error> {
        let values = self.operands(ctx)?;
        let mut output = Value::Null;
        let mut pending = vec![(self.root, &mut output)];
        while let Some((id, slot)) = pending.pop() {
            match values.get(id) {
                View::Json(value) => *slot = value.clone(),
                View::List(items) => {
                    *slot = Value::Array(vec![Value::Null; items.len()]);
                    pending.extend(
                        items
                            .iter()
                            .copied()
                            .zip(slot.as_array_mut().ok_or(FAILED)?),
                    );
                }
                View::Object(fields) => {
                    *slot = Value::Object(
                        fields
                            .keys()
                            .map(|name| (name.clone(), Value::Null))
                            .collect(),
                    );
                    for (key, value) in slot.as_object_mut().ok_or(FAILED)? {
                        pending.push((fields[key], value));
                    }
                }
            }
        }
        Ok(output)
    }

    fn operands<'a>(&'a self, ctx: &'a Workspace<'_>) -> Result<Values<'a>, Error> {
        enum Step {
            Read(Id),
            Finish(Id),
            Logic(Id),
            Forward(Id, Id),
            Compare(Id, usize),
        }
        use Step::*;
        let mut pending = vec![Read(self.root)];
        let mut values = Values((0..self.nodes.len()).map(|_| None).collect());
        while let Some(step) = pending.pop() {
            let id = match step {
                Forward(id, other) => {
                    values.0[id] = Some(Item::Alias(values.target(other)));
                    continue;
                }
                Read(id) | Finish(id) | Logic(id) | Compare(id, _) => id,
            };
            let expr = &self.nodes[id];
            if let Read(_) = step {
                match expr {
                    Expr::Binary(left, "or" | "and", _) => {
                        pending.extend([Logic(id), Read(*left)]);
                        continue;
                    }
                    Expr::Compare(first, tests) => {
                        pending.extend([Compare(id, 0), Read(tests[0].1), Read(*first)]);
                        continue;
                    }
                    _ => pending.push(Finish(id)),
                }
                match expr {
                    Expr::Unary(_, child) => pending.push(Read(*child)),
                    Expr::Access(a, b, _) | Expr::Binary(a, _, b) => {
                        pending.extend([Read(*b), Read(*a)])
                    }
                    Expr::Array(items) => pending.extend(items.iter().rev().copied().map(Read)),
                    Expr::Object(items) => {
                        for &(key, value) in items.iter().rev() {
                            pending.extend([Read(value), Read(key)]);
                        }
                    }
                    _ => (),
                }
                continue;
            }

            let result = match expr {
                Expr::Constant(value) => Item::Data(Cow::Borrowed(value)),
                Expr::Name(name) => Item::Data(Cow::Borrowed(ctx.lookup(name))),
                Expr::Input(name) => Item::Data(Cow::Borrowed(&ctx.initial[name])),
                Expr::Access(root, key, _) => values.index(*root, *key)?,
                Expr::Array(items) => Item::List(items),
                Expr::Object(items) => {
                    let mut fields = BTreeMap::new();
                    for &(key, value) in items {
                        fields.insert(
                            values
                                .get(key)
                                .scalar()?
                                .as_str()
                                .ok_or(UNSUPPORTED)?
                                .to_owned(),
                            value,
                        );
                    }
                    Item::Object(fields)
                }
                Expr::Unary("not", child) => {
                    Item::Data(Cow::Owned(json!(!values.get(*child).truth())))
                }
                Expr::Unary("-", child) => {
                    let value = values.get(*child).scalar()?;
                    if !value.is_number() {
                        return Err(UNSUPPORTED);
                    }
                    Item::Data(Cow::Owned(ops::arithmetic(&json!(0), "-", value)?))
                }
                Expr::Unary(_, _) => return Err(UNSUPPORTED),
                Expr::Binary(a, op @ ("or" | "and"), b) => {
                    if values.get(*a).truth() == (*op == "or") {
                        Item::Alias(values.target(*a))
                    } else {
                        pending.extend([Forward(id, *b), Read(*b)]);
                        continue;
                    }
                }
                Expr::Binary(a, op, b) => Item::Data(Cow::Owned(ops::arithmetic(
                    values.get(*a).scalar()?,
                    op,
                    values.get(*b).scalar()?,
                )?)),
                Expr::Compare(first, tests) => {
                    let Compare(_, n) = step else { unreachable!() };
                    let prior = if n == 0 { *first } else { tests[n - 1].1 };
                    let (op, other) = tests[n];
                    let matched = values.compare(prior, op, other)?;
                    if matched && n + 1 < tests.len() {
                        pending.extend([Compare(id, n + 1), Read(tests[n + 1].1)]);
                        continue;
                    }
                    Item::Data(Cow::Owned(json!(matched)))
                }
            };
            values.0[id] = Some(result);
        }
        Ok(values)
    }
}
