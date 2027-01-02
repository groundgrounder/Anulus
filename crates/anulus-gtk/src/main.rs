#![forbid(unsafe_code)]

mod chat;
mod editor;
mod i18n;
mod location;
mod markdown;
mod palette;
mod prefs;
mod selection;
mod settings;
mod sidebar;
mod stage;
mod stats;
mod stats_analytics;
mod stats_charts;
mod syntax;
mod sys_env;
mod tray;
mod ui;
mod views;
mod window;
mod worker;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_federation;

use gtk4::{gio, prelude::*};
use i18n::{Key, Locale, text};
use std::{cell::RefCell, env, ffi::OsString, path::PathBuf, process::ExitCode, rc::Rc};

const DEFAULT_CONFIG_FILENAME: &str = "config.toml";

#[cfg(any(test, feature = "automation"))]
pub(crate) fn is_isolated_test_env() -> bool {
    env::var("ANULUS_GTK_ISOLATED_TEST").as_deref() == Ok("1")
}

pub(crate) fn should_use_single_instance(has_explicit_config: bool, isolated_test: bool) -> bool {
    !has_explicit_config && !isolated_test
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Options {
    config: PathBuf,
    home: PathBuf,
    color: libadwaita::ColorScheme,
}

impl Options {
    fn parse_cli() -> Option<(Self, Option<Locale>, bool)> {
        let home = PathBuf::from(env::var_os("HOME")?);
        let xdg_config = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let args: Vec<OsString> = env::args_os().skip(1).collect();
        let has_explicit_config = args.iter().any(|arg| arg.to_str() == Some("--config"));
        let (options, lang) = Self::parse_from_args(&args, home, xdg_config)?;
        Some((options, lang, has_explicit_config))
    }

    fn parse_from_args(
        args: &[OsString],
        home: PathBuf,
        xdg_config: Option<PathBuf>,
    ) -> Option<(Self, Option<Locale>)> {
        let mut config = None;
        let mut color = libadwaita::ColorScheme::Default;
        let mut lang = None;
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            match arg.to_str()? {
                "--config" if config.is_none() => config = Some(PathBuf::from(iter.next()?)),
                "--color-scheme" if color == libadwaita::ColorScheme::Default => {
                    color = match iter.next()?.to_str()? {
                        "light" => libadwaita::ColorScheme::ForceLight,
                        "dark" => libadwaita::ColorScheme::ForceDark,
                        _ => return None,
                    };
                }
                "--lang" if lang.is_none() => {
                    lang = Some(i18n::parse_lang_arg(iter.next()?.to_str()?)?);
                }
                _ => return None,
            }
        }
        let config = config.unwrap_or_else(|| {
            xdg_config
                .unwrap_or_else(|| home.join(".config"))
                .join("anulus")
                .join(DEFAULT_CONFIG_FILENAME)
        });
        Some((
            Self {
                config,
                home,
                color,
            },
            lang,
        ))
    }
}

fn main() -> ExitCode {
    if env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|arg| arg.to_str())
        == Some("--help")
    {
        i18n::set_locale(i18n::detect_system_locale());
        println!("{}", text(Key::CliUsage));
        return ExitCode::SUCCESS;
    }
    let Some((options, lang, has_explicit_config)) = Options::parse_cli() else {
        i18n::set_locale(i18n::detect_system_locale());
        eprintln!("{}", text(Key::CliUsage));
        return ExitCode::FAILURE;
    };
    i18n::set_locale(lang.unwrap_or_else(i18n::detect_system_locale));
    #[cfg(any(test, feature = "automation"))]
    let isolated_test = is_isolated_test_env();
    #[cfg(not(any(test, feature = "automation")))]
    let isolated_test = false;
    let flags = if should_use_single_instance(has_explicit_config, isolated_test) {
        gio::ApplicationFlags::empty()
    } else {
        gio::ApplicationFlags::NON_UNIQUE
    };
    let app = libadwaita::Application::builder()
        .application_id(tray::APP_ID)
        .flags(flags)
        .build();
    let state = Rc::new(RefCell::new(None::<Rc<window::Window>>));
    app.connect_activate({
        let state = state.clone();
        move |app| {
            if let Some(window) = state.borrow().as_ref() {
                window.restore_from_background();
                return;
            }
            gtk4::Window::set_default_icon_name(tray::APP_ID);
            let window = window::Window::new(app, options.clone());
            window.present();
            *state.borrow_mut() = Some(window);
        }
    });
    app.connect_shutdown(move |_| {
        state.borrow_mut().take();
    });
    let code = app.run_with_args(&["anulus-gtk"]);
    ExitCode::from(code.get())
}
