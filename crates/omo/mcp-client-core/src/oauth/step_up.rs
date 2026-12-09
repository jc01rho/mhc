//! Port of `packages/mcp-client-core/src/mcp-oauth/step-up.ts`.

use maho_ext_mcp::auth::challenge::{AuthChallenge, parse_www_authenticate};

/// Offset of the `Bearer` auth-scheme token: outside quoted strings, at the start of the header or
/// after a comma or space, and followed by a space or the end.
fn bearer_start(header: &str) -> Option<usize> {
    let bytes = header.as_bytes();
    let (mut quoted, mut escaped) = (false, false);
    for (index, &byte) in bytes.iter().enumerate() {
        if quoted {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => quoted = false,
                _ => {}
            }
            continue;
        }
        if byte == b'"' {
            quoted = true;
            continue;
        }
        let at_boundary = index == 0 || matches!(bytes[index - 1], b',' | b' ' | b'\t');
        let token = bytes.get(index..index + 6);
        let ends = matches!(bytes.get(index + 6), None | Some(b' ' | b'\t'));
        if at_boundary && ends && token.is_some_and(|token| token.eq_ignore_ascii_case(b"bearer")) {
            return Some(index);
        }
    }
    None
}

pub fn parse_bearer_challenge(header: &str) -> Option<AuthChallenge> {
    let mut challenge = parse_www_authenticate(&header[bearer_start(header)?..])?;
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

#[cfg(test)]
#[path = "step_up_tests.rs"]
mod tests;
