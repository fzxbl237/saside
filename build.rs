fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rerun-if-changed=assets/saside.rc");
        println!("cargo:rerun-if-changed=assets/saside.ico");
        // GPUI 的 Windows 窗口类从程序资源 ID 1 加载图标。
        embed_resource::compile("assets/saside.rc", embed_resource::ParamsIncludeDirs(["assets"]))
            .manifest_required()
            .expect("无法嵌入 SASIDE 图标");
    }
}
