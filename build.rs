fn main() {
    println!("cargo:rerun-if-changed=assets/kinectic.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/kinectic.ico");
        res.set("ProductName", "Kinectic");
        res.set("FileDescription", "Kinectic 3D scanner");
        res.compile()
            .expect("Windows SDK resource compiler required");
    }
}
