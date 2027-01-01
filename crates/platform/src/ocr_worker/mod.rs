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
const PROTOCOL_VERSION_COMBINED: u8 = 3;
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
    /// Single-upload combined text + QR/barcode recognition (protocol version 3).
    RecognizeTextAndBarcodes,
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

/// Writes a framed combined text + QR/barcode request (protocol version 3) to `writer`.
pub fn write_combined_request<W: Write>(
    writer: &mut W,
    size: PhysicalSize,
    rgba: &[u8],
) -> io::Result<()> {
    write_request_with_version(writer, PROTOCOL_VERSION_COMBINED, size, rgba)
}

/// Reads the next framed request (v1 text OCR, v2 barcode, or v3 combined) from `reader`.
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
        PROTOCOL_VERSION_COMBINED => VisionWorkerOp::RecognizeTextAndBarcodes,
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
            op: VisionWorkerOp::DetectBarcodes | VisionWorkerOp::RecognizeTextAndBarcodes,
            ..
        }) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected non-v1 request on v1 OCR reader",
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
            VisionWorkerOp::RecognizeTextAndBarcodes => {
                let text_out = text_handler(&req.rgba, req.size).map_err(|err| err.to_string());
                let barcode_out =
                    barcode_handler(&req.rgba, req.size).map_err(|err| err.to_string());
                write_response(writer, &text_out)?;
                write_barcode_response(writer, &barcode_out)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
