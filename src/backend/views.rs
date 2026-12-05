//! Multi-page View continuation reader and page merger for `sw-client-core`.
//!
//! `swd` caps individual View responses at 16 KiB by default and emits an
//! `omissions.continuation` cursor when more rows remain. This module follows
//! continuation pages up to `MAX_VIEW_PAGES`, concatenates `rows`, and merges
//! `coverage` entries so federated Views never silently truncate.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use sw_client_core::{Core, CoreError, ViewPage};

/// Upper bound on pages followed per View read to guard against malformed loops.
pub(crate) const MAX_VIEW_PAGES: usize = 32;

/// Maximum restart attempts when a live View's cursor moves mid-pagination.
const MAX_CURSOR_RESTARTS: usize = 2;

/// Reads all pages of `view_name` (optionally scoped to `subject`), merging rows and coverage.
pub(crate) fn read_full_view(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
) -> Result<ViewPage, Box<CoreError>> {
    read_full_view_paged(core, view_name, subject, None, None)
}

/// Reads all pages of `view_name` with an optional row/byte page budget, merging rows and coverage.
pub(crate) fn read_full_view_paged(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    rows_per_page: Option<u32>,
    bytes_per_page: Option<u32>,
) -> Result<ViewPage, Box<CoreError>> {
    let mut last_merged: Option<ViewPage> = None;
    for attempt in 0..=MAX_CURSOR_RESTARTS {
        let first = fetch_single_page(
            core,
            view_name,
            subject,
            None,
            rows_per_page,
            bytes_per_page,
        )?;
        let (merged, moved) = collect_remaining_pages(
            core,
            view_name,
            subject,
            first,
            rows_per_page,
            bytes_per_page,
        );
        if !moved || attempt == MAX_CURSOR_RESTARTS {
            return Ok(merged);
        }
        last_merged = Some(merged);
    }
    match last_merged {
        Some(page) => Ok(page),
        None => fetch_single_page(
            core,
            view_name,
            subject,
            None,
            rows_per_page,
            bytes_per_page,
        ),
    }
}

/// Completes a `ViewPage` delivered by `StreamListener::on_snapshot` when `continuation` is set.
#[must_use]
pub(crate) fn complete_view_page(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    first_page: ViewPage,
) -> ViewPage {
    if first_page.continuation.is_none() {
        return first_page;
    }
    let (merged, moved) = collect_remaining_pages(core, view_name, subject, first_page, None, None);
    if moved {
        read_full_view(core, view_name, subject).unwrap_or(merged)
    } else {
        merged
    }
}

fn fetch_single_page(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    cursor: Option<String>,
    rows: Option<u32>,
    bytes: Option<u32>,
) -> Result<ViewPage, Box<CoreError>> {
    match subject {
        Some(subj) => core
            .view_of(view_name.to_owned(), subj.to_owned(), cursor, rows, bytes)
            .map_err(Box::new),
        None => core
            .view(view_name.to_owned(), cursor, rows, bytes)
            .map_err(Box::new),
    }
}

fn collect_remaining_pages(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    first: ViewPage,
    rows_per_page: Option<u32>,
    bytes_per_page: Option<u32>,
) -> (ViewPage, bool) {
    if first.continuation.is_none() {
        return (first, false);
    }
    let expected_cursor = first.cursor.clone();
    let expected_fold = first.fold.clone();
    let first_cached = first.cached;
    let mut next_cursor = first.continuation.clone();
    let mut pages = vec![first];
    let mut seen_cursors = BTreeSet::new();
    let mut cursor_moved = false;

    while let Some(cursor) = next_cursor.take() {
        if pages.len() >= MAX_VIEW_PAGES
            || cursor.is_empty()
            || !seen_cursors.insert(cursor.clone())
        {
            break;
        }
        let Ok(page) = fetch_single_page(
            core,
            view_name,
            subject,
            Some(cursor),
            rows_per_page,
            bytes_per_page,
        ) else {
            break;
        };
        if !first_cached && (page.cached || page.cursor != expected_cursor) {
            cursor_moved = true;
            break;
        }
        if first_cached
            && (!page.cached || page.cursor != expected_cursor || page.fold != expected_fold)
        {
            cursor_moved = !page.cached;
            break;
        }
        let empty_rows = page_row_count(&page) == 0;
        next_cursor = if empty_rows {
            None
        } else {
            page.continuation.clone()
        };
        pages.push(page);
    }

    (merge_view_pages(pages), cursor_moved)
}

fn page_row_count(page: &ViewPage) -> usize {
    serde_json::from_str::<Value>(&page.body)
        .ok()
        .and_then(|v| v.get("rows").and_then(Value::as_array).map(Vec::len))
        .unwrap_or(0)
}

/// Merges a sequence of `ViewPage`s from one View projection into a single combined `ViewPage`.
#[must_use]
pub(crate) fn merge_view_pages(pages: Vec<ViewPage>) -> ViewPage {
    if pages.len() <= 1 {
        return pages.into_iter().next().unwrap_or(ViewPage {
            name: String::new(),
            body: "{}".into(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        });
    }

    let cached = pages.iter().any(|p| p.cached);
    let age_ms = pages.iter().map(|p| p.age_ms).max().unwrap_or(0);
    let final_continuation = pages.last().and_then(|p| p.continuation.clone());
    let name = pages[0].name.clone();
    let cursor = pages[0].cursor.clone();
    let fold = pages[0].fold.clone();

    let mut base = serde_json::from_str::<Value>(&pages[0].body).unwrap_or_else(|_| json!({}));
    let mut all_rows: Vec<Value> = Vec::new();
    let mut all_coverage: Vec<Value> = Vec::new();
    let mut seen_coverage: BTreeSet<String> = BTreeSet::new();
    let mut all_contradictions: Vec<Value> = Vec::new();
    let mut last_omissions: Option<Value> = None;

    for page in &pages {
        let Ok(val) = serde_json::from_str::<Value>(&page.body) else {
            continue;
        };
        if let Some(rows) = val.get("rows").and_then(Value::as_array) {
            all_rows.extend(rows.iter().cloned());
        }
        if let Some(cov) = val.get("coverage").and_then(Value::as_array) {
            for entry in cov {
                let dedup_key = entry.to_string();
                if seen_coverage.insert(dedup_key) {
                    all_coverage.push(entry.clone());
                }
            }
        }
        if let Some(contra) = val.get("contradictions").and_then(Value::as_array) {
            all_contradictions.extend(contra.iter().cloned());
        }
        if let Some(om) = val.get("omissions") {
            last_omissions = Some(om.clone());
        }
    }

    if let Some(obj) = base.as_object_mut() {
        obj.insert("rows".into(), Value::Array(all_rows));
        if !all_coverage.is_empty() {
            obj.insert("coverage".into(), Value::Array(all_coverage));
        }
        if !all_contradictions.is_empty() {
            obj.insert("contradictions".into(), Value::Array(all_contradictions));
        }
        if final_continuation.is_none() {
            obj.insert("omissions".into(), json!({ "rows": 0 }));
        } else if let Some(om) = last_omissions {
            obj.insert("omissions".into(), om);
        }
    }

    ViewPage {
        name,
        body: base.to_string(),
        cursor,
        fold,
        continuation: final_continuation,
        cached,
        age_ms,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use serde_json::json;
    use sw_client_core::SystemClock;
    use sw_client_core::fake::FakeDaemon;
    use sw_client_core::fixture::load_client_fixture;

    use super::*;
    use crate::backend::{decode, make_core_config};

    fn start_fake_daemon(prefix: &str) -> (tempfile::TempDir, Arc<FakeDaemon>, Arc<Core>) {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture_path = fixture_root.join("client-s1.yaml");
        let fixture = load_client_fixture(fixture_path.display().to_string())
            .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");
        let cfg = make_core_config(sock.display().to_string(), &store);
        let core = Core::new(cfg).expect("open core");
        (dir, fake, core)
    }

    fn provider_row(
        owner: &str,
        source: &str,
        instance: &str,
        kind: &str,
        region: Option<&str>,
    ) -> Value {
        let mut current = json!({
            "instance": instance,
            "kind": kind,
            "health": "ok",
            "primary": instance == "local" && !source.contains('/'),
            "resources": 1,
            "capacity": { "known": false, "memory_mib": 0, "reserved_mib": 0 },
            "cost": null
        });
        if let Some(reg) = region {
            current["data_locality"] = json!({ "residency": reg, "region": reg });
        }
        json!({
            "key": format!("{owner}:{instance}"),
            "owner": owner,
            "source": source,
            "reachable": true,
            "owner_freshness": "current",
            "current": current
        })
    }

    fn machine_row(owner: &str, source: &str, machine: &str, name: &str, provider: &str) -> Value {
        json!({
            "key": format!("res_{owner}_{name}"),
            "owner": owner,
            "source": source,
            "owner_freshness": "current",
            "reachable": true,
            "last_seen": "2026-12-05T10:00:00Z",
            "current": {
                "machine": machine,
                "observed": "running",
                "host": owner,
                "provider_instance": "local",
                "platform": "linux-amd64",
                "fleet": { "name": name, "provider": provider, "state": "running" }
            }
        })
    }

    #[test]
    fn fake_daemon_multi_page_providers_and_machines_decode_without_truncation() {
        let (_dir, fake, core) = start_fake_daemon("sw-pages-");

        // 4 federated providers served across 2 pages (rows=2 per page).
        let providers_body = json!({
            "contract_version": 9,
            "view": "providers",
            "cursor": "dmn_01linux:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000001",
            "arguments": {},
            "budget": { "bytes": 16384, "rows": 2 },
            "contradictions": [],
            "coverage": [
                {
                    "source": "providers",
                    "status": "checked",
                    "freshness": "current",
                    "complete": true,
                    "observed_at": "2026-12-05T10:00:00Z",
                    "received_at": "2026-12-05T10:00:00Z"
                },
                {
                    "source": "dmn_02mac/providers",
                    "status": "checked",
                    "freshness": "current",
                    "complete": true,
                    "observed_at": "2026-12-05T10:00:00Z",
                    "received_at": "2026-12-05T10:00:00Z"
                }
            ],
            "rows": [
                provider_row("dmn_01linux", "providers", "local", "firecracker", Some("local")),
                provider_row("dmn_02mac", "dmn_02mac/providers", "local", "apple", Some("local")),
                provider_row("dmn_01linux", "providers", "boat-us", "boat", Some("us")),
                provider_row("dmn_01linux", "providers", "daytona-eu", "daytona", Some("eu"))
            ],
            "omissions": { "rows": 0 }
        });
        fake.serve_view("providers".into(), None, providers_body.to_string())
            .expect("serve providers");

        // Verify a single page with rows=2 truncates and carries a continuation token.
        let page1 = core
            .view("providers".into(), None, Some(2), None)
            .expect("page 1 providers");
        assert!(
            page1.continuation.is_some(),
            "expected continuation cursor on page 1"
        );
        assert_eq!(decode::decode_providers(&page1).len(), 2);

        // Multi-page reader folds all 4 federated providers across both pages.
        let full_providers_page =
            read_full_view_paged(&core, "providers", None, Some(2), None).expect("full providers");
        assert!(full_providers_page.continuation.is_none());
        let providers = decode::decode_providers(&full_providers_page);
        assert_eq!(providers.len(), 4);
        let keys: BTreeSet<&str> = providers.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys.len(), 4, "federated provider keys must be unique");
        assert!(keys.contains("dmn_01linux:local"));
        assert!(keys.contains("dmn_02mac:local"));
        assert!(keys.contains("dmn_01linux:boat-us"));
        assert!(keys.contains("dmn_01linux:daytona-eu"));

        // 5 federated machines across 3 pages (rows=2) with coverage warning preserved.
        let machines_body = json!({
            "contract_version": 9,
            "view": "machines",
            "cursor": "dmn_01linux:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000002",
            "arguments": {},
            "budget": { "bytes": 16384, "rows": 2 },
            "contradictions": [],
            "coverage": [
                {
                    "source": "local",
                    "status": "checked",
                    "freshness": "current",
                    "complete": true,
                    "observed_at": "2026-12-05T10:00:00Z",
                    "received_at": "2026-12-05T10:00:00Z"
                },
                {
                    "source": "dmn_03offline",
                    "status": "unavailable",
                    "freshness": "stale",
                    "complete": false,
                    "observed_at": "2026-12-05T09:50:00Z",
                    "received_at": "2026-12-05T09:50:00Z",
                    "detail": "peer offline"
                }
            ],
            "rows": [
                machine_row("dmn_01linux", "local", "firecracker/app", "app", "firecracker"),
                machine_row("dmn_02mac", "dmn_02mac/local", "apple/app", "app", "apple"),
                machine_row("dmn_01linux", "boat-us", "boat/sbx-1", "sbx-1", "boat"),
                machine_row("dmn_02mac", "dmn_02mac/boat-us", "boat/sbx-1", "sbx-1", "boat"),
                machine_row("dmn_01linux", "daytona-eu", "daytona/eu-1", "eu-1", "daytona")
            ],
            "omissions": { "rows": 0 }
        });
        fake.serve_view("machines".into(), None, machines_body.to_string())
            .expect("serve machines");

        let full_machines_page =
            read_full_view_paged(&core, "machines", None, Some(2), None).expect("full machines");
        let machines = decode::decode_machines(&full_machines_page);
        let warnings = decode::decode_machines_coverage(&full_machines_page);
        assert_eq!(
            machines.len(),
            5,
            "all 5 machines across 3 pages must decode"
        );
        assert_eq!(
            warnings.len(),
            1,
            "coverage warnings must be deduplicated across pages"
        );
        assert_eq!(warnings[0].source, "dmn_03offline");

        // Also test default read_full_view (rows=None -> FakeDaemon's 100-row page cap) across 103 rows.
        let many_rows: Vec<Value> = (0..103)
            .map(|i| {
                provider_row(
                    "dmn_01linux",
                    "providers",
                    &format!("inst-{i:03}"),
                    "boat",
                    Some("us"),
                )
            })
            .collect();
        let big_providers = json!({
            "contract_version": 9,
            "view": "providers",
            "cursor": "dmn_01linux:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000003",
            "arguments": {},
            "budget": { "bytes": 16384, "rows": 100 },
            "contradictions": [],
            "coverage": [],
            "rows": many_rows,
            "omissions": { "rows": 0 }
        });
        fake.serve_view("providers".into(), None, big_providers.to_string())
            .expect("serve 103 providers");
        let default_full =
            read_full_view(&core, "providers", None).expect("default read_full_view");
        assert_eq!(decode::decode_providers(&default_full).len(), 103);
    }
}
