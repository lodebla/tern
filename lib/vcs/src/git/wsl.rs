//! Git for checkouts inside WSL, run by the distribution's own git.
//!
//! On Windows a WSL distribution's files are a network share
//! (`\\wsl.localhost\<distro>\home\me\repo`, or the older `\\wsl$\<distro>`).
//! Git for Windows refuses such a checkout ("dubious ownership": the files
//! belong to a Linux user), and even when told to trust it, every `git
//! status` walks the tree over the share, an order of magnitude slower than
//! the distribution's git reading its own disk. A command whose directory is
//! there runs inside the distribution instead ([`WslPath::command`]):
//! `wsl.exe -d <distro> --exec git -C <dir> <args>`, its paths spelled as
//! Linux names them, and the paths git prints back spelled as Windows does
//! ([`host_path`]).

use std::{
	path::{Path, PathBuf},
	process::Command,
};

/// The file servers WSL shares its distributions from.
const SERVERS: [&str; 2] = ["wsl.localhost", "wsl$"];

/// Where Windows mounts its drives in a distribution (WSL's default
/// `automount.root`).
const MOUNT_ROOT: &str = "/mnt/";

/// A path in a WSL distribution, as Windows names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WslPath {
	/// The share's server as written (`wsl.localhost` or `wsl$`).
	server: String,
	/// The distribution (`Ubuntu`).
	distro: String,
	/// The path inside it, absolute (`/home/me/repo`).
	linux:  String,
}

impl WslPath {
	/// The share's root, `\\<server>\<distro>`.
	fn share(&self) -> String {
		format!(r"\\{}\{}", self.server, self.distro)
	}

	/// Select the distribution before looking for a host git. Let git check
	/// the directory with `-C`, so a missing checkout cannot fall back to cwd.
	pub fn command(&self) -> Command {
		let wsl = std::env::var_os("SystemRoot").map_or_else(
			|| PathBuf::from("wsl.exe"),
			|root| PathBuf::from(root).join("System32").join("wsl.exe"),
		);
		let mut command = Command::new(wsl);
		command.args(["-d", &self.distro, "--exec", "git", "-C", &self.linux]);
		command
	}

	/// Keep tag and stash messages literal even if they look like paths.
	pub fn args(&self, command: &mut Command, args: &[&str]) {
		let mut args = args.iter().copied();
		while let Some(arg) = args.next() {
			if matches!(arg, "-m" | "--message") {
				command.arg(arg);
				if let Some(message) = args.next() {
					command.arg(message);
				}
			} else if let Some((option @ ("--git-dir" | "--work-tree"), path)) = arg.split_once('=')
				&& let Some(linux) = to_linux(path, &self.distro)
			{
				command.arg(format!("{option}={linux}"));
			} else if let Some(linux) = to_linux(arg, &self.distro) {
				command.arg(linux);
			} else {
				command.arg(arg);
			}
		}
	}
}

/// `path` as a path in a WSL distribution, when it names one:
/// `\\wsl.localhost\<distro>\…`, `\\wsl$\<distro>\…` (either slash, and with
/// the `\\?\UNC\` prefix).
pub fn locate(path: &Path) -> Option<WslPath> {
	if !cfg!(windows) {
		return None;
	}
	locate_str(path.to_str()?)
}

/// [`locate`] on a path's text.
fn locate_str(path: &str) -> Option<WslPath> {
	let rest = strip_prefix_ci(path, r"\\?\UNC\")
		.or_else(|| strip_prefix_ci(path, "//?/UNC/"))
		.or_else(|| path.strip_prefix(r"\\"))
		.or_else(|| path.strip_prefix("//"))?;
	let mut parts = rest.split(['\\', '/']);
	let server = parts.next()?;
	if !SERVERS.iter().any(|s| s.eq_ignore_ascii_case(server)) {
		return None;
	}
	let distro = parts.next().filter(|d| !d.is_empty())?;
	let mut linux = String::new();
	for part in parts.filter(|p| !p.is_empty()) {
		linux.push('/');
		linux.push_str(part);
	}
	if linux.is_empty() {
		linux.push('/');
	}
	Some(WslPath { server: server.to_owned(), distro: distro.to_owned(), linux })
}

/// `text` without `prefix`, matched ignoring ASCII case.
fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
	let head = text.get(..prefix.len())?;
	head
		.eq_ignore_ascii_case(prefix)
		.then(|| &text[prefix.len()..])
}

/// A path git in `dir`'s distribution printed, as this process names it.
///
/// A Linux path (`printed`, one trimmed line) is put back on the share
/// `dir` is on (a drive mounted under `/mnt/<letter>` back on that drive).
/// Anything else, and every path when `dir` is not in WSL, is taken as
/// printed.
pub fn host_path(dir: &Path, printed: &str) -> PathBuf {
	match locate(dir) {
		Some(at) if printed.starts_with('/') => PathBuf::from(to_host(&at, printed)),
		_ => PathBuf::from(printed),
	}
}

/// The Linux path `linux` in `at`'s distribution as Windows names it.
fn to_host(at: &WslPath, linux: &str) -> String {
	if let Some(drive) = mounted_drive(linux) {
		return drive;
	}
	let mut out = at.share();
	for part in linux.split('/').filter(|p| !p.is_empty()) {
		out.push('\\');
		out.push_str(part);
	}
	out
}

/// `/mnt/c/Users/me` as `C:\Users\me`; `None` for paths not under a mounted
/// drive.
fn mounted_drive(linux: &str) -> Option<String> {
	let rest = linux.strip_prefix(MOUNT_ROOT)?;
	let (letter, tail) = rest.split_once('/').unwrap_or((rest, ""));
	let mut chars = letter.chars();
	let (Some(letter), None) = (chars.next(), chars.next()) else {
		return None;
	};
	if !letter.is_ascii_alphabetic() {
		return None;
	}
	let mut out = format!("{}:\\", letter.to_ascii_uppercase());
	out.push_str(&tail.replace('/', "\\"));
	Some(out)
}

/// The Windows path `path` as git in `distro` names it: a path on its share
/// as the Linux path, a path on a drive (`C:\x`) under `/mnt/c`. `None` for
/// what is neither (a path in another distribution, a relative path, text).
fn to_linux(path: &str, distro: &str) -> Option<String> {
	if let Some(at) = locate_str(path) {
		return at.distro.eq_ignore_ascii_case(distro).then_some(at.linux);
	}
	let bytes = path.as_bytes();
	let drive = bytes.len() >= 3
		&& bytes[0].is_ascii_alphabetic()
		&& bytes[1] == b':'
		&& matches!(bytes[2], b'\\' | b'/');
	if !drive {
		return None;
	}
	let mut out = format!("{MOUNT_ROOT}{}", char::from(bytes[0].to_ascii_lowercase()));
	for part in path[3..].split(['\\', '/']).filter(|p| !p.is_empty()) {
		out.push('/');
		out.push_str(part);
	}
	Some(out)
}

/// Share explicit settings, including those added just before spawning.
///
/// WSL exports empty values for absent names. Listing an unset
/// `GIT_INDEX_FILE` would hide the checkout's index.
pub fn share_env(command: &mut Command) {
	if cfg!(windows) && Path::new(command.get_program()).ends_with("wsl.exe") {
		let inherited = std::env::var("WSLENV").unwrap_or_default();
		command.env("WSLENV", wslenv(command, &inherited));
	}
}

fn wslenv(command: &Command, inherited: &str) -> String {
	let mut list = String::new();
	for entry in inherited.split(':').filter(|e| !e.is_empty()) {
		let name = entry.split_once('/').map_or(entry, |(name, _)| name);
		let upper = name.to_ascii_uppercase();
		if !upper.starts_with("GIT_")
			&& !upper.starts_with("LC_")
			&& !matches!(upper.as_str(), "SSH_ASKPASS" | "PATH")
		{
			list.push_str(entry);
			list.push(':');
		}
	}
	for (key, value) in command.get_envs() {
		let (Some(name), Some(_)) = (key.to_str(), value) else {
			continue;
		};
		if name.starts_with("GIT_") || name.starts_with("LC_") || name == "SSH_ASKPASS" {
			list.push_str(name);
			if matches!(name, "GIT_INDEX_FILE" | "GIT_CONFIG_GLOBAL") {
				list.push_str("/p");
			}
			list.push(':');
		}
	}
	list.pop();
	list
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn finds_the_distribution_in_every_spelling_of_its_share() {
		let want = WslPath {
			server: "wsl.localhost".into(),
			distro: "Ubuntu".into(),
			linux:  "/home/me/repo".into(),
		};
		assert_eq!(locate_str(r"\\wsl.localhost\Ubuntu\home\me\repo"), Some(want.clone()));
		assert_eq!(locate_str("//wsl.localhost/Ubuntu/home/me/repo/"), Some(want.clone()));
		assert_eq!(locate_str(r"\\?\UNC\wsl.localhost\Ubuntu\home\me\repo"), Some(want));
		let old = locate_str(r"\\WSL$\Debian").unwrap();
		assert_eq!((old.distro.as_str(), old.linux.as_str()), ("Debian", "/"));
		assert_eq!(locate_str(r"\\server\share\x"), None);
		assert_eq!(locate_str(r"C:\Users\me"), None);
		assert_eq!(locate_str("/home/me"), None);
		assert_eq!(locate_str(r"\\wsl.localhost\"), None);
	}

	#[test]
	fn printed_paths_go_back_on_the_share_or_drive() {
		let at = locate_str(r"\\wsl.localhost\Ubuntu\home\me\repo\sub").unwrap();
		assert_eq!(to_host(&at, "/home/me/repo"), r"\\wsl.localhost\Ubuntu\home\me\repo");
		assert_eq!(to_host(&at, "/mnt/c/Users/me/x"), r"C:\Users\me\x");
		assert_eq!(to_host(&at, "/mnt/wsl/x"), r"\\wsl.localhost\Ubuntu\mnt\wsl\x");
		assert_eq!(host_path(Path::new("/home/me"), "/home/me"), PathBuf::from("/home/me"));
	}

	#[test]
	fn arguments_name_paths_as_the_distribution_does() {
		let at = locate_str(r"\\wsl.localhost\Ubuntu\home\my repo").unwrap();
		let mut command = at.command();
		at.args(&mut command, &[r"--git-dir=\\wsl$\ubuntu\home\me\.git", "status"]);
		assert_eq!(Path::new(command.get_program()).file_name().unwrap(), "wsl.exe");
		assert!(command.get_args().eq([
			"-d",
			"Ubuntu",
			"--exec",
			"git",
			"-C",
			"/home/my repo",
			"--git-dir=/home/me/.git",
			"status"
		]));
		assert_eq!(to_linux(r"\\wsl.localhost\Debian\home\me", "Ubuntu"), None);
		assert_eq!(
			to_linux(r"C:\Users\Me\a.patch", "Ubuntu").as_deref(),
			Some("/mnt/c/Users/Me/a.patch")
		);
	}

	#[test]
	fn path_shaped_messages_are_not_rewritten() {
		let at = locate_str(r"\\wsl$\Ubuntu\r").unwrap();
		for args in
			[["stash", "push", "-m", r"\\wsl$\Ubuntu\home\me"], ["tag", "-a", "-m", r"C:\Windows"]]
		{
			let mut command = at.command();
			at.args(&mut command, &args);
			assert!(command.get_args().skip(6).eq(args));
		}
	}

	#[test]
	fn only_explicit_git_settings_reach_the_distribution() {
		let at = locate_str(r"\\wsl$\Ubuntu\r").unwrap();
		let mut command = at.command();
		let inherited = "WT_SESSION:GIT_INDEX_FILE/w:PATH/l:GIT_SSH_COMMAND:GIT_DIR";
		command.env_remove("GIT_INDEX_FILE").env_remove("GIT_DIR");
		assert_eq!(wslenv(&command, inherited), "WT_SESSION");
		command
			.env("GIT_EDITOR", "true")
			.env("GIT_LITERAL_PATHSPECS", "1")
			.env("GIT_INDEX_FILE", r"C:\Temp\index");
		let list = wslenv(&command, inherited);
		let entries: Vec<_> = list.split(':').collect();
		assert!(entries.contains(&"WT_SESSION"));
		assert!(entries.contains(&"GIT_INDEX_FILE/p"));
		assert!(entries.contains(&"GIT_EDITOR"));
		assert!(entries.contains(&"GIT_LITERAL_PATHSPECS"));
		assert!(!entries.contains(&"GIT_INDEX_FILE/w"));
		assert!(!entries.contains(&"GIT_SSH_COMMAND"));
		assert!(!entries.contains(&"PATH/l"));
	}

	#[cfg(not(windows))]
	#[test]
	fn off_windows_wsl_names_are_not_redirected() {
		let dir = Path::new(r"\\wsl.localhost\Ubuntu\r");
		assert_eq!(locate(dir), None);
		assert_eq!(host_path(dir, "/home/me"), PathBuf::from("/home/me"));
	}
}
