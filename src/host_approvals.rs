//! Daemon saved-approvals (`~/.config/somewhere/saved-approvals.yaml`) parser, writer, and atomic file helper.

use std::io::Write;
use std::path::Path;

/// One entry in `~/.config/somewhere/saved-approvals.yaml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavedApprovalRule {
    pub(crate) scope: String,
    pub(crate) principal: String,
    pub(crate) action: String,
    pub(crate) resources: Vec<String>,
    pub(crate) context: String,
}

#[must_use]
pub(crate) fn infer_local_principal() -> String {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".into());
    let host = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_owned())
        })
        .unwrap_or_else(|| "localhost".into());
    let short = host.split('.').next().unwrap_or("localhost").to_lowercase();
    format!("{user}@{short}")
}

fn unquote_yaml(raw: &str) -> String {
    let t = raw.trim();
    if let Ok(s) = serde_json::from_str::<String>(t) {
        return s;
    }
    t.trim_matches(['"', '\'']).to_owned()
}

fn parse_yaml_str_list(raw: &str) -> Vec<String> {
    let t = raw.trim();
    if let Ok(vec) = serde_json::from_str::<Vec<String>>(t) {
        return vec;
    }
    let inner = t.trim_start_matches('[').trim_end_matches(']').trim();
    if inner.is_empty() {
        return Vec::new();
    }
    inner
        .split(',')
        .map(unquote_yaml)
        .filter(|s| !s.is_empty())
        .collect()
}

/// Parses `saved-approvals.yaml` entries written by `swd` / `sw daemon install`.
#[must_use]
pub(crate) fn parse_saved_approvals(raw: &str) -> Vec<SavedApprovalRule> {
    let mut out = Vec::new();
    let mut cur: Option<SavedApprovalRule> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("- ") {
            if let Some(prev) = cur.take() {
                out.push(prev);
            }
            let mut rule = SavedApprovalRule {
                scope: "user".into(),
                principal: String::new(),
                action: String::new(),
                resources: Vec::new(),
                context: "*".into(),
            };
            apply_approval_kv(&mut rule, rest);
            cur = Some(rule);
        } else if let Some(rule) = cur.as_mut() {
            apply_approval_kv(rule, trimmed);
        }
    }
    if let Some(last) = cur {
        out.push(last);
    }
    out.into_iter().filter(|r| !r.action.is_empty()).collect()
}

fn apply_approval_kv(rule: &mut SavedApprovalRule, line: &str) {
    let Some((k, v)) = line.split_once(':') else {
        return;
    };
    match k.trim() {
        "scope" => rule.scope = unquote_yaml(v),
        "principal" => rule.principal = unquote_yaml(v),
        "action" => rule.action = unquote_yaml(v),
        "resources" => rule.resources = parse_yaml_str_list(v),
        "context" => rule.context = unquote_yaml(v),
        _ => {}
    }
}

/// Writes `saved-approvals.yaml` cleanly (0600 atomic write) matching `swd`'s exact schema.
pub(crate) fn write_saved_approvals(
    path: &Path,
    rules: &[SavedApprovalRule],
) -> Result<(), String> {
    let mut out = String::from(
        "# Saved approvals for swd. Each entry lets its principal run the matching actions\n\
         # without being asked. Edit or remove entries in Somewhere Desktop or this file.\n",
    );
    for rule in rules {
        let principal =
            serde_json::to_string(&rule.principal).map_err(|e| format!("encode principal: {e}"))?;
        let action =
            serde_json::to_string(&rule.action).map_err(|e| format!("encode action: {e}"))?;
        let resources =
            serde_json::to_string(&rule.resources).map_err(|e| format!("encode resources: {e}"))?;
        out.push_str(&format!(
            "- scope: {}\n  principal: {principal}\n  action: {action}\n  resources: {resources}\n",
            if rule.scope.is_empty() {
                "user"
            } else {
                &rule.scope
            }
        ));
        if !rule.context.is_empty() {
            let ctx =
                serde_json::to_string(&rule.context).map_err(|e| format!("encode context: {e}"))?;
            out.push_str(&format!("  context: {ctx}\n"));
        }
    }
    write_private_atomic(path, out.as_bytes())
}

#[expect(
    clippy::disallowed_methods,
    reason = "desktop client writes user config files atomically via 0600 temp file + sync_all + rename"
)]
pub(crate) fn write_private_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    let write_res = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        let mut f = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?
        };
        #[cfg(not(unix))]
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        drop(std::fs::remove_file(&tmp));
        return Err(format!("write {}: {err}", path.display()));
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_approvals_round_trip_parses_and_writes_cleanly() {
        let dir = tempfile::Builder::new()
            .prefix("sw-appr-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let path = dir.path().join("saved-approvals.yaml");
        let rules = vec![
            SavedApprovalRule {
                scope: "user".into(),
                principal: "alice@mac".into(),
                action: "machine.*".into(),
                resources: vec!["*".into()],
                context: "*".into(),
            },
            SavedApprovalRule {
                scope: "user".into(),
                principal: "alice@mac".into(),
                action: "vpn.*".into(),
                resources: vec!["*".into()],
                context: "*".into(),
            },
        ];
        write_saved_approvals(&path, &rules).expect("write");
        let raw = std::fs::read_to_string(&path).expect("read");
        let loaded = parse_saved_approvals(&raw);
        assert_eq!(loaded, rules);
    }
}
