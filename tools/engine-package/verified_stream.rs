//! Linux and Windows test peer for verified_stream.py. No engine path or launch command.

use std::fs::File;
use std::io::{self, Read};
#[cfg(unix)]
use std::os::fd::AsFd;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(windows)]
use std::os::windows::io::AsHandle;

fn main() -> io::Result<()> {
    let instance = std::env::args().nth(1).expect("host instance digest");
    // Duplicating stdin shares the file cursor with the confirming host.
    #[cfg(unix)]
    let mut file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    #[cfg(windows)]
    let mut file = File::from(io::stdin().as_handle().try_clone_to_owned()?);
    let meta = file.metadata()?;
    assert!(meta.is_file());
    let mut bytes = Vec::new();
    (&mut file).take(5).read_to_end(&mut bytes)?;
    if bytes != b"data" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected fixture",
        ));
    }
    #[cfg(unix)]
    println!("{instance} {} {}", meta.dev(), meta.ino());
    #[cfg(windows)]
    {
        use std::io::Write;
        println!("{instance}");
        if std::env::args().nth(2).as_deref() == Some("--stall") {
            io::stdout().flush()?;
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    }
    Ok(())
}
