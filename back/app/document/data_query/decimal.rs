//! Align source literals using integer coefficients. Division rounds once,
//! to nearest, ties to even, just like the reference decimal context.
use super::{INVALID, Result};
use num_bigint::{BigInt, Sign};
use serde_json::{Value, json};
use std::cmp::Ordering;

struct Decimal {
    n: BigInt,
    scale: i128,
}
fn ten(k: i128, available: usize) -> Result<BigInt> {
    // num-bigint takes a u32 exponent. The integer 10^k needs at least
    // 3k bits, even before converting the result to a decimal string.
    let exponent = u32::try_from(k).map_err(|_| INVALID)?;
    if k * 3 > (available as i128) * 8 {
        return Err(INVALID);
    }
    Ok(BigInt::from(10).pow(exponent))
}
impl Decimal {
    fn parse(value: &Value) -> Result<Self> {
        let number = value.as_number().ok_or(INVALID)?.as_str();
        let (s, e) = match number.split_once(['e', 'E']) {
            Some((s, e)) => (s, i128::from(e.parse::<i64>().map_err(|_| INVALID)?)),
            None => (number, 0),
        };
        let scale = s.split_once('.').map_or(0, |(_, v)| v.len() as i128) - e;
        let n = s.replace('.', "").parse().map_err(|_| INVALID)?;
        Ok(Self { n, scale })
    }
    fn at(&self, scale: i128, capacity: usize) -> Result<BigInt> {
        if self.n.sign() == Sign::NoSign {
            return Ok(BigInt::ZERO);
        }
        Ok(&self.n * ten(scale - self.scale, capacity)?)
    }
    fn adjusted(&self) -> i128 {
        self.n.magnitude().to_str_radix(10).len() as i128 - 1 - self.scale
    }
    fn compare(&self, other: &Self) -> Ordering {
        let sign = self.n.sign().cmp(&other.n.sign());
        if sign != Ordering::Equal || self.n.sign() == Sign::NoSign {
            return sign;
        }
        // Compare decimal orders first. Even a very large exponent never
        // requires allocating its expanded power of ten just to sort rows.
        let order = self.adjusted().cmp(&other.adjusted()).then_with(|| {
            let a = self.n.magnitude().to_str_radix(10);
            let b = other.n.magnitude().to_str_radix(10);
            let width = a.len().max(b.len());
            let padded = |s: String| {
                s.into_bytes()
                    .into_iter()
                    .chain(std::iter::repeat(b'0'))
                    .take(width)
            };
            padded(a).cmp(padded(b))
        });
        if self.n.sign() == Sign::Minus {
            order.reverse()
        } else {
            order
        }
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
    fn average(mut self, k: usize, precision: i128, capacity: usize) -> Result<Self> {
        if self.n.sign() == Sign::NoSign {
            return Ok(self);
        }
        let sign = self.n.sign();
        let mut k = BigInt::from(k);
        let mut n = BigInt::from(self.n.magnitude().clone());
        let extra = precision + k.to_string().len() as i128 - n.to_string().len() as i128;
        if extra >= 0 {
            n *= ten(extra, capacity)?
        } else {
            k *= ten(-extra, capacity)?
        }
        self.scale += extra;
        if n >= &k * ten(precision, capacity)? {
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
        Ok(self)
    }
}
pub(super) fn compare(a: &Value, b: &Value) -> Result<Ordering> {
    let (a, b) = (Decimal::parse(a)?, Decimal::parse(b)?);
    Ok(a.compare(&b))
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
    let precision = 34.max(adjusted + scale + values.len().to_string().len() as i128 + 2);
    let value = match op {
        "min" => parsed.iter().min_by(|a, b| a.compare(b)).map(Decimal::text),
        "max" => parsed.iter().max_by(|a, b| a.compare(b)).map(Decimal::text),
        "avg" if values.is_empty() => None,
        "avg" | "sum" => {
            let capacity = crate::core::allocation_capacity();
            let sum = Decimal {
                scale,
                n: parsed.iter().try_fold(BigInt::ZERO, |sum, value| {
                    value.at(scale, capacity).map(|aligned| sum + aligned)
                })?,
            };
            Some(if op == "sum" {
                sum.text()
            } else {
                out["precision"] = json!(precision);
                sum.average(values.len(), precision, capacity)?.text()
            })
        }
        _ => return Err(INVALID),
    };
    out["encoding"] = json!("decimal");
    out["value"] = json!(value);
    Ok(())
}

#[test]
fn arithmetic_keeps_long_coefficients_and_compares_distant_scales() {
    let n: Value = serde_json::from_str(&"9".repeat(5_001)).unwrap();
    let large: Value = serde_json::from_str("1e6000").unwrap();
    let small: Value = serde_json::from_str("1e-6001").unwrap();
    assert_eq!(compare(&n, &large).unwrap(), Ordering::Less);
    assert_eq!(compare(&small, &json!(0)).unwrap(), Ordering::Greater);
    assert_eq!(compare(&json!(-1), &small).unwrap(), Ordering::Less);
    let mut out = json!({});
    aggregate("sum", &[&n, &json!(1)], &mut out).unwrap();
    assert_eq!(out["value"], format!("1{}", "0".repeat(5_001)));
}
