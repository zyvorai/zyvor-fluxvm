// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Bounded packet capture for a Kairon capture session. Two methods produce the
//! pcap the API serves: `tcpdump` on the VM's dataplane interface, or, for a
//! QEMU user-mode (NAT) guest that has no host interface, QEMU's `filter-dump`
//! object, whose raw dump is trimmed and filtered here afterwards.

use std::fs;
use std::io::{BufReader, BufWriter, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// Bytes kept per packet and packets per capture: at most ~32 MiB of pcap.
pub const SNAPLEN: u32 = 1600;
pub const MAX_PACKETS: u32 = 20_000;
const MAX_FILTER: usize = 512;
const MAX_TOKEN: usize = 128;
/// Largest pcap a capture keeps: `MAX_PACKETS` full-length records.
pub const MAX_DUMP_BYTES: u64 = 24 + MAX_PACKETS as u64 * (SNAPLEN as u64 + 16);
/// How long the post-capture filter run may take.
const FILTER_DEADLINE: Duration = Duration::from_secs(20);

pub const METHOD_TCPDUMP: &str = "tcpdump";
pub const METHOD_FILTER_DUMP: &str = "qemu-filter-dump";

pub const STATE_RUNNING: &str = "running";
pub const STATE_DONE: &str = "done";
pub const STATE_FAILED: &str = "failed";
pub const STATE_INTERRUPTED: &str = "interrupted";
pub const STATE_EXPIRED: &str = "expired";

/// The token names the pcap file; the filter is handed to tcpdump as one argument.
pub fn validate(token: &str, filter: &str) -> Result<()> {
    if token.is_empty() || token.len() > MAX_TOKEN {
        bail!("capture token must be 1-{MAX_TOKEN} characters");
    }
    if !token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("capture token may only contain letters, digits, '-' and '_'");
    }
    if filter.len() > MAX_FILTER {
        bail!("capture filter must be at most {MAX_FILTER} bytes");
    }
    if filter.bytes().any(|b| b.is_ascii_control()) {
        bail!("capture filter contains control characters");
    }
    Ok(())
}

fn command(iface: &str, file: &Path, filter: &str) -> Command {
    let mut cmd = crate::netns_scope::command("tcpdump");
    cmd.args(["-i", iface, "-n", "-U", "-Z", "root"])
        .args(["-s", &SNAPLEN.to_string(), "-c", &MAX_PACKETS.to_string()])
        .arg("-w")
        .arg(file);
    let filter = filter.trim();
    if !filter.is_empty() {
        cmd.arg("--").arg(filter);
    }
    cmd
}

/// Starts tcpdump in the current netns scope. A bad filter or a missing
/// tcpdump fails here, so the caller can reject the session.
pub fn spawn(iface: &str, file: &Path, filter: &str) -> Result<Child> {
    // Created here so the pcap is never readable by other users; tcpdump
    // truncates an existing file and keeps its mode.
    create_private(file)?;
    let mut child = command(iface, file, filter)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting tcpdump; is it installed?")?;
    thread::sleep(Duration::from_millis(300));
    if let Some(status) = child.try_wait()? {
        let err = read_stderr(&mut child);
        bail!(
            "tcpdump exited with {status}: {}",
            last_line(&err).unwrap_or("no output")
        );
    }
    Ok(child)
}

pub struct Outcome {
    pub state: &'static str,
    pub packets: u64,
    pub error: String,
}

/// Lets the capture run for `seconds` (or until it hits `MAX_PACKETS`), then
/// stops it with SIGINT so tcpdump flushes the pcap.
pub fn wait(mut child: Child, seconds: u32) -> Outcome {
    let deadline = Instant::now() + Duration::from_secs(u64::from(seconds));
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(200)),
            Ok(None) => {
                interrupt(&mut child);
                break;
            }
            Err(e) => return failed(format!("waiting for tcpdump: {e}")),
        }
    }
    let err = read_stderr(&mut child);
    match child.wait() {
        Ok(status) if status.success() => Outcome {
            state: STATE_DONE,
            packets: parse_packets(&err),
            error: String::new(),
        },
        Ok(status) => failed(format!(
            "tcpdump exited with {status}: {}",
            last_line(&err).unwrap_or("no output")
        )),
        Err(e) => failed(format!("waiting for tcpdump: {e}")),
    }
}

fn interrupt(child: &mut Child) {
    // SAFETY: kill(2) on our own child's pid; it has not been reaped yet.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) };
    let grace = Instant::now() + Duration::from_secs(5);
    while Instant::now() < grace {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
}

fn failed(error: String) -> Outcome {
    Outcome {
        state: STATE_FAILED,
        packets: 0,
        error,
    }
}

fn read_stderr(child: &mut Child) -> String {
    let mut out = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut out);
    }
    out
}

fn last_line(s: &str) -> Option<&str> {
    s.lines().map(str::trim).rfind(|l| !l.is_empty())
}

/// `N packets captured` from tcpdump's exit summary.
pub fn parse_packets(stderr: &str) -> u64 {
    stderr
        .lines()
        .find(|l| l.contains("packets captured") || l.contains("packet captured"))
        .and_then(|l| l.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Creates `dir` readable by FluxVM only (packets can carry guest secrets) and
/// tightens it if it already exists.
pub fn private_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("restricting {}", dir.display()))
}

/// A new, empty, owner-only file. Anything already at `path` is removed first,
/// and `O_EXCL` means a symlink planted there is never followed.
pub fn create_private(path: &Path) -> Result<fs::File> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))
}

/// Whether `tcpdump` is on the daemon's `PATH`.
pub fn tcpdump_available() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("tcpdump").is_file()))
}

/// The header of an empty little-endian Ethernet pcap with our snap length.
fn empty_pcap() -> [u8; 24] {
    let mut h = [0u8; 24];
    h[0..4].copy_from_slice(&0xa1b2_c3d4u32.to_le_bytes());
    h[4..6].copy_from_slice(&2u16.to_le_bytes());
    h[6..8].copy_from_slice(&4u16.to_le_bytes());
    h[16..20].copy_from_slice(&SNAPLEN.to_le_bytes());
    h[20..24].copy_from_slice(&1u32.to_le_bytes());
    h
}

/// Byte order and timestamp resolution of a pcap header.
struct PcapFormat {
    little: bool,
    /// Units of a record's sub-second field per second.
    per_sec: i64,
}

impl PcapFormat {
    fn parse(header: &[u8; 24]) -> Option<Self> {
        let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let (little, per_sec) = match magic {
            0xa1b2_c3d4 => (true, 1_000_000),
            0xa1b2_3c4d => (true, 1_000_000_000),
            0xd4c3_b2a1 => (false, 1_000_000),
            0x4d3c_b2a1 => (false, 1_000_000_000),
            _ => return None,
        };
        Some(Self { little, per_sec })
    }

    fn word(&self, record: &[u8; 16], at: usize) -> u32 {
        let b = [record[at], record[at + 1], record[at + 2], record[at + 3]];
        if self.little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    }

    fn bytes(&self, v: u32) -> [u8; 4] {
        if self.little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    }

    fn micros(&self, record: &[u8; 16]) -> i64 {
        i64::from(self.word(record, 0)) * 1_000_000
            + i64::from(self.word(record, 4)) / (self.per_sec / 1_000_000)
    }

    fn shift(&self, record: &mut [u8; 16], micros: i64) {
        let t = self.micros(record).saturating_add(micros).max(0);
        let secs = u32::try_from(t / 1_000_000).unwrap_or(u32::MAX);
        let sub = (t % 1_000_000) * (self.per_sec / 1_000_000);
        record[0..4].copy_from_slice(&self.bytes(secs));
        record[4..8].copy_from_slice(&self.bytes(sub as u32));
    }
}

/// The first record's timestamp in microseconds, once the file has one.
pub fn first_timestamp(path: &Path) -> Option<i64> {
    let mut f = fs::File::open(path).ok()?;
    let mut header = [0u8; 24];
    let mut record = [0u8; 16];
    f.read_exact(&mut header).ok()?;
    f.read_exact(&mut record).ok()?;
    Some(PcapFormat::parse(&header)?.micros(&record))
}

/// Copies the complete records of the pcap `src` into the new private file
/// `dst`, stopping at `max_packets`, at `MAX_DUMP_BYTES`, or at a record cut
/// short by the writer being stopped. Returns the records copied and whether a
/// limit (not the end of the input) ended the copy. An input with no header
/// yet yields an empty pcap. `shift_micros` is added to every timestamp.
pub fn copy_pcap(
    src: &Path,
    dst: &Path,
    max_packets: u64,
    shift_micros: i64,
) -> Result<(u64, bool)> {
    let input = fs::File::open(src).with_context(|| format!("opening {}", src.display()))?;
    let mut input = BufReader::new(input);
    let mut out = BufWriter::new(create_private(dst)?);
    let mut header = [0u8; 24];
    if !read_full(&mut input, &mut header)? {
        out.write_all(&empty_pcap())?;
        out.flush()?;
        return Ok((0, false));
    }
    let Some(format) = PcapFormat::parse(&header) else {
        bail!("{} is not a pcap file", src.display());
    };
    out.write_all(&header)?;
    let mut written = header.len() as u64;
    let (mut count, mut limited) = (0u64, false);
    let mut record = [0u8; 16];
    let mut data = Vec::new();
    while read_full(&mut input, &mut record)? {
        let len = format.word(&record, 8);
        // Larger than any snap length in use: the file is damaged from here on.
        if len > 262_144 {
            break;
        }
        data.resize(len as usize, 0);
        if !read_full(&mut input, &mut data)? {
            break;
        }
        let size = (record.len() + data.len()) as u64;
        if count >= max_packets || written + size > MAX_DUMP_BYTES {
            limited = true;
            break;
        }
        if shift_micros != 0 {
            format.shift(&mut record, shift_micros);
        }
        out.write_all(&record)?;
        out.write_all(&data)?;
        written += size;
        count += 1;
    }
    out.flush()?;
    Ok((count, limited))
}

/// Fills `buf`, or returns `false` when the input ends first.
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> Result<bool> {
    match r.read_exact(buf) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e).context("reading pcap"),
    }
}

/// `tcpdump` reading a pcap on stdin and writing the matching packets to
/// stdout. The filter is one argument after `--`, never part of a shell line.
fn filter_command(filter: &str) -> Command {
    let mut cmd = Command::new("tcpdump");
    cmd.args(["-n", "-Z", "root", "-r", "-", "-w", "-", "--"])
        .arg(filter.trim());
    cmd
}

/// Writes the packets of `src` matching `filter` to the new private file `dst`.
/// Both names should end in `.pcap`: distributions confine `tcpdump` to such
/// files, inherited descriptors included.
pub fn filter_pcap(src: &Path, dst: &Path, filter: &str) -> Result<()> {
    let input = fs::File::open(src).with_context(|| format!("opening {}", src.display()))?;
    let output = create_private(dst)?;
    let mut child = filter_command(filter)
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output))
        .stderr(Stdio::piped())
        .spawn()
        .context("starting tcpdump to apply the filter; is it installed?")?;
    let deadline = Instant::now() + FILTER_DEADLINE;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("applying the capture filter took longer than {FILTER_DEADLINE:?}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        let err = read_stderr(&mut child);
        bail!(
            "tcpdump exited with {status}: {}",
            last_line(&err).unwrap_or("no output")
        );
    }
    Ok(())
}

/// Rejects a filter `tcpdump` cannot compile, before anything is captured, by
/// running it over an empty Ethernet pcap in `scratch`.
pub fn check_filter(scratch: &Path, filter: &str) -> Result<()> {
    private_dir(scratch)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let (src, dst) = (
        scratch.join(format!("check-{id}.in.pcap")),
        scratch.join(format!("check-{id}.out.pcap")),
    );
    let result = create_private(&src)
        .and_then(|mut f| f.write_all(&empty_pcap()).context("writing empty pcap"))
        .and_then(|()| filter_pcap(&src, &dst, filter));
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&dst);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcap_of(lens: &[u32]) -> Vec<u8> {
        let mut v = empty_pcap().to_vec();
        for len in lens {
            v.extend_from_slice(&[0; 8]);
            v.extend_from_slice(&len.to_le_bytes());
            v.extend_from_slice(&len.to_le_bytes());
            v.extend(std::iter::repeat_n(0xab, *len as usize));
        }
        v
    }

    #[test]
    fn copy_pcap_caps_packets_and_drops_a_partial_tail() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("in"), dir.path().join("out"));
        let mut raw = pcap_of(&[60, 60, 60]);
        fs::write(&src, &raw).unwrap();
        assert_eq!(copy_pcap(&src, &dst, 2, 0).unwrap(), (2, true));
        assert_eq!(fs::read(&dst).unwrap(), pcap_of(&[60, 60]));
        raw.truncate(raw.len() - 7);
        fs::write(&src, &raw).unwrap();
        assert_eq!(copy_pcap(&src, &dst, 100, 0).unwrap(), (2, false));
        assert_eq!(fs::read(&dst).unwrap(), pcap_of(&[60, 60]));
        assert_eq!(
            fs::metadata(&dst).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn copy_pcap_rebases_timestamps() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("in"), dir.path().join("out"));
        fs::write(&src, pcap_of(&[60])).unwrap();
        assert_eq!(first_timestamp(&src), Some(0));
        copy_pcap(&src, &dst, 10, 1_700_000_000_250_000).unwrap();
        assert_eq!(first_timestamp(&dst), Some(1_700_000_000_250_000));
        // Never before the epoch.
        copy_pcap(&src, &dst, 10, -5).unwrap();
        assert_eq!(first_timestamp(&dst), Some(0));
        fs::write(&src, empty_pcap()).unwrap();
        assert_eq!(first_timestamp(&src), None);
    }

    #[test]
    fn copy_pcap_caps_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("in"), dir.path().join("out"));
        let lens = vec![200_000u32; (MAX_DUMP_BYTES / 200_000) as usize + 3];
        fs::write(&src, pcap_of(&lens)).unwrap();
        let (_, limited) = copy_pcap(&src, &dst, u64::MAX, 0).unwrap();
        assert!(limited);
        assert!(fs::metadata(&dst).unwrap().len() <= MAX_DUMP_BYTES);
    }

    #[test]
    fn copy_pcap_of_nothing_is_an_empty_pcap_and_junk_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("in"), dir.path().join("out"));
        fs::write(&src, b"").unwrap();
        assert_eq!(copy_pcap(&src, &dst, 10, 0).unwrap(), (0, false));
        assert_eq!(fs::read(&dst).unwrap(), empty_pcap());
        fs::write(&src, [7u8; 40]).unwrap();
        assert!(copy_pcap(&src, &dst, 10, 0).is_err());
    }

    #[test]
    fn create_private_replaces_a_symlink_instead_of_following_it() {
        let dir = tempfile::tempdir().unwrap();
        let (victim, link) = (dir.path().join("victim"), dir.path().join("link"));
        fs::write(&victim, "keep").unwrap();
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        create_private(&link).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
        assert!(!fs::symlink_metadata(&link).unwrap().is_symlink());
    }

    #[test]
    fn post_filter_argument_cannot_become_an_option() {
        let cmd = filter_command(" -w /etc/passwd ");
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let dd = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[dd + 1..], ["-w /etc/passwd".to_string()]);
    }

    #[test]
    fn check_filter_accepts_good_and_rejects_bad_expressions() {
        if !tcpdump_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        check_filter(dir.path(), "udp port 53").unwrap();
        let err = check_filter(dir.path(), "-w /etc/passwd").unwrap_err();
        assert!(err.to_string().contains("tcpdump"), "{err:#}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn validates_token_and_filter() {
        assert!(validate("c0ffee-01_a", "tcp port 443").is_ok());
        assert!(validate("", "").is_err());
        assert!(validate("../etc", "").is_err());
        assert!(validate("a b", "").is_err());
        assert!(validate("ok", "tcp\nport 1").is_err());
        assert!(validate("ok", &"x".repeat(MAX_FILTER + 1)).is_err());
    }

    #[test]
    fn filter_is_one_argument_after_double_dash() {
        let cmd = command("vh1234", Path::new("/tmp/t.pcap"), " -w /etc/passwd ");
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let dd = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[dd + 1..], ["-w /etc/passwd".to_string()]);
        assert_eq!(args.iter().filter(|a| *a == "-w").count(), 1);
    }

    #[test]
    fn no_filter_means_no_expression() {
        let cmd = command("tap0", Path::new("/tmp/t.pcap"), "  ");
        assert!(!cmd.get_args().any(|a| a == "--"));
    }

    #[test]
    fn parses_tcpdump_summary() {
        let err = "tcpdump: listening on vh1, link-type EN10MB\n42 packets captured\n45 packets received by filter\n0 packets dropped by kernel\n";
        assert_eq!(parse_packets(err), 42);
        assert_eq!(parse_packets("1 packet captured\n"), 1);
        assert_eq!(parse_packets(""), 0);
    }
}
