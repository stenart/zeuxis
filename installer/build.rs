// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let icon = root.join("native/zeuxis.ico");
    let manifest = root.join("native/zeuxis.manifest");
    for path in [&icon, &manifest] {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let mut rc = winresource::WindowsResource::new();
    if let Some(sdk) = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .find(|d| d.join("rc.exe").is_file())
    {
        rc.set_toolkit_path(sdk.to_str().unwrap());
    }
    println!("cargo:rerun-if-changed=setup.rc");
    rc.append_rc_content(include_str!("setup.rc"));
    rc.set_icon(icon.to_str().unwrap())
        .set("ProductName", "Zeuxis")
        .set("FileDescription", "Zeuxis Setup")
        .compile()
        .unwrap();
    println!("cargo:rustc-link-arg-bin=zeuxis-setup=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=zeuxis-setup=/MANIFESTINPUT:{}",
        manifest.display()
    );
}
