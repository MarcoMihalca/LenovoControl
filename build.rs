use embed_manifest::manifest::{DpiAwareness, ExecutionLevel};
use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=LENOVO_EMBED_UAC");
    println!("cargo:rerun-if-env-changed=LOQ_EMBED_UAC");

    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let is_release = std::env::var("PROFILE").as_deref() == Ok("release");
        let new_uac = std::env::var("LENOVO_EMBED_UAC").ok();
        let legacy_uac = std::env::var("LOQ_EMBED_UAC").ok();
        if legacy_uac.is_some() {
            println!("cargo:warning=LOQ_EMBED_UAC is deprecated; use LENOVO_EMBED_UAC instead.");
        }
        let force_uac =
            new_uac.as_deref() == Some("1") || legacy_uac.as_deref() == Some("1");

        // Embed requireAdministrator on release builds (or when LENOVO_EMBED_UAC=1),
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
            if is_release || force_uac {
                panic!("Failed to embed Windows manifest: {err}");
            }
            println!("cargo:warning=Failed to embed Windows manifest: {err}");
        }
    }
}
