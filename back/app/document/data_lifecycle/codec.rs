use std::collections::BTreeMap;

use serde_json::value::RawValue;

const INVALID: &str = "Dataset requires valid UTF-8 JSON";
const DUPLICATE: &str = "Dataset JSON contains duplicate object keys";

// Offsets refer to fields in the output, in encounter order. Sorting the
// offsets instead of JSON values keeps long arrays flat in memory.
#[derive(Default)]
struct Object {
    keys: BTreeMap<String, usize>,
    starts: Vec<usize>,
}

impl Object {
    fn insert(&mut self, key: String, start: usize) -> Result<(), &'static str> {
        if self.keys.insert(key, self.starts.len()).is_some() {
            return Err(DUPLICATE);
        }
        self.starts.push(start);
        Ok(())
    }

    fn sort(mut self, output: &mut String) {
        if self.keys.values().copied().is_sorted() {
            return;
        }
        let start = self.starts[0];
        self.starts.push(output.len() + 1);
        let mut sorted = String::with_capacity(output.len() - start);
        for index in self.keys.into_values() {
            if !sorted.is_empty() {
                sorted.push(',');
            }
            sorted.push_str(&output[self.starts[index]..self.starts[index + 1] - 1]);
        }
        output.truncate(start);
        output.push_str(&sorted);
    }
}

pub(in crate::app::document) fn canonical(source: &str) -> Result<String, &'static str> {
    render(source, true)
}

pub(super) fn validate(source: &str) -> Result<(), &'static str> {
    render(source, false).map(drop)
}

// RawValue validates the whole grammar iteratively. Walk its scalar tokens
// without recursing or converting user objects to serde's private markers.
fn render(source: &str, sort_keys: bool) -> Result<String, &'static str> {
    let raw: &RawValue = serde_json::from_str(source).map_err(|_| INVALID)?;
    let mut input = raw.get();
    let mut output = String::new();
    let mut objects = Vec::<Object>::new();
    while let Some(&next) = input.as_bytes().first() {
        match next {
            b'"' => {
                let mut stream = serde_json::Deserializer::from_str(input).into_iter::<String>();
                let value = stream.next().ok_or(INVALID)?.map_err(|_| INVALID)?;
                input = input[stream.byte_offset()..].trim_ascii_start();
                let start = output.len();
                output.push_str(&serde_json::to_string(&value).map_err(|_| INVALID)?);
                if input.starts_with(':') {
                    objects.last_mut().ok_or(INVALID)?.insert(value, start)?;
                }
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => {
                if next == b'{' {
                    objects.push(Object::default());
                } else if next == b'}' {
                    let fields = objects.pop().ok_or(INVALID)?;
                    if sort_keys {
                        fields.sort(&mut output);
                    }
                }
                output.push(char::from(next));
                input = &input[1..];
            }
            _ => {
                let end = input.find([',', '}', ']']).unwrap_or(input.len());
                let scalar = input[..end].trim_ascii_end();
                write_scalar(scalar, &mut output);
                input = &input[end..];
            }
        }
        input = input.trim_ascii_start();
    }
    Ok(output)
}

fn write_scalar(raw: &str, output: &mut String) {
    // Match historical summary formatting where representable. JSON numbers
    // outside f64's range are still valid decimal tokens in PostgreSQL TEXT.
    if raw.contains(['.', 'e', 'E'])
        && let Ok(value) = raw.parse::<f64>()
        && value.is_finite()
        && (value != 0.0
            || !raw
                .split(['e', 'E'])
                .next()
                .unwrap_or("")
                .bytes()
                .any(|b| matches!(b, b'1'..=b'9')))
    {
        let display = format!("{value:?}");
        if let Some((mantissa, exponent)) = display.split_once('e')
            && let Ok(exponent) = exponent.parse::<i32>()
        {
            output.push_str(&format!("{mantissa}e{exponent:+03}"));
        } else {
            output.push_str(&display);
        }
    } else {
        output.push_str(if raw == "-0" { "0" } else { raw });
    }
}

// Apps preserve key order and use two spaces for indentation. If whitespace
// alone would exceed the configured resource quota, store compact JSON.
pub(super) fn application(source: &str, quota: usize) -> Result<String, &'static str> {
    let compact = render(source, false)?;
    let mut input = compact.as_str();
    let mut output = String::new();
    let mut depth = 0usize;
    let mut previous = None;
    while let Some(&next) = input.as_bytes().first() {
        let closing = matches!(next, b']' | b'}');
        if closing {
            depth -= 1;
        }
        let opening = matches!(previous, Some(b'[' | b'{'));
        if previous == Some(b',') || closing != opening {
            let spaces = depth.saturating_mul(2);
            if output
                .len()
                .saturating_add(spaces)
                .saturating_add(input.len())
                >= quota
            {
                return Ok(compact);
            }
            output.push('\n');
            output.extend(std::iter::repeat_n(' ', spaces));
        }
        let end = match next {
            b'"' => {
                let mut stream = serde_json::Deserializer::from_str(input).into_iter::<&RawValue>();
                stream.next().ok_or(INVALID)?.map_err(|_| INVALID)?;
                stream.byte_offset()
            }
            b'[' | b'{' => {
                depth += 1;
                1
            }
            b'}' | b']' | b',' | b':' => 1,
            _ => input.find([',', '}', ']']).unwrap_or(input.len()),
        };
        output.push_str(&input[..end]);
        if next == b':' {
            output.push(' ');
        }
        input = &input[end..];
        previous = Some(next);
    }
    Ok(if output.len() <= quota {
        output
    } else {
        compact
    })
}

#[cfg(test)]
#[path = "../tests/data_lifecycle/codec/mod.rs"]
mod tests;
