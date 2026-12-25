//! The kernel is not published as an OCI image, so it comes from Kata
//! Containers' static release, unpacked with `tar`.

use super::cache::Hashing;
use super::files::{partial, settle};
use super::indicator::Indicator;
use super::note;
use super::progress::Meter;
use super::store::{Store, initfs_version, is_older};
use compostbin_engine::error::EngineError;
use containerization_framework::containerization::container::Mount;
use containerization_framework::containerization::container::mount::MountOptions;
use containerization_framework::containerization::image::Image;
use containerization_framework::containerization::image::image_store::GetInitImageOptions;
use containerization_framework::containerization::vm::SystemPlatform;
use containerization_framework::containerization_error::Code;
use containerization_framework::containerization_extras::{ProgressEvent, ProgressHandler};
use containerization_framework::task::BlockOn;
use containerization_framework::versions::{INIT_IMAGE, KERNEL_ARCHIVE_SHA256, KERNEL_ARCHIVE_URL, KERNEL_IN_ARCHIVE};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Body};

pub fn provision(store: &Store) -> Result<(), EngineError> {
  std::fs::create_dir_all(store.root()).map_err(|error| EngineError::failed("create the image store", error))?;

  kernel(store)?;
  initfs(store)?;
  retire(store);

  Ok(())
}

/// Leaves blobs to the build's reclaim, which runs once this build's blobs are tagged.
fn retire(store: &Store) {
  for path in store.retired() {
    match std::fs::remove_file(&path) {
      Ok(()) => note(&format!("removed {}", path.display())),
      Err(error) => note(&format!("could not remove {}: {error}", path.display())),
    }
  }

  let Ok(images) = store.images() else {
    return;
  };
  let Ok(listed) = images.list().block_on() else {
    return;
  };
  let references: Vec<String> = listed.iter().map(Image::reference).collect();

  for reference in retired_init_images(&references) {
    match images.delete(reference, false).block_on() {
      Ok(()) => note(&format!("removed {reference}")),
      Err(error) => note(&format!("could not remove {reference}: {error}")),
    }
  }
}

fn retired_init_images(references: &[String]) -> impl Iterator<Item = &str> {
  let repository = INIT_IMAGE
    .rsplit_once(':')
    .map_or(INIT_IMAGE, |(repository, _)| repository);

  references
    .iter()
    .map(String::as_str)
    .filter(move |reference| {
      reference
        .strip_prefix(repository)
        .and_then(|rest| rest.strip_prefix(':'))
        .is_some_and(|tag| is_older(tag, initfs_version()))
    })
}

pub fn initfs_mount(store: &Store) -> Mount {
  Mount::block(
    "ext4",
    store.initfs().display().to_string(),
    "/",
    MountOptions {
      options: &["ro"],
      ..Default::default()
    },
  )
}

fn kernel(store: &Store) -> Result<(), EngineError> {
  let destination = store.kernel();

  if destination.is_file() {
    return Ok(());
  }

  let failed = |error: &dyn std::fmt::Display| EngineError::failed("fetch a kernel", error);
  let directory = destination
    .parent()
    .expect("the kernel is inside the store");
  std::fs::create_dir_all(directory).map_err(|error| failed(&error))?;

  // Unpacked aside and moved, so an interrupted provision never leaves a partial kernel.
  let scratch = partial(directory).map_err(|error| failed(&error))?;
  std::fs::create_dir(&scratch).map_err(|error| failed(&error))?;
  let fetched =
    fetch_kernel(&scratch).and_then(|kernel| std::fs::rename(&kernel, &destination).map_err(|error| failed(&error)));
  let _ = std::fs::remove_dir_all(&scratch);

  fetched
}

/// [`KERNEL_IN_ARCHIVE`] is a symlink to a versioned kernel beside it, so every kernel is unpacked and the link followed.
fn fetch_kernel(scratch: &Path) -> Result<PathBuf, EngineError> {
  let archive = scratch.join("kernel.tar.xz");

  note(&format!("downloading a kernel from {KERNEL_ARCHIVE_URL}"));
  download(KERNEL_ARCHIVE_URL, &archive)?;

  let _indicator = Indicator::new();
  verify(&archive)?;

  let link = Path::new(KERNEL_IN_ARCHIVE);
  let kernels = link.parent().expect("the kernel is in a directory");

  note(&format!("unpacking {KERNEL_IN_ARCHIVE}"));
  run(
    Command::new("tar")
      .arg("-xf")
      .arg(&archive)
      .arg("-C")
      .arg(scratch)
      .arg("--include")
      .arg(format!("*{}/vmlinux*", kernels.display())),
  )?;

  scratch
    .join(link)
    .canonicalize()
    .ok()
    .filter(|kernel| kernel.is_file())
    .ok_or_else(|| {
      EngineError::failed(
        "fetch a kernel",
        format!("{KERNEL_ARCHIVE_URL} holds no {KERNEL_IN_ARCHIVE}"),
      )
    })
}

fn download(url: &str, destination: &Path) -> Result<(), EngineError> {
  let failed = |error: ureq::Error| EngineError::failed(format!("download {url}"), error);
  // The system's trust store, which may hold a private CA.
  let tls = TlsConfig::builder()
    .root_certs(RootCerts::PlatformVerifier)
    .build();
  let agent = Agent::config_builder().tls_config(tls).build().new_agent();
  let meter = Meter::new();
  let body = agent.get(url).call().map_err(failed)?.into_body();

  receive(body, destination, &meter).map_err(|error| failed(error.into()))
}

fn receive(body: Body, destination: &Path, meter: &Meter) -> std::io::Result<()> {
  let mut file = File::create(destination)?;
  let length = body.content_length();
  let mut body = body.into_reader();

  let Some(progress) = meter.handler() else {
    return std::io::copy(&mut body, &mut file).map(drop);
  };

  if let Some(length) = length {
    progress(&[ProgressEvent::AddTotalSize(length as i64)]);
  }

  std::io::copy(&mut body, &mut Counting { file, progress }).map(drop)
}

struct Counting {
  file: File,
  progress: ProgressHandler,
}

impl Write for Counting {
  fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
    let written = self.file.write(bytes)?;
    (self.progress)(&[ProgressEvent::AddSize(written as i64)]);

    Ok(written)
  }

  fn flush(&mut self) -> std::io::Result<()> {
    self.file.flush()
  }
}

fn verify(archive: &Path) -> Result<(), EngineError> {
  let failed = |error: std::io::Error| EngineError::failed("verify the kernel archive", error);
  let mut file = std::fs::File::open(archive).map_err(failed)?;
  let mut hasher = Sha256::new();
  std::io::copy(&mut file, &mut Hashing(&mut hasher)).map_err(failed)?;
  let actual: String = hasher
    .finalize()
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect();

  if actual != KERNEL_ARCHIVE_SHA256 {
    return Err(EngineError::failed(
      "verify the kernel archive",
      format!("{KERNEL_ARCHIVE_URL} has SHA256 {actual}, expected {KERNEL_ARCHIVE_SHA256}"),
    ));
  }

  Ok(())
}

fn run(command: &mut Command) -> Result<(), EngineError> {
  let program = command.get_program().to_string_lossy().into_owned();
  let status = command
    .status()
    .map_err(|error| EngineError::unavailable(format!("run {program}"), error))?;

  if !status.success() {
    return Err(EngineError::failed("fetch a kernel", format!("{program} {status}")));
  }

  Ok(())
}

/// Checks the store first only to announce the pull, which `get_init_image` does silently.
fn initfs(store: &Store) -> Result<(), EngineError> {
  let destination = store.initfs();

  if destination.is_file() {
    return Ok(());
  }

  let failed = |error: std::io::Error| EngineError::failed(format!("unpack {INIT_IMAGE}"), error);
  let directory = destination
    .parent()
    .expect("the init image is inside the store");
  std::fs::create_dir_all(directory).map_err(failed)?;

  let images = store.images()?;

  match images.get(INIT_IMAGE, false).block_on() {
    Err(error) if error.is_code(Code::NotFound) => note(&format!("pulling {INIT_IMAGE}")),
    Err(error) => return Err(error.into()),
    Ok(_) => {}
  }

  let meter = Meter::new();
  let image = images
    .get_init_image(
      INIT_IMAGE,
      GetInitImageOptions {
        progress: meter.handler(),
        ..Default::default()
      },
    )
    .block_on()?;
  drop(meter);

  let _indicator = Indicator::new();
  // Unpacked aside so concurrent first builds never share a partial file.
  let scratch = partial(directory).map_err(failed)?;
  let moved = image
    .init_block(&scratch, SystemPlatform::LINUX_ARM)
    .block_on()
    .map_err(EngineError::from)
    .and_then(|_| settle(&scratch, &destination).map_err(failed));
  let _ = std::fs::remove_file(&scratch);

  moved
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::io::{BufRead, BufReader};
  use std::net::TcpListener;

  /// Answers one request with each response in turn, and returns its URL.
  fn serve(responses: Vec<Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
    let address = listener.local_addr().expect("its address");

    std::thread::spawn(move || {
      for response in responses {
        let (mut stream, _) = listener.accept().expect("a connection");
        let request = BufReader::new(stream.try_clone().expect("duplicate the connection"));
        request
          .lines()
          .map_while(Result::ok)
          .take_while(|line| !line.is_empty())
          .for_each(drop);
        stream.write_all(&response).expect("respond");
      }
    });

    format!("http://{address}/")
  }

  fn response(head: &str, body: &[u8]) -> Vec<u8> {
    [format!("HTTP/1.1 {head}\r\nConnection: close\r\n\r\n").as_bytes(), body].concat()
  }

  #[test]
  fn downloads_a_file_through_a_redirect() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let destination = directory.path().join("destination");
    let contents = vec![7; 200_000];
    let url = serve(vec![
      response("302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0", b""),
      response("200 OK\r\nContent-Length: 200000", &contents),
    ]);

    download(&url, &destination).expect("a download");

    assert_eq!(std::fs::read(&destination).expect("read the download"), contents);
  }

  #[test]
  fn refuses_an_error_response_or_a_short_body() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let destination = directory.path().join("destination");
    let missing = serve(vec![response("404 Not Found\r\nContent-Length: 4", b"gone")]);
    let short = serve(vec![response("200 OK\r\nContent-Length: 10", b"half")]);

    download(&missing, &destination).expect_err("a missing file");
    download(&short, &destination).expect_err("a body cut short");
  }

  #[test]
  fn retires_only_older_tags_of_the_init_image() {
    let repository = INIT_IMAGE.rsplit_once(':').expect("a tagged init image").0;
    let references = [
      INIT_IMAGE.to_string(),
      format!("{repository}:0.0.1"),
      format!("{repository}:999.0.0"),
      format!("{repository}@sha256:aa"),
      format!("{repository}-other:0.0.1"),
      "compostbin/base:latest".to_string(),
    ];

    assert_eq!(
      retired_init_images(&references).collect::<Vec<_>>(),
      [references[1].as_str()]
    );
  }
}
