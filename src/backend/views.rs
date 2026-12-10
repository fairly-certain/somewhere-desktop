//! Multi-page View continuation reader and page merger for `sw-client-core`.
//!
//! `swd` caps individual View responses at 16 KiB by default and emits an
//! `omissions.continuation` cursor when more rows remain. This module follows
//! continuation pages up to `MAX_VIEW_PAGES`, concatenates `rows`, and merges
//! `coverage` entries so federated Views never silently truncate.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, mpsc};

use rune::AppHandle;
use serde_json::{Value, json};
use sw_client_core::{Core, CoreError, Subscription, ViewPage};

use crate::backend::BackendCommand;
use crate::backend::listeners::ViewListener;
use crate::state::AppState;

/// Upper bound on pages followed per View read to guard against malformed loops.
pub(crate) const MAX_VIEW_PAGES: usize = 32;

/// Live Views the desktop subscribes to and refreshes on every probe.
///
/// An older `swd` that refuses a View (such as `updates`) is tolerated: probe reads skip a View
/// that errors, and its subscription never touches daemon status (only `machines` does).
pub(crate) const LIVE_VIEW_NAMES: [&str; 15] = [
    "daemon",
    "contexts",
    "peers",
    "providers",
    "machines",
    "vpn",
    "decisions",
    "issues",
    "endpoints",
    "shares",
    "grants",
    "personas",
    "secrets_providers",
    "secrets_bindings",
    "updates",
];

/// Maximum restart attempts when a live View's cursor moves mid-pagination.
const MAX_CURSOR_RESTARTS: usize = 2;

/// Triggers auxiliary observe capabilities when connecting to `swd`.
pub(crate) fn trigger_auxiliary_observes(core: &Arc<Core>) {
    drop(core.submit(sw_names::VPN_PROFILES_OBSERVE_V1.into(), "{}".into(), None));
    drop(core.submit(
        crate::vpn_gateway::CAP_VPN_PACKS_OBSERVE.into(),
        "{}".into(),
        None,
    ));
    drop(core.submit(
        crate::secrets::CAP_SECRETS_PROVIDERS_OBSERVE.into(),
        "{}".into(),
        None,
    ));
    drop(core.submit(
        crate::secrets::CAP_SECRETS_BINDINGS_OBSERVE.into(),
        "{}".into(),
        None,
    ));
}

/// Keeps all `LIVE_VIEW_NAMES` subscriptions active, pruning any subscription ended by an
/// older daemon (such as `updates` before an upgrade) and re-subscribing it on reconnect.
pub(crate) fn attach_view_subs(
    core: &Arc<Core>,
    app: &AppHandle<AppState>,
    worker_tx: &mpsc::Sender<BackendCommand>,
    view_subs: &mut Vec<(&'static str, Arc<Subscription>)>,
) {
    view_subs.retain(|(_, sub)| sub.is_active());
    let first_attach = view_subs.is_empty();
    for view_name in LIVE_VIEW_NAMES {
        if view_subs.iter().any(|(name, _)| *name == view_name) {
            continue;
        }
        let listener = Arc::new(ViewListener {
            view_name: view_name.into(),
            core: core.clone(),
            app: app.clone(),
            worker_tx: worker_tx.clone(),
            refresh_guard: Mutex::new(()),
        });
        view_subs.push((view_name, core.subscribe(view_name.into(), None, listener)));
    }
    if first_attach {
        trigger_auxiliary_observes(core);
    }
}

/// Reads all pages of `view_name` (optionally scoped to `subject`), merging rows and coverage.
pub(crate) fn read_full_view(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
) -> Result<ViewPage, Box<CoreError>> {
    read_full_view_paged(core, view_name, subject, None, None)
}

/// Reads all pages of `view_name` with an optional row/byte page budget, merging rows and coverage.
///
/// On live reads (`!first.cached`), any failure on continuation pages `2..N` or exhaustion of
/// `MAX_CURSOR_RESTARTS` returns `Err` instead of a truncated partial snapshot so callers never
/// overwrite complete View state with a partial page.
pub(crate) fn read_full_view_paged(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    rows_per_page: Option<u32>,
    bytes_per_page: Option<u32>,
) -> Result<ViewPage, Box<CoreError>> {
    for attempt in 0..=MAX_CURSOR_RESTARTS {
        let first = fetch_single_page(
            core,
            view_name,
            subject,
            None,
            rows_per_page,
            bytes_per_page,
        )?;
        let first_cached = first.cached;
        let (merged, moved) = collect_remaining_pages(
            core,
            view_name,
            subject,
            first,
            rows_per_page,
            bytes_per_page,
        )?;
        if !moved {
            return Ok(merged);
        }
        if attempt == MAX_CURSOR_RESTARTS {
            if !first_cached {
                return Err(Box::new(CoreError::Protocol {
                    detail: format!(
                        "view {view_name} cursor moved across {MAX_CURSOR_RESTARTS} restart(s); refusing truncated partial snapshot"
                    ),
                }));
            }
            return Ok(merged);
        }
    }
    Err(Box::new(CoreError::Protocol {
        detail: format!("view {view_name} pagination exhausted without a consistent snapshot"),
    }))
}

/// Completes a `ViewPage` delivered by `StreamListener::on_snapshot` when `continuation` is set.
///
/// On live snapshots, returns `Err` if continuation pagination fails or exhausts restarts so the
/// caller skips applying a truncated partial page.
pub(crate) fn complete_view_page(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    first_page: ViewPage,
) -> Result<ViewPage, Box<CoreError>> {
    if first_page.continuation.is_none() {
        return Ok(first_page);
    }
    let first_cached = first_page.cached;
    let (merged, moved) =
        collect_remaining_pages(core, view_name, subject, first_page, None, None)?;
    if moved {
        match read_full_view(core, view_name, subject) {
            Ok(full) => Ok(full),
            Err(err) if !first_cached => Err(err),
            Err(_) => Ok(merged),
        }
    } else {
        Ok(merged)
    }
}

/// Returns true for Views that support cross-context human overviews (`?all_contexts=1`).
fn supports_all_contexts(view_name: &str) -> bool {
    matches!(view_name, "machines" | "endpoints" | "issues")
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
        None if supports_all_contexts(view_name) => {
            let mut args = HashMap::new();
            args.insert("all_contexts".to_owned(), "1".to_owned());
            match core.view_with(view_name.to_owned(), args, cursor.clone(), rows, bytes) {
                Ok(page) => Ok(page),
                // Graceful fallback when talking to an older swd that rejects `all_contexts`.
                Err(CoreError::Refused { .. }) => core
                    .view(view_name.to_owned(), cursor, rows, bytes)
                    .map_err(Box::new),
                Err(err) => Err(Box::new(err)),
            }
        }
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
) -> Result<(ViewPage, bool), Box<CoreError>> {
    if first.continuation.is_none() {
        return Ok((first, false));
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
        let page = match fetch_single_page(
            core,
            view_name,
            subject,
            Some(cursor),
            rows_per_page,
            bytes_per_page,
        ) {
            Ok(p) => p,
            Err(err) => {
                if !first_cached {
                    return Err(err);
                }
                break;
            }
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

    Ok((merge_view_pages(pages), cursor_moved))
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

    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test proxy thread injects deterministic page-2 faults in front of FakeDaemon and is joined before exit"
    )]
    fn live_page_two_failure_and_cursor_exhaustion_return_err_not_partial_page() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture_path = fixture_root.join("client-s1.yaml");
        let fixture = load_client_fixture(fixture_path.display().to_string())
            .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix("sw-p2err-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let real_sock = dir.path().join("real.sock");
        let proxy_sock = dir.path().join("proxy.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            real_sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");

        let providers_body = json!({
            "contract_version": 9,
            "view": "providers",
            "cursor": "dmn_01linux:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000010",
            "arguments": {},
            "budget": { "bytes": 16384, "rows": 2 },
            "contradictions": [],
            "coverage": [],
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

        // mode 0 = fail page 2 (HTTP 500); mode 1 = advance journal before every page 2.
        let mode = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let listener = UnixListener::bind(&proxy_sock).expect("bind proxy socket");
        let proxy_real = real_sock.clone();
        let proxy_fake = fake.clone();
        let proxy_mode = mode.clone();
        let proxy_stop = stop.clone();
        let handle = std::thread::Builder::new()
            .name("views-page2-fault-proxy".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if proxy_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut client) = incoming else { break };
                    let mut req_bytes = Vec::new();
                    let mut reader = BufReader::new(&client);
                    let mut first_line = String::new();
                    if reader.read_line(&mut first_line).unwrap_or(0) == 0 {
                        continue;
                    }
                    req_bytes.extend_from_slice(first_line.as_bytes());
                    let mut content_len: usize = 0;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                        req_bytes.extend_from_slice(line.as_bytes());
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                    }
                    if content_len > 0 {
                        use std::io::Read;
                        let mut body = vec![0u8; content_len];
                        if reader.read_exact(&mut body).is_ok() {
                            req_bytes.extend_from_slice(&body);
                        }
                    }
                    drop(reader);

                    let is_page2 = first_line.contains("/v1/views/providers")
                        && first_line.contains("cursor=");
                    if is_page2 && proxy_mode.load(Ordering::Acquire) == 0 {
                        let err_body = json!({
                            "contract_version": 9,
                            "error": {
                                "code": "failed",
                                "reason": "SW_PAGE_FAIL",
                                "message": "simulated page 2 failure"
                            }
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            err_body.len(),
                            err_body
                        );
                        drop(client.write_all(resp.as_bytes()));
                        continue;
                    }
                    if is_page2 && proxy_mode.load(Ordering::Acquire) == 1 {
                        proxy_fake.advance_journal(1);
                    }
                    if let Ok(mut upstream) = UnixStream::connect(&proxy_real) {
                        drop(upstream.write_all(&req_bytes));
                        drop(std::io::copy(&mut upstream, &mut client));
                    }
                }
            })
            .expect("spawn fault proxy");

        let cfg = make_core_config(proxy_sock.display().to_string(), &store);
        let core = Core::new(cfg).expect("open core");

        // 1) Page-2 fetch error on a live read MUST return Err instead of partial page 1.
        let err = read_full_view_paged(&core, "providers", None, Some(2), None)
            .expect_err("page-2 failure must return Err");
        assert!(
            matches!(*err, CoreError::Refused { .. }),
            "expected Refused error from page-2 failure, got {err:?}"
        );

        // 2) Exhausting MAX_CURSOR_RESTARTS on a live read MUST return Err instead of partial page 1.
        // Seed one operation so FakeDaemon::advance_journal increments the daemon cursor sequence.
        core.submit(
            sw_names::MACHINE_START_V1.into(),
            json!({ "machine": "apple/int-9299" }).to_string(),
            None,
        )
        .expect("seed operation for advance_journal");
        mode.store(1, Ordering::Release);
        let err = read_full_view_paged(&core, "providers", None, Some(2), None)
            .expect_err("exhausted cursor restarts must return Err");
        assert!(
            matches!(*err, CoreError::Protocol { .. }),
            "expected Protocol error after cursor restart exhaustion, got {err:?}"
        );

        // 3) complete_view_page on a live page 1 when the daemon drops before page 2 MUST return Err.
        let page1 = core
            .view("providers".into(), None, Some(2), None)
            .expect("live page 1");
        assert!(!page1.cached && page1.continuation.is_some());
        stop.store(true, Ordering::Release);
        drop(UnixStream::connect(&proxy_sock));
        handle.join().expect("join fault proxy");
        drop(std::fs::remove_file(&proxy_sock));
        fake.stop();
        let err = complete_view_page(&core, "providers", None, page1)
            .expect_err("complete_view_page must return Err when page 2 fails on a live snapshot");
        assert!(
            matches!(*err, CoreError::Unreachable { .. }),
            "expected Unreachable error on dropped page 2, got {err:?}"
        );
    }
}
