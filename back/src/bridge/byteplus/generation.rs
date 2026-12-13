use crate::app::multimedia::{
    contracts::{
        Artifact, ExchangeError, Frame, FrameRole, MediaType, Observation, Operation, Request,
    },
    provider::{Transport, identifier, public_artifact},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

const TASKS: &[&str] = &["contents", "generations", "tasks"];

pub(crate) async fn submit(
    transport: &Transport,
    input: &Request,
    frames: &[Frame],
) -> Result<Observation, ExchangeError> {
    let resolutions: &[&str] = match input.model.as_str() {
        "dreamina-seedance-2-0-260128" => &["480p", "720p", "1080p", "4k"],
        "dreamina-seedance-2-0-fast-260128" | "dreamina-seedance-2-0-mini-260615" => {
            &["480p", "720p"]
        }
        "dreamina-seedance-2-5-260628" => &["480p", "720p", "1080p"],
        _ => return Err(ExchangeError::InvalidRequest),
    };
    if input.operation != Operation::VideoGenerate
        || input.composition.is_some()
        || input.duration.is_some_and(|n| !(4..=15).contains(&n))
        || input
            .resolution
            .as_deref()
            .is_some_and(|resolution| !resolutions.contains(&resolution))
        || input.aspect_ratio.as_deref().is_some_and(|ratio| {
            !matches!(
                ratio,
                "16:9" | "9:16" | "1:1" | "4:3" | "3:4" | "21:9" | "adaptive"
            )
        })
    {
        return Err(ExchangeError::InvalidRequest);
    }
    let mut content = vec![json!({"type":"text","text":input.prompt})];
    if frames.len() > 2 {
        return Err(ExchangeError::InvalidRequest);
    }
    for (index, frame) in frames.iter().enumerate() {
        let role = if index == 0 {
            FrameRole::First
        } else {
            FrameRole::Last
        };
        let (w, h) = (frame.width, frame.height);
        let matches_type = match frame.media_type {
            "image/png" => frame.bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "image/jpeg" => frame.bytes.starts_with(b"\xff\xd8\xff"),
            _ => false,
        };
        if frame.role != role
            || !matches_type
            || frame.bytes.len() > 20_000_000
            || !(300..=6000).contains(&w)
            || !(300..=6000).contains(&h)
            || w * 5 < h * 2
            || w * 2 > h * 5
        {
            return Err(ExchangeError::InvalidRequest);
        }
        let url = format!(
            "data:{};base64,{}",
            frame.media_type,
            STANDARD.encode(&frame.bytes)
        );
        content.push(json!({"type":"image_url","role":if role==FrameRole::First{"first_frame"}else{"last_frame"},
            "image_url":{"url":url}}));
    }
    let mut body = json!({"model":input.model,"content":content});
    for (key, value) in [
        ("duration", json!(input.duration)),
        ("resolution", json!(input.resolution)),
        ("ratio", json!(input.aspect_ratio)),
    ] {
        if !value.is_null() {
            body[key] = value;
        }
    }
    let wire = transport.json(TASKS, &[], Some(body)).await?;
    let external_id = identifier(&wire["id"])
        .ok_or(ExchangeError::UncertainSubmission)?
        .to_owned();
    Ok(Observation::Running { external_id })
}

pub(crate) async fn poll(transport: &Transport, id: &str) -> Result<Observation, ExchangeError> {
    let wire = transport
        .json(&[TASKS[0], TASKS[1], TASKS[2], id], &[], None)
        .await?;
    Ok(match wire["status"].as_str() {
        Some("cancelled") => Observation::Cancelled { cost: None },
        Some("failed" | "expired") => Observation::Failed,
        Some("succeeded") => Observation::Complete {
            external_id: Some(id.to_owned()),
            artifacts: vec![Artifact {
                external_id: "0".into(),
                media_type: MediaType::Mp4,
                source: public_artifact(&wire["content"]["video_url"])?,
            }],
            cost: None,
        },
        Some("queued" | "running" | "pending") => Observation::Running {
            external_id: id.to_owned(),
        },
        _ => Observation::Unknown,
    })
}
