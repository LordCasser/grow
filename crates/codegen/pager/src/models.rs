//! `grow models` subcommand.

use anyhow::Result;
use grow_runtime::config::RuntimeConfig;

pub async fn list_available_models() -> Result<()> {
    let cwd = std::env::current_dir().ok();
    let cfg = RuntimeConfig::load(cwd.as_deref())
        .map_err(|e| anyhow::anyhow!("Failed to load configuration: {e}"))?;

    if let Some(ref def) = cfg.default_model {
        println!("Default model: {def}");
    } else {
        println!("Default model: (unset)");
    }
    println!();
    println!("Available models:");
    if cfg.models.is_empty() {
        println!("  (none configured in ~/.grow/config.toml)");
        return Ok(());
    }
    for key in cfg.models.keys() {
        if cfg.default_model.as_deref() == Some(key.as_str()) {
            println!("  * {key} (default)");
        } else {
            println!("  - {key}");
        }
    }

    Ok(())
}
