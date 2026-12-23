use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::Write;

pub(super) const MAX_WIRE_BYTES: u64 = 240 * 1024;
const MAX_JPEG_BYTES: usize = 160 * 1024;
const MAX_ENCODED_BYTES: usize = MAX_JPEG_BYTES.div_ceil(3) * 4;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Capture {
    pub width: u16,
    pub height: u16,
    jpeg: String,
}

impl Capture {
    fn check(&self) -> Result<()> {
        ensure!(
            (1..=1280).contains(&self.width)
                && (1..=720).contains(&self.height)
                && !self.jpeg.is_empty()
                && self.jpeg.len() <= MAX_ENCODED_BYTES,
            "invalid browser viewport size"
        );
        Ok(())
    }

    fn bytes(&self) -> Result<Vec<u8>> {
        self.check()?;
        let bytes = STANDARD
            .decode(&self.jpeg)
            .context("invalid browser viewport encoding")?;
        ensure!(
            bytes.len() <= MAX_JPEG_BYTES
                && bytes.starts_with(&[0xff, 0xd8, 0xff])
                && bytes.ends_with(&[0xff, 0xd9]),
            "invalid browser viewport JPEG"
        );
        Ok(bytes)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Viewport {
    pub session: String,
    pub source: String,
    pub epoch: u32,
    pub controller: String,
    pub captured_at: u64,
    pub sequence: u32,
    pub sha256: String,
    capture: Capture,
}

impl Viewport {
    pub(super) fn from_capture(
        capture: Capture,
        session: &str,
        source: &str,
        epoch: u32,
        controller: &str,
        sequence: u32,
    ) -> Result<Self> {
        let sha256 = format!("{:x}", Sha256::digest(capture.bytes()?));
        Ok(Self {
            session: session.into(),
            source: source.into(),
            epoch,
            controller: controller.into(),
            captured_at: crate::now(),
            sequence,
            sha256,
            capture,
        })
    }

    pub fn check(&self, session: &str) -> Result<()> {
        self.capture.check()?;
        ensure!(
            self.session == session
                && self.epoch > 0
                && self.sequence > 0
                && self.captured_at > 0
                && matches!(self.controller.as_str(), "agent" | "operator")
                && self.source.len() <= 2048
                && !self.source.chars().any(char::is_control)
                && self.sha256.len() == 64
                && self.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid browser viewport metadata"
        );
        Ok(())
    }

    pub fn bytes(&self) -> Result<Vec<u8>> {
        self.check(&self.session)?;
        let bytes = self.capture.bytes()?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == self.sha256,
            "browser viewport digest mismatch"
        );
        Ok(bytes)
    }

    pub fn dimensions(&self) -> (u16, u16) {
        (self.capture.width, self.capture.height)
    }

    pub fn decoder<'a>(&self, bytes: &'a [u8]) -> Result<jpeg_decoder::Decoder<&'a [u8]>> {
        let mut decoder = jpeg_decoder::Decoder::new(bytes);
        decoder.set_max_decoding_buffer_size(1280 * 720 * 3);
        decoder.read_info()?;
        let info = decoder.info().context("missing viewport image metadata")?;
        ensure!(
            (info.width, info.height) == self.dimensions(),
            "viewport image dimensions changed"
        );
        Ok(decoder)
    }

    pub fn export(&self, path: &Path) -> Result<Value> {
        let path_label = path
            .to_str()
            .context("use a UTF-8 output path for the browser viewport")?;
        let bytes = self.bytes()?;
        self.decoder(&bytes)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist_noclobber(path)
            .context("save viewport to a new output file")?;
        Ok(
            json!({"path":path_label,"session":self.session,"source":self.source,"epoch":self.epoch,
            "sequence":self.sequence,"captured_at":self.captured_at,"sha256":self.sha256,
            "width":self.capture.width,"height":self.capture.height,"bytes":bytes.len()}),
        )
    }
}
