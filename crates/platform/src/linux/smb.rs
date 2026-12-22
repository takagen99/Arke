//! Shared folders (SMB: Windows' and Samba's) on Linux, through gvfs: what the desktop's own file
//! managers (Files, Nemo, Caja, Thunar) use. `gio mount smb://server/share` asks gvfs to sign in,
//! and `gvfsd-fuse` then shows the share as an ordinary folder,
//! `/run/user/<uid>/gvfs/smb-share:server=<server>,share=<share>`, that Arke lists and browses as
//! it does any other.
//!
//! The password goes to `gio` on its standard input, never on its command line (which other users
//! can read). The user and domain go in the URI, so the password is the only thing `gio` asks for.
//! gvfs looks in the keyring first ([`crate::linux::secrets::save_smb_password`] puts it where gvfs
//! looks), so a remembered password needs none.

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long signing in may take before it is given up: a server that doesn't answer.
const CONNECT_WAIT: Duration = Duration::from_secs(90);

/// The domain gvfs uses when none is given, and so the one its saved passwords carry.
pub const DEFAULT_DOMAIN: &str = "WORKGROUP";

/// A shared folder: `\\server\share`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    /// The server's name or address.
    pub server: String,
    /// The share's name on it.
    pub share: String,
}

impl Share {
    /// `\\server\share`, `//server/share` or `smb://server/share`, with or without a folder in
    /// the share after it; `None` without both a server and a share.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_matches('"').trim();
        let text = text
            .strip_prefix("smb:")
            .or_else(|| text.strip_prefix("SMB:"))
            .unwrap_or(text);
        let text = text.replace('/', "\\");
        let mut parts = text
            .strip_prefix(r"\\")?
            .split('\\')
            .filter(|p| !p.is_empty());
        let server = parts.next()?.to_owned();
        let share = parts.next()?.to_owned();
        Some(Self { server, share })
    }

    /// The `smb://` URI gvfs mounts, with `domain;user@` when signing in as someone.
    pub fn uri(&self, login: Option<(&str, &str)>) -> String {
        let account = login.map_or_else(String::new, |(domain, user)| {
            format!("{};{}@", encode(domain), encode(user))
        });
        format!(
            "smb://{account}{}/{}",
            encode_host(&self.server),
            encode(&self.share)
        )
    }

    /// How the sidebar names it: `share (server)`.
    pub fn label(&self) -> String {
        format!("{} ({})", self.share, self.server)
    }
}

/// The folders after the share in `\\server\share\a\b` (or its `/` and `smb://` forms): `a`, `b`.
pub fn rest_of(text: &str) -> Vec<String> {
    let text = text.trim().trim_matches('"').trim();
    let text = text
        .strip_prefix("smb:")
        .or_else(|| text.strip_prefix("SMB:"))
        .unwrap_or(text);
    text.split(['\\', '/'])
        .filter(|p| !p.is_empty())
        .skip(2)
        .map(str::to_owned)
        .collect()
}

/// `DOMAIN\user` (or `DOMAIN/user`) as the domain and the user; a bare name is in
/// [`DEFAULT_DOMAIN`].
pub fn split_account(account: &str) -> (String, String) {
    match account.trim().split_once(['\\', '/']) {
        Some((domain, user)) if !domain.is_empty() && !user.is_empty() => {
            (domain.to_owned(), user.to_owned())
        }
        _ => (DEFAULT_DOMAIN.to_owned(), account.trim().to_owned()),
    }
}

/// Percent-encodes all but URI's unreserved characters.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// A host as a URI has it: an IPv6 address in brackets.
fn encode_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        encode(host)
    }
}

/// Undoes gvfs's `%XX` escapes in a folder name's values.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The share a folder of gvfs's is: `smb-share:server=…,share=…[,user=…,domain=…]`.
fn parse_folder_name(name: &str) -> Option<Share> {
    let spec = name.strip_prefix("smb-share:")?;
    let (mut server, mut share) = (None, None);
    for pair in spec.split(',') {
        match pair.split_once('=') {
            Some(("server", v)) => server = Some(decode(v)),
            Some(("share", v)) => share = Some(decode(v)),
            _ => {}
        }
    }
    Some(Share {
        server: server?,
        share: share?,
    })
}

/// gvfs's folder of the current user, where `gvfsd-fuse` shows what it has mounted.
pub fn gvfs_root() -> PathBuf {
    // SAFETY: `getuid` takes nothing and cannot fail.
    let uid = unsafe { libc::getuid() };
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")))
        .join("gvfs")
}

/// The shared folders gvfs has mounted in `root`, with their folders, by name.
pub fn mounted_shares(root: &Path) -> Vec<(Share, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut shares: Vec<(Share, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let share = parse_folder_name(&e.file_name().to_string_lossy())?;
            Some((share, e.path()))
        })
        .collect();
    shares.sort_by(|a, b| a.1.cmp(&b.1));
    shares
}

/// The folder `share` is mounted at in `root`; server and share names match in any case, as SMB
/// has them.
pub fn mounted_folder(root: &Path, share: &Share) -> Option<PathBuf> {
    mounted_shares(root).into_iter().find_map(|(s, path)| {
        (s.server.eq_ignore_ascii_case(&share.server) && s.share.eq_ignore_ascii_case(&share.share))
            .then_some(path)
    })
}

/// Why a share couldn't be mounted.
#[derive(Debug, PartialEq, Eq)]
pub enum ConnectError {
    /// No `gio` program (GLib's tools are missing).
    NoGio,
    /// The server turned the sign-in down, or wanted one and got none.
    SignInRefused,
    /// The server didn't answer within [`CONNECT_WAIT`].
    TimedOut,
    /// What gvfs said.
    Failed(String),
}

/// Mounts `share`, as `login` (domain, user, password) or as a guest, and waits until it is
/// mounted or has failed. An empty password leaves it to the one in the keyring. Blocks: not on
/// the UI thread.
///
/// # Errors
/// [`ConnectError`].
pub fn connect(share: &Share, login: Option<(&str, &str, &str)>) -> Result<(), ConnectError> {
    let uri = share.uri(login.map(|(domain, user, _)| (domain, user)));
    let mut command = Command::new("gio");
    command.arg("mount");
    if login.is_none() {
        command.arg("--anonymous");
    }
    let mut child = command
        .arg(&uri)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ConnectError::NoGio
            } else {
                ConnectError::Failed(e.to_string())
            }
        })?;
    if let Some(mut stdin) = child.stdin.take()
        && let Some((_, _, password)) = login.filter(|(_, _, p)| !p.is_empty())
    {
        // Answers the one question; when gvfs asks again (a wrong password) it reads the end of
        // the input and gives up instead of waiting.
        let mut line = Vec::with_capacity(password.len() + 1);
        line.extend_from_slice(password.as_bytes());
        line.push(b'\n');
        let _ = stdin.write_all(&line);
        line.fill(0);
    }
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > CONNECT_WAIT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ConnectError::TimedOut);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(ConnectError::Failed(e.to_string())),
        }
    };
    let mut said = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut said);
    }
    if status.success() {
        return Ok(());
    }
    Err(failure(&said, &uri))
}

/// What `gio mount`'s complaint `said` means. It prints nothing when it gave up on a question it
/// had no answer for: a sign-in that was refused, or needed.
fn failure(said: &str, uri: &str) -> ConnectError {
    let line = said
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or_default();
    let lower = line.to_ascii_lowercase();
    if line.is_empty()
        || lower.contains("cancel")
        || lower.contains("abort")
        || lower.contains("logon failure")
        || lower.contains("permission denied")
        || lower.contains("access denied")
    {
        return ConnectError::SignInRefused;
    }
    // `gio: smb://…/: Failed to mount Windows share: …`: the URI (as gio writes it back, with a
    // slash) says nothing new.
    let line = line.strip_prefix("gio: ").unwrap_or(line);
    let line = match line.split_once(": ") {
        Some((head, rest)) if head.trim_end_matches('/') == uri.trim_end_matches('/') => rest,
        _ => line,
    };
    ConnectError::Failed(line.to_owned())
}

/// Whether mounting failed only because the share was mounted already.
pub fn already_mounted(error: &ConnectError) -> bool {
    matches!(error, ConnectError::Failed(text) if text.to_ascii_lowercase().contains("already mounted"))
}

/// Unmounts the shared folder gvfs shows at `folder`. Blocks: not on the UI thread.
///
/// # Errors
/// What `gio` said, when it couldn't.
pub fn disconnect(folder: &Path) -> Result<(), String> {
    let output = Command::new("gio")
        .args(["mount", "--unmount"])
        .arg(folder)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(said
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("gio mount --unmount failed")
        .to_owned())
}

/// Whether `path` is a shared folder gvfs mounted (the folder itself) in `root`.
pub fn is_share_folder(root: &Path, path: &Path) -> bool {
    path.parent() == Some(root)
        && path
            .file_name()
            .is_some_and(|n| parse_folder_name(&n.to_string_lossy()).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(server: &str, name: &str) -> Share {
        Share {
            server: server.into(),
            share: name.into(),
        }
    }

    #[test]
    fn shares_are_read_in_windows_and_uri_forms() {
        let s = share("130.12.16.153", "usb_transfers");
        assert_eq!(
            Share::parse(r"\\130.12.16.153\usb_transfers"),
            Some(s.clone())
        );
        assert_eq!(
            Share::parse(r"\\130.12.16.153\usb_transfers\sub\dir"),
            Some(s.clone())
        );
        assert_eq!(
            Share::parse("//130.12.16.153/usb_transfers"),
            Some(s.clone())
        );
        assert_eq!(
            Share::parse("smb://130.12.16.153/usb_transfers/"),
            Some(s.clone())
        );
        assert_eq!(
            Share::parse(" \"\\\\130.12.16.153\\usb_transfers\" "),
            Some(s)
        );
        assert_eq!(Share::parse(r"\\server"), None);
        assert_eq!(Share::parse("server/share"), None);
        assert_eq!(Share::parse(""), None);
    }

    #[test]
    fn the_uri_carries_the_account_but_never_a_password() {
        let s = share("nas", "my files");
        assert_eq!(s.uri(None), "smb://nas/my%20files");
        assert_eq!(
            s.uri(Some(("CORP", "j.doe@x"))),
            "smb://CORP;j.doe%40x@nas/my%20files"
        );
        assert_eq!(share("fe80::1", "s").uri(None), "smb://[fe80::1]/s");
    }

    #[test]
    fn the_folders_after_the_share_are_kept() {
        assert_eq!(rest_of(r"\\nas\files\a\b"), ["a", "b"]);
        assert_eq!(rest_of("smb://nas/files/a/"), ["a"]);
        assert!(rest_of(r"\\nas\files").is_empty());
    }

    #[test]
    fn an_account_may_name_its_domain() {
        assert_eq!(split_account(r"CORP\me"), ("CORP".into(), "me".into()));
        assert_eq!(split_account("CORP/me"), ("CORP".into(), "me".into()));
        assert_eq!(split_account(" me "), (DEFAULT_DOMAIN.into(), "me".into()));
        assert_eq!(
            split_account(r"\me"),
            (DEFAULT_DOMAIN.into(), r"\me".into())
        );
    }

    #[test]
    fn gvfs_folders_name_their_share() {
        assert_eq!(
            parse_folder_name("smb-share:server=130.12.16.153,share=usb_transfers"),
            Some(share("130.12.16.153", "usb_transfers"))
        );
        assert_eq!(
            parse_folder_name("smb-share:domain=CORP,server=nas,share=my%20files,user=me"),
            Some(share("nas", "my files"))
        );
        assert_eq!(parse_folder_name("mtp:host=Phone"), None);
        assert_eq!(parse_folder_name("smb-share:server=nas"), None);
    }

    #[test]
    fn mounted_shares_are_found_in_any_case() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("smb-share:server=nas,share=files");
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(dir.path().join("mtp:host=Phone")).unwrap();
        assert_eq!(mounted_shares(dir.path()).len(), 1);
        assert_eq!(
            mounted_folder(dir.path(), &share("NAS", "Files")),
            Some(folder.clone())
        );
        assert_eq!(mounted_folder(dir.path(), &share("nas", "other")), None);
        assert!(is_share_folder(dir.path(), &folder));
        assert!(!is_share_folder(dir.path(), &folder.join("sub")));
        assert!(!is_share_folder(
            dir.path(),
            &dir.path().join("mtp:host=Phone")
        ));
    }

    #[test]
    fn gio_s_complaints_are_read() {
        let uri = "smb://nas/files";
        assert_eq!(failure("", uri), ConnectError::SignInRefused);
        assert_eq!(
            failure("gio: smb://nas/files: Password dialog cancelled\n", uri),
            ConnectError::SignInRefused
        );
        assert_eq!(
            failure(
                "gio: smb://nas/files: Failed to mount Windows share: No route to host\n",
                uri
            ),
            ConnectError::Failed("Failed to mount Windows share: No route to host".into())
        );
        assert_eq!(
            failure(
                "gio: smb://nas/files/: Failed to mount Windows share: Host is down\n",
                uri
            ),
            ConnectError::Failed("Failed to mount Windows share: Host is down".into())
        );
        assert!(already_mounted(&failure(
            "gio: smb://nas/files: Location is already mounted\n",
            uri
        )));
    }
}
