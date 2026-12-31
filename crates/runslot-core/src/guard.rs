//! Which paths may be opened at all: regular files that do not look like secrets.

#![forbid(unsafe_code)]

use crate::{Error, Result, sys};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path},
};

// All lists are in lower case and match any component of a path.
const NAMES: [&str; 21] = [
    ".ssh",
    ".aws",
    ".azure",
    ".gnupg",
    ".git",
    ".kube",
    ".docker",
    "keychains",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".htpasswd",
    ".git-credentials",
    ".pgpass",
    ".vault-token",
    "application_default_credentials.json",
    "auth.json",
    "credentials",
    "credentials.json",
    "credentials.toml",
    "secrets.json",
];
const PREFIXES: [&str; 9] = [
    ".claude.json",
    ".env",
    ".secret",
    ".credential",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "id_dsa",
    "terraform.tfstate",
];
const SUFFIXES: [&str; 18] = [
    ".env",
    ".pem",
    ".p8",
    ".key",
    ".p12",
    ".pfx",
    ".jks",
    ".keystore",
    ".kdbx",
    ".mobileprovision",
    ".gpg",
    ".age",
    ".secret",
    ".secrets",
    ".credentials",
    ".tfstate",
    ".tfvars",
    ".tfvars.json",
];
/// Coding agents keep their sign-in and past sessions here.
const AGENTS: [&str; 3] = [".claude", ".codex", ".gemini"];
/// Except for this folder in them, which holds ordinary checkouts of repositories.
const CHECKOUTS: &str = "worktrees";
/// A file with an ordinary name in a folder that gives it away.
const PAIRS: [(&str, &str); 2] = [("gh", "hosts.yml"), (".config", "gcloud")];
/// Google Cloud keys: `service-account-prod.json`.
const SERVICE_ACCOUNT: (&str, &str) = ("service-account", ".json");
/// Matches `login.keychain` as well as `login.keychain-db`.
const PARTS: [&str; 1] = [".keychain"];

/// True if any component of the path is a well-known place for secrets.
///
/// Case does not matter, because on most Macs `.ENV` opens `.env`. No configuration can shorten
/// this list.
///
/// ```
/// use runslot_core::is_secret_path;
///
/// assert!(is_secret_path("/home/dev/.SSH/config".as_ref()));
/// assert!(!is_secret_path("build/environment.log".as_ref()));
/// ```
#[must_use]
pub fn is_secret_path(path: &Path) -> bool {
    let lower = |component: Component<'_>| component.as_os_str().to_string_lossy().to_lowercase();
    let names: Vec<_> = path.components().map(lower).collect();
    // `worktrees/..` leads right back.
    let climbs = names.iter().any(|name| name == "..");
    let next = names.iter().skip(1).map(Some).chain([None]);
    names.iter().zip(next).any(|(name, next)| {
        let next = next.map_or("", String::as_str);
        let is_checkout = next == CHECKOUTS && !climbs;
        NAMES.contains(&name.as_str())
            || (AGENTS.contains(&name.as_str()) && !is_checkout)
            || PAIRS.contains(&(name, next))
            || PREFIXES.iter().any(|p| name.starts_with(p))
            || SUFFIXES.iter().any(|s| name.ends_with(s))
            || PARTS.iter().any(|p| name.contains(p))
            || (name.starts_with(SERVICE_ACCOUNT.0) && name.ends_with(SERVICE_ACCOUNT.1))
    })
}

/// Opens a regular file and nothing else, without following a link in its last component.
///
/// # Errors
///
/// [`Error::Refused`] for a link, folder, pipe or device, [`Error::NotFound`] if there is nothing,
/// and [`Error::Io`] if opening fails for another reason.
pub fn open_regular(path: &Path) -> Result<File> {
    let shown = path.display();
    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(sys::NO_SURPRISES)
        .open(path);
    let file = opened.map_err(|e| match (e.kind(), e.raw_os_error()) {
        (io::ErrorKind::NotFound, _) => Error::NotFound(format!("{shown} does not exist")),
        (_, Some(libc::ELOOP)) => Error::refused(format!("{shown} is a symbolic link")),
        // A socket, or a device that nobody serves.
        (_, Some(libc::ENXIO | libc::EOPNOTSUPP)) => not_regular(path),
        _ => Error::io(format!("open {shown}"))(e),
    })?;
    let meta = file
        .metadata()
        .map_err(Error::io(format!("examine {shown}")))?;
    if meta.is_file() {
        Ok(file)
    } else {
        Err(not_regular(path))
    }
}

fn not_regular(path: &Path) -> Error {
    Error::refused(format!("{} is not a regular file", path.display()))
}

/// True while `path` still leads to this open file.
pub(crate) fn leads_to(path: &Path, file: &File) -> io::Result<bool> {
    let open = file.metadata()?;
    match fs::symlink_metadata(path) {
        Ok(there) => Ok((there.dev(), there.ino()) == (open.dev(), open.ino())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;

    #[test]
    fn secrets_in_any_case() {
        for path in [
            "/a/.env",
            "/a/.env.local",
            "/a/.ENV",
            "/a/prod.env",
            "/h/.ssh/config",
            "/h/.aws/credentials",
            "/h/.azure/x",
            "/h/.gnupg/x",
            "/h/.Codex/config.toml",
            "/h/.kube/config",
            "/h/.docker/config.json",
            "/h/library/Keychains/notes.log",
            "/h/login.keychain-db",
            "/h/ID_RSA",
            "/h/id_ed25519.pub",
            "/a/x.PEM",
            "/a/x.p8",
            "/a/x.key",
            "/h/.netrc",
            "/h/.npmrc",
            "/h/.git-credentials",
            "/a/Auth.json",
            "/a/credentials",
            "/a/service-account-prod.json",
            "/h/.config/gcloud/logs/today.log",
            "/h/.claude/settings.json",
            "/h/.claude/projects/x.jsonl",
            "/h/.claude.json.backup",
            "/h/.gemini/oauth_creds.json",
            "/h/.config/gh/hosts.yml",
            "/a/prod.auto.tfvars.json",
            "/a/terraform.tfstate.backup",
            "/a/.claude/worktrees/x/.env",
            "/a/.claude/worktrees/../settings.json",
            "/a/.claude/worktrees.json",
            "/a/.claude",
        ] {
            assert!(is_secret_path(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn ordinary_paths() {
        for path in [
            "/a/build.log",
            "/a/environment.log",
            "/a/keys.txt",
            "/a/author.json",
            "/a/.github/run.log",
            "/a/.claude/worktrees/fix-1/build.log",
            "/h/.codex/worktrees/ab12/shop/build.log",
            "/a/claude.log",
            "/etc/ansible/hosts.yml",
            "/h/.cache/sccache",
        ] {
            assert!(!is_secret_path(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn only_regular_files_are_opened() {
        let scratch = Scratch::new();
        let path = |name: &str| scratch.path().join(name);
        fs::write(path("log"), "x").unwrap();
        std::os::unix::fs::symlink("log", path("link")).unwrap();
        let socket = std::os::unix::net::UnixListener::bind(path("socket")).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(path("pipe"))
            .status();
        assert!(made.unwrap().success());
        assert!(open_regular(&path("log")).is_ok());
        assert!(matches!(
            open_regular(&path("none")),
            Err(Error::NotFound(_))
        ));
        for name in ["link", "pipe", "socket", "."] {
            let result = open_regular(&path(name));
            assert!(
                matches!(result, Err(Error::Refused(_))),
                "{name}: {result:?}"
            );
        }
        drop(socket);
    }
}
