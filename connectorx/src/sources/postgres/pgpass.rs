//! Password lookup in the libpq password file (`.pgpass`), for URLs that carry no password.
//!
//! Follows libpq (<https://www.postgresql.org/docs/current/libpq-pgpass.html>): the file is
//! `PGPASSFILE`, else `~/.pgpass` (`%APPDATA%\postgresql\pgpass.conf` on Windows). Each line is
//! `hostname:port:database:username:password`; `*` in the first four fields matches anything,
//! `\` escapes `:` and `\`, lines starting with `#` are comments, and the first matching line
//! wins. On Unix the file is ignored when group or others can access it.

use log::{debug, warn};
use postgres::config::Host;
use postgres::Config;
use std::path::{Path, PathBuf};

const DEFAULT_PORT: u16 = 5432;

/// Sets the password from the password file when `config` has none and a line matches.
pub(crate) fn apply(config: &mut Config) {
    if config.get_password().is_some() {
        return;
    }
    let Some(path) = password_file() else {
        return;
    };
    if let Some(password) = password_from_file(&path, config) {
        debug!(
            "using the password for this connection from {}",
            path.display()
        );
        config.password(password);
    }
}

/// The password file libpq would read: `PGPASSFILE`, else the per-user default.
fn password_file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PGPASSFILE") {
        return Some(PathBuf::from(path));
    }
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(|dir| Path::new(&dir).join("postgresql/pgpass.conf"))
    } else {
        std::env::var_os("HOME").map(|dir| Path::new(&dir).join(".pgpass"))
    }
}

/// Looks up the password for `config`'s first host, port, database and user in the file at `path`.
fn password_from_file(path: &Path, config: &Config) -> Option<String> {
    let user = config.get_user()?;
    let host = match config.get_hosts().first() {
        Some(Host::Tcp(host)) => host.clone(),
        // libpq matches a Unix-socket connection against `localhost`.
        #[cfg(unix)]
        Some(Host::Unix(_)) => "localhost".to_string(),
        None => "localhost".to_string(),
    };
    let port = config.get_ports().first().copied().unwrap_or(DEFAULT_PORT);
    let dbname = config.get_dbname().unwrap_or(user);

    if !permissions_ok(path) {
        warn!(
            "password file {} has group or world access; ignoring it (chmod 0600 to use it)",
            path.display()
        );
        return None;
    }
    let contents = std::fs::read_to_string(path).ok()?;
    lookup(&contents, &host, port, dbname, user)
}

#[cfg(unix)]
fn permissions_ok(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_file() && meta.permissions().mode() & 0o077 == 0,
        Err(_) => false,
    }
}

#[cfg(not(unix))]
fn permissions_ok(path: &Path) -> bool {
    path.is_file()
}

/// The password of the first line in `contents` that matches the connection parameters.
fn lookup(contents: &str, host: &str, port: u16, dbname: &str, user: &str) -> Option<String> {
    let port = port.to_string();
    let wanted = [host, port.as_str(), dbname, user];
    contents
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(split_fields)
        .find(|fields| {
            fields[..4]
                .iter()
                .zip(wanted)
                .all(|(field, value)| field == "*" || field == value)
        })
        .map(|mut fields| fields.swap_remove(4))
}

/// Splits a line into its five fields, undoing `\` escapes. Lines with fewer fields are skipped;
/// any further `:` belongs to the password, as in libpq.
fn split_fields(line: &str) -> Option<Vec<String>> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    fields.last_mut()?.push(next);
                }
            }
            ':' if fields.len() < 5 => fields.push(String::new()),
            _ => fields.last_mut()?.push(c),
        }
    }
    (fields.len() == 5).then_some(fields)
}

#[cfg(test)]
mod tests {
    use super::{lookup, password_from_file, split_fields};
    use postgres::Config;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn splits_fields_with_escapes() {
        assert_eq!(
            split_fields(r"db\:host:5432:my\\db:alice:pa\:ss:word").unwrap(),
            ["db:host", "5432", r"my\db", "alice", "pa:ss:word"]
        );
        assert!(split_fields("host:5432:db:user").is_none());
        assert!(split_fields("").is_none());
    }

    #[test]
    fn first_matching_line_wins_and_wildcards_match() {
        let contents = "\
# comment:with:five:fields:x
other:5432:db:alice:wrong-host
localhost:5433:db:alice:wrong-port
localhost:5432:db:alice:exact
*:*:*:alice:fallback
";
        assert_eq!(
            lookup(contents, "localhost", 5432, "db", "alice").as_deref(),
            Some("exact")
        );
        assert_eq!(
            lookup(contents, "db.example.com", 6432, "sales", "alice").as_deref(),
            Some("fallback")
        );
        assert_eq!(lookup(contents, "localhost", 5432, "db", "bob"), None);
    }

    /// A password file in the temp directory, removed on drop.
    struct TempPgpass(std::path::PathBuf);

    impl TempPgpass {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempPgpass {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn write_pgpass(contents: &str, mode: u32) -> TempPgpass {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "connectorx-pgpass-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(contents.as_bytes()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = mode;
        TempPgpass(path)
    }

    #[test]
    fn reads_the_password_for_the_configs_parameters() {
        let file = write_pgpass("db.example.com:6432:sales:alice:s3cret\n", 0o600);
        let config: Config = "postgresql://alice@db.example.com:6432/sales"
            .parse()
            .unwrap();
        assert_eq!(
            password_from_file(file.path(), &config).as_deref(),
            Some("s3cret")
        );
        // The database defaults to the user name, the port to 5432.
        let file = write_pgpass("localhost:5432:alice:alice:default-db\n", 0o600);
        let config: Config = "postgresql://alice@localhost".parse().unwrap();
        assert_eq!(
            password_from_file(file.path(), &config).as_deref(),
            Some("default-db")
        );
    }

    #[cfg(unix)]
    #[test]
    fn ignores_a_file_others_can_read() {
        let file = write_pgpass("*:*:*:*:s3cret\n", 0o644);
        let config: Config = "postgresql://alice@localhost/db".parse().unwrap();
        assert_eq!(password_from_file(file.path(), &config), None);
    }

    #[test]
    fn needs_a_user_and_an_existing_file() {
        let file = write_pgpass("*:*:*:*:s3cret\n", 0o600);
        let config: Config = "postgresql://localhost/db".parse().unwrap();
        assert_eq!(password_from_file(file.path(), &config), None);
        let config: Config = "postgresql://alice@localhost/db".parse().unwrap();
        assert_eq!(
            password_from_file(std::path::Path::new("/no/such/pgpass"), &config),
            None
        );
    }
}
