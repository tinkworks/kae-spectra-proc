use std::{fmt, io};

/// Why the process table could not be read.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// Listing the processes failed (`proc_listallpids`, or reading `/proc`).
    List(io::Error),
    /// A live process's file could not be read, for a reason other than its exit or a refusal.
    Read {
        /// The process.
        pid: u32,
        /// The file under `/proc/<pid>/`.
        file: &'static str,
        /// What the read returned.
        source: io::Error,
    },
    /// A file under `/proc/<pid>/` did not have the expected shape.
    Parse {
        /// The process.
        pid: u32,
        /// The file under `/proc/<pid>/`.
        file: &'static str,
        /// What was wrong.
        reason: &'static str,
    },
    /// A system constant could not be read: the named `sysconf` value on Linux.
    System(&'static str),
    /// Neither macOS nor Linux.
    Unsupported,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List(e) => write!(f, "listing processes: {e}"),
            Self::Read { pid, file, source } => write!(f, "reading /proc/{pid}/{file}: {source}"),
            Self::Parse { pid, file, reason } => write!(f, "parsing /proc/{pid}/{file}: {reason}"),
            Self::System(name) => write!(f, "sysconf({name}) gave no usable value"),
            Self::Unsupported => f.write_str("the process table is read on macOS and Linux only"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::List(e) | Self::Read { source: e, .. } => Some(e),
            Self::Parse { .. } | Self::System(_) | Self::Unsupported => None,
        }
    }
}
