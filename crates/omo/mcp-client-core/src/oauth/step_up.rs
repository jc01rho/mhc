use maho_ext_mcp::auth::challenge::{AuthChallenge, parse_www_authenticate};

pub fn parse_bearer_challenge(header: &str) -> Option<AuthChallenge> {
    let index = header.to_ascii_lowercase().find("bearer")?;
    let mut challenge = parse_www_authenticate(&header[index..])?;
    challenge.scopes = challenge
        .scopes
        .iter()
        .flat_map(|value| value.split_whitespace().map(str::to_owned))
        .collect();
    Some(challenge)
}

pub fn is_step_up_required(status: u16, header: Option<&str>) -> Option<AuthChallenge> {
    if status != 403 {
        return None;
    }
    let challenge = parse_bearer_challenge(header?)?;
    (!challenge.scopes.is_empty()).then_some(challenge)
}
