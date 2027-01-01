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

#[test]
fn combined_v3_request_uploads_rgba_once_and_emits_both_responses() {
    let size = PhysicalSize::new(2, 2);
    let rgba = vec![42_u8; 16];
    let mut req_stream = Vec::new();
    write_combined_request(&mut req_stream, size, &rgba).expect("write v3 request");
    assert_eq!(req_stream.len(), 17 + 16, "RGBA payload must be sent once");

    let mut resp_stream = Vec::new();
    serve_typed_requests(
        &mut Cursor::new(req_stream),
        &mut resp_stream,
        |buf, sz| {
            assert_eq!(sz, size);
            assert_eq!(buf, rgba.as_slice());
            Ok(vec![OcrBlock {
                text: "Apus".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.2, 0.5, 0.3),
                confidence: 0.99,
            }])
        },
        |buf, sz| {
            assert_eq!(sz, size);
            assert_eq!(buf, rgba.as_slice());
            Ok(vec![BarcodeDetection {
                payload: "https://example.com".to_string(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.2, 0.3, 0.4, 0.4),
            }])
        },
    )
    .expect("serve v3 request");

    let mut reader = Cursor::new(resp_stream);
    let blocks = read_response(&mut reader)
        .expect("read ocr")
        .expect("ocr ok");
    let barcodes = read_barcode_response(&mut reader)
        .expect("read barcode")
        .expect("barcode ok");
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, "Apus");
    assert_eq!(barcodes.len(), 1);
    assert_eq!(barcodes[0].payload, "https://example.com");
}
