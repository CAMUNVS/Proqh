use anyhow::Result;
use auto_launch::{AutoLaunch, AutoLaunchBuilder};

const APP_NAME: &str = "Proqh";

fn build() -> Result<AutoLaunch> {
    let exe = std::env::current_exe()?;
    let al = AutoLaunchBuilder::new()
        .set_app_name(APP_NAME)
        .set_app_path(&exe.to_string_lossy())
        .build()?;
    Ok(al)
}

/// 设置开机自启
pub fn set_enabled(enable: bool) -> Result<()> {
    let al = build()?;
    if enable {
        al.enable()?;
    } else {
        al.disable()?;
    }
    Ok(())
}

/// 查询是否已开启自启
pub fn is_enabled() -> Result<bool> {
    Ok(build()?.is_enabled()?)
}
