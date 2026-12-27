use embed_manifest::manifest::ExecutionLevel;
use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        // Reading the disk layout needs administrator rights, so Windows asks
        // for them when the program is double-clicked.
        embed_manifest(
            new_manifest("Ezmv.Planner")
                .requested_execution_level(ExecutionLevel::RequireAdministrator),
        )
        .expect("unable to embed the manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
