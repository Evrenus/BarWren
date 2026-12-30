fn main() {
    println!("cargo:rerun-if-changed=windows-app-manifest.xml");
    println!("cargo:rerun-if-changed=icons/icon.ico");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("icons/icon.ico")
        .set_manifest_file("windows-app-manifest.xml")
        .set("ProductName", "BarWren")
        // The Task Manager and the notification settings show this name.
        .set("FileDescription", "BarWren")
        .set("CompanyName", "BarWren contributors")
        .set("LegalCopyright", "Copyright (c) 2026 BarWren contributors");
    resource
        .compile()
        .expect("the icon and the manifest could not be built");
}
