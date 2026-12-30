//! Gives the programs their icon and the details Windows shows under Properties.

fn main() {
    println!("cargo:rerun-if-changed=package/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("package/icon.ico").set("ProductName", "MyAI").set("FileDescription", "MyAI");
        r.compile().expect("the icon could not be added");
    }
}
