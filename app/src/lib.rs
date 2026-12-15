//! Fokus Android client entry point.
//!
//! This initial slice renders the mock home list from the confirmed visual
//! reference. Networking, detail navigation, settings and persistence arrive
//! in later iterations.

slint::include_modules!();

mod mock;

use std::rc::Rc;

use slint::{ModelRc, VecModel};

/// Build the app window from the current mock data.
///
/// Kept separate from `android_main` so it can also be reused by future
/// desktop previews or tests.
pub fn create_app() -> Result<AppWindow, slint::PlatformError> {
    let ui = AppWindow::new()?;
    let articles = mock::home_articles();
    ui.set_articles(ModelRc::from(Rc::new(VecModel::from(articles))));
    Ok(ui)
}

pub fn run_app() -> Result<(), slint::PlatformError> {
    let ui = create_app()?;
    ui.run()
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    slint::android::init(app).expect("failed to initialise the Slint Android backend");
    if let Err(error) = run_app() {
        eprintln!("Fokus: Slint event loop failed: {error}");
    }
}
