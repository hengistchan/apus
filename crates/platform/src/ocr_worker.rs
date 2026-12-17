//! Binary IPC framing protocol for the isolated `--vision-worker` OCR subprocess.
//!
//! Keeping this codec in a platform-agnostic module lets Linux CI exercise the
//! exact wire framing, bounds checks, and worker loop without Apple Vision.

use std::io::{self, Read, Write};

use captr_core::coords::{LogicalRect, PhysicalSize};

use crate::error::PlatformError;
use crate::traits::OcrBlock;

/// Command-line flag that launches `captr-app` in isolated Vision OCR worker mode.
pub const VISION_WORKER_FLAG: &str = "--vision-worker";

const REQ_MAGIC: [u8; 4] = *b"CVOW";
const RESP_MAGIC: [u8; 4] = *b"CVOR";
const PROTOCOL_VERSION: u8 = 1;
const STATUS_OK: u8 = 0;
const STATUS_ERR: u8 = 1;

/// Maximum RGBA payload accepted in a single OCR request (128 MiB — covers up
/// to 6K full-screen captures while preventing corrupt length prefixes from OOM).
pub const MAX_OCR_PAYLOAD_BYTES: usize = 128 * 1024 * 1024;

/// Maximum error message or text block length accepted in a single response.
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum number of OCR blocks accepted in a single response.
const MAX_OCR_BLOCKS: usize = 65_536;

/// Decoded OCR worker request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisionWorkerRequest {
    /// Physical image dimensions.
    pub size: PhysicalSize,
    /// Straight RGBA8 pixel bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

/// Writes a framed OCR request to `writer`.
pub fn write_request<W: Write>(writer: &mut W, size: PhysicalSize, rgba: &[u8]) -> io::Result<()> {
    let expected = (size.width as usize)
        .checked_mul(size.height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "OCR image size overflow"))?;
    if rgba.len() < expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "OCR RGBA buffer shorter than width * height * 4",
        ));
    }
    if expected > MAX_OCR_PAYLOAD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "OCR payload exceeds maximum frame limit",
        ));
    }
    let payload_len = u32::try_from(expected)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "OCR payload exceeds u32"))?;

    let mut header = [0u8; 17];
    header[0..4].copy_from_slice(&REQ_MAGIC);
    header[4] = PROTOCOL_VERSION;
    header[5..9].copy_from_slice(&size.width.to_le_bytes());
    header[9..13].copy_from_slice(&size.height.to_le_bytes());
    header[13..17].copy_from_slice(&payload_len.to_le_bytes());

    writer.write_all(&header)?;
    writer.write_all(&rgba[..expected])?;
    writer.flush()
}

/// Reads the next framed OCR request from `reader`.
///
/// Returns `Ok(None)` on clean EOF at a frame boundary.
pub fn read_request<R: Read>(reader: &mut R) -> io::Result<Option<VisionWorkerRequest>> {
    let mut header = [0u8; 17];
    match reader.read_exact(&mut header[0..1]) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    reader.read_exact(&mut header[1..])?;

    if header[0..4] != REQ_MAGIC || header[4] != PROTOCOL_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid OCR worker request header",
        ));
    }
    let width = u32::from_le_bytes([header[5], header[6], header[7], header[8]]);
    let height = u32::from_le_bytes([header[9], header[10], header[11], header[12]]);
    let payload_len = u32::from_le_bytes([header[13], header[14], header[15], header[16]]) as usize;

    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "OCR image size overflow"))?;
    if payload_len != expected || payload_len > MAX_OCR_PAYLOAD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "OCR worker payload length mismatch or limit exceeded",
        ));
    }

    let mut rgba = vec![0u8; payload_len];
    reader.read_exact(&mut rgba)?;
    Ok(Some(VisionWorkerRequest {
        size: PhysicalSize::new(width, height),
        rgba,
    }))
}

/// Writes a framed OCR response (`Ok(blocks)` or `Err(message)`) to `writer`.
pub fn write_response<W: Write>(
    writer: &mut W,
    result: &Result<Vec<OcrBlock>, String>,
) -> io::Result<()> {
    let mut header = [0u8; 9];
    header[0..4].copy_from_slice(&RESP_MAGIC);
    match result {
        Ok(blocks) => {
            let count = u32::try_from(blocks.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "OCR block count exceeds u32")
            })?;
            header[4] = STATUS_OK;
            header[5..9].copy_from_slice(&count.to_le_bytes());
            writer.write_all(&header)?;
            for block in blocks {
                let text_bytes = block.text.as_bytes();
                let text_len = u32::try_from(text_bytes.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "OCR text exceeds u32")
                })?;
                let mut meta = [0u8; 40];
                meta[0..4].copy_from_slice(&block.confidence.to_le_bytes());
                meta[4..12].copy_from_slice(&block.normalized_bounds.x.to_le_bytes());
                meta[12..20].copy_from_slice(&block.normalized_bounds.y.to_le_bytes());
                meta[20..28].copy_from_slice(&block.normalized_bounds.width.to_le_bytes());
                meta[28..36].copy_from_slice(&block.normalized_bounds.height.to_le_bytes());
                meta[36..40].copy_from_slice(&text_len.to_le_bytes());
                writer.write_all(&meta)?;
                writer.write_all(text_bytes)?;
            }
        }
        Err(msg) => {
            let bytes = msg.as_bytes();
            let capped_len = bytes.len().min(MAX_TEXT_BYTES);
            let msg_len = u32::try_from(capped_len).unwrap_or(0);
            header[4] = STATUS_ERR;
            header[5..9].copy_from_slice(&msg_len.to_le_bytes());
            writer.write_all(&header)?;
            writer.write_all(&bytes[..msg_len as usize])?;
        }
    }
    writer.flush()
}

/// Reads a framed OCR response from `reader`.
pub fn read_response<R: Read>(reader: &mut R) -> io::Result<Result<Vec<OcrBlock>, PlatformError>> {
    let mut header = [0u8; 9];
    reader.read_exact(&mut header)?;
    if header[0..4] != RESP_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid OCR worker response magic",
        ));
    }
    let status = header[4];
    let count_or_len = u32::from_le_bytes([header[5], header[6], header[7], header[8]]) as usize;

    match status {
        STATUS_OK => {
            if count_or_len > MAX_OCR_BLOCKS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "OCR worker block count exceeds limit",
                ));
            }
            let mut blocks = Vec::with_capacity(count_or_len);
            let mut meta = [0u8; 40];
            for _ in 0..count_or_len {
                reader.read_exact(&mut meta)?;
                let confidence = f32::from_le_bytes([meta[0], meta[1], meta[2], meta[3]]);
                let x = f64::from_le_bytes([
                    meta[4], meta[5], meta[6], meta[7], meta[8], meta[9], meta[10], meta[11],
                ]);
                let y = f64::from_le_bytes([
                    meta[12], meta[13], meta[14], meta[15], meta[16], meta[17], meta[18], meta[19],
                ]);
                let width = f64::from_le_bytes([
                    meta[20], meta[21], meta[22], meta[23], meta[24], meta[25], meta[26], meta[27],
                ]);
                let height = f64::from_le_bytes([
                    meta[28], meta[29], meta[30], meta[31], meta[32], meta[33], meta[34], meta[35],
                ]);
                let text_len =
                    u32::from_le_bytes([meta[36], meta[37], meta[38], meta[39]]) as usize;
                if text_len > MAX_TEXT_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "OCR worker text block exceeds limit",
                    ));
                }
                let mut text_buf = vec![0u8; text_len];
                reader.read_exact(&mut text_buf)?;
                let text = String::from_utf8(text_buf).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "OCR worker returned invalid UTF-8",
                    )
                })?;
                blocks.push(OcrBlock {
                    text,
                    normalized_bounds: LogicalRect::new(x, y, width, height),
                    confidence,
                });
            }
            Ok(Ok(blocks))
        }
        STATUS_ERR => {
            if count_or_len > MAX_TEXT_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "OCR worker error message exceeds limit",
                ));
            }
            let mut err_buf = vec![0u8; count_or_len];
            reader.read_exact(&mut err_buf)?;
            let message = String::from_utf8_lossy(&err_buf).into_owned();
            Ok(Err(PlatformError::Backend(message)))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown OCR worker response status",
        )),
    }
}

/// Runs a synchronous request/response loop over arbitrary `Read`/`Write` streams
/// until EOF or I/O failure. Used for cross-platform protocol testing.
pub fn serve_requests<R, W, F>(reader: &mut R, writer: &mut W, mut handler: F) -> io::Result<()>
where
    R: Read,
    W: Write,
    F: FnMut(&[u8], PhysicalSize) -> Result<Vec<OcrBlock>, PlatformError>,
{
    while let Some(req) = read_request(reader)? {
        let outcome = handler(&req.rgba, req.size).map_err(|err| err.to_string());
        write_response(writer, &outcome)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn request_and_response_roundtrip_multiple_blocks() {
        let size = PhysicalSize::new(2, 2);
        let rgba = vec![10u8; 16];
        let mut req_buf = Vec::new();
        assert!(write_request(&mut req_buf, size, &rgba).is_ok());

        let mut req_cursor = Cursor::new(req_buf);
        let decoded = read_request(&mut req_cursor).ok().flatten();
        assert_eq!(
            decoded,
            Some(VisionWorkerRequest {
                size,
                rgba: rgba.clone()
            })
        );
        // Second read hits clean EOF.
        assert_eq!(read_request(&mut req_cursor).ok(), Some(None));

        let blocks = vec![
            OcrBlock {
                text: "你好 Captr 🚀".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.2, 0.3, 0.4),
                confidence: 0.97,
            },
            OcrBlock {
                text: "Hello World".to_string(),
                normalized_bounds: LogicalRect::new(0.5, 0.6, 0.2, 0.1),
                confidence: 1.0,
            },
        ];
        let mut resp_buf = Vec::new();
        assert!(write_response(&mut resp_buf, &Ok(blocks.clone())).is_ok());

        let mut resp_cursor = Cursor::new(resp_buf);
        let parsed = read_response(&mut resp_cursor);
        assert!(parsed.is_ok());
        if let Ok(Ok(got)) = parsed {
            assert_eq!(got, blocks);
        } else {
            panic!("expected Ok(Ok(blocks))");
        }
    }

    #[test]
    fn error_response_roundtrip() {
        let mut resp_buf = Vec::new();
        assert!(write_response(&mut resp_buf, &Err("vision failed".to_string())).is_ok());

        let mut resp_cursor = Cursor::new(resp_buf);
        let parsed = read_response(&mut resp_cursor);
        assert!(matches!(
            parsed,
            Ok(Err(PlatformError::Backend(ref msg))) if msg == "vision failed"
        ));
    }

    #[test]
    fn serve_requests_handles_multiple_frames_until_eof() {
        let mut stream = Vec::new();
        assert!(write_request(&mut stream, PhysicalSize::new(1, 1), &[1, 2, 3, 4]).is_ok());
        assert!(write_request(&mut stream, PhysicalSize::new(1, 2), &[9; 8]).is_ok());

        let mut output = Vec::new();
        let served = serve_requests(&mut Cursor::new(stream), &mut output, |rgba, size| {
            Ok(vec![OcrBlock {
                text: format!("{}x{}:{}", size.width, size.height, rgba.len()),
                normalized_bounds: LogicalRect::new(0.0, 0.0, 1.0, 1.0),
                confidence: 1.0,
            }])
        });
        assert!(served.is_ok());

        let mut out_cursor = Cursor::new(output);
        let first = read_response(&mut out_cursor).ok().and_then(Result::ok);
        let second = read_response(&mut out_cursor).ok().and_then(Result::ok);
        assert_eq!(
            first.and_then(|v| v.into_iter().next()).map(|b| b.text),
            Some("1x1:4".to_string())
        );
        assert_eq!(
            second.and_then(|v| v.into_iter().next()).map(|b| b.text),
            Some("1x2:8".to_string())
        );
    }

    #[test]
    fn rejects_corrupt_header_and_oversized_length() {
        let bad_magic = b"NOPE\x01\x01\x00\x00\x00\x01\x00\x00\x00\x04\x00\x00\x00";
        assert!(read_request(&mut Cursor::new(bad_magic)).is_err());

        let mut huge_header = [0u8; 17];
        huge_header[0..4].copy_from_slice(&REQ_MAGIC);
        huge_header[4] = PROTOCOL_VERSION;
        huge_header[5..9].copy_from_slice(&10_000u32.to_le_bytes());
        huge_header[9..13].copy_from_slice(&10_000u32.to_le_bytes());
        huge_header[13..17].copy_from_slice(&(10_000u32 * 10_000 * 4).to_le_bytes());
        assert!(read_request(&mut Cursor::new(huge_header)).is_err());
    }
}
