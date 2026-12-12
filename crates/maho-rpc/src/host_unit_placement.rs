//! Read-only cgroup reporting from senpi `host-unit-placement.ts`.
//!
//! mhc only reports where a host process actually runs; it does not place hosts in systemd transient scopes.
use serde::Serialize;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct HostUnit {
    pub cgroup: String,
    pub name: Option<String>,
    /// The unit is the host's own `senpi-host-<instance>.scope`, so its lifetime is not tied to another unit.
    pub own: bool,
}

pub(crate) fn read_host_unit(pid: u32, instance_id: Option<&str>) -> Option<HostUnit> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let table = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    host_unit_from_cgroup_table(&table, instance_id)
}

fn host_unit_from_cgroup_table(table: &str, instance_id: Option<&str>) -> Option<HostUnit> {
    let entry = table
        .lines()
        .find(|line| line.starts_with("0::"))
        .or_else(|| table.lines().find(|line| line.contains(":name=systemd:")))?;
    let cgroup = entry.splitn(3, ':').nth(2)?;
    let leaf = cgroup.rsplit('/').next()?;
    let name = (leaf.ends_with(".service") || leaf.ends_with(".scope")).then_some(leaf);
    let own = name.zip(instance_id).is_some_and(|(name, instance_id)| {
        name.strip_prefix("senpi-host-")
            .and_then(|name| name.strip_suffix(".scope"))
            == Some(instance_id)
    });
    Some(HostUnit {
        cgroup: cgroup.into(),
        name: name.map(str::to_owned),
        own,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_unified_leaf_unit_and_recognizes_the_hosts_own_scope() {
        let unit = host_unit_from_cgroup_table(
            "1:name=systemd:/legacy.scope\n0::/user.slice/senpi-host-abc.scope\n",
            Some("abc"),
        )
        .unwrap();
        assert_eq!(
            unit,
            HostUnit {
                cgroup: "/user.slice/senpi-host-abc.scope".into(),
                name: Some("senpi-host-abc.scope".into()),
                own: true,
            }
        );
        let foreign = host_unit_from_cgroup_table(
            "0::/user.slice/user@1000.service/app.slice/tmux.service\n",
            Some("abc"),
        )
        .unwrap();
        assert_eq!(foreign.name.as_deref(), Some("tmux.service"));
        assert!(!foreign.own);
    }

    #[test]
    fn falls_back_to_the_legacy_systemd_hierarchy_and_leaves_plain_cgroups_unnamed() {
        let legacy =
            host_unit_from_cgroup_table("12:name=systemd:/system.slice/x.service\n", None).unwrap();
        assert_eq!(legacy.cgroup, "/system.slice/x.service");
        assert_eq!(legacy.name.as_deref(), Some("x.service"));
        assert!(!legacy.own);
        let plain = host_unit_from_cgroup_table("0::/\n", Some("abc")).unwrap();
        assert_eq!(plain.name, None);
        assert!(host_unit_from_cgroup_table("3:cpu:/x\n", None).is_none());
    }
}
