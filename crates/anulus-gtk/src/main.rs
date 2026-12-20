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
mod syntax;
mod views;
mod window;
mod worker;

#[cfg(test)]
mod tests;

use gtk4::{gio, prelude::*};
use i18n::{Key, text};
use std::{cell::RefCell, env, path::PathBuf, process::ExitCode, rc::Rc};

#[derive(Clone)]
struct Options {
    config: PathBuf,
    home: PathBuf,
    color: libadwaita::ColorScheme,
}

impl Options {
    fn parse() -> Option<Self> {
        let home = PathBuf::from(env::var_os("HOME")?);
        let mut config = None;
        let mut color = libadwaita::ColorScheme::Default;
        let mut args = env::args_os().skip(1);
        while let Some(arg) = args.next() {
            match arg.to_str()? {
                "--config" if config.is_none() => config = Some(args.next()?.into()),
                "--color-scheme" if color == libadwaita::ColorScheme::Default => {
                    color = match args.next()?.to_str()? {
                        "light" => libadwaita::ColorScheme::ForceLight,
                        "dark" => libadwaita::ColorScheme::ForceDark,
                        _ => return None,
                    };
                }
                _ => return None,
            }
        }
        let config = config.unwrap_or_else(|| {
            env::var_os("XDG_CONFIG_HOME")
                .map_or_else(|| home.join(".config"), PathBuf::from)
                .join("anulus")
                .join(text(Key::DefaultConfigLabel))
        });
        Some(Self {
            config,
            home,
            color,
        })
    }
}

fn main() -> ExitCode {
    if env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|arg| arg.to_str())
        == Some("--help")
    {
        println!("{}", text(Key::CliUsage));
        return ExitCode::SUCCESS;
    }
    let Some(options) = Options::parse() else {
        eprintln!("{}", text(Key::CliUsage));
        return ExitCode::FAILURE;
    };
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
