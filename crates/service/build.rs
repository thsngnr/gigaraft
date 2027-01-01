// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Gives the service the name and icon of the program. Windows shows both in its messages
//! and in the Task Manager.

fn main() {
    let icon = "../../app/Assets/Gigaraft.ico";
    println!("cargo:rerun-if-changed={icon}");
    println!("cargo:rerun-if-changed=build.rs");
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon(icon).set("FileDescription", "Gigaraft").set("ProductName", "Gigaraft");
    resource.compile().expect("the resource compiler of the Windows SDK is needed");
}
