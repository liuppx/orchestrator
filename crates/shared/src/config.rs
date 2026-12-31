//! The same dotenv format is used by the source tree and the separately
//! installed Backend and Machine Hub service packages.
use serde_json::Value as V;
use std::{
    collections::HashMap,
    env,
    path::{Path, PathBuf},
    sync::Arc,
};

fn check_storage(
    vars: &HashMap<String, String>,
    root: &Path,
    service: Service,
) -> anyhow::Result<()> {
    let get = |k: &str| vars.get(k).map(String::as_str).unwrap_or("");
    if matches!(service, Service::Backend) {
        anyhow::ensure!(
            !get("HUB_DATABASE_URL").is_empty(),
            "HUB_DATABASE_URL is required"
        );
        let secret = get("HUB_SESSION_SECRET").trim();
        anyhow::ensure!(
            !secret.is_empty() && secret != "change-me-control-plane-session-secret",
            "set a stable HUB_SESSION_SECRET"
        );
    }
    anyhow::ensure!(
        get("HUB_REPO_ROOT").is_empty(),
        "unset HUB_REPO_ROOT for versioned packages"
    );
    for key in [
        "HUB_RUNTIME_DIR",
        "HUB_INSTANCES_ROOT",
        "HUB_CLIENT_STATE_DB",
        "HUB_CREDENTIAL_FILE",
        "HUB_OPERATIONS_FILE",
        "HUB_OPENCLAW_STATE_FILE",
        "HUB_OPENCLAW_INSTANCES_ROOT",
        "HUB_OPENCLAW_SECRET_STORE_DIR",
        "HUB_SECRET_STORE_DIR",
        "HUB_APPLICATIONS_DIR",
        "HUB_APPLICATION_CONFIG_DIR",
    ] {
        let value = get(key);
        if value.is_empty() && !matches!(key, "HUB_RUNTIME_DIR" | "HUB_INSTANCES_ROOT") {
            continue;
        }
        let path = Path::new(value);
        let parent = path.ancestors().find(|p| p.exists()).unwrap_or(path);
        anyhow::ensure!(
            path.is_absolute()
                && !value.contains(['\n', '\r'])
                && !path
                    .components()
                    .any(|p| p == std::path::Component::ParentDir)
                && !parent.canonicalize()?.starts_with(root),
            "{key} must be an absolute path outside the release"
        );
    }
    Ok(())
}

#[derive(Clone)]
pub struct Settings {
    vars: Arc<HashMap<String, String>>,
    pub http: reqwest::Client,
    pub root: PathBuf,
}

pub enum Service {
    Backend,
    Hub,
}

pub fn load_config(release: Option<Service>) -> anyhow::Result<(HashMap<String, String>, PathBuf)> {
    let cwd = env::current_dir()?;
    let (root, path) = if cwd.join("backend").is_dir() {
        (cwd.clone(), cwd.join("backend/.env"))
    } else if cwd.join(".env").exists() || cwd.join(".env.template").exists() {
        // Running from the source backend directory should still resolve
        // relative runtime paths from the repository root. A flat release
        // package keeps its state relative to the package root.
        if cwd.file_name().and_then(|name| name.to_str()) == Some("backend")
            && cwd
                .parent()
                .is_some_and(|parent| parent.join("backend").is_dir())
        {
            (cwd.parent().unwrap().to_owned(), cwd.join(".env"))
        } else {
            (cwd.clone(), cwd.join(".env"))
        }
    } else {
        let root = cwd.parent().unwrap_or(&cwd).to_owned();
        (root.clone(), root.join("backend/.env"))
    };
    let mut vars = HashMap::new();
    if path.exists() {
        for item in dotenvy::from_path_iter(&path)? {
            let (k, v) = item.map_err(|_| anyhow::anyhow!("invalid service .env"))?;
            vars.insert(k, v);
        }
    }
    vars.extend(env::vars().filter(|(k, _)| {
        ["HUB_", "IDENTITY_", "NODE_", "ROUTER_", "YEYING_"]
            .iter()
            .any(|p| k.starts_with(p))
    }));
    if let Some(service) = release {
        anyhow::ensure!(
            path.is_file(),
            "service .env is required at {}",
            path.display()
        );
        check_storage(&vars, &root, service)?;
    }

    Ok((vars, root))
}
impl Settings {
    pub fn new(vars: HashMap<String, String>, root: PathBuf) -> anyhow::Result<Self> {
        let root = vars
            .get("HUB_REPO_ROOT")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or(root);
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            vars: Arc::new(vars),
            http,
            root,
        })
    }
    pub fn get<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.vars
            .get(key)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(default)
    }
    pub fn num(&self, key: &str, default: i64) -> i64 {
        self.get(key, "").parse().unwrap_or(default)
    }
    pub fn map(&self, key: &str) -> V {
        serde_json::from_str(self.get(key, "{}")).unwrap_or(V::Null)
    }
    pub fn path(&self, key: &str, default: &str) -> PathBuf {
        self.root.join(self.get(key, default))
    }

    pub fn value(&self, key: &str) -> Option<&str> {
        self.vars.get(key).map(String::as_str)
    }
    pub fn runtime(&self) -> PathBuf {
        self.path("HUB_RUNTIME_DIR", "runtime/control-plane")
    }
}
