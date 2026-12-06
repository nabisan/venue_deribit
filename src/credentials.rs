use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::auth::Secret;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Account {
    Testnet,
    Mainnet,
}

impl Account {
    pub fn name(self) -> &'static str {
        match self {
            Account::Testnet => "testnet",
            Account::Mainnet => "mainnet",
        }
    }

    pub fn url(self) -> &'static str {
        match self {
            Account::Testnet => "wss://test.deribit.com/ws/api/v2",
            Account::Mainnet => "wss://www.deribit.com/ws/api/v2",
        }
    }

    // $XDG_CONFIG_HOME/venue/deribit/<name>, else ~/.config/venue/deribit/<name>.
    pub fn path(self) -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|h| h.join(".config")))?;
        Some(base.join("venue").join("deribit").join(self.name()))
    }
}

#[derive(Clone, Debug)]
pub struct Credentials {
    pub client_id: String,
    pub secret: Secret,
}

impl Credentials {
    pub fn load(path: &Path) -> Result<Credentials, String> {
        let shown = path.display();
        let m = fs::symlink_metadata(path).map_err(|e| format!("{shown}: {e}"))?;
        if !m.file_type().is_file() {
            return Err(format!("{shown}: not a regular file"));
        }
        if m.permissions().mode() & 0o077 != 0 {
            return Err(format!("{shown}: readable by others, chmod 600"));
        }
        let dir = path.parent().unwrap_or(Path::new("."));
        let d = fs::metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if d.permissions().mode() & 0o022 != 0 {
            return Err(format!("{}: writable by others, chmod 700", dir.display()));
        }
        if let Some(home) = std::env::home_dir()
            && let Ok(h) = fs::metadata(home)
            && (h.uid() != m.uid() || h.uid() != d.uid())
        {
            return Err(format!("{shown}: not owned by the home directory's owner"));
        }
        let text = fs::read_to_string(path).map_err(|e| format!("{shown}: {e}"))?;
        Credentials::parse(&text).map_err(|e| format!("{shown}: {e}"))
    }

    // Lines "client_id <id>" and "client_secret <secret>"; '#' starts a comment line.
    pub fn parse(text: &str) -> Result<Credentials, String> {
        let (mut id, mut secret) = (None, None);
        for (n, line) in text.lines().enumerate().map(|(n, l)| (n + 1, l.trim())) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line
                .split_once(char::is_whitespace)
                .map(|(k, v)| (k, v.trim()))
                .ok_or_else(|| format!("line {n}: expected \"<key> <value>\""))?;
            let slot = match key {
                "client_id" => &mut id,
                "client_secret" => &mut secret,
                _ => return Err(format!("line {n}: unknown key {key}")),
            };
            if slot.replace(value.to_owned()).is_some() {
                return Err(format!("line {n}: {key} given twice"));
            }
        }
        match (id, secret) {
            (Some(client_id), Some(s)) => Ok(Credentials {
                client_id,
                secret: Secret::new(s),
            }),
            (None, _) => Err("missing client_id".to_owned()),
            (_, None) => Err("missing client_secret".to_owned()),
        }
    }
}
