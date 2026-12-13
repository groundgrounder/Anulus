mod bus;
mod pty;

use std::{error::Error, ffi::OsString, path::Path};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const USAGE: &str = "anulus-spike bus <socket> <registrations.json> <events.jsonl>\n\
anulus-spike mcp\n\
anulus-spike pty <capture-prefix> -- <program> [args...]";

fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("anulus-spike: {error}");
            std::process::exit(1);
        }
    }
}

fn run() -> Result<i32> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, socket, registrations, events] if command == "bus" => {
            bus::serve(socket.as_ref(), registrations.as_ref(), events.as_ref())?;
        }
        [command] if command == "mcp" => bus::mcp()?,
        [command, prefix, delimiter, program, args @ ..]
            if command == "pty" && delimiter == "--" =>
        {
            return pty::run(Path::new(prefix), program, args);
        }
        [flag] if flag == "--help" || flag == "-h" => println!("{USAGE}"),
        _ => return Err(USAGE.into()),
    }
    Ok(0)
}
