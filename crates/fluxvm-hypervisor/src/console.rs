// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The guest console as the run loop sees it.
//!
//! The guest writes to COM1 from whichever vCPU runs the writer, so every vCPU
//! thread appends here. Markers are noticed as the bytes arrive; the boot CPU,
//! which ends a run, is told when one first appears so it can be kicked out of
//! `KVM_RUN` (a halted vCPU does not leave it on its own).

/// Boot milestones that end a smoke-test run.
const BOOT_MARKERS: [&str; 6] = [
    "NETWORK IS UP",
    "NET TIMEOUT",
    "FLUXVM_STDIN_OK",
    "login:",
    "Run /sbin/init",
    "Kernel panic",
];
/// The guest is ready for the injected console input.
const USERSPACE_MARKERS: [&str; 2] = ["FLUXVM_USERSPACE_OK", "FLUXVM_PROMPT_READY"];
/// Also a boot milestone when no input is to be injected.
const NO_INPUT_MARKER: &str = "can't access tty";
/// At least as long as the longest marker.
const MARKER_WINDOW: usize = 32;

#[derive(Debug, Default)]
pub struct Console {
    log: String,
    will_inject: bool,
    booted: bool,
    userspace: bool,
}

impl Console {
    pub fn new(will_inject: bool) -> Self {
        Self {
            will_inject,
            ..Self::default()
        }
    }

    /// Appends the printable bytes of a write. True when this made a marker
    /// appear for the first time.
    pub fn push(&mut self, data: &[u8]) -> bool {
        let before = self.log.len();
        for &b in data {
            if b.is_ascii() && (b >= 32 || b == b'\n' || b == b'\r') {
                self.log.push(b as char);
            }
        }
        // The log is ASCII, so any offset is a character boundary.
        let tail = &self.log[before.saturating_sub(MARKER_WINDOW)..];
        let seen = |m: &&str| tail.contains(*m);
        let userspace = USERSPACE_MARKERS.iter().any(seen);
        let booted = BOOT_MARKERS.iter().any(seen)
            || (!self.will_inject && (userspace || tail.contains(NO_INPUT_MARKER)));
        let news = (booted && !self.booted) || (userspace && !self.userspace);
        self.booted |= booted;
        self.userspace |= userspace;
        news
    }

    /// A boot milestone has appeared.
    pub fn booted(&self) -> bool {
        self.booted
    }

    /// The guest reached userspace.
    pub fn userspace(&self) -> bool {
        self.userspace
    }

    pub fn log(&self) -> &str {
        &self.log
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One byte per port write, as the guest's serial driver does it.
    fn type_in(c: &mut Console, text: &str) -> usize {
        text.bytes().filter(|&b| c.push(&[b])).count()
    }

    #[test]
    fn a_marker_split_over_writes_is_reported_once() {
        let mut c = Console::new(true);
        assert_eq!(type_in(&mut c, &"x".repeat(100)), 0);
        assert_eq!(type_in(&mut c, "FLUXVM_STDIN_OK\r\nmore output\n"), 1);
        assert!(c.booted() && !c.userspace());
        assert_eq!(type_in(&mut c, "FLUXVM_STDIN_OK again\n"), 0);
        assert!(c.log().ends_with("FLUXVM_STDIN_OK again\n"));
    }

    #[test]
    fn userspace_ends_the_run_only_without_input_to_inject() {
        let mut waiting = Console::new(true);
        assert_eq!(type_in(&mut waiting, "FLUXVM_USERSPACE_OK\n"), 1);
        assert!(waiting.userspace() && !waiting.booted());

        let mut done = Console::new(false);
        assert_eq!(type_in(&mut done, "FLUXVM_USERSPACE_OK\n"), 1);
        assert!(done.booted());

        let mut tty = Console::new(false);
        assert_eq!(type_in(&mut tty, "/bin/sh: can't access tty\n"), 1);
        assert!(tty.booted() && !tty.userspace());
    }

    #[test]
    fn a_marker_inside_one_long_write_is_found_and_noise_is_dropped() {
        let mut c = Console::new(true);
        let mut data = b"login:".to_vec();
        data.extend([0u8, 0x80, 7]);
        data.extend([b'y'; 200]);
        assert!(c.push(&data));
        assert_eq!(c.log().len(), 206);
    }
}
