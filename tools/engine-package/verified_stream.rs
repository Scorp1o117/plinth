//! Linux test peer for verified_stream.py. No engine path or launch command.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;

fn main() -> io::Result<()> {
    let instance = std::env::args().nth(1).expect("host instance digest");
    // dup shares the open file description and cursor with the confirming host.
    let file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let meta = file.metadata()?;
    let mut bytes = Vec::new();
    file.take(5).read_to_end(&mut bytes)?;
    if bytes != b"data" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected fixture",
        ));
    }
    println!("{instance} {} {}", meta.dev(), meta.ino());
    Ok(())
}
