/// Hub routes bind exactly one namespace and one repository. Encode each
/// separately. Prevent URL normalization from dropping or joining segments.
pub fn hub_model(name: &str) -> Option<(&str, &str)> {
    let (owner, model) = name.split_once('/')?;
    [owner, model]
        .into_iter()
        .all(|part| {
            !matches!(part, "" | "." | "..") && !part.contains(['/', ':', '\t', '\r', '\n', '\0'])
        })
        .then_some((owner, model))
}
