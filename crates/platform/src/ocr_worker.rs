//! Binary IPC framing protocol for the isolated `--vision-worker` OCR subprocess.
//!
//! Keeping this codec in a platform-agnostic module lets Linux CI exercise the
//! exact wire framing, bounds checks, and worker loop without Apple Vision.

use std::io::{self, Read, Write};

use apus_core::coords::{LogicalRect, PhysicalSize};

use crate::error::PlatformError;
use crate::traits::{BarcodeDetection, OcrBlock};

/// Command-line flag that launches `apus-app` in isolated Vision OCR worker mode.
pub const VISION_WORKER_FLAG: &str = "--vision-worker";

const REQ_MAGIC: [u8; 4] = *b"CVOW";
const RESP_MAGIC: [u8; 4] = *b"CVOR";
const BARCODE_RESP_MAGIC: [u8; 4] = *b"CVOB";
const PROTOCOL_VERSION: u8 = 1;
const PROTOCOL_VERSION_BARCODES: u8 = 2;
const STATUS_OK: u8 = 0;
const STATUS_ERR: u8 = 1;

/// Maximum RGBA payload accepted in a single OCR request (128 MiB — covers up
/// to 6K full-screen captures while preventing corrupt length prefixes from OOM).
pub const MAX_OCR_PAYLOAD_BYTES: usize = 128 * 1024 * 1024;

/// Maximum error message or text block length accepted in a single response.
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum cumulative response frame size (header + metadata + strings)
/// accepted or emitted for a single OCR or barcode response (16 MiB).
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Fixed response frame header size (magic + status + count/length).
const RESPONSE_HEADER_BYTES: usize = 9;

/// Fixed per-entry metadata size for OCR block and barcode response entries.
const RESPONSE_META_BYTES: usize = 40;

/// Maximum number of OCR blocks accepted in a single response.
const MAX_OCR_BLOCKS: usize = 65_536;

/// Maximum number of barcode detections accepted in a single response.
const MAX_BARCODE_RESULTS: usize = 1_024;

/// Maximum length of a barcode symbology identifier string.
const MAX_BARCODE_KIND_BYTES: usize = 256;

/// Upper bound on initial `Vec::with_capacity` so a forged count on a
/// truncated stream cannot preallocate megabytes before reads fail.
const INITIAL_CAPACITY_CAP: usize = 256;

fn add_response_bytes(
    total: &mut usize,
    additional: usize,
    err_kind: io::ErrorKind,
    context: &'static str,
) -> io::Result<()> {
    let next = total
        .checked_add(additional)
        .filter(|&n| n <= MAX_RESPONSE_BYTES)
        .ok_or_else(|| io::Error::new(err_kind, context))?;
    *total = next;
    Ok(())
}

fn validate_bounds(x: f64, y: f64, width: f64, height: f64) -> io::Result<LogicalRect> {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "worker returned non-finite bounding box",
        ));
    }
    Ok(LogicalRect::new(x, y, width, height))
}

/// Operation requested from the isolated `--vision-worker` subprocess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisionWorkerOp {
    /// Text recognition (`VNRecognizeTextRequest`, protocol version 1).
    RecognizeText,
    /// QR / barcode detection (`VNDetectBarcodesRequest`, protocol version 2).
    DetectBarcodes,
}

/// Decoded OCR worker request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisionWorkerRequest {
    /// Physical image dimensions.
    pub size: PhysicalSize,
    /// Straight RGBA8 pixel bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

/// Decoded worker request carrying its operation tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedVisionWorkerRequest {
    /// Operation to perform on the image payload.
    pub op: VisionWorkerOp,
    /// Physical image dimensions.
    pub size: PhysicalSize,
    /// Straight RGBA8 pixel bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

fn write_request_with_version<W: Write>(
    writer: &mut W,
    version: u8,
    size: PhysicalSize,
    rgba: &[u8],
) -> io::Result<()> {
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
    header[4] = version;
    header[5..9].copy_from_slice(&size.width.to_le_bytes());
    header[9..13].copy_from_slice(&size.height.to_le_bytes());
    header[13..17].copy_from_slice(&payload_len.to_le_bytes());

    writer.write_all(&header)?;
    writer.write_all(&rgba[..expected])?;
    writer.flush()
}

/// Writes a framed OCR request (protocol version 1) to `writer`.
pub fn write_request<W: Write>(writer: &mut W, size: PhysicalSize, rgba: &[u8]) -> io::Result<()> {
    write_request_with_version(writer, PROTOCOL_VERSION, size, rgba)
}

/// Writes a framed QR / barcode detection request (protocol version 2) to `writer`.
pub fn write_barcode_request<W: Write>(
    writer: &mut W,
    size: PhysicalSize,
    rgba: &[u8],
) -> io::Result<()> {
    write_request_with_version(writer, PROTOCOL_VERSION_BARCODES, size, rgba)
}

/// Reads the next framed request (v1 text OCR or v2 barcode detection) from `reader`.
///
/// Returns `Ok(None)` on clean EOF at a frame boundary.
pub fn read_typed_request<R: Read>(reader: &mut R) -> io::Result<Option<TypedVisionWorkerRequest>> {
    let mut header = [0u8; 17];
    match reader.read_exact(&mut header[0..1]) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    reader.read_exact(&mut header[1..])?;

    if header[0..4] != REQ_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid OCR worker request header",
        ));
    }
    let op = match header[4] {
        PROTOCOL_VERSION => VisionWorkerOp::RecognizeText,
        PROTOCOL_VERSION_BARCODES => VisionWorkerOp::DetectBarcodes,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported OCR worker protocol version",
            ));
        }
    };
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
    Ok(Some(TypedVisionWorkerRequest {
        op,
        size: PhysicalSize::new(width, height),
        rgba,
    }))
}

/// Reads the next framed v1 OCR request from `reader`.
///
/// Returns `Ok(None)` on clean EOF at a frame boundary.
pub fn read_request<R: Read>(reader: &mut R) -> io::Result<Option<VisionWorkerRequest>> {
    match read_typed_request(reader)? {
        Some(TypedVisionWorkerRequest {
            op: VisionWorkerOp::RecognizeText,
            size,
            rgba,
        }) => Ok(Some(VisionWorkerRequest { size, rgba })),
        Some(TypedVisionWorkerRequest {
            op: VisionWorkerOp::DetectBarcodes,
            ..
        }) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected barcode request on v1 OCR reader",
        )),
        None => Ok(None),
    }
}

/// Writes a framed OCR response (`Ok(blocks)` or `Err(message)`) to `writer`.
pub fn write_response<W: Write>(
    writer: &mut W,
    result: &Result<Vec<OcrBlock>, String>,
) -> io::Result<()> {
    let mut header = [0u8; RESPONSE_HEADER_BYTES];
    header[0..4].copy_from_slice(&RESP_MAGIC);
    match result {
        Ok(blocks) => {
            if blocks.len() > MAX_OCR_BLOCKS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "OCR block count exceeds limit",
                ));
            }
            let count = u32::try_from(blocks.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "OCR block count exceeds u32")
            })?;
            let mut total_bytes = RESPONSE_HEADER_BYTES;
            for block in blocks {
                let text_len = block.text.len();
                if text_len > MAX_TEXT_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "OCR text block exceeds limit",
                    ));
                }
                add_response_bytes(
                    &mut total_bytes,
                    RESPONSE_META_BYTES.saturating_add(text_len),
                    io::ErrorKind::InvalidInput,
                    "OCR response exceeds maximum frame size",
                )?;
            }
            header[4] = STATUS_OK;
            header[5..9].copy_from_slice(&count.to_le_bytes());
            writer.write_all(&header)?;
            for block in blocks {
                let text_bytes = block.text.as_bytes();
                let text_len = u32::try_from(text_bytes.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "OCR text exceeds u32")
                })?;
                let mut meta = [0u8; RESPONSE_META_BYTES];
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
    let mut header = [0u8; RESPONSE_HEADER_BYTES];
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
            let mut total_bytes = RESPONSE_HEADER_BYTES;
            let mut blocks = Vec::with_capacity(count_or_len.min(INITIAL_CAPACITY_CAP));
            let mut meta = [0u8; RESPONSE_META_BYTES];
            for _ in 0..count_or_len {
                reader.read_exact(&mut meta)?;
                let confidence = f32::from_le_bytes([meta[0], meta[1], meta[2], meta[3]]);
                if !confidence.is_finite() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "OCR worker returned non-finite confidence",
                    ));
                }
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
                let normalized_bounds = validate_bounds(x, y, width, height)?;
                let text_len =
                    u32::from_le_bytes([meta[36], meta[37], meta[38], meta[39]]) as usize;
                if text_len > MAX_TEXT_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "OCR worker text block exceeds limit",
                    ));
                }
                let entry_bytes = RESPONSE_META_BYTES.checked_add(text_len).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "OCR worker response size overflow",
                    )
                })?;
                add_response_bytes(
                    &mut total_bytes,
                    entry_bytes,
                    io::ErrorKind::InvalidData,
                    "OCR worker response exceeds maximum frame size",
                )?;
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
                    normalized_bounds,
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

/// Writes a framed barcode detection response (`Ok(barcodes)` or `Err(message)`) to `writer`.
pub fn write_barcode_response<W: Write>(
    writer: &mut W,
    result: &Result<Vec<BarcodeDetection>, String>,
) -> io::Result<()> {
    let mut header = [0u8; RESPONSE_HEADER_BYTES];
    header[0..4].copy_from_slice(&BARCODE_RESP_MAGIC);
    match result {
        Ok(barcodes) => {
            if barcodes.len() > MAX_BARCODE_RESULTS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "barcode count exceeds limit",
                ));
            }
            let count = u32::try_from(barcodes.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "barcode count exceeds u32")
            })?;
            let mut total_bytes = RESPONSE_HEADER_BYTES;
            for item in barcodes {
                let kind_len = item.kind.len();
                let payload_len = item.payload.len();
                if kind_len > MAX_BARCODE_KIND_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "barcode kind exceeds limit",
                    ));
                }
                if payload_len > MAX_TEXT_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "barcode payload exceeds limit",
                    ));
                }
                let entry_bytes = RESPONSE_META_BYTES
                    .checked_add(kind_len)
                    .and_then(|n| n.checked_add(payload_len))
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "barcode response overflow")
                    })?;
                add_response_bytes(
                    &mut total_bytes,
                    entry_bytes,
                    io::ErrorKind::InvalidInput,
                    "barcode response exceeds maximum frame size",
                )?;
            }
            header[4] = STATUS_OK;
            header[5..9].copy_from_slice(&count.to_le_bytes());
            writer.write_all(&header)?;
            for item in barcodes {
                let kind_bytes = item.kind.as_bytes();
                let payload_bytes = item.payload.as_bytes();
                let kind_len = u32::try_from(kind_bytes.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "barcode kind exceeds u32")
                })?;
                let payload_len = u32::try_from(payload_bytes.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "barcode payload exceeds u32")
                })?;
                let mut meta = [0u8; RESPONSE_META_BYTES];
                meta[0..8].copy_from_slice(&item.normalized_bounds.x.to_le_bytes());
                meta[8..16].copy_from_slice(&item.normalized_bounds.y.to_le_bytes());
                meta[16..24].copy_from_slice(&item.normalized_bounds.width.to_le_bytes());
                meta[24..32].copy_from_slice(&item.normalized_bounds.height.to_le_bytes());
                meta[32..36].copy_from_slice(&kind_len.to_le_bytes());
                meta[36..40].copy_from_slice(&payload_len.to_le_bytes());
                writer.write_all(&meta)?;
                writer.write_all(kind_bytes)?;
                writer.write_all(payload_bytes)?;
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

/// Reads a framed barcode detection response from `reader`.
pub fn read_barcode_response<R: Read>(
    reader: &mut R,
) -> io::Result<Result<Vec<BarcodeDetection>, PlatformError>> {
    let mut header = [0u8; RESPONSE_HEADER_BYTES];
    reader.read_exact(&mut header)?;
    if header[0..4] != BARCODE_RESP_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid barcode worker response magic",
        ));
    }
    let status = header[4];
    let count_or_len = u32::from_le_bytes([header[5], header[6], header[7], header[8]]) as usize;

    match status {
        STATUS_OK => {
            if count_or_len > MAX_BARCODE_RESULTS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "barcode worker result count exceeds limit",
                ));
            }
            let mut total_bytes = RESPONSE_HEADER_BYTES;
            let mut results = Vec::with_capacity(count_or_len.min(INITIAL_CAPACITY_CAP));
            let mut meta = [0u8; RESPONSE_META_BYTES];
            for _ in 0..count_or_len {
                reader.read_exact(&mut meta)?;
                let x = f64::from_le_bytes([
                    meta[0], meta[1], meta[2], meta[3], meta[4], meta[5], meta[6], meta[7],
                ]);
                let y = f64::from_le_bytes([
                    meta[8], meta[9], meta[10], meta[11], meta[12], meta[13], meta[14], meta[15],
                ]);
                let width = f64::from_le_bytes([
                    meta[16], meta[17], meta[18], meta[19], meta[20], meta[21], meta[22], meta[23],
                ]);
                let height = f64::from_le_bytes([
                    meta[24], meta[25], meta[26], meta[27], meta[28], meta[29], meta[30], meta[31],
                ]);
                let normalized_bounds = validate_bounds(x, y, width, height)?;
                let kind_len =
                    u32::from_le_bytes([meta[32], meta[33], meta[34], meta[35]]) as usize;
                let payload_len =
                    u32::from_le_bytes([meta[36], meta[37], meta[38], meta[39]]) as usize;
                if kind_len > MAX_BARCODE_KIND_BYTES || payload_len > MAX_TEXT_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "barcode worker field exceeds limit",
                    ));
                }
                let entry_bytes = RESPONSE_META_BYTES
                    .checked_add(kind_len)
                    .and_then(|n| n.checked_add(payload_len))
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            "barcode worker response size overflow",
                        )
                    })?;
                add_response_bytes(
                    &mut total_bytes,
                    entry_bytes,
                    io::ErrorKind::InvalidData,
                    "barcode worker response exceeds maximum frame size",
                )?;
                let mut kind_buf = vec![0u8; kind_len];
                reader.read_exact(&mut kind_buf)?;
                let kind = String::from_utf8(kind_buf).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "barcode worker returned invalid UTF-8 kind",
                    )
                })?;
                let mut payload_buf = vec![0u8; payload_len];
                reader.read_exact(&mut payload_buf)?;
                let payload = String::from_utf8(payload_buf).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "barcode worker returned invalid UTF-8 payload",
                    )
                })?;
                results.push(BarcodeDetection {
                    payload,
                    kind,
                    normalized_bounds,
                });
            }
            Ok(Ok(results))
        }
        STATUS_ERR => {
            if count_or_len > MAX_TEXT_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "barcode worker error message exceeds limit",
                ));
            }
            let mut err_buf = vec![0u8; count_or_len];
            reader.read_exact(&mut err_buf)?;
            let message = String::from_utf8_lossy(&err_buf).into_owned();
            Ok(Err(PlatformError::Backend(message)))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown barcode worker response status",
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

/// Runs a synchronous mixed OCR + barcode request loop over arbitrary streams.
pub fn serve_typed_requests<R, W, FText, FBarcode>(
    reader: &mut R,
    writer: &mut W,
    mut text_handler: FText,
    mut barcode_handler: FBarcode,
) -> io::Result<()>
where
    R: Read,
    W: Write,
    FText: FnMut(&[u8], PhysicalSize) -> Result<Vec<OcrBlock>, PlatformError>,
    FBarcode: FnMut(&[u8], PhysicalSize) -> Result<Vec<BarcodeDetection>, PlatformError>,
{
    while let Some(req) = read_typed_request(reader)? {
        match req.op {
            VisionWorkerOp::RecognizeText => {
                let outcome = text_handler(&req.rgba, req.size).map_err(|err| err.to_string());
                write_response(writer, &outcome)?;
            }
            VisionWorkerOp::DetectBarcodes => {
                let outcome = barcode_handler(&req.rgba, req.size).map_err(|err| err.to_string());
                write_barcode_response(writer, &outcome)?;
            }
        }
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
                text: "你好 Apus 🚀".to_string(),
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

        // Unsupported protocol version is rejected.
        let mut bad_ver = [0u8; 17];
        bad_ver[0..4].copy_from_slice(&REQ_MAGIC);
        bad_ver[4] = 99;
        assert!(read_typed_request(&mut Cursor::new(bad_ver)).is_err());
    }

    #[test]
    fn barcode_request_and_response_roundtrip() {
        let size = PhysicalSize::new(2, 1);
        let rgba = vec![255u8; 8];
        let mut req_buf = Vec::new();
        assert!(write_barcode_request(&mut req_buf, size, &rgba).is_ok());

        let decoded = read_typed_request(&mut Cursor::new(&req_buf))
            .ok()
            .flatten();
        assert_eq!(
            decoded,
            Some(TypedVisionWorkerRequest {
                op: VisionWorkerOp::DetectBarcodes,
                size,
                rgba,
            })
        );
        // Backwards-compatible v1 reader rejects v2 barcode opcode.
        assert!(read_request(&mut Cursor::new(&req_buf)).is_err());

        let items = vec![
            BarcodeDetection {
                payload: "https://example.com/apus?q=你好".to_string(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.125, 0.25, 0.5, 0.5),
            },
            BarcodeDetection {
                payload: "9780201379624".to_string(),
                kind: "EAN13".to_string(),
                normalized_bounds: LogicalRect::new(0.05, 0.7, 0.4, 0.2),
            },
        ];
        let mut resp_buf = Vec::new();
        assert!(write_barcode_response(&mut resp_buf, &Ok(items.clone())).is_ok());
        let parsed = read_barcode_response(&mut Cursor::new(&resp_buf));
        assert!(matches!(parsed, Ok(Ok(ref got)) if got == &items));
        // Wrong magic is rejected cleanly by text OCR reader.
        assert!(read_response(&mut Cursor::new(&resp_buf)).is_err());
    }

    #[test]
    fn barcode_error_and_mixed_typed_loop_roundtrip() {
        let mut stream = Vec::new();
        assert!(write_request(&mut stream, PhysicalSize::new(1, 1), &[0, 0, 0, 255]).is_ok());
        assert!(write_barcode_request(&mut stream, PhysicalSize::new(1, 1), &[255; 4]).is_ok());

        let mut output = Vec::new();
        let served = serve_typed_requests(
            &mut Cursor::new(stream),
            &mut output,
            |_, _| {
                Ok(vec![OcrBlock {
                    text: "ocr".to_string(),
                    normalized_bounds: LogicalRect::new(0.0, 0.0, 1.0, 1.0),
                    confidence: 0.9,
                }])
            },
            |_, _| Err(PlatformError::Backend("barcode failed".to_string())),
        );
        assert!(served.is_ok());

        let mut out_cursor = Cursor::new(output);
        let text_resp = read_response(&mut out_cursor).ok().and_then(Result::ok);
        assert_eq!(
            text_resp.and_then(|v| v.into_iter().next()).map(|b| b.text),
            Some("ocr".to_string())
        );
        let barcode_resp = read_barcode_response(&mut out_cursor);
        assert!(matches!(
            barcode_resp,
            Ok(Err(PlatformError::Backend(ref msg))) if msg == "platform backend error: barcode failed"
        ));
    }

    #[test]
    fn barcode_response_rejects_oversized_counts_and_kinds() {
        let mut bad_count = [0u8; 9];
        bad_count[0..4].copy_from_slice(&BARCODE_RESP_MAGIC);
        bad_count[4] = STATUS_OK;
        bad_count[5..9].copy_from_slice(&((MAX_BARCODE_RESULTS as u32) + 1).to_le_bytes());
        assert!(read_barcode_response(&mut Cursor::new(bad_count)).is_err());

        let mut bad_kind = Vec::new();
        bad_kind.extend_from_slice(&BARCODE_RESP_MAGIC);
        bad_kind.push(STATUS_OK);
        bad_kind.extend_from_slice(&1u32.to_le_bytes());
        bad_kind.extend_from_slice(&[0u8; 32]); // bounds
        bad_kind.extend_from_slice(&((MAX_BARCODE_KIND_BYTES as u32) + 1).to_le_bytes());
        bad_kind.extend_from_slice(&0u32.to_le_bytes());
        assert!(read_barcode_response(&mut Cursor::new(bad_kind)).is_err());
    }

    #[test]
    fn ocr_response_enforces_cumulative_byte_budget_on_read_and_write() {
        let chunk = "a".repeat(MAX_TEXT_BYTES);
        let blocks: Vec<OcrBlock> = (0..4)
            .map(|_| OcrBlock {
                text: chunk.clone(),
                normalized_bounds: LogicalRect::new(0.0, 0.0, 1.0, 1.0),
                confidence: 0.9,
            })
            .collect();

        // 4 * 4 MiB + header/metadata exceeds MAX_RESPONSE_BYTES (16 MiB).
        let mut out = Vec::new();
        let write_err = write_response(&mut out, &Ok(blocks));
        assert_eq!(
            write_err.err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert!(out.is_empty(), "header must not be written when cap fails");

        // Build a raw frame exceeding MAX_RESPONSE_BYTES and confirm reader rejects
        // with InvalidData before allocating the overflowing block.
        let mut raw = Vec::new();
        raw.extend_from_slice(&RESP_MAGIC);
        raw.push(STATUS_OK);
        raw.extend_from_slice(&5u32.to_le_bytes());
        for i in 0..5 {
            let mut meta = [0u8; RESPONSE_META_BYTES];
            meta[0..4].copy_from_slice(&1.0f32.to_le_bytes());
            meta[36..40].copy_from_slice(&(MAX_TEXT_BYTES as u32).to_le_bytes());
            raw.extend_from_slice(&meta);
            if i < 4 {
                raw.extend(std::iter::repeat_n(b'x', MAX_TEXT_BYTES));
            }
        }
        let read_err = read_response(&mut Cursor::new(raw));
        assert_eq!(
            read_err.err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidData)
        );
    }

    #[test]
    fn barcode_response_enforces_cumulative_byte_budget_on_read_and_write() {
        let chunk = "b".repeat(MAX_TEXT_BYTES);
        let items: Vec<BarcodeDetection> = (0..4)
            .map(|_| BarcodeDetection {
                payload: chunk.clone(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.0, 0.0, 1.0, 1.0),
            })
            .collect();

        let mut out = Vec::new();
        let write_err = write_barcode_response(&mut out, &Ok(items));
        assert_eq!(
            write_err.err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert!(out.is_empty(), "header must not be written when cap fails");

        let mut raw = Vec::new();
        raw.extend_from_slice(&BARCODE_RESP_MAGIC);
        raw.push(STATUS_OK);
        raw.extend_from_slice(&5u32.to_le_bytes());
        for i in 0..5 {
            let mut meta = [0u8; RESPONSE_META_BYTES];
            meta[32..36].copy_from_slice(&2u32.to_le_bytes()); // kind "QR"
            meta[36..40].copy_from_slice(&(MAX_TEXT_BYTES as u32).to_le_bytes());
            raw.extend_from_slice(&meta);
            if i < 4 {
                raw.extend_from_slice(b"QR");
                raw.extend(std::iter::repeat_n(b'y', MAX_TEXT_BYTES));
            }
        }
        let read_err = read_barcode_response(&mut Cursor::new(raw));
        assert_eq!(
            read_err.err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidData)
        );
    }

    #[test]
    fn writers_enforce_count_and_field_caps() {
        let too_many_blocks: Vec<OcrBlock> = (0..=MAX_OCR_BLOCKS)
            .map(|_| OcrBlock {
                text: String::new(),
                normalized_bounds: LogicalRect::new(0.0, 0.0, 0.0, 0.0),
                confidence: 1.0,
            })
            .collect();
        let mut buf = Vec::new();
        assert_eq!(
            write_response(&mut buf, &Ok(too_many_blocks))
                .err()
                .map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert!(buf.is_empty());

        let oversized_text = vec![OcrBlock {
            text: "a".repeat(MAX_TEXT_BYTES + 1),
            normalized_bounds: LogicalRect::new(0.0, 0.0, 1.0, 1.0),
            confidence: 1.0,
        }];
        assert_eq!(
            write_response(&mut buf, &Ok(oversized_text))
                .err()
                .map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert!(buf.is_empty());

        let too_many_barcodes: Vec<BarcodeDetection> = (0..=MAX_BARCODE_RESULTS)
            .map(|_| BarcodeDetection {
                payload: "ok".to_string(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.0, 0.0, 1.0, 1.0),
            })
            .collect();
        assert_eq!(
            write_barcode_response(&mut buf, &Ok(too_many_barcodes))
                .err()
                .map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert!(buf.is_empty());

        let oversized_kind = vec![BarcodeDetection {
            payload: "ok".to_string(),
            kind: "K".repeat(MAX_BARCODE_KIND_BYTES + 1),
            normalized_bounds: LogicalRect::new(0.0, 0.0, 1.0, 1.0),
        }];
        assert_eq!(
            write_barcode_response(&mut buf, &Ok(oversized_kind))
                .err()
                .map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert!(buf.is_empty());

        let oversized_payload = vec![BarcodeDetection {
            payload: "p".repeat(MAX_TEXT_BYTES + 1),
            kind: "QR".to_string(),
            normalized_bounds: LogicalRect::new(0.0, 0.0, 1.0, 1.0),
        }];
        assert_eq!(
            write_barcode_response(&mut buf, &Ok(oversized_payload))
                .err()
                .map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn readers_reject_non_finite_floats() {
        let ocr_cases = [
            (f32::NAN, [0.0, 0.0, 1.0, 1.0]),
            (f32::INFINITY, [0.0, 0.0, 1.0, 1.0]),
            (f32::NEG_INFINITY, [0.0, 0.0, 1.0, 1.0]),
            (0.9, [f64::NAN, 0.0, 1.0, 1.0]),
            (0.9, [0.0, f64::INFINITY, 1.0, 1.0]),
            (0.9, [0.0, 0.0, f64::NEG_INFINITY, 1.0]),
            (0.9, [0.0, 0.0, 1.0, f64::NAN]),
        ];
        for (conf, [x, y, w, h]) in ocr_cases {
            let mut raw = Vec::new();
            raw.extend_from_slice(&RESP_MAGIC);
            raw.push(STATUS_OK);
            raw.extend_from_slice(&1u32.to_le_bytes());
            let mut meta = [0u8; RESPONSE_META_BYTES];
            meta[0..4].copy_from_slice(&conf.to_le_bytes());
            meta[4..12].copy_from_slice(&x.to_le_bytes());
            meta[12..20].copy_from_slice(&y.to_le_bytes());
            meta[20..28].copy_from_slice(&w.to_le_bytes());
            meta[28..36].copy_from_slice(&h.to_le_bytes());
            meta[36..40].copy_from_slice(&0u32.to_le_bytes());
            raw.extend_from_slice(&meta);
            let res = read_response(&mut Cursor::new(raw));
            assert_eq!(
                res.err().map(|e| e.kind()),
                Some(io::ErrorKind::InvalidData),
                "expected InvalidData for OCR ({conf}, [{x}, {y}, {w}, {h}])"
            );
        }

        let barcode_cases = [
            [f64::NAN, 0.0, 1.0, 1.0],
            [0.0, f64::INFINITY, 1.0, 1.0],
            [0.0, 0.0, f64::NEG_INFINITY, 1.0],
            [0.0, 0.0, 1.0, f64::NAN],
        ];
        for [x, y, w, h] in barcode_cases {
            let mut raw = Vec::new();
            raw.extend_from_slice(&BARCODE_RESP_MAGIC);
            raw.push(STATUS_OK);
            raw.extend_from_slice(&1u32.to_le_bytes());
            let mut meta = [0u8; RESPONSE_META_BYTES];
            meta[0..8].copy_from_slice(&x.to_le_bytes());
            meta[8..16].copy_from_slice(&y.to_le_bytes());
            meta[16..24].copy_from_slice(&w.to_le_bytes());
            meta[24..32].copy_from_slice(&h.to_le_bytes());
            meta[32..36].copy_from_slice(&0u32.to_le_bytes());
            meta[36..40].copy_from_slice(&0u32.to_le_bytes());
            raw.extend_from_slice(&meta);
            let res = read_barcode_response(&mut Cursor::new(raw));
            assert_eq!(
                res.err().map(|e| e.kind()),
                Some(io::ErrorKind::InvalidData),
                "expected InvalidData for barcode [{x}, {y}, {w}, {h}]"
            );
        }
    }
}
