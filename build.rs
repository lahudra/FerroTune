fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).unwrap();
    // The icon Explorer and the taskbar show. Needs rc.exe from the Windows SDK; without it the program still builds.
    println!("cargo:rerun-if-changed=ui/icons/app.ico");
    if let Err(e) = winresource::WindowsResource::new().set_icon("ui/icons/app.ico").compile() {
        println!("cargo:warning=no program icon: {e}");
    }
}
