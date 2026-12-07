//! The hosts a hub watches: each one an agent, named by the operator and
//! reached at its dashboard URL.
//!
//! Hosts come from two places. Those named on the command line
//! (`--hub-host NAME=URL`) are **pinned**: they are there on every start and
//! the API cannot remove them. Those added through the API are stored in
//! `hosts.json` under the state directory and survive a restart. There is no
//! limit on how many there are.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use tokio::sync::{watch, RwLock};

const HOSTS_FILE_NAME: &str = "hosts.json";

/// Longest host name the API accepts. A name is a label on a tab, not prose.
pub const MAX_NAME_CHARS: usize = 64;

/// One watched host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEntry {
    /// Stable identifier, derived from the name when the host is added.
    pub id: String,
    /// The operator's name for the host, shown in the UI.
    pub name: String,
    /// The agent's dashboard base URL, `http://host:port`.
    pub url: String,
    /// Named on the command line: present on every start, not removable.
    #[serde(default)]
    pub pinned: bool,
}

/// Why a host could not be added or removed.
#[derive(Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// The name or URL is not acceptable; the message says why.
    Invalid(String),
    /// Another host already has this URL.
    Duplicate,
    /// No host has this id.
    NotFound,
    /// The host was named on the command line.
    Pinned,
    /// The state directory cannot be written.
    ReadOnly,
    /// Storing the list failed.
    Io(String),
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(why) => write!(f, "{why}"),
            Self::Duplicate => write!(f, "a host with this URL is already watched"),
            Self::NotFound => write!(f, "no such host"),
            Self::Pinned => write!(
                f,
                "this host is set on the command line and cannot be removed here"
            ),
            Self::ReadOnly => write!(f, "the state directory is read-only"),
            Self::Io(err) => write!(f, "storing the host list failed: {err}"),
        }
    }
}

/// The list of watched hosts, and a channel that announces every change.
pub struct Registry {
    path: PathBuf,
    read_only: bool,
    hosts: RwLock<Vec<HostEntry>>,
    changed: watch::Sender<Vec<HostEntry>>,
}

impl Registry {
    /// Loads the stored hosts and puts the pinned ones in front of them. A
    /// stored host with the URL of a pinned one is dropped: the command line
    /// wins. An unreadable file is logged and treated as empty, so a corrupt
    /// list never keeps the hub from starting.
    pub async fn open(state_dir: &Path, read_only: bool, pinned: Vec<HostEntry>) -> Self {
        let path = state_dir.join(HOSTS_FILE_NAME);
        let stored: Vec<HostEntry> = match tokio::fs::read(&path).await {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
                tracing::warn!("ignoring unreadable host list {}: {err}", path.display());
                Vec::new()
            }),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(err) => {
                tracing::warn!("reading host list {} failed: {err}", path.display());
                Vec::new()
            }
        };

        let mut hosts: Vec<HostEntry> = Vec::new();
        for mut host in pinned.into_iter().chain(stored) {
            if hosts.iter().any(|h| same_url(&h.url, &host.url)) {
                continue;
            }
            host.id = unique_id(&slug(&host.name), &hosts);
            hosts.push(host);
        }

        let (changed, _) = watch::channel(hosts.clone());
        Self {
            path,
            read_only,
            hosts: RwLock::new(hosts),
            changed,
        }
    }

    /// Every host, pinned ones first, then in the order they were added.
    pub async fn list(&self) -> Vec<HostEntry> {
        self.hosts.read().await.clone()
    }

    /// Announces the host list whenever it changes, starting with the current one.
    pub fn subscribe(&self) -> watch::Receiver<Vec<HostEntry>> {
        self.changed.subscribe()
    }

    /// Adds a host and stores the list.
    pub async fn add(&self, name: &str, url: &str) -> Result<HostEntry, RegistryError> {
        if self.read_only {
            return Err(RegistryError::ReadOnly);
        }
        let name = validate_name(name)?;
        let url = normalize_url(url)?;

        let mut hosts = self.hosts.write().await;
        if hosts.iter().any(|h| same_url(&h.url, &url)) {
            return Err(RegistryError::Duplicate);
        }
        let entry = HostEntry {
            id: unique_id(&slug(&name), &hosts),
            name,
            url,
            pinned: false,
        };
        let mut next = hosts.clone();
        next.push(entry.clone());
        self.store(&next).await?;
        *hosts = next;
        self.changed.send_replace(hosts.clone());
        Ok(entry)
    }

    /// Removes a host added through the API and stores the list.
    pub async fn remove(&self, id: &str) -> Result<(), RegistryError> {
        let mut hosts = self.hosts.write().await;
        let Some(index) = hosts.iter().position(|h| h.id == id) else {
            return Err(RegistryError::NotFound);
        };
        if hosts[index].pinned {
            return Err(RegistryError::Pinned);
        }
        if self.read_only {
            return Err(RegistryError::ReadOnly);
        }
        let mut next = hosts.clone();
        next.remove(index);
        self.store(&next).await?;
        *hosts = next;
        self.changed.send_replace(hosts.clone());
        Ok(())
    }

    /// Stores the hosts added through the API; pinned ones are not stored.
    async fn store(&self, hosts: &[HostEntry]) -> Result<(), RegistryError> {
        let stored: Vec<&HostEntry> = hosts.iter().filter(|h| !h.pinned).collect();
        let bytes =
            serde_json::to_vec_pretty(&stored).map_err(|e| RegistryError::Io(e.to_string()))?;
        crate::config_store::write_atomically(&self.path, &bytes)
            .await
            .map_err(|e| RegistryError::Io(e.to_string()))
    }
}

/// Parses `NAME=URL` from the command line into a pinned host.
pub fn parse_pinned(spec: &str) -> Result<HostEntry, String> {
    let (name, url) = spec
        .split_once('=')
        .ok_or_else(|| format!("'{spec}' is not NAME=URL"))?;
    let name = validate_name(name).map_err(|e| e.to_string())?;
    let url = normalize_url(url).map_err(|e| e.to_string())?;
    Ok(HostEntry {
        id: slug(&name),
        name,
        url,
        pinned: true,
    })
}

fn validate_name(name: &str) -> Result<String, RegistryError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(RegistryError::Invalid("the host needs a name".into()));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(RegistryError::Invalid(format!(
            "a host name is at most {MAX_NAME_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(RegistryError::Invalid(
            "a host name cannot contain control characters".into(),
        ));
    }
    Ok(name.to_string())
}

/// Accepts `http://host[:port]` with an optional trailing slash, or a bare
/// `host[:port]`, and returns `http://host[:port]`. Only plain HTTP: agents are
/// reached over the operator's own network, and the hub carries no TLS stack.
pub fn normalize_url(url: &str) -> Result<String, RegistryError> {
    let url = url.trim().trim_end_matches('/');
    let rest = if let Some(rest) = url.strip_prefix("http://") {
        rest
    } else if url.starts_with("https://") {
        return Err(RegistryError::Invalid(
            "only http:// agent URLs are supported".into(),
        ));
    } else if url.contains("://") {
        return Err(RegistryError::Invalid(
            "an agent URL is http://host:port".into(),
        ));
    } else {
        url
    };
    let parsed: axum::http::uri::Authority = rest
        .parse()
        .map_err(|_| RegistryError::Invalid(format!("'{url}' is not host:port")))?;
    if parsed.host().is_empty() || rest.contains('@') {
        return Err(RegistryError::Invalid(format!("'{url}' is not host:port")));
    }
    Ok(format!("http://{}", parsed.as_str().to_ascii_lowercase()))
}

/// The agent's WebSocket stream for an `http://` base URL.
pub fn ws_url(base: &str) -> String {
    format!("ws://{}/ws", base.trim_start_matches("http://"))
}

fn same_url(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Lowercase ASCII letters and digits, runs of anything else as one `-`.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "host".to_string()
    } else {
        out
    }
}

fn unique_id(base: &str, taken: &[HostEntry]) -> String {
    if !taken.iter().any(|h| h.id == base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !taken.iter().any(|h| &h.id == id))
        .expect("an unbounded range always yields a free id")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_normalized_to_http_host_port() {
        assert_eq!(
            normalize_url("http://10.0.0.5:3000/").unwrap(),
            "http://10.0.0.5:3000"
        );
        assert_eq!(
            normalize_url("10.0.0.5:3000").unwrap(),
            "http://10.0.0.5:3000"
        );
        assert_eq!(normalize_url("GPU-A:3000").unwrap(), "http://gpu-a:3000");
        assert!(normalize_url("https://10.0.0.5:3000").is_err());
        assert!(normalize_url("ftp://10.0.0.5").is_err());
        assert!(normalize_url("").is_err());
        assert!(normalize_url("user@host:3000").is_err());
        assert!(normalize_url("host:3000/path").is_err());
    }

    #[test]
    fn the_stream_url_is_the_agents_ws_route() {
        assert_eq!(ws_url("http://10.0.0.5:3000"), "ws://10.0.0.5:3000/ws");
    }

    #[test]
    fn ids_are_slugs_made_unique() {
        assert_eq!(slug("H200 Server #1"), "h200-server-1");
        assert_eq!(slug("שרת"), "host");
        let taken = vec![HostEntry {
            id: "gpu".into(),
            name: "gpu".into(),
            url: "http://a:1".into(),
            pinned: false,
        }];
        assert_eq!(unique_id("gpu", &taken), "gpu-2");
        assert_eq!(unique_id("other", &taken), "other");
    }

    #[test]
    fn a_pinned_host_parses_from_name_equals_url() {
        let host = parse_pinned("H200=http://10.0.0.5:3000").unwrap();
        assert_eq!(host.name, "H200");
        assert_eq!(host.url, "http://10.0.0.5:3000");
        assert!(host.pinned);
        assert!(parse_pinned("no-url").is_err());
        assert!(parse_pinned("=http://a:1").is_err());
    }

    #[tokio::test]
    async fn added_hosts_survive_a_restart_and_pinned_ones_are_not_stored() {
        let dir = tempfile::tempdir().unwrap();
        let pinned = vec![parse_pinned("h200=10.0.0.5:3000").unwrap()];
        let registry = Registry::open(dir.path(), false, pinned.clone()).await;
        let added = registry.add("A6000", "10.0.0.6:3000").await.unwrap();
        assert_eq!(added.id, "a6000");
        assert_eq!(
            registry.add("again", "http://10.0.0.6:3000/").await,
            Err(RegistryError::Duplicate)
        );

        let reopened = Registry::open(dir.path(), false, pinned).await;
        let urls: Vec<_> = reopened.list().await.into_iter().map(|h| h.url).collect();
        assert_eq!(urls, ["http://10.0.0.5:3000", "http://10.0.0.6:3000"]);

        let stored = std::fs::read_to_string(dir.path().join(HOSTS_FILE_NAME)).unwrap();
        assert!(!stored.contains("10.0.0.5"));
    }

    #[tokio::test]
    async fn pinned_hosts_cannot_be_removed_and_added_ones_can() {
        let dir = tempfile::tempdir().unwrap();
        let registry =
            Registry::open(dir.path(), false, vec![parse_pinned("p=a:1").unwrap()]).await;
        let mut changes = registry.subscribe();
        assert_eq!(registry.remove("p").await, Err(RegistryError::Pinned));
        assert_eq!(registry.remove("nope").await, Err(RegistryError::NotFound));

        let added = registry.add("b", "b:1").await.unwrap();
        assert!(changes.has_changed().unwrap());
        assert_eq!(changes.borrow_and_update().len(), 2);
        registry.remove(&added.id).await.unwrap();
        assert_eq!(changes.borrow_and_update().len(), 1);
    }

    #[tokio::test]
    async fn a_read_only_registry_refuses_changes() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::open(dir.path(), true, Vec::new()).await;
        assert_eq!(registry.add("a", "a:1").await, Err(RegistryError::ReadOnly));
    }

    #[tokio::test]
    async fn a_corrupt_host_list_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(HOSTS_FILE_NAME), b"not json").unwrap();
        let registry = Registry::open(dir.path(), false, Vec::new()).await;
        assert!(registry.list().await.is_empty());
    }
}
