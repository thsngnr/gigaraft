// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! The version number stands in three files. They must agree, because the sites, the Store and
//! the tags of the source code all show it.

#[test]
fn every_part_has_the_same_version() {
    let app = concat!(env!("CARGO_MANIFEST_DIR"), "/../../app/");
    let version = env!("CARGO_PKG_VERSION");
    let package = std::fs::read_to_string(format!("{app}Package.appxmanifest")).unwrap();
    assert!(package.contains(&format!("Version=\"{version}.0\"")), "Package.appxmanifest");
    let window = std::fs::read_to_string(format!("{app}App.csproj")).unwrap();
    assert!(window.contains(&format!("<Version>{version}</Version>")), "App.csproj");
}
