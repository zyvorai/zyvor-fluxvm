// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The daemon of this Mac, for the background loops (`mac supervise`, `mac schedule`) when no `--server` and no context
//! name one. They cannot work without a daemon, and the usual one (`brew services start`, `fluxctl serve`) needs no flags,
//! so neither do they. `supervise --install` and `schedule install` write its address into the LaunchAgent, which a
//! later `context use` therefore does not move.

use crate::contexts::Contexts;
use anyhow::{Result, bail, ensure};
use fluxvm_core::config::Config;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// The URL of the daemon that `cfg.listen` describes. `state_dir_alone` is `--state-dir` without `--listen` or
/// `--config`: it names a folder, which the daemon at the default address may not be serving, and these loops start and
/// delete VMs.
pub(crate) fn url(cfg: &Config, state_dir_alone: bool) -> Result<String> {
    ensure!(
        !state_dir_alone,
        "--state-dir / FLUXVM_STATE_DIR names a folder, not a daemon: say which daemon serves it with --listen HOST:PORT \
         or --server URL"
    );
    let listen = cfg
        .listen
        .replace("0.0.0.0", "127.0.0.1")
        .replace("[::]", "[::1]");
    Ok(crate::remote::Remote::new(&listen, None).base().to_owned())
}

/// Why a `mac` command that asks a daemon cannot run without one being named, with the flag that names this Mac's.
pub(crate) fn needs_daemon(cfg: &Config) -> String {
    let here = url(cfg, false).unwrap_or_else(|_| "http://127.0.0.1:7788".into());
    format!(
        "this `fluxctl mac` command needs the daemon: pass `--server {here}` (this Mac's daemon, from `listen`) or select \
         a context with `fluxctl context use`"
    )
}

/// Whether an install was told which daemon: `--daemon` / `--daemon-context` replace the global `--server` / `--context`,
/// and the current context counts. The context `local` means this Mac.
pub(crate) fn names_daemon(
    daemon: Option<&str>,
    daemon_context: Option<&str>,
    server: Option<&str>,
    context: Option<&str>,
    contexts: &Contexts,
) -> Result<bool> {
    if daemon.is_some() || (daemon_context.is_none() && server.is_some()) {
        return Ok(true);
    }
    let context = daemon_context.or(context);
    if context == Some(crate::remote::LOCAL_CONTEXT) {
        return Ok(false);
    }
    Ok(contexts.resolve(context)?.is_some())
}

/// The URL to write into a LaunchAgent that was told nothing. Refused when that daemon wants a token, since the agent
/// would only ever be turned away.
pub(crate) fn for_install(cfg: &Config, state_dir_alone: bool) -> Result<String> {
    let url = url(cfg, state_dir_alone)?;
    if cfg.auth.must_authenticate(&cfg.listen) {
        bail!(
            "the daemon of this Mac ({url}) requires a token, and a LaunchAgent is never given one. Save it in a \
             context and install with that:\n  fluxctl context add this-mac --server {url} --token TOKEN   (or \
             --token-keychain SERVICE)\n  fluxctl --context this-mac mac supervise --install   (or: mac schedule install)"
        );
    }
    Ok(url)
}

/// Whether anything accepts connections at `url` (an `http://host:port` from [`url`]).
fn answers(url: &str) -> bool {
    let host = url.split_once("://").map_or(url, |(_, h)| h);
    host.to_socket_addrs().is_ok_and(|mut a| {
        a.any(|a| TcpStream::connect_timeout(&a, Duration::from_secs(1)).is_ok())
    })
}

/// The agent is installed either way (it retries), but say so when its daemon is not there yet.
pub(crate) fn note_if_silent(url: &str) {
    if !answers(url) {
        eprintln!(
            "note: nothing answers at {url} yet; the agent works once the daemon runs: `brew services start \
             zyvorai/tap/fluxvm` (a Homebrew install) or `fluxctl serve`"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contexts::Endpoint;

    fn cfg(listen: &str) -> Config {
        Config {
            listen: listen.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_url_is_where_the_daemon_listens() {
        assert_eq!(
            url(&Config::default(), false).unwrap(),
            format!("http://{}", Config::default().listen)
        );
        assert_eq!(
            url(&cfg("0.0.0.0:9000"), false).unwrap(),
            "http://127.0.0.1:9000"
        );
        assert_eq!(url(&cfg("[::]:9000"), false).unwrap(), "http://[::1]:9000");
        let e = url(&Config::default(), true).unwrap_err().to_string();
        assert!(e.contains("--listen") && e.contains("--server"), "{e}");
    }

    #[test]
    fn a_daemon_that_wants_a_token_is_not_written_into_an_agent() {
        assert!(for_install(&cfg("127.0.0.1:7788"), false).is_ok());
        let mut c = cfg("127.0.0.1:7788");
        c.auth.require = true;
        let e = for_install(&c, false).unwrap_err().to_string();
        assert!(
            e.contains("context add") && e.contains("http://127.0.0.1:7788"),
            "{e}"
        );
    }

    #[test]
    fn flags_and_contexts_name_a_daemon() {
        let mut contexts = Contexts::default();
        let named = |d, dc, s, c, all: &Contexts| names_daemon(d, dc, s, c, all).unwrap();
        assert!(!named(None, None, None, None, &contexts));
        assert!(named(Some("http://h:1"), None, None, None, &contexts));
        assert!(named(None, None, Some("http://h:1"), None, &contexts));
        assert!(!named(None, None, None, Some("local"), &contexts));
        // --daemon-context replaces --server.
        assert!(!named(
            None,
            Some("local"),
            Some("http://h:1"),
            None,
            &contexts
        ));
        contexts
            .add(
                "lab",
                Endpoint {
                    server: "http://lab:7788".into(),
                    token: None,
                    token_keychain: None,
                },
            )
            .unwrap();
        assert!(named(None, Some("lab"), None, None, &contexts));
        assert!(!named(None, None, None, None, &contexts));
        contexts.use_context("lab").unwrap();
        assert!(named(None, None, None, None, &contexts));
        assert!(!named(None, None, None, Some("local"), &contexts));
        assert!(names_daemon(None, None, None, Some("nope"), &contexts).is_err());
    }

    #[test]
    fn a_listening_daemon_answers() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        assert!(answers(&url));
        drop(l);
        assert!(!answers(&url));
    }
}
