//! Fokus Android client.
//!
//! Pure modules (model, Miniflux client, content parsing, settings/storage,
//! images) compile on the host for fast unit tests. The Slint UI and Android
//! entry point are compiled only for Android.

pub mod content;
pub mod images;
pub mod miniflux;
pub mod model;
pub mod settings;
pub mod storage;

#[cfg(target_os = "android")]
pub mod platform;

#[cfg(target_os = "android")]
slint::include_modules!();

#[cfg(target_os = "android")]
mod app_ui;

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    // The platform bridge needs the AndroidApp pointers before Slint consumes it.
    if let Err(error) = platform::init(&app) {
        eprintln!("Fokus: platform bridge init failed: {error}");
    }
    slint::android::init(app).expect("failed to initialise the Slint Android backend");
    if let Err(error) = app_ui::run_app() {
        eprintln!("Fokus: event loop failed: {error}");
    }
}
