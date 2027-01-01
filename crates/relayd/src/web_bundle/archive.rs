use anyhow::{anyhow, ensure, Result};
use flate2::bufread::MultiGzDecoder;
use std::path::Path;

use crate::install_archive::{
    extract_files, InvalidPackage, PackageTooLarge, MAX_TAR_BYTES, MAX_UPLOAD_BYTES,
};

pub(super) fn extract_web(bytes: &[u8], files: &Path) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_UPLOAD_BYTES,
        "web archive exceeds size limit"
    );
    extract_files(
        MultiGzDecoder::new(bytes),
        files,
        MAX_TAR_BYTES,
        false,
        |_| Ok(()),
    )
    .map_err(|error| match error.downcast::<InvalidPackage>() {
        Ok(error) => error.0.context("invalid web archive"),
        Err(error) if error.is::<PackageTooLarge>() => anyhow!("web archive exceeds size limit"),
        Err(error) => error,
    })
}
