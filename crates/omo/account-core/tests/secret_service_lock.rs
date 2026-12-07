use account_core::secret_service_lock::{
    SecretServiceLockState::{Absent, Locked, Unknown, Unlocked},
    classify_probe_failure, parse_locked_reply,
};

#[test]
fn locked_property_replies_are_parsed_without_guessing() {
    assert_eq!(parse_locked_reply("(<true>,)\n"), Some(Locked));
    assert_eq!(parse_locked_reply("(< false >,)\n"), Some(Unlocked));
    assert_eq!(parse_locked_reply("garbage"), None);
}

#[test]
fn only_proven_service_absence_is_classified_as_absent() {
    for failure in [
        "Error connecting: Could not connect: No such file or directory\n",
        "Error connecting: Cannot autolaunch D-Bus without X11 $DISPLAY\n",
        "Error connecting: Failed to execute child process \"dbus-launch\" (No such file or directory)\n",
        "Error: GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: no service\n",
        "Error: GDBus.Error:org.freedesktop.DBus.Error.NameHasNoOwner: no owner\n",
    ] {
        assert_eq!(classify_probe_failure(failure), Absent, "{failure}");
    }
    for failure in [
        "Error: GDBus.Error:org.freedesktop.DBus.Error.UnknownObject: no collection\n",
        "Error: Timeout was reached\n",
        "Error connecting: Could not connect: Permission denied\n",
        "Error connecting: Could not connect: Connection refused\n",
        "Error connecting: Exhausted all available authentication mechanisms\n",
        "",
    ] {
        assert_eq!(classify_probe_failure(failure), Unknown, "{failure}");
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_platform_does_not_claim_the_service_is_absent() {
    assert_eq!(
        account_core::secret_service_lock::probe_secret_service_lock(),
        Unknown
    );
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use account_core::bounded_command::{run_bounded, run_bounded_with_stderr};
    use account_core::secret_service_lock::{
        SecretServiceLockState::{Absent, Locked, Unknown, Unlocked},
        probe_secret_service_lock,
    };

    const CHILD: &str = "MHC_SECRET_SERVICE_TEST_CHILD";
    const SERVICE: &str = r#"
import sys
from gi.repository import Gio, GLib

mode, prompt_marker = sys.argv[1:]
state = {"locked": mode != "unlocked", "reads": 0, "pending": []}
collection = "/org/freedesktop/secrets/aliases/default"
prompt = "/org/freedesktop/secrets/prompt/u1"
xml = """<node>
<interface name="org.freedesktop.Secret.Collection"><property name="Locked" type="b" access="read"/></interface>
<interface name="org.freedesktop.Secret.Service"><method name="Unlock"><arg name="objects" type="ao" direction="in"/><arg name="unlocked" type="ao" direction="out"/><arg name="prompt" type="o" direction="out"/></method></interface>
<interface name="org.freedesktop.Secret.Prompt"><method name="Prompt"><arg name="window_id" type="s" direction="in"/></method><method name="Dismiss"/></interface>
</node>"""
node = Gio.DBusNodeInfo.new_for_xml(xml)

def get_property(conn, sender, path, iface, name):
    state["reads"] += 1
    if mode == "hang-read" or (mode == "hang-recheck" and state["reads"] > 1):
        GLib.MainLoop().run()
    return GLib.Variant("b", state["locked"])

def unlock(conn, sender, path, iface, method, params, invocation):
    if mode == "hang-unlock":
        state["pending"].append(invocation)
        return
    if mode == "error":
        invocation.return_dbus_error("org.freedesktop.Secret.Error.NoSuchObject", "no such collection")
        return
    replies = {
        "resolved": (["/org/freedesktop/secrets/collection/login"], "/", True),
        "raced": ([], "/", True),
        "stuck": ([], "/", False),
        "locked": ([], prompt, False),
        "hang-recheck": ([], "/", True),
    }
    unlocked, prompt_path, opened = replies[mode]
    if opened:
        state["locked"] = False
    invocation.return_value(GLib.Variant("(aoo)", (unlocked, prompt_path)))

def prompt_called(conn, sender, path, iface, method, params, invocation):
    with open(prompt_marker, "w", encoding="utf-8") as marker:
        marker.write(method)
    invocation.return_value(GLib.Variant("()", ()))

def on_bus(conn, name):
    conn.register_object("/org/freedesktop/secrets", node.interfaces[1], unlock, None, None)
    conn.register_object(prompt, node.interfaces[2], prompt_called, None, None)
    if mode != "no-default-collection":
        conn.register_object(collection, node.interfaces[0], None, get_property, None)

def on_name(conn, name):
    print("READY", flush=True)

Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.secrets", Gio.BusNameOwnerFlags.NONE, on_bus, on_name, None)
GLib.MainLoop().run()
"#;

    struct ManagedChild(Child);

    impl Drop for ManagedChild {
        fn drop(&mut self) {
            match self.0.try_wait() {
                Ok(Some(_)) => {}
                Ok(None) => {
                    if let Err(error) = self.0.kill() {
                        eprintln!("failed to stop test process: {error}");
                    }
                }
                Err(error) => eprintln!("failed to inspect test process: {error}"),
            }
            if let Err(error) = self.0.wait() {
                eprintln!("failed to reap test process: {error}");
            }
        }
    }

    fn ready_child(command: &mut Command) -> (ManagedChild, String) {
        let mut child = command
            .stdout(Stdio::piped())
            .spawn()
            .expect("start test process");
        let stdout = child.stdout.take().expect("test process stdout");
        let child = ManagedChild(child);
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
            if sender.send(result).is_err() {
                eprintln!("test process readiness receiver closed");
            }
        });
        let line = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("test process readiness timed out")
            .expect("read test process readiness");
        (child, line.trim().to_owned())
    }

    fn command_succeeds(program: &str, args: &[&str]) -> bool {
        run_bounded(Command::new(program).args(args), Duration::from_secs(10))
            .is_some_and(|(status, _)| status.success())
    }

    fn python_with_gio() -> Option<&'static str> {
        ["python3", "/usr/bin/python3"]
            .into_iter()
            .find(|python| command_succeeds(python, &["-c", "from gi.repository import Gio"]))
    }

    fn invoke_probe(address: &str, path: Option<&std::path::Path>) -> String {
        let mut command = Command::new(std::env::current_exe().expect("test executable"));
        command
            .args(["--exact", "linux::private_bus_scenarios", "--nocapture"])
            .env(CHILD, "1")
            .env("DBUS_SESSION_BUS_ADDRESS", address);
        if let Some(path) = path {
            command.env("PATH", path);
        }
        let (status, stdout, stderr) =
            run_bounded_with_stderr(&mut command, Duration::from_secs(25)).expect("probe finishes");
        assert!(status.success(), "probe failed: {stderr}");
        stdout
    }

    #[test]
    fn private_bus_scenarios() {
        if std::env::var_os(CHILD).is_some() {
            println!(
                "SECRET_SERVICE_TEST_RESULT={:?}",
                probe_secret_service_lock()
            );
            return;
        }
        let python = python_with_gio().filter(|_| {
            command_succeeds("dbus-daemon", &["--version"]) && command_succeeds("gdbus", &["help"])
        });
        let Some(python) = python else {
            assert!(
                std::env::var_os("CI").is_none(),
                "CI must provide dbus-daemon, gdbus and python3 with Gio for the real gdbus test"
            );
            eprintln!("skipping: dbus-daemon, gdbus or python3 with Gio is missing");
            return;
        };

        for (mode, expected) in [
            ("unlocked", Unlocked),
            ("resolved", Unlocked),
            ("raced", Unlocked),
            ("stuck", Locked),
            ("locked", Locked),
            ("error", Locked),
            ("hang-unlock", Locked),
            ("hang-recheck", Locked),
            ("hang-read", Unknown),
            ("no-default-collection", Unknown),
            ("none", Absent),
        ] {
            let dir = tempfile::tempdir().expect("test directory");
            let config = dir.path().join("bus.conf");
            fs::write(
                &config,
                format!(
                    r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>"#,
                    dir.path().display()
                ),
            )
            .expect("write private bus configuration");
            let mut bus = Command::new("dbus-daemon");
            bus.args(["--nofork", "--print-address=1"])
                .arg(format!("--config-file={}", config.display()));
            let (_bus, address) = ready_child(&mut bus);
            assert!(!address.is_empty(), "private bus address");

            let prompt_marker = dir.path().join("prompt-called");
            let _service = if mode == "none" {
                None
            } else {
                let script = dir.path().join("service.py");
                fs::write(&script, SERVICE).expect("write service fixture");
                let mut service = Command::new(python);
                service
                    .arg("-u")
                    .arg(script)
                    .arg(mode)
                    .arg(&prompt_marker)
                    .env("DBUS_SESSION_BUS_ADDRESS", &address);
                let (child, ready) = ready_child(&mut service);
                assert_eq!(ready, "READY", "{mode}");
                Some(child)
            };
            let output = invoke_probe(&address, None);
            assert!(
                output.contains(&format!("SECRET_SERVICE_TEST_RESULT={expected:?}")),
                "{mode}: {output}"
            );
            assert!(!prompt_marker.exists(), "{mode}: a prompt was invoked");
        }

        let dir = tempfile::tempdir().expect("test directory");
        let address = format!("unix:path={}", dir.path().join("missing-bus").display());
        assert!(invoke_probe(&address, None).contains("SECRET_SERVICE_TEST_RESULT=Absent"));
        assert!(
            invoke_probe(&address, Some(dir.path())).contains("SECRET_SERVICE_TEST_RESULT=Unknown")
        );
    }
}
