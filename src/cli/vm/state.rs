//! What rune keeps about each VM beside the VM tool's own record: the lock
//! that serializes its starts and stops, the digest of the configuration it
//! created (`created`) and that readiness passed with (`prepared`), the mark
//! of a printed pairing code (`paired`), and the reason of a hold (`held`),
//! which keeps the supervisor job from starting the VM.

use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rune::error::{Error, ErrorKind};

/// How long a command waits for another start or stop of the same VM.
const LOCK_WAIT: Duration = Duration::from_mins(20);
const LOCK_STEP: Duration = Duration::from_millis(200);

fn folder() -> Result<PathBuf, Error> {
    Ok(crate::cli::state::dir()?.join("vm"))
}

/// The held lock of one VM: the operating system's file lock on
/// `<name>.lock`, which holds while this process lives and goes with it,
/// however long a start takes.
pub(crate) struct Lock {
    _file: File,
}

/// Take the lock of the VM `name`, or fail when another start or stop
/// holds it past the wait.
pub(crate) fn lock(name: &str) -> Result<Lock, Error> {
    let folder = folder()?;
    let path = folder.join(format!("{name}.lock"));
    let failed = |error: std::io::Error| {
        Error::new(
            ErrorKind::Io,
            format!("cannot open {}: {error}", path.display()),
        )
    };
    std::fs::create_dir_all(&folder).map_err(failed)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(failed)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Lock { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                std::thread::sleep(LOCK_STEP);
            }
            Err(_) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    format!("another start or stop of the VM {name} still runs"),
                )
                .with_code("vm.locked"));
            }
        }
    }
}

fn file(id: &str, kind: &str) -> Result<PathBuf, Error> {
    Ok(folder()?.join(format!("{id}.{kind}")))
}

fn read(id: &str, kind: &str) -> Result<Option<String>, Error> {
    let path = file(id, kind)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text.trim().to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::new(
            ErrorKind::Io,
            format!("cannot read {}: {error}", path.display()),
        )),
    }
}

fn write(id: &str, kind: &str, text: &str) -> Result<(), Error> {
    let path = file(id, kind)?;
    let failed = |error: std::io::Error| {
        Error::new(
            ErrorKind::Io,
            format!("cannot write {}: {error}", path.display()),
        )
    };
    std::fs::create_dir_all(folder()?).map_err(failed)?;
    std::fs::write(&path, format!("{text}\n")).map_err(failed)
}

/// The digest of the configuration that rune created the instance with.
pub(crate) fn created(id: &str) -> Result<Option<String>, Error> {
    read(id, "created")
}

pub(crate) fn set_created(id: &str, digest: &str) -> Result<(), Error> {
    write(id, "created", digest)
}

/// Whether a pairing code was printed after the keys were placed.
pub(crate) fn paired(id: &str) -> Result<bool, Error> {
    Ok(read(id, "paired")?.is_some())
}

pub(crate) fn set_paired(id: &str) -> Result<(), Error> {
    write(id, "paired", "a pairing code was printed")
}

/// The digest of the configuration that readiness passed with.
pub(crate) fn prepared(id: &str) -> Result<Option<String>, Error> {
    read(id, "prepared")
}

pub(crate) fn set_prepared(id: &str, digest: &str) -> Result<(), Error> {
    write(id, "prepared", digest)
}

/// The reason of a hold, when the VM is held.
pub(crate) fn held(id: &str) -> Result<Option<String>, Error> {
    read(id, "held")
}

pub(crate) fn hold(id: &str, reason: &str) -> Result<(), Error> {
    write(id, "held", reason)
}

pub(crate) fn release(id: &str) -> Result<(), Error> {
    let path = file(id, "held")?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::new(
            ErrorKind::Io,
            format!("cannot remove {}: {error}", path.display()),
        )),
    }
}
