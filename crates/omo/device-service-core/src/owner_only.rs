use std::path::Path;

use crate::local_api::LocalApiError;
use crate::local_api::access::{EntryKind, insecure_with_cause};
use crate::local_api::errors::InsecureStateCause;

#[derive(Clone, Copy, Debug)]
pub struct OwnerOnlyEntry<'a> {
    pub path: &'a Path,
    pub kind: EntryKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerOnlyVerified {
    Posix { uid: u32 },
    Windows { sid: String, account: String },
}

fn insecure(reason: &str) -> LocalApiError {
    insecure_with_cause(reason, Some(InsecureStateCause::DaclNotExact))
}

#[cfg(any(windows, test))]
fn encoded_command(script: &str) -> String {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    STANDARD.encode(utf16)
}

pub fn protect_owner_only(
    entries: &[OwnerOnlyEntry<'_>],
) -> Result<OwnerOnlyVerified, LocalApiError> {
    if entries.iter().any(|entry| entry.kind == EntryKind::Socket) {
        return Err(insecure(
            "owner-only protection requires files or directories",
        ));
    }
    #[cfg(unix)]
    {
        for entry in entries {
            crate::local_api::access::posix_secure_file(entry.path, entry.kind)?;
        }
        Ok(OwnerOnlyVerified::Posix {
            uid: crate::local_api::access::current_uid(),
        })
    }
    #[cfg(windows)]
    {
        windows::protect(entries)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = entries;
        Err(insecure("owner-only protection is unavailable"))
    }
}

#[cfg(any(windows, test))]
fn verify_windows_result(
    entries: &[OwnerOnlyEntry<'_>],
    value: &serde_json::Value,
) -> Result<OwnerOnlyVerified, LocalApiError> {
    let sid = value
        .get("sid")
        .and_then(serde_json::Value::as_str)
        .filter(|sid| {
            sid.strip_prefix("S-1-").is_some_and(|tail| {
                !tail.is_empty()
                    && tail
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || byte == b'-')
            })
        })
        .ok_or_else(|| insecure("the owner-only pass did not complete"))?;
    let account = value
        .get("account")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| insecure("the owner-only pass did not complete"))?;
    let alias = value
        .get("token")
        .and_then(serde_json::Value::as_str)
        .and_then(|token| token.trim().strip_prefix("O:"))
        .filter(|token| match *token {
            token if token == sid => true,
            "LA" => sid.starts_with("S-1-5-21-") && sid.ends_with("-500"),
            "SY" => sid == "S-1-5-18",
            "LS" => sid == "S-1-5-19",
            "NS" => sid == "S-1-5-20",
            _ => false,
        });
    let rows = value
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .filter(|rows| rows.len() == entries.len())
        .ok_or_else(|| insecure("the owner-only pass did not read every entry back"))?;
    for (index, (entry, row)) in entries.iter().zip(rows).enumerate() {
        if row.get("index").and_then(serde_json::Value::as_u64) != u64::try_from(index).ok() {
            return Err(insecure(
                "the owner-only pass read its entries back out of order",
            ));
        }
        let flags = match entry.kind {
            EntryKind::Dir => "OICI",
            EntryKind::File => "",
            EntryKind::Socket => {
                return Err(insecure(
                    "owner-only protection requires files or directories",
                ));
            }
        };
        let read = row
            .get("sddl")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim();
        let tokens = [Some(sid), alias];
        let exact = tokens.iter().flatten().any(|owner| {
            tokens
                .iter()
                .flatten()
                .any(|ace| read == format!("O:{owner}D:PAI(A;{flags};FA;;;{ace})"))
        });
        if !exact {
            return Err(insecure("the DACL is not exactly one ACE for the user"));
        }
    }
    Ok(OwnerOnlyVerified::Windows {
        sid: sid.to_owned(),
        account: account.to_owned(),
    })
}

#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;

    use serde_json::json;

    use super::{
        OwnerOnlyEntry, OwnerOnlyVerified, encoded_command, insecure, verify_windows_result,
    };
    use crate::local_api::LocalApiError;
    use crate::local_api::access::EntryKind;

    const OWNER_ONLY_PASS: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$OutputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$readerType = [Type]::GetTypeFromProgID('ADsSecurityUtility', $true)
$reader = [Activator]::CreateInstance($readerType)
$utilityManifest = [IO.Path]::Combine($PSHOME, 'Modules', 'Microsoft.PowerShell.Utility', 'Microsoft.PowerShell.Utility.psd1')
$managementManifest = [IO.Path]::Combine($PSHOME, 'Modules', 'Microsoft.PowerShell.Management', 'Microsoft.PowerShell.Management.psd1')
Import-Module -Name $utilityManifest -ErrorAction Stop
Import-Module -Name $managementManifest -ErrorAction Stop
$reader.SecurityMask = 5
$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$sid = $identity.User.Value
$icacls = Join-Path $env:SystemRoot 'System32\icacls.exe'
function Read-Descriptor([string]$path) {
  $raw = $reader.GetSecurityDescriptor($path, 1, 2)
  $bytes = [byte[]]($raw | ForEach-Object { $_ -band 255 })
  return [System.Security.AccessControl.RawSecurityDescriptor]::new($bytes, 0)
}
function Check-Entry($entry) {
  $item = Get-Item -LiteralPath $entry.path -Force
  $part = $item
  while ($null -ne $part) {
    if (($part.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'reparse point' }
    if ($part -is [IO.DirectoryInfo]) { $part = $part.Parent }
    elseif ($part -is [IO.FileInfo]) { $part = $part.Directory }
    else { throw 'invalid entry type' }
  }
  if (($entry.kind -eq 'dir') -ne [bool]$item.PSIsContainer) { throw 'entry kind mismatch' }
  return $item
}
$read = @()
$entries = ConvertFrom-Json -InputObject $env:LA_ENTRIES
foreach ($entry in $entries) {
  $sddl = $entry.sddl.Replace('%SID%', $sid)
  $item = Check-Entry $entry
  $before = Read-Descriptor $entry.path
  $previousSid = $before.Owner.Value
  if ($previousSid -ne $sid -and $previousSid -ne 'S-1-5-32-544') { throw 'entry owner mismatch' }
  $ownerSet = & { $ErrorActionPreference = 'Continue'; & $icacls $entry.path /setowner "*$sid" 2>&1 | ForEach-Object { "$_" } }
  if ($LASTEXITCODE -ne 0) { throw "setowner failed: $ownerSet" }
  $security = $item.GetAccessControl('Access')
  $security.SetSecurityDescriptorSddlForm($sddl, 'Access')
  $item.SetAccessControl($security)
  $null = Check-Entry $entry
  $descriptor = Read-Descriptor $entry.path
  $read += [pscustomobject]@{ index = [int]$entry.index; sddl = $descriptor.GetSddlForm('Owner,Access') }
}
$token = (New-Object System.Security.AccessControl.RawSecurityDescriptor("O:$sid")).GetSddlForm('Owner')
[pscustomobject]@{ sid = $sid; account = $identity.Name; token = $token; entries = @($read) } | ConvertTo-Json -Compress -Depth 4
"#;

    pub(super) fn protect(
        entries: &[OwnerOnlyEntry<'_>],
    ) -> Result<OwnerOnlyVerified, LocalApiError> {
        let rows = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let path = entry
                    .path
                    .to_str()
                    .ok_or_else(|| insecure("path is not Unicode"))?;
                let (kind, flags) = match entry.kind {
                    EntryKind::Dir => ("dir", "OICI"),
                    EntryKind::File => ("file", ""),
                    EntryKind::Socket => {
                        return Err(insecure(
                            "owner-only protection requires files or directories",
                        ));
                    }
                };
                Ok(json!({
                    "index": index,
                    "path": path,
                    "kind": kind,
                    "sddl": format!("O:%SID%D:PAI(A;{flags};FA;;;%SID%)"),
                }))
            })
            .collect::<Result<Vec<_>, LocalApiError>>()?;
        let system_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| insecure("the system directory is unavailable"))?;
        let powershell = system_root
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        let output = Command::new(powershell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand",
                &encoded_command(OWNER_ONLY_PASS),
            ])
            .env_remove("PSModulePath")
            .env("LA_ENTRIES", serde_json::Value::Array(rows).to_string())
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|_| insecure("the owner-only pass could not start"))?;
        if !output.status.success() {
            return Err(insecure("the owner-only pass did not complete"));
        }
        let text = std::str::from_utf8(&output.stdout)
            .map_err(|_| insecure("the owner-only pass returned invalid output"))?;
        let value = serde_json::from_str(text.trim_start_matches('\u{feff}').trim())
            .map_err(|_| insecure("the owner-only pass returned invalid output"))?;
        verify_windows_result(entries, &value)
    }
}

#[cfg(test)]
#[path = "owner_only_tests.rs"]
mod tests;
