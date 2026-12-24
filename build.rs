use embed_manifest::manifest::{DpiAwareness, ExecutionLevel};
use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=LOQ_EMBED_UAC");

    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let is_release = std::env::var("PROFILE").as_deref() == Ok("release");
        let force_uac = std::env::var("LOQ_EMBED_UAC").as_deref() == Ok("1");

        // Embed requireAdministrator on release builds (or when LOQ_EMBED_UAC=1),
        // keeping `cargo test` runnable without UAC elevation during development.
        let level = if is_release || force_uac {
            ExecutionLevel::RequireAdministrator
        } else {
            ExecutionLevel::AsInvoker
        };

        let manifest = new_manifest("LenovoControl.App")
            .requested_execution_level(level)
            .dpi_awareness(DpiAwareness::PerMonitorV2);

        if let Err(err) = embed_manifest(manifest) {
            println!("cargo:warning=Failed to embed Windows manifest: {err}");
        }
    }
}
