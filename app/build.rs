fn main() {
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new().with_edition((1, 19)),
    )
    .expect("Slint build failed");
}
