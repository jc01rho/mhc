//! omo `packages/account-core/src/replace-device.ts` (#14032): whether `omo login` asks the
//! service to replace this computer's earlier device. `--replace` agrees without a prompt; an
//! interactive terminal asks, defaulting to No; a script without the flag keeps the refusal
//! and names the flag.

use crate::protocol::{MachineDevice, SignInError};
use crate::terminal_text::terminal_text;

/// A name or id that cleans down to nothing is left out, so the label never reads `" ()"`.
pub fn earlier_device_label(existing: &MachineDevice) -> String {
    let clean = |value: &Option<String>| {
        value
            .as_deref()
            .map(terminal_text)
            .filter(|text| !text.is_empty())
    };
    let mut parts = Vec::new();
    if let Some(name) = clean(&existing.device_name) {
        parts.push(name);
    }
    if let Some(id) = clean(&existing.device_id) {
        parts.push(format!("id {id}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    }
}

pub struct ReplaceOptions<'a> {
    pub replace: bool,
    pub interactive: bool,
    pub confirm: &'a dyn Fn(&str) -> bool,
    pub log: &'a dyn Fn(&str),
}

pub fn decide_replace(
    options: &ReplaceOptions<'_>,
    existing: &MachineDevice,
) -> Result<bool, SignInError> {
    let label = earlier_device_label(existing);
    if options.replace {
        (options.log)(&format!(
            "This computer already has an OmO device{label}. Replacing it with this sign-in."
        ));
        return Ok(true);
    }
    if !options.interactive {
        return Err(SignInError::new(
            format!(
                "This computer already has an OmO device{label}. Run omo login --replace to replace it with this sign-in, or use its existing sign-in, or remove that device on the Devices page of your OmO account."
            ),
            false,
        ));
    }
    (options.log)(&format!("This computer already has an OmO device{label}."));
    Ok((options.confirm)(
        "Replace this computer's earlier device? It will be signed out after you approve.",
    ))
}
