//! Session-oriented ACP and Codex app-server clients over bounded stdio.
mod environment;
mod model;
mod protocol;
mod runtime;
mod signal;
mod transport;
mod wire;

pub use environment::{Environment, EnvironmentSummary, build_environment};
pub use model::*;
pub use runtime::{AgentRuntime, Clock, EventReceiver, SessionHandle};
pub use signal::{
    TerminationSignalGuard, is_path_writable, open_char_device_nofollow, open_directory_nofollow,
    open_regular_file_nofollow, open_regular_file_nonblocking,
    run_interactive_command_ignoring_sigint,
};
pub use transport::{ProcessTransport, Transport, TransportEvent, TransportFactory};
