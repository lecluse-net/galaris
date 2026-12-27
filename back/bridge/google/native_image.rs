use serde_json::{Value, json};
use url::Url;

use crate::app::image::{
    dimensions::{Selection, SizeResolver},
    native::{Body, Error, Input, path},
};

mod sizes;

pub(crate) const SIZE_RESOLVER: SizeResolver = SizeResolver {
    author: "google",
    select: sizes::select,
};

pub(crate) fn prepare(mut base: Url, input: Input) -> Result<(Body, Option<Selection>), Error> {
    if let Some(native) = base
        .path()
        .trim_end_matches('/')
        .strip_suffix("/openai")
        .map(str::to_owned)
    {
        // `pop` removes one URL segment without re-encoding an existing prefix.
        debug_assert!(native.len() < base.path().len());
        base.path_segments_mut()
            .map_err(|_| Error::InvalidInput)?
            .pop_if_empty()
            .pop();
    }
    let name = input.model.strip_prefix("models/").unwrap_or(&input.model);
    // The full model identifier is one encoded URL segment. A separator in
    // an alias must not change the endpoint, query or fragment.
    if matches!(name, "" | "." | "..") {
        return Err(Error::InvalidInput);
    }
    let selected = input.preferred.and_then(|size| sizes::select(name, size));
    let mut parts = vec![json!({"text":input.prompt})];
    parts.extend(input.sources.iter().map(|source| {
        json!({"inlineData":{
            "mimeType":source.media_type(),"data":source.base64(),
        }})
    }));
    let mut image_config = json!({});
    if let Some(framing) = selected.and_then(|size| size.framing) {
        image_config["aspectRatio"] = json!(framing.ratio);
        if let Some(tier) = framing.tier {
            image_config["imageSize"] = json!(tier);
        }
    }
    let endpoint = path(base, &["models", &format!("{name}:generateContent")])?;
    Ok((
        Body::Json(
            endpoint,
            json!({
                "contents":[{"role":"user","parts":parts}],
                "generationConfig":{"responseModalities":["IMAGE"],"imageConfig":image_config},
            }),
        ),
        selected,
    ))
}

#[test]
fn aliases_are_encoded_as_one_segment_of_the_selected_endpoint() {
    let input = |name: &str| Input {
        model: name.into(),
        prompt: "Synthetic request".into(),
        preferred: None,
        sources: vec![],
    };
    let origin = Url::parse("https://api.example.invalid/site/v1beta/openai/").unwrap();
    let (body, _) = prepare(origin.clone(), input("models/team/été 1?x=y#z")).unwrap();
    let Body::Json(endpoint, _) = body else {
        panic!("expected JSON")
    };
    assert_eq!(
        endpoint.as_str(),
        "https://api.example.invalid/site/v1beta/models/team%2F%C3%A9t%C3%A9%201%3Fx=y%23z:generateContent"
    );
    for bad in ["models/", "models/.", "models/.."] {
        assert!(matches!(
            prepare(origin.clone(), input(bad)),
            Err(Error::InvalidInput)
        ));
    }
}

pub(crate) fn image_from_reply(reply: &Value) -> Result<(&str, Value), Error> {
    let usage = &reply["usageMetadata"];
    let result = reply["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|candidate| {
            candidate["content"]["parts"]
                .as_array()
                .into_iter()
                .flatten()
        })
        .filter(|part| part["thought"] != true)
        .find_map(|part| {
            [&part["inlineData"], &part["inline_data"]]
                .iter()
                .find_map(|inline| inline["data"].as_str().filter(|v| !v.is_empty()))
        })
        .ok_or(Error::InvalidOutput)?;
    Ok((
        result,
        json!({"prompt_tokens":usage["promptTokenCount"].as_u64().unwrap_or(0),
        "completion_tokens":usage["candidatesTokenCount"].as_u64().unwrap_or(0),
        "total_tokens":usage["totalTokenCount"].as_u64().unwrap_or(0)}),
    ))
}
