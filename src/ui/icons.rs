//! Minimal 16×16 vector icons for navigation, machine controls, and actions.

use rune::Icon;

pub(crate) static BRAND: Icon = Icon {
    name: "sw-brand",
    view: 24.0,
    body: r#"<path d="M13 4H8a4 4 0 0 0-4 4v8a4 4 0 0 0 4 4h8a4 4 0 0 0 4-4v-5M12 12l7.25-7.25" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="12" cy="12" r="2.6" fill="currentColor"/><circle cx="19.25" cy="4.75" r="1.75" fill="currentColor"/>"#,
};

pub(crate) static OVERVIEW: Icon = Icon {
    name: "sw-overview",
    view: 16.0,
    body: r#"<rect x="2" y="2" width="5" height="5" rx="1" stroke="currentColor" stroke-width="1.35" fill="none"/><rect x="9" y="2" width="5" height="5" rx="1" stroke="currentColor" stroke-width="1.35" fill="none"/><rect x="2" y="9" width="5" height="5" rx="1" stroke="currentColor" stroke-width="1.35" fill="none"/><rect x="9" y="9" width="5" height="5" rx="1" stroke="currentColor" stroke-width="1.35" fill="none"/>"#,
};

pub(crate) static MACHINES: Icon = Icon {
    name: "sw-machines",
    view: 16.0,
    body: r#"<rect x="2" y="2.5" width="12" height="4.5" rx="1" stroke="currentColor" stroke-width="1.35" fill="none"/><rect x="2" y="9" width="12" height="4.5" rx="1" stroke="currentColor" stroke-width="1.35" fill="none"/><circle cx="4.75" cy="4.75" r="0.85" fill="currentColor"/><circle cx="4.75" cy="11.25" r="0.85" fill="currentColor"/>"#,
};

pub(crate) static VPN: Icon = Icon {
    name: "sw-vpn",
    view: 16.0,
    body: r#"<path d="M8 1.75L13.25 4V7.75C13.25 11.1 11 13.65 8 14.5C5 13.65 2.75 11.1 2.75 7.75V4L8 1.75Z" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static OPERATIONS: Icon = Icon {
    name: "sw-operations",
    view: 16.0,
    body: r#"<path d="M2 8.25H4.75L6.5 3.5L9.25 12.5L11.25 8.25H14" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static SETTINGS: Icon = Icon {
    name: "sw-settings",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.25" stroke="currentColor" stroke-width="1.35" fill="none"/><path d="M8 2V3.6M8 12.4V14M2 8H3.6M12.4 8H14M3.75 3.75L4.9 4.9M11.1 11.1L12.25 12.25M12.25 3.75L11.1 4.9M4.9 11.1L3.75 12.25" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub(crate) static PLAY: Icon = Icon {
    name: "sw-play",
    view: 16.0,
    body: r#"<path d="M4.5 3.25L12.5 8L4.5 12.75V3.25Z" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static STOP: Icon = Icon {
    name: "sw-stop",
    view: 16.0,
    body: r#"<rect x="4" y="4" width="8" height="8" rx="1.2" stroke="currentColor" stroke-width="1.35" fill="none"/>"#,
};

pub(crate) static REFRESH: Icon = Icon {
    name: "sw-refresh",
    view: 16.0,
    body: r#"<path d="M13 8A5 5 0 1 1 11.5 4.4M13 2.5V5.25H10.25" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static PLUS: Icon = Icon {
    name: "sw-plus",
    view: 16.0,
    body: r#"<path d="M8 3.25V12.75M3.25 8H12.75" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

pub(crate) static TRASH: Icon = Icon {
    name: "sw-trash",
    view: 16.0,
    body: r#"<path d="M3 4.5H13M6 4.5V3.25C6 2.84 6.34 2.5 6.75 2.5H9.25C9.66 2.5 10 2.84 10 3.25V4.5M4.5 4.5L5.2 12.5C5.25 13.06 5.72 13.5 6.28 13.5H9.72C10.28 13.5 10.75 13.06 10.8 12.5L11.5 4.5" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static EXTERNAL: Icon = Icon {
    name: "sw-external",
    view: 16.0,
    body: r#"<path d="M9.5 2.5H13.5V6.5M13.5 2.5L7.5 8.5M12 9.5V12.5C12 13.05 11.55 13.5 11 13.5H3.5C2.95 13.5 2.5 13.05 2.5 12.5V5C2.5 4.45 2.95 4 3.5 4H6.5" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static COPY: Icon = Icon {
    name: "sw-copy",
    view: 16.0,
    body: r#"<rect x="5.5" y="5.5" width="8" height="8" rx="1.2" stroke="currentColor" stroke-width="1.35" fill="none"/><path d="M10.5 5.5V3.5C10.5 2.95 10.05 2.5 9.5 2.5H3.5C2.95 2.5 2.5 2.95 2.5 3.5V9.5C2.5 10.05 2.95 10.5 3.5 10.5H5.5" stroke="currentColor" stroke-width="1.35" fill="none"/>"#,
};

pub(crate) static CHECK: Icon = Icon {
    name: "sw-check",
    view: 16.0,
    body: r#"<path d="M3.25 8.5L6.5 11.75L12.75 4.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static TERMINAL: Icon = Icon {
    name: "sw-terminal",
    view: 16.0,
    body: r#"<rect x="2" y="3" width="12" height="10" rx="1.5" stroke="currentColor" stroke-width="1.35" fill="none"/><path d="M4.75 6.5L7 8.25L4.75 10M8.25 10H11" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(crate) static CHEVRON_DOWN: Icon = Icon {
    name: "sw-chevron-down",
    view: 16.0,
    body: r#"<path d="M4.5 6.25L8 9.75L11.5 6.25" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static CHEVRON_RIGHT: Icon = Icon {
    name: "sw-chevron-right",
    view: 16.0,
    body: r#"<path d="M6.25 4.5L9.75 8L6.25 11.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static SHARING: Icon = Icon {
    name: "sw-sharing",
    view: 16.0,
    body: r#"<circle cx="12" cy="3.5" r="1.75" stroke="currentColor" stroke-width="1.35" fill="none"/><circle cx="4" cy="8" r="1.75" stroke="currentColor" stroke-width="1.35" fill="none"/><circle cx="12" cy="12.5" r="1.75" stroke="currentColor" stroke-width="1.35" fill="none"/><path d="M5.6 7.1L10.4 4.4M5.6 8.9L10.4 11.6" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub(crate) static ROUTING: Icon = Icon {
    name: "sw-routing",
    view: 16.0,
    body: r#"<path d="M2.5 5H13.5M10.75 2.5L13.5 5L10.75 7.5M13.5 11H2.5M5.25 8.5L2.5 11L5.25 13.5" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub(crate) static SECRETS: Icon = Icon {
    name: "sw-secrets",
    view: 16.0,
    body: r#"<circle cx="5.5" cy="8" r="3" stroke="currentColor" stroke-width="1.35" fill="none"/><path d="M8.5 8H14M11.75 8V10.5M13.75 8V10" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub(crate) static UPDATES: Icon = Icon {
    name: "sw-updates",
    view: 16.0,
    body: r#"<path d="M8 2.25V10.25M4.75 7L8 10.25L11.25 7" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M2.75 11.5V12.5A1.25 1.25 0 0 0 4 13.75H12A1.25 1.25 0 0 0 13.25 12.5V11.5" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" fill="none"/>"#,
};

pub(crate) static DEVICES: Icon = Icon {
    name: "sw-devices",
    view: 16.0,
    body: r#"<rect x="1.75" y="3" width="7.25" height="6.5" rx="1.2" stroke="currentColor" stroke-width="1.35" fill="none"/><rect x="8.5" y="6.5" width="5.75" height="6.5" rx="1.2" stroke="currentColor" stroke-width="1.35" fill="none"/><path d="M4.25 11.75H6.75" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub(crate) static CLOSE: Icon = Icon {
    name: "sw-close",
    view: 16.0,
    body: r#"<path d="M4.25 4.25L11.75 11.75M11.75 4.25L4.25 11.75" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};
