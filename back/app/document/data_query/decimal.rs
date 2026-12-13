//! Align source literals using integer coefficients. Division rounds once,
//! to nearest, ties to even, just like the reference decimal context.
use super::{INVALID, Result};
use num_bigint::{BigInt, Sign};
use serde_json::{Value, json};
use std::cmp::Ordering;

struct Decimal {
    n: BigInt,
    scale: i32,
}
fn ten(k: i32) -> BigInt {
    BigInt::from(10).pow(k as u32)
}
impl Decimal {
    fn parse(value: &Value) -> Result<Self> {
        let number = value.as_number().ok_or(INVALID)?.as_str();
        if number.len() > 5000 {
            return Err(INVALID);
        }
        let (s, e) = match number.split_once(['e', 'E']) {
            Some((s, e)) => (
                s,
                e.parse::<i32>()
                    .ok()
                    .filter(|n| (-5000..=5000).contains(n))
                    .ok_or(INVALID)?,
            ),
            None => (number, 0),
        };
        let scale = s.split_once('.').map_or(0, |(_, v)| v.len() as i32) - e;
        let n = s.replace('.', "").parse().map_err(|_| INVALID)?;
        Ok(Self { n, scale })
    }
    fn at(&self, scale: i32) -> BigInt {
        &self.n * ten(scale - self.scale)
    }
    fn adjusted(&self) -> i32 {
        self.n.magnitude().to_str_radix(10).len() as i32 - 1 - self.scale
    }
    fn text(&self) -> String {
        let sign = if self.n.sign() == Sign::Minus {
            "-"
        } else {
            ""
        };
        let mut digits = self.n.magnitude().to_str_radix(10);
        let e = self.adjusted();
        if e < -6 || self.scale < 0 {
            if digits.len() > 1 {
                digits.insert(1, '.')
            }
            return format!("{sign}{digits}E{e:+}");
        }
        if e < 0 {
            return format!("{sign}0.{}{digits}", "0".repeat((-1 - e) as usize));
        }
        if self.scale > 0 {
            digits.insert((e + 1) as usize, '.')
        }
        format!("{sign}{digits}")
    }
    fn average(mut self, k: usize, precision: i32) -> Self {
        if self.n.sign() == Sign::NoSign {
            return self;
        }
        let sign = self.n.sign();
        let mut k = BigInt::from(k);
        let mut n = BigInt::from(self.n.magnitude().clone());
        let extra = precision + k.to_string().len() as i32 - n.to_string().len() as i32;
        if extra >= 0 {
            n *= ten(extra)
        } else {
            k *= ten(-extra)
        }
        self.scale += extra;
        if n >= &k * ten(precision) {
            k *= 10;
            self.scale -= 1;
        }
        let mut q = &n / &k;
        let rem = (&n % &k) * 2u32;
        if rem > k || rem == k && &q % 2u32 != BigInt::ZERO {
            q += 1;
        }
        while self.scale > 0 && q.sign() != Sign::NoSign && &q % 10u32 == BigInt::ZERO {
            q /= 10;
            self.scale -= 1
        }
        self.n = if sign == Sign::Minus { -q } else { q };
        self
    }
}
pub(super) fn compare(a: &Value, b: &Value) -> Result<Ordering> {
    let (a, b) = (Decimal::parse(a)?, Decimal::parse(b)?);
    let scale = a.scale.max(b.scale);
    Ok(a.at(scale).cmp(&b.at(scale)))
}
pub(super) fn aggregate(op: &str, values: &[&Value], out: &mut Value) -> Result<()> {
    if op == "count" {
        out["value"] = json!(values.len());
        return Ok(());
    }
    let parsed = values
        .iter()
        .map(|n| Decimal::parse(n))
        .collect::<Result<Vec<_>>>()?;
    let scale = parsed.iter().map(|n| n.scale).max().unwrap_or(0);
    let adjusted = parsed.iter().map(Decimal::adjusted).max().unwrap_or(0);
    let precision = 34.max(adjusted + scale + values.len().to_string().len() as i32 + 2);
    let value = match op {
        "min" => parsed.iter().min_by_key(|v| v.at(scale)).map(Decimal::text),
        "max" => parsed.iter().max_by_key(|v| v.at(scale)).map(Decimal::text),
        "avg" if values.is_empty() => None,
        "avg" | "sum" => {
            let scale = scale.max(0);
            let sum = Decimal {
                scale,
                n: parsed.iter().map(|v| v.at(scale)).sum(),
            };
            Some(if op == "sum" {
                sum.text()
            } else {
                out["precision"] = json!(precision);
                sum.average(values.len(), precision).text()
            })
        }
        _ => return Err(INVALID),
    };
    out["encoding"] = json!("decimal");
    out["value"] = json!(value);
    Ok(())
}
