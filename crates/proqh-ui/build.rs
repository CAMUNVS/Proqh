fn main() {
    println!("cargo:rerun-if-changed=../../assets/proqh.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        // 资源 ID 固定为 1：gpui 的 Windows 后端用 LoadImageW(module, 1) 取窗口/任务栏图标
        res.set_icon("../../assets/proqh.ico");
        res.set("ProductName", "Proqh");
        res.set("FileDescription", "Proqh 程序自动化工作台");
        res.set("LegalCopyright", "");
        if let Err(e) = res.compile() {
            println!("cargo:warning=图标资源嵌入失败：{e}");
        }
    }
}
