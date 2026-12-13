use super::{Error, FAILED};
use num_bigint::BigInt;
use serde_json::{Number, Value};
use std::{borrow::Cow, cmp::Ordering};

pub(super) fn truth(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

fn integer(value: &Value) -> Option<BigInt> {
    match value {
        Value::Bool(b) => Some(BigInt::from(*b as u8)),
        Value::Number(n) => n.as_str().parse().ok(),
        _ => None,
    }
}

fn real(value: &Value) -> Result<f64, Error> {
    match value {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()).ok_or(FAILED),
        _ => Err("Arithmetic requires numbers"),
    }
}

pub(super) fn index<'a>(value: &'a Value, key: &Value) -> Result<Cow<'a, Value>, Error> {
    use Cow::{Borrowed, Owned};
    let position = |len: usize| -> Option<usize> {
        let i = i64::try_from(integer(key)?).ok()?;
        let i = if i < 0 { len as i64 + i } else { i };
        usize::try_from(i).ok()
    };
    Ok(match value {
        Value::Object(_) if key.is_object() || key.is_array() => return Err(FAILED),
        Value::Object(obj) => Borrowed(
            key.as_str()
                .and_then(|k| obj.get(k))
                .unwrap_or(&Value::Null),
        ),
        Value::Array(arr) => Borrowed(
            position(arr.len())
                .and_then(|i| arr.get(i))
                .unwrap_or(&Value::Null),
        ),
        Value::String(s) => Owned(
            position(s.chars().count())
                .and_then(|i| s.chars().nth(i))
                .map(|c| Value::String(c.into()))
                .unwrap_or_default(),
        ),
        _ => Borrowed(&Value::Null),
    })
}

pub(super) fn arithmetic(a: &Value, op: &str, b: &Value) -> Result<Value, Error> {
    if op != "/"
        && let (Some(a), Some(b)) = (integer(a), integer(b))
    {
        let n = match op {
            "+" => a + b,
            "-" => a - b,
            "*" => a * b,
            "%" if b != BigInt::from(0) => ((a % &b) + &b) % b,
            _ => return Err(FAILED),
        };
        if n.bits() > 32_768 {
            return Err(FAILED);
        }
        return n
            .to_string()
            .parse::<Number>()
            .map(Value::Number)
            .map_err(|_| FAILED);
    }
    let a = real(a)?;
    let b = real(b)?;
    let n = match op {
        "+" => a + b,
        "-" => a - b,
        "*" => a * b,
        "/" => a / b,
        "%" => {
            let rem = a % b;
            if rem != 0.0 && rem.is_sign_negative() != b.is_sign_negative() {
                rem + b
            } else {
                rem
            }
        }
        _ => return Err(FAILED),
    };
    Number::from_f64(n).map(Value::Number).ok_or(FAILED)
}

fn numeric(value: &Value) -> bool {
    value.is_boolean() || value.is_number()
}

fn int_float(n: &BigInt, f: f64) -> Ordering {
    // Comparing via a float conversion of n would lose precision past 2^53.
    let truncated: BigInt = format!("{:.0}", f.trunc())
        .parse()
        .expect("finite decimal integer");
    n.cmp(&truncated)
        .then_with(|| 0f64.partial_cmp(&f.fract()).unwrap_or(Ordering::Equal))
}

fn order(a: &Value, b: &Value) -> Result<Ordering, Error> {
    match (a, b) {
        (Value::String(a), Value::String(b)) => Ok(a.cmp(b)),
        (Value::Array(a), Value::Array(b)) => {
            for (l, r) in a.iter().zip(b) {
                if !equal(l, r)? {
                    return order(l, r);
                }
            }
            Ok(a.len().cmp(&b.len()))
        }
        _ if numeric(a) && numeric(b) => Ok(match (integer(a), integer(b)) {
            (Some(l), Some(r)) => l.cmp(&r),
            (Some(l), None) => int_float(&l, real(b)?),
            (None, Some(r)) => int_float(&r, real(a)?).reverse(),
            _ => real(a)?.partial_cmp(&real(b)?).ok_or(FAILED)?,
        }),
        _ => Err(FAILED),
    }
}

fn equal(a: &Value, b: &Value) -> Result<bool, Error> {
    match (a, b) {
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (l, r) in a.iter().zip(b) {
                if !equal(l, r)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Value::Object(a), Value::Object(b)) if a.len() == b.len() => {
            for (k, v) in a {
                if !b.get(k).map(|w| equal(v, w)).transpose()?.unwrap_or(false) {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        _ if numeric(a) && numeric(b) => Ok(order(a, b)?.is_eq()),
        _ => Ok(a == b),
    }
}

pub(super) fn compare(a: &Value, op: &str, b: &Value) -> Result<bool, Error> {
    Ok(match op {
        "==" => equal(a, b)?,
        "!=" => !equal(a, b)?,
        "<" => order(a, b)?.is_lt(),
        ">" => order(a, b)?.is_gt(),
        "<=" => order(a, b)?.is_le(),
        ">=" => order(a, b)?.is_ge(),
        "in" | "not in" => {
            let matched = match b {
                Value::String(s) => s.contains(a.as_str().ok_or(FAILED)?),
                Value::Array(items) => {
                    let mut found = false;
                    for item in items {
                        if equal(a, item)? {
                            found = true;
                            break;
                        }
                    }
                    found
                }
                Value::Object(obj) if !a.is_array() && !a.is_object() => {
                    a.as_str().is_some_and(|k| obj.contains_key(k))
                }
                _ => return Err(FAILED),
            };
            matched == (op == "in")
        }
        _ => return Err(FAILED),
    })
}
