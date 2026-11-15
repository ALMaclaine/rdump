//! Partial-name publication for single output artifacts (Rust-OE CLI-4).
//!
//! An artifact is rendered into a fresh sibling file named
//! `<destination>.<pid>-<counter>-<nanos>.partial`, created with `create_new` (`O_EXCL` on
//! Unix). Exclusive creation never opens a pre-existing file or follows a planted symlink, and
//! the unique name keeps concurrent writers apart. Only after rendering and flushing succeed is
//! the partial file renamed over the destination. On a render or flush failure the partial file
//! is left in place as the visibly incomplete artifact and any previous destination is kept.
//!
//! Same-filesystem rename is a naming step, not a durability guarantee: callers that need the
//! bytes on disk before the rename pass `sync = true`.

use anyhow::{Context, Result, anyhow};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many unique names to try before giving up on creating a partial file.
const CREATE_ATTEMPTS: u32 = 64;

/// Per-process sequence that keeps partial names unique within one process.
static PARTIAL_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Renders into a new partial sibling of `destination` and renames it into place on success.
///
/// # Errors
/// Fails if the partial file cannot be created, if `render` fails (the partial file is kept),
/// or if flushing, syncing, or renaming fails. Errors raised by writes to the output carry
/// context naming the partial file; other `render` errors are returned unchanged so their
/// classification is preserved.
pub(crate) fn publish(
    destination: &Path,
    sync: bool,
    render: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    let (file, partial) = create_partial(destination)?;
    let mut writer = ObservedWriter::new(BufWriter::new(file));
    let rendered = render(&mut writer);
    let write_failed = writer.write_failed();
    rendered.map_err(|err| {
        if write_failed {
            err.context(format!(
                "failed to write partial output {}",
                partial.display()
            ))
        } else {
            err
        }
    })?;
    let flushed = writer
        .into_inner()
        .into_inner()
        .map_err(io::IntoInnerError::into_error)
        .with_context(|| format!("failed to write partial output {}", partial.display()))?;
    if sync {
        flushed
            .sync_all()
            .with_context(|| format!("failed to flush partial output {}", partial.display()))?;
    }
    drop(flushed);
    fs::rename(&partial, destination).with_context(|| {
        format!(
            "failed to publish {} as {}",
            partial.display(),
            destination.display()
        )
    })
}

/// Exclusively creates a uniquely named partial sibling of `destination`.
fn create_partial(destination: &Path) -> Result<(File, PathBuf)> {
    for _ in 0..CREATE_ATTEMPTS {
        let candidate = partial_candidate(destination);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((file, candidate)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {},
            Err(err) => {
                return Err(anyhow::Error::new(err).context(format!(
                    "failed to create partial output {}",
                    candidate.display()
                )));
            },
        }
    }
    Err(anyhow!(
        "failed to create a unique partial output next to {} after {CREATE_ATTEMPTS} attempts",
        destination.display()
    ))
}

fn partial_candidate(destination: &Path) -> PathBuf {
    let sequence = PARTIAL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let mut name = destination.as_os_str().to_os_string();
    name.push(format!(
        ".{}-{sequence}-{nanos:08x}.partial",
        std::process::id()
    ));
    PathBuf::from(name)
}

/// A writer that remembers whether any write or flush to the underlying output failed.
///
/// Rendering mixes search errors with output errors; this lets callers add destination
/// context only to the latter without disturbing the former's classification.
pub(crate) struct ObservedWriter<W> {
    inner: W,
    write_failed: bool,
}

impl<W: Write> ObservedWriter<W> {
    pub(crate) const fn new(inner: W) -> Self {
        Self {
            inner,
            write_failed: false,
        }
    }

    pub(crate) const fn write_failed(&self) -> bool {
        self.write_failed
    }

    pub(crate) fn into_inner(self) -> W {
        self.inner
    }

    fn observe<T>(&mut self, result: io::Result<T>) -> io::Result<T> {
        if result.is_err() {
            self.write_failed = true;
        }
        result
    }
}

impl<W: Write> Write for ObservedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let result = self.inner.write(buf);
        self.observe(result)
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        let result = self.inner.write_all(buf);
        self.observe(result)
    }

    fn flush(&mut self) -> io::Result<()> {
        let result = self.inner.flush();
        self.observe(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{ObservedWriter, publish};
    use anyhow::anyhow;
    use std::fs;
    use std::io::{self, Write};

    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn partials_in(dir: &std::path::Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".partial"))
            .collect()
    }

    #[test]
    fn success_publishes_and_leaves_no_partial() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.txt");
        fs::write(&dest, "old").unwrap();
        publish(&dest, true, |writer| Ok(writer.write_all(b"new")?)).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "new");
        assert!(partials_in(dir.path()).is_empty());
    }

    #[test]
    fn render_failure_keeps_previous_destination_and_partial() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.txt");
        fs::write(&dest, "old").unwrap();
        let err = publish(&dest, false, |writer| {
            writer.write_all(b"half")?;
            Err(anyhow!("query failed"))
        })
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "query failed",
            "non-write errors are unchanged"
        );
        assert_eq!(fs::read_to_string(&dest).unwrap(), "old");
        assert_eq!(partials_in(dir.path()).len(), 1);
    }

    #[test]
    fn partial_names_are_unique_per_publication() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.txt");
        for _ in 0..2 {
            assert!(publish(&dest, false, |_| Err(anyhow!("stop"))).is_err());
        }
        assert_eq!(partials_in(dir.path()).len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn planted_partial_symlink_is_never_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, "precious").unwrap();
        let dest = dir.path().join("out.txt");
        std::os::unix::fs::symlink(&victim, dir.path().join("out.txt.partial")).unwrap();
        publish(&dest, false, |writer| Ok(writer.write_all(b"results")?)).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "precious");
        assert_eq!(fs::read_to_string(&dest).unwrap(), "results");
        assert!(
            !fs::symlink_metadata(&dest)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn observed_writer_records_write_failures() {
        let mut writer = ObservedWriter::new(FailingWriter);
        assert!(!writer.write_failed());
        assert!(writer.write_all(b"x").is_err());
        assert!(writer.write_failed());
    }
}
