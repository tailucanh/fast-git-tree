//! Things done outside the app: file manager, terminal, web browser.

use std::path::Path;
use std::process::Command;

fn spawn(cmd: &mut Command) -> Result<(), String> {
    cmd.spawn().map(|_| ()).map_err(|e| {
        let program = cmd.get_program().to_string_lossy().into_owned();
        format!("{program}: {e}")
    })
}

/// Opens a folder in the file manager, or a file with its default program.
pub fn open_path(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";
    spawn(Command::new(program).arg(native(path)))
}

/// Shows a file selected in the file manager.
pub fn reveal(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer parses its own command line: the quotes go around the path only. A file
        // name cannot contain a quote on Windows.
        let arg = format!("/select,\"{}\"", native(path).display());
        spawn(Command::new("explorer").raw_arg(arg))
    }
    #[cfg(not(windows))]
    open_path(path.parent().unwrap_or(path))
}

fn native(path: &Path) -> std::path::PathBuf {
    if cfg!(windows) {
        path.to_string_lossy().replace('/', "\\").into()
    } else {
        path.to_path_buf()
    }
}

/// Starts a custom action's program in `dir`; a console program gets a console of its own.
pub fn run_in_window(program: &str, args: &[String], dir: &Path) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        cmd.creation_flags(CREATE_NEW_CONSOLE);
    }
    spawn(&mut cmd)
}

/// Git Bash when Git for Windows has it, else the system's console.
pub fn open_terminal(dir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let git = git_core::repo::find_git_executable();
        let bash = git
            .ancestors()
            .skip(1)
            .take(3)
            .map(|d| d.join("git-bash.exe"))
            .find(|p| p.is_file());
        if let Some(bash) = bash {
            return spawn(Command::new(bash).current_dir(dir));
        }
        spawn(
            Command::new("cmd")
                .args(["/C", "start", "cmd"])
                .current_dir(dir),
        )
    }
    #[cfg(target_os = "macos")]
    return spawn(Command::new("open").args(["-a", "Terminal"]).arg(dir));
    #[cfg(all(unix, not(target_os = "macos")))]
    spawn(Command::new("x-terminal-emulator").current_dir(dir))
}

/// Opens an `http(s)` address in the browser; anything else is refused.
pub fn open_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("not a web address: {url}"));
    }
    #[cfg(windows)]
    return spawn(Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]));
    #[cfg(target_os = "macos")]
    return spawn(Command::new("open").arg(url));
    #[cfg(all(unix, not(target_os = "macos")))]
    spawn(Command::new("xdg-open").arg(url))
}

/// Web page of a remote: `git@host:me/repo.git` → `https://host/me/repo`. User names and
/// tokens in the URL are dropped. `None` for local paths.
pub fn web_url(remote: &str) -> Option<String> {
    let remote = remote.trim();
    let (host, path) = if let Some((scheme, rest)) = remote.split_once("://") {
        if !matches!(scheme, "http" | "https" | "ssh" | "git" | "git+ssh") {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        // An ssh port says nothing about the web server's.
        let host = if scheme.starts_with("http") {
            host
        } else {
            host.split(':').next()?
        };
        (host, path)
    } else {
        // scp form; a one-letter "host" is a Windows drive.
        let (authority, path) = remote.split_once(':')?;
        let host = authority.rsplit('@').next()?;
        if host.len() < 2 || host.contains(['/', '\\']) {
            return None;
        }
        (host, path)
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    (!host.is_empty() && !path.is_empty()).then(|| format!("https://{host}/{path}"))
}

/// Page for a new pull request from `branch`, on the hosts whose addresses are known.
pub fn pull_request_url(remote: &str, branch: &str) -> Option<String> {
    let page = web_url(remote)?;
    let host = page.strip_prefix("https://")?.split('/').next()?;
    let mut name = String::new();
    for b in branch.bytes() {
        if b.is_ascii_alphanumeric() || b"-_./".contains(&b) {
            name.push(char::from(b));
        } else {
            name.push_str(&format!("%{b:02X}"));
        }
    }
    let path = if host == "github.com" {
        format!("compare/{name}?expand=1")
    } else if host == "bitbucket.org" {
        format!("pull-requests/new?source={name}")
    } else if host.contains("gitlab") {
        format!("-/merge_requests/new?merge_request%5Bsource_branch%5D={name}")
    } else {
        return None;
    };
    Some(format!("{page}/{path}"))
}

/// `url` without a password or token, for showing on screen.
pub fn display_url(url: &str) -> String {
    if let Some((scheme, rest)) = url.split_once("://")
        && let Some((authority, path)) = rest.split_once('/')
        && let Some((user, host)) = authority.rsplit_once('@')
        && scheme.starts_with("http")
    {
        let user = if user.contains(':') { "•••@" } else { "" };
        return format!("{scheme}://{user}{host}/{path}");
    }
    url.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_map_to_web_pages_without_credentials() {
        let web = |u| web_url(u).unwrap_or_default();
        assert_eq!(
            web("git@github.com:me/repo.git"),
            "https://github.com/me/repo"
        );
        assert_eq!(
            web("https://me:tok@host.com/a/b.git"),
            "https://host.com/a/b"
        );
        assert_eq!(
            web("https://host.com:8443/a/b"),
            "https://host.com:8443/a/b"
        );
        assert_eq!(
            web("ssh://git@host.com:2222/a/b.git"),
            "https://host.com/a/b"
        );
        for local in [r"D:\repos\x", "D:/repos/x", "/srv/x.git", "file:///x/y", ""] {
            assert_eq!(web_url(local), None, "{local}");
        }
    }

    #[test]
    fn pull_requests_open_on_known_hosts() {
        let url = |r, b| pull_request_url(r, b).unwrap_or_default();
        assert_eq!(
            url("git@github.com:me/repo.git", "fix/a#1"),
            "https://github.com/me/repo/compare/fix/a%231?expand=1"
        );
        assert_eq!(
            url("https://gitlab.example.com/g/r.git", "x"),
            "https://gitlab.example.com/g/r/-/merge_requests/new?merge_request%5Bsource_branch%5D=x"
        );
        assert_eq!(url("https://git.example.com/a/b", "x"), "");
        assert_eq!(url("D:/repos/x", "x"), "");
    }

    #[test]
    fn tokens_are_not_shown() {
        let shown = display_url("https://me:secret@host.com/a/b.git");
        assert!(!shown.contains("secret"), "{shown}");
        assert_eq!(display_url("https://tok@host.com/a"), "https://host.com/a");
        assert_eq!(display_url("git@host.com:a/b"), "git@host.com:a/b");
    }

    #[test]
    fn only_web_addresses_open() {
        assert!(open_url("file:///C:/Windows").is_err());
        assert!(open_url("calc.exe").is_err());
    }
}
