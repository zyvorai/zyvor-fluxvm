// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! When a new pool member without a guest agent may be paused. `create` returns as soon as the VMM runs, so pausing
//! then froze the guest at the start of its boot and every claim had the whole boot still ahead of it. Without an agent
//! the one thing to watch is the serial console: a login prompt, or output that has stopped.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Settle {
    /// Quiet needed once a login prompt has appeared (cloud-init often prints a little more after it).
    pub after_prompt: Duration,
    /// Quiet needed without a prompt, or with no output at all.
    pub silent: Duration,
    /// Pause regardless after this long.
    pub limit: Duration,
}

pub(crate) const SETTLE: Settle = Settle {
    after_prompt: Duration::from_secs(10),
    silent: Duration::from_secs(45),
    limit: Duration::from_secs(180),
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Boot {
    /// A login prompt, then quiet.
    Prompt,
    /// Console output stopped without a prompt.
    Quiet,
    /// Nothing to judge by: no console output, or one that never stopped.
    Unknown,
}

/// The console log's length and whether its last 4 KiB show a login prompt.
fn look(log: &Path) -> (u64, bool) {
    let Ok(mut f) = std::fs::File::open(log) else {
        return (0, false);
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut tail = Vec::new();
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(4096)));
    let _ = f.take(4096).read_to_end(&mut tail);
    (len, String::from_utf8_lossy(&tail).contains("login: "))
}

pub(crate) async fn wait_for_boot(log: &Path, s: Settle) -> Boot {
    let started = Instant::now();
    let (mut len, mut changed) = (0, started);
    loop {
        let (now_len, prompt) = look(log);
        if now_len != len {
            (len, changed) = (now_len, Instant::now());
        }
        let quiet = changed.elapsed();
        if prompt && quiet >= s.after_prompt {
            return Boot::Prompt;
        }
        if quiet >= s.silent {
            return if len > 0 { Boot::Quiet } else { Boot::Unknown };
        }
        if started.elapsed() >= s.limit {
            return Boot::Unknown;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Settle = Settle {
        after_prompt: Duration::from_secs(10),
        silent: Duration::from_secs(45),
        limit: Duration::from_secs(180),
    };

    async fn watch(lines: &'static [(u64, &'static str)]) -> (Boot, u64) {
        let td = tempfile::tempdir().unwrap();
        let log = td.path().join("console.log");
        let writer = log.clone();
        let started = Instant::now();
        tokio::spawn(async move {
            let mut text = String::new();
            for (at, line) in lines {
                tokio::time::sleep_until(started + Duration::from_secs(*at)).await;
                text.push_str(line);
                std::fs::write(&writer, &text).unwrap();
            }
        });
        let boot = wait_for_boot(&log, S).await;
        (boot, started.elapsed().as_secs())
    }

    #[tokio::test(start_paused = true)]
    async fn a_member_is_ready_after_its_login_prompt_and_not_before() {
        let (boot, secs) = watch(&[(1, "booting\n"), (30, "vm login: ")]).await;
        assert_eq!(boot, Boot::Prompt);
        assert!((40..=42).contains(&secs), "{secs}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_console_that_stops_or_stays_empty_does_not_block_the_pool() {
        let (boot, secs) = watch(&[(5, "done\n")]).await;
        assert_eq!(boot, Boot::Quiet);
        assert!((50..=52).contains(&secs), "{secs}");
        let (boot, secs) = watch(&[]).await;
        assert_eq!(boot, Boot::Unknown);
        assert!((45..=46).contains(&secs), "{secs}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_chatty_console_hits_the_limit() {
        const LINES: [(u64, &str); 20] = {
            let mut l = [(0u64, "tick\n"); 20];
            let mut i = 0;
            while i < 20 {
                l[i].0 = (i as u64) * 10;
                i += 1;
            }
            l
        };
        let (boot, secs) = watch(&LINES).await;
        assert_eq!(boot, Boot::Unknown);
        assert!((180..=181).contains(&secs), "{secs}");
    }
}
