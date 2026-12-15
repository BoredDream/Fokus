fn main() {
    // Optional local-build injection for the feedback inbox (defaults to the
    // public placeholder feedback@example.com when unset).
    println!("cargo:rerun-if-env-changed=FOKUS_FEEDBACK_EMAIL");
    // The Slint UI targets Android. Host builds only compile the pure modules so
    // `cargo test` stays fast and does not require the Android toolchain.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        slint_build::compile_with_config(
            "ui/app.slint",
            slint_build::CompilerConfiguration::new().with_edition((1, 19)),
        )
        .expect("Slint build failed");
    }
}
