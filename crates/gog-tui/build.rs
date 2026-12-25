//! Gives gogtty.exe its icon and a description.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    println!("cargo::rerun-if-changed=../../assets/gogtty.ico");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../assets/gogtty.ico")
        .set("ProductName", "gogtty")
        .set("FileDescription", "gogtty")
        .set("LegalCopyright", "GPL-3.0-or-later");
    // It works without them, too.
    if let Err(e) = resource.compile() {
        println!("cargo::warning=gogtty.exe gets no icon: {e}");
    }
}
