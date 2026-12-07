#[derive(Default)]
pub struct ScopeSelectionInput<'a> {
    pub granted_scopes: &'a [String],
    pub step_up_scopes: &'a [String],
    pub challenge_scopes: &'a [String],
    pub configured_scopes: &'a [String],
    pub resource_scopes_supported: &'a [String],
    pub authorization_server_scopes_supported: &'a [String],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeSelection {
    pub scopes: Vec<String>,
    pub offline_access: bool,
}

pub fn select_authorization_scopes(input: &ScopeSelectionInput<'_>) -> ScopeSelection {
    let nonempty = |scopes: &[String]| scopes.iter().any(|scope| !scope.is_empty());
    let lists = if nonempty(input.step_up_scopes) {
        vec![
            input.granted_scopes,
            input.step_up_scopes,
            input.challenge_scopes,
            input.configured_scopes,
        ]
    } else if nonempty(input.challenge_scopes) {
        vec![input.challenge_scopes, input.configured_scopes]
    } else if nonempty(input.configured_scopes) {
        vec![input.configured_scopes]
    } else {
        vec![input.resource_scopes_supported]
    };
    let mut scopes = Vec::new();
    for scope in lists.into_iter().flatten() {
        if !scope.is_empty() && !scopes.contains(scope) {
            scopes.push(scope.clone());
        }
    }
    let offline_access = !scopes.is_empty()
        && !scopes.iter().any(|scope| scope == "offline_access")
        && input
            .authorization_server_scopes_supported
            .iter()
            .any(|scope| scope == "offline_access");
    if offline_access {
        scopes.push("offline_access".into());
    }
    ScopeSelection {
        scopes,
        offline_access,
    }
}
