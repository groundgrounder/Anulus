#![forbid(unsafe_code)]

mod chat;
mod editor;
mod i18n;
mod location;
mod markdown;
mod prefs;
mod settings;
mod sidebar;
mod stage;
mod stats;
mod stats_analytics;
mod stats_charts;
mod syntax;
mod sys_env;
mod views;
mod window;
mod worker;

#[cfg(test)]
mod tests;

use gtk4::{gio, prelude::*};
use i18n::{Key, Locale, text};
use std::{cell::RefCell, env, ffi::OsString, path::PathBuf, process::ExitCode, rc::Rc};

#[derive(Clone, Debug, Eq, PartialEq)]
struct Options {
    config: PathBuf,
    home: PathBuf,
    color: libadwaita::ColorScheme,
}

impl Options {
    fn parse() -> Option<(Self, Option<Locale>)> {
        let home = PathBuf::from(env::var_os("HOME")?);
        let xdg_config = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let args: Vec<OsString> = env::args_os().skip(1).collect();
        Self::parse_from_args(&args, home, xdg_config)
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
                .join(text(Key::DefaultConfigLabel))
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
    let Some((options, lang)) = Options::parse() else {
        i18n::set_locale(i18n::detect_system_locale());
        eprintln!("{}", text(Key::CliUsage));
        return ExitCode::FAILURE;
    };
    i18n::set_locale(lang.unwrap_or_else(i18n::detect_system_locale));
    let app = libadwaita::Application::builder()
        .application_id("io.github.groundgrounder.Anulus")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let state = Rc::new(RefCell::new(None::<Rc<window::Window>>));
    app.connect_activate({
        let state = state.clone();
        move |app| {
            if let Some(window) = state.borrow().as_ref() {
                window.present();
                return;
            }
            gtk4::Window::set_default_icon_name("io.github.groundgrounder.Anulus");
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
