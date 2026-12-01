use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::{DownloadProgress, InstallerAsset, PreparedUpdate, http::Response};

pub(super) fn prepare_update(
    directory: &Path,
    asset: &InstallerAsset,
    cancelled: &AtomicBool,
    on_progress: impl Fn(DownloadProgress),
) -> io::Result<PreparedUpdate> {
    check_cancel(cancelled)?;
    fs::create_dir_all(directory)?;
    let path = directory.join(format!("{}-{}", asset.sha256, asset.name));
    if File::open(&path)
        .and_then(|file| matches_asset(file, asset))
        .unwrap_or(false)
    {
        check_cancel(cancelled)?;
        report_progress(&on_progress, asset.size, asset.size);
    } else {
        let response = Response::get(
            "github.com",
            &asset.download_path,
            "Accept: application/octet-stream\r\n",
        )?;
        if response.status != 200 {
            return Err(io::Error::other(format!(
                "MSI download returned HTTP {}.",
                response.status
            )));
        }
        stage_download(response, &path, asset, cancelled, on_progress)?;
    }
    Ok(PreparedUpdate {
        path,
        sha256: asset.sha256.clone(),
    })
}

fn matches_asset(mut file: File, asset: &InstallerAsset) -> io::Result<bool> {
    if file.metadata()?.len() != asset.size {
        return Ok(false);
    }
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()) == asset.sha256)
}

fn check_cancel(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        Err(io::Error::other("Download cancelled."))
    } else {
        Ok(())
    }
}

fn report_progress(on_progress: &impl Fn(DownloadProgress), received_bytes: u64, total_bytes: u64) {
    on_progress(DownloadProgress {
        received_bytes,
        total_bytes,
        percent: received_bytes as f32 / total_bytes as f32,
    });
}

fn stage_download(
    mut response: impl Read,
    destination: &Path,
    asset: &InstallerAsset,
    cancelled: &AtomicBool,
    on_progress: impl Fn(DownloadProgress),
) -> io::Result<()> {
    // Every attempt owns its temporary file, including during cancellation and retries.
    let mut temporary = tempfile::Builder::new()
        .suffix(".part")
        .tempfile_in(destination.parent().expect("cache filename has a parent"))?;
    let mut hasher = Sha256::new();
    let mut received = 0u64;
    let mut last_progress = Instant::now();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        check_cancel(cancelled)?;
        let length = response
            .read(&mut buffer)
            .map_err(|error| io::Error::other(format!("MSI download was interrupted: {error}")))?;
        if length == 0 {
            break;
        }
        received += length as u64;
        if received > asset.size {
            return Err(io::Error::other("MSI exceeds the release asset size."));
        }
        let chunk = &buffer[..length];
        temporary.write_all(chunk)?;
        hasher.update(chunk);
        if received < asset.size && last_progress.elapsed() >= Duration::from_millis(50) {
            report_progress(&on_progress, received, asset.size);
            last_progress = Instant::now();
        }
    }

    if received != asset.size {
        return Err(io::Error::other(format!(
            "Incomplete MSI download ({received} of {} bytes).",
            asset.size
        )));
    }
    if format!("{:x}", hasher.finalize()) != asset.sha256 {
        return Err(io::Error::other("MSI failed SHA-256 verification."));
    }

    temporary.as_file().sync_all()?;
    check_cancel(cancelled)?;
    if let Err(error) = temporary.persist(destination) {
        // Another application instance may have just staged this same verified asset.
        if !File::open(destination)
            .and_then(|file| matches_asset(file, asset))
            .unwrap_or(false)
        {
            return Err(error.error);
        }
    }
    report_progress(&on_progress, asset.size, asset.size);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn asset(data: &[u8]) -> InstallerAsset {
        InstallerAsset {
            name: "installer.msi".into(),
            download_path: String::new(),
            size: data.len() as u64,
            sha256: format!("{:x}", Sha256::digest(data)),
        }
    }

    #[test]
    fn failed_attempts_do_not_publish_or_leave_partial_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("installer.msi");
        let expected = asset(b"good");
        let cancelled = AtomicBool::new(false);
        for input in [b"bad".as_slice(), b"longer", b"oops"] {
            assert!(stage_download(input, &path, &expected, &cancelled, |_| {}).is_err());
            assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
        }

        let interrupted = Cursor::new(b"go").chain(FailingRead);
        let error = stage_download(interrupted, &path, &expected, &cancelled, |_| {}).unwrap_err();
        assert!(error.to_string().contains("interrupted"));
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    struct FailingRead;
    impl Read for FailingRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("test connection lost"))
        }
    }

    #[test]
    fn cancelled_download_cannot_remove_a_concurrent_retry() {
        use std::sync::mpsc;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("installer.msi");
        let expected = asset(b"good");
        let cancelled = AtomicBool::new(false);
        let (started, first_read) = mpsc::channel();
        let (resume, proceed) = mpsc::channel();

        struct BlockedRead(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Read for BlockedRead {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.0.send(()).unwrap();
                self.1.recv_timeout(Duration::from_secs(5)).unwrap();
                buffer[..2].copy_from_slice(b"go");
                Ok(2)
            }
        }

        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                stage_download(
                    BlockedRead(started, proceed),
                    &path,
                    &expected,
                    &cancelled,
                    |_| {},
                )
            });
            first_read.recv_timeout(Duration::from_secs(5)).unwrap();
            cancelled.store(true, Ordering::Relaxed);
            stage_download(
                b"good".as_slice(),
                &path,
                &expected,
                &AtomicBool::new(false),
                |p| {
                    assert_eq!(p.percent, 1.0);
                },
            )
            .unwrap();
            resume.send(()).unwrap();
            assert!(first.join().unwrap().is_err());
        });
        assert_eq!(fs::read(path).unwrap(), b"good");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
