// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl user` end to end, through the real binary: the password arrives on stdin (not a terminal here), is never
//! echoed, never lands in a file, and `serve` refuses unsafe exposure.

use std::io::Write as _;
use std::process::{Command, Stdio};

const PW: &str = "stdin-only secret phrase 42";

fn fluxctl(cfg: &std::path::Path, args: &[&str], stdin: Option<&str>) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_fluxctl"));
    c.arg("--config").arg(cfg).args(args);
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c.env_remove("FLUXVM_LISTEN");
    let mut child = c.spawn().unwrap();
    {
        let mut si = child.stdin.take().unwrap();
        if let Some(s) = stdin {
            si.write_all(s.as_bytes()).unwrap();
        }
    }
    child.wait_with_output().unwrap()
}

fn all_text(o: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn add_list_passwd_remove_with_the_password_on_stdin() {
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("fluxvm.toml");
    std::fs::write(&cfg, "listen = \"127.0.0.1:7788\"\n").unwrap();

    let o = fluxctl(
        &cfg,
        &["user", "add", "dana", "--role", "admin"],
        Some(&format!("{PW}\n")),
    );
    assert!(o.status.success(), "{}", all_text(&o));
    assert!(!all_text(&o).contains(PW));
    let t = all_text(&o);
    assert!(
        t.contains("Created admin user dana and added auth.users_file to")
            && t.contains("sign in at http://127.0.0.1:7788/console/"),
        "{t}"
    );
    // The first user adds `auth.users_file`: the daemon must be restarted once, and the output says so (the exact command
    // depends on the platform and is covered by the unit tests with a fake runner).
    assert!(
        t.contains("restart it once to turn sign-in on") && !t.contains("no restart is needed"),
        "{t}"
    );
    let users_file = d.path().join("fluxvm-users.toml");
    let raw = std::fs::read_to_string(&users_file).unwrap();
    assert!(raw.contains("$argon2id$") && !raw.contains(PW));
    assert!(
        std::fs::read_to_string(&cfg)
            .unwrap()
            .contains("users_file")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&users_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    let l = fluxctl(&cfg, &["user", "list"], None);
    let t = all_text(&l);
    assert!(
        l.status.success() && t.contains("dana") && t.contains("admin") && !t.contains("argon2"),
        "{t}"
    );

    // The config the daemon will load now has the user, and the hash verifies.
    let loaded = fluxvm_core::config::Config::load(Some(&cfg)).unwrap();
    assert_eq!(loaded.auth.users.len(), 1);
    assert!(fluxvm_core::passwd::verify_password(
        &loaded.auth.users[0].password_hash,
        PW
    ));

    // A password is never accepted as an argument.
    let bad = fluxctl(&cfg, &["user", "add", "eve", "--password", "x"], None);
    assert!(!bad.status.success());
    // Too short, empty stdin: refused, nothing written.
    let short = fluxctl(&cfg, &["user", "add", "eve"], Some("short\n"));
    assert!(!short.status.success() && all_text(&short).contains("at least"));
    let empty = fluxctl(&cfg, &["user", "add", "eve"], None);
    assert!(!empty.status.success());

    let p = fluxctl(
        &cfg,
        &["user", "passwd", "dana"],
        Some("a second long password\n"),
    );
    assert!(p.status.success(), "{}", all_text(&p));
    let loaded = fluxvm_core::config::Config::load(Some(&cfg)).unwrap();
    assert!(fluxvm_core::passwd::verify_password(
        &loaded.auth.users[0].password_hash,
        "a second long password"
    ));
    assert!(!fluxvm_core::passwd::verify_password(
        &loaded.auth.users[0].password_hash,
        PW
    ));

    assert!(
        fluxctl(&cfg, &["user", "remove", "dana"], None)
            .status
            .success()
    );
    assert!(
        fluxvm_core::config::Config::load(Some(&cfg))
            .unwrap()
            .auth
            .users
            .is_empty()
    );
}

fn serve_refusal(extra_cfg: &str) -> String {
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("fluxvm.toml");
    std::fs::write(
        &cfg,
        format!(
            "listen = \"0.0.0.0:0\"\nstate_dir = \"{0}/state\"\nrun_dir = \"{0}/run\"\n{extra_cfg}",
            d.path().display()
        ),
    )
    .unwrap();
    let o = fluxctl(&cfg, &["serve"], None);
    assert!(
        !o.status.success(),
        "serve should refuse, got: {}",
        all_text(&o)
    );
    all_text(&o)
}

#[test]
fn serve_refuses_a_public_listener_without_auth_and_password_login_over_plain_http() {
    let t = serve_refusal("");
    assert!(
        t.contains("no [[auth.tokens]]") || t.contains("no authentication"),
        "{t}"
    );
    let hash = fluxvm_core::passwd::hash_password("a long enough password").unwrap();
    let users =
        format!("[[auth.users]]\nname = \"a\"\nrole = \"admin\"\npassword_hash = \"{hash}\"\n");
    let t = serve_refusal(&users);
    assert!(t.contains("refusing to enable password login"), "{t}");
    assert!(!t.contains(&hash));
}
