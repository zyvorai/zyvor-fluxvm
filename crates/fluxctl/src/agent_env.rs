// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The environment a LaunchAgent of `fluxctl` is installed with, so that under launchd it uses the same configuration
//! and daemon as the command that installed it. launchd starts a job without the shell's variables and in `/`, so every
//! path is made absolute here. A token is never written into a plist: only a saved context (which keeps its token in a
//! 0600 file or the Keychain) can carry one.

use crate::contexts::Contexts;
use anyhow::{Context as _, Result, bail};
use fluxvm_core::config::Config;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// What the installing command was run with.
pub(crate) struct Installer<'a> {
    /// The global flags, as [`crate::kube_apple::vm_source_env`] names them.
    pub source: Vec<(&'a str, &'a OsStr)>,
    pub cwd: PathBuf,
    /// `FLUXVM_VZ_RUNNER`.
    pub vz_runner: Option<OsString>,
    /// The saved contexts, and their file when it is not where launchd's environment would look for it.
    pub contexts: Contexts,
    pub contexts_file: Option<PathBuf>,
}

/// `path` as it means in `cwd`.
pub(crate) fn absolute_in(cwd: &Path, path: &Path) -> PathBuf {
    cwd.join(path).components().collect()
}

/// [`absolute_in`] the current directory.
pub(crate) fn absolute(path: &Path) -> Result<PathBuf> {
    Ok(absolute_in(
        &std::env::current_dir().context("reading the current directory")?,
        path,
    ))
}

fn text(v: &OsStr) -> Result<String> {
    v.to_str()
        .map(str::to_owned)
        .with_context(|| format!("{v:?} is not UTF-8: it cannot be written into a plist"))
}

/// The `EnvironmentVariables` of the plist.
pub(crate) fn plist_env(i: &Installer) -> Result<Vec<(String, String)>> {
    let get = |name: &str| {
        i.source
            .iter()
            .find(|(k, v)| *k == name && !v.is_empty())
            .map(|(_, v)| *v)
    };
    let path = |v: &OsStr| text(absolute_in(&i.cwd, Path::new(v)).as_os_str());
    let mut env: Vec<(String, String)> = Vec::new();
    let mut put = |k: &str, v: String| env.push((k.to_owned(), v));
    let token = get("FLUXVM_TOKEN").map(text).transpose()?;
    let named = get("FLUXCTL_CONTEXT").map(text).transpose()?;
    let local = if let Some(server) = get("FLUXVM_URL") {
        let server = text(server)?;
        if token.is_some() {
            bail!(
                "a LaunchAgent is not given --server-token / FLUXVM_TOKEN: a token is never written into a plist. Save \
                 it in a context and install with that instead:\n  fluxctl context add NAME --server {server} --token \
                 TOKEN   (or --token-keychain SERVICE)\n  fluxctl --context NAME ... (with FLUXVM_URL and \
                 FLUXVM_TOKEN unset)"
            );
        }
        put("FLUXVM_URL", server);
        false
    } else if named.as_deref() == Some(crate::remote::LOCAL_CONTEXT) {
        put("FLUXCTL_CONTEXT", crate::remote::LOCAL_CONTEXT.to_owned());
        true
    } else if let Some((name, endpoint)) = i.contexts.resolve(named.as_deref())? {
        // The current context is written by name: a later `context use` must not move a running agent elsewhere.
        if let Some(t) = &token
            && endpoint.resolve_token(&name)?.as_ref() != Some(t)
        {
            bail!(
                "--server-token / FLUXVM_TOKEN differs from the token of context {name:?}, and a token is never written \
                 into a plist: save it in the context (`fluxctl context add {name} ...`) or unset it"
            );
        }
        put("FLUXCTL_CONTEXT", name);
        if let Some(f) = &i.contexts_file {
            put("FLUXCTL_CONTEXTS", path(f.as_os_str())?);
        }
        false
    } else {
        true
    };
    let state_dir = get("FLUXVM_STATE_DIR");
    if let Some(config) = get("FLUXVM_CONFIG") {
        let config = path(config)?;
        // Local mode reads the directories from the file; relative ones would be looked for under `/`.
        if local {
            let c = Config::load(Some(Path::new(&config)))?;
            if (state_dir.is_none() && c.state_dir.is_relative()) || c.run_dir.is_relative() {
                bail!(
                    "{config} has a relative state_dir or run_dir, which a LaunchAgent (started in /) would not find: \
                     make them absolute"
                );
            }
        }
        put("FLUXVM_CONFIG", config);
    }
    if let Some(d) = state_dir {
        put("FLUXVM_STATE_DIR", path(d)?);
    }
    if let Some(r) = i.vz_runner.as_deref().filter(|v| !v.is_empty()) {
        // A bare name is looked up on PATH; only a path is relative to the directory.
        let r = text(r)?;
        put(
            "FLUXVM_VZ_RUNNER",
            if r.contains('/') {
                path(OsStr::new(&r))?
            } else {
                r
            },
        );
    }
    Ok(env)
}

/// [`plist_env`] of this process. `daemon` and `daemon_context` (`mac supervise --daemon`) replace the global flags that
/// say which daemon.
pub(crate) fn carried_env_for(
    daemon: Option<&str>,
    daemon_context: Option<&str>,
) -> Result<Vec<(String, String)>> {
    let mut source: Vec<(&str, &OsStr)> = crate::kube_apple::vm_source()
        .map(|(k, v)| (k, v.as_os_str()))
        .collect();
    if daemon.is_some() || daemon_context.is_some() {
        source.retain(|(k, _)| !matches!(*k, "FLUXVM_URL" | "FLUXCTL_CONTEXT"));
        if let Some(d) = daemon {
            source.push(("FLUXVM_URL", OsStr::new(d)));
        }
        if let Some(c) = daemon_context {
            source.push(("FLUXCTL_CONTEXT", OsStr::new(c)));
        }
    }
    let moved = ["FLUXCTL_CONTEXTS", "XDG_CONFIG_HOME"]
        .iter()
        .any(|k| std::env::var_os(k).is_some());
    plist_env(&Installer {
        source,
        cwd: std::env::current_dir().context("reading the current directory")?,
        vz_runner: std::env::var_os("FLUXVM_VZ_RUNNER"),
        contexts: Contexts::load()?,
        contexts_file: moved.then(crate::contexts::path).flatten(),
    })
}

/// [`carried_env_for`] with the global flags only.
pub(crate) fn carried_env() -> Result<Vec<(String, String)>> {
    carried_env_for(None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contexts::Endpoint;

    fn installer<'a>(source: &[(&'a str, &'a str)]) -> Installer<'a> {
        Installer {
            source: source.iter().map(|(k, v)| (*k, OsStr::new(*v))).collect(),
            cwd: PathBuf::from("/work/dir"),
            vz_runner: None,
            contexts: Contexts::default(),
            contexts_file: None,
        }
    }

    fn lab(token: Option<&str>) -> Contexts {
        let mut c = Contexts::default();
        c.add(
            "lab",
            Endpoint {
                server: "http://lab:7788".into(),
                token: token.map(str::to_owned),
                token_keychain: None,
            },
        )
        .unwrap();
        c
    }

    fn pairs(v: &[(String, String)]) -> Vec<(&str, &str)> {
        v.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    #[test]
    fn nothing_given_means_nothing_carried() {
        assert!(plist_env(&installer(&[])).unwrap().is_empty());
    }

    #[test]
    fn relative_paths_are_made_absolute() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("f.toml"), "").unwrap();
        let mut i = installer(&[("FLUXVM_CONFIG", "./f.toml"), ("FLUXVM_STATE_DIR", "state")]);
        i.cwd = d.path().to_owned();
        i.vz_runner = Some("bin/runner".into());
        let env = plist_env(&i).unwrap();
        let at = |p: &str| d.path().join(p).display().to_string();
        assert_eq!(
            pairs(&env),
            [
                ("FLUXVM_CONFIG", at("f.toml").as_str()),
                ("FLUXVM_STATE_DIR", at("state").as_str()),
                ("FLUXVM_VZ_RUNNER", at("bin/runner").as_str()),
            ]
        );
    }

    #[test]
    fn a_config_with_a_relative_state_dir_is_refused_in_local_mode() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("f.toml");
        std::fs::write(&file, "state_dir = \"state\"\n").unwrap();
        let file = file.to_str().unwrap().to_owned();
        let e = plist_env(&installer(&[("FLUXVM_CONFIG", &file)])).unwrap_err();
        assert!(e.to_string().contains("relative state_dir"), "{e}");
        // --state-dir replaces it, and a remote daemon does not read it.
        plist_env(&installer(&[
            ("FLUXVM_CONFIG", &file),
            ("FLUXVM_STATE_DIR", "/s"),
        ]))
        .unwrap();
        plist_env(&installer(&[
            ("FLUXVM_CONFIG", &file),
            ("FLUXVM_URL", "http://h:1"),
        ]))
        .unwrap();
    }

    #[test]
    fn a_token_never_reaches_the_plist() {
        let e = plist_env(&installer(&[
            ("FLUXVM_URL", "http://h:1"),
            ("FLUXVM_TOKEN", "s3cret"),
        ]))
        .unwrap_err()
        .to_string();
        assert!(e.contains("context add") && !e.contains("s3cret"), "{e}");
        // The same token as the context's is simply left to the context; a different one is refused.
        let mut i = installer(&[("FLUXCTL_CONTEXT", "lab"), ("FLUXVM_TOKEN", "s3cret")]);
        i.contexts = lab(Some("s3cret"));
        assert_eq!(pairs(&plist_env(&i).unwrap()), [("FLUXCTL_CONTEXT", "lab")]);
        i.contexts = lab(Some("other"));
        let e = plist_env(&i).unwrap_err().to_string();
        assert!(!e.contains("s3cret") && !e.contains("other\""), "{e}");
        // Local mode has no use for a token.
        assert!(
            plist_env(&installer(&[("FLUXVM_TOKEN", "s3cret")]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn the_context_is_written_by_name() {
        let mut i = installer(&[]);
        i.contexts = lab(Some("t"));
        i.contexts.use_context("lab").unwrap();
        i.contexts_file = Some("ctx.json".into());
        assert_eq!(
            pairs(&plist_env(&i).unwrap()),
            [
                ("FLUXCTL_CONTEXT", "lab"),
                ("FLUXCTL_CONTEXTS", "/work/dir/ctx.json")
            ]
        );
        i.source = vec![("FLUXCTL_CONTEXT", OsStr::new("local"))];
        assert_eq!(
            pairs(&plist_env(&i).unwrap()),
            [("FLUXCTL_CONTEXT", "local")]
        );
        i.source = vec![("FLUXCTL_CONTEXT", OsStr::new("nope"))];
        assert!(plist_env(&i).is_err());
    }
}
