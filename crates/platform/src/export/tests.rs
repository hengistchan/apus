use super::*;

#[test]
fn decode_png_to_rgba_roundtrips_encoded_rgba() {
    let size = PhysicalSize::new(2, 2);
    let rgba = vec![
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 128,
    ];
    let bytes = encode_rgba_to_png(&rgba, size).expect("encode");
    let (decoded_size, decoded) = decode_png_to_rgba(&bytes).expect("decode");
    assert_eq!(decoded_size, size);
    assert_eq!(decoded, rgba);
}

#[test]
fn png_scale_factor_reads_retina_and_one_x_phys_chunks() {
    let rgba = vec![255_u8; 2 * 2 * 4];
    let retina =
        encode_rgba_to_png_with_scale(&rgba, PhysicalSize::new(2, 2), 2.0).expect("encode 2x png");
    let one_x =
        encode_rgba_to_png_with_scale(&rgba, PhysicalSize::new(2, 2), 1.0).expect("encode 1x png");
    let retina_scale = png_scale_factor_from_bytes(&retina).expect("2x pHYs");
    let one_x_scale = png_scale_factor_from_bytes(&one_x).expect("1x pHYs");
    assert!(
        (retina_scale - 2.0).abs() < 0.01,
        "144 DPI pHYs must decode as 2.0, got {retina_scale}"
    );
    assert!(
        (one_x_scale - 1.0).abs() < 0.01,
        "72 DPI pHYs must decode as 1.0, got {one_x_scale}"
    );
}

#[test]
fn decode_png_to_rgba_expands_indexed_palette() {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_palette(vec![255, 0, 0]);
        let mut writer = encoder.write_header().expect("header");
        writer.write_image_data(&[0]).expect("indexed pixel");
    }
    let (size, rgba) = decode_png_to_rgba(&bytes).expect("decode indexed png");
    assert_eq!(size, PhysicalSize::new(1, 1));
    assert_eq!(rgba, vec![255, 0, 0, 255]);
}

#[test]
fn decode_png_to_rgba_strips_16bit_samples() {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Sixteen);
        let mut writer = encoder.write_header().expect("header");
        writer
            .write_image_data(&[0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF])
            .expect("16-bit pixel");
    }
    let (size, rgba) = decode_png_to_rgba(&bytes).expect("decode 16-bit png");
    assert_eq!(size, PhysicalSize::new(1, 1));
    assert_eq!(rgba, vec![255, 0, 0, 255]);
}

#[test]
fn decode_png_to_rgba_rejects_oversized_header_and_allows_scroll_height() {
    fn build_fake_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']);
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8; // bit depth
        ihdr[9] = 6; // RGBA
        bytes.extend_from_slice(&(ihdr.len() as u32).to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&ihdr);
        bytes.extend_from_slice(&[0u8; 4]); // CRC (ignored until IDAT/check)
        bytes
    }

    // Single dimension over MAX_DECODE_DIMENSION (32_768) rejected.
    let wide = build_fake_png_header(MAX_DECODE_DIMENSION + 1, 1);
    assert!(decode_png_to_rgba(&wide).is_err());

    // Decoded RGBA size over MAX_DECODE_BYTES (256 MiB) rejected before allocation.
    let bomb = build_fake_png_header(16_384, 16_384);
    assert!(decode_png_to_rgba(&bomb).is_err());

    // Zero dimensions rejected.
    assert!(validate_decode_dimensions(0, 10, "PNG").is_err());
    assert!(validate_decode_dimensions(10, 0, "PNG").is_err());

    // Legitimate tall scroll PNG (1 x 32_768) still decodes cleanly.
    let tall_size = PhysicalSize::new(1, MAX_DECODE_DIMENSION);
    let tall_rgba = vec![42u8; (tall_size.height as usize) * 4];
    let tall_png = encode_rgba_to_png(&tall_rgba, tall_size).expect("encode tall png");
    let (decoded_size, decoded) = decode_png_to_rgba(&tall_png).expect("decode tall png");
    assert_eq!(decoded_size, tall_size);
    assert_eq!(decoded.len(), tall_rgba.len());
}

#[test]
fn png_scale_factor_is_none_without_phys_chunk() {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        writer
            .write_image_data(&[255, 0, 0, 255])
            .expect("image data");
    }
    assert_eq!(png_scale_factor_from_bytes(&bytes), None);
}

#[test]
fn encode_rgba_to_png_with_scale_writes_retina_phys_dpi() {
    let rgba = vec![255_u8; 2 * 2 * 4];
    let bytes =
        encode_rgba_to_png_with_scale(&rgba, PhysicalSize::new(2, 2), 2.0).expect("encode 2x png");
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let reader = decoder.read_info().expect("read png info");
    let dims = reader.info().pixel_dims.expect("expected pHYs chunk");
    assert_eq!(dims.unit, png::Unit::Meter);
    assert_eq!(dims.xppu, 5669);
}

#[test]
fn encode_rgba_to_png_with_profile_writes_display_p3_icc() {
    let rgba = vec![255_u8; 2 * 2 * 4];
    let bytes = encode_rgba_to_png_with_profile(
        &rgba,
        PhysicalSize::new(2, 2),
        2.0,
        CaptureColorProfile::DisplayP3,
    )
    .expect("encode p3 png");
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let reader = decoder.read_info().expect("read png info");
    #[cfg(target_os = "macos")]
    {
        assert!(
            reader.info().icc_profile.is_some(),
            "expected Display P3 iCCP chunk on macOS"
        );
        assert!(reader.info().srgb.is_none());
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert!(reader.info().srgb.is_some());
    }
}

#[test]
fn encode_rgba_to_jpeg_produces_valid_jfif_and_rejects_bad_input() {
    assert!(encode_rgba_to_jpeg(&[], PhysicalSize::new(0, 2), 85, 2.0).is_err());
    assert!(encode_rgba_to_jpeg(&[0; 4], PhysicalSize::new(2, 2), 85, 2.0).is_err());

    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u8 {
        for x in 0..16u8 {
            rgba.extend_from_slice(&[x * 16, y * 16, 128, 255]);
        }
    }
    let res = encode_rgba_to_jpeg(&rgba, PhysicalSize::new(16, 16), 85, 2.0);
    #[cfg(target_os = "macos")]
    {
        let bytes = res.expect("encode jpeg on macOS");
        assert!(bytes.len() > 2);
        assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF]);

        let path =
            std::env::temp_dir().join(format!("apus-export-test-{}.jpg", std::process::id()));
        save_rgba_as_jpeg(&rgba, PhysicalSize::new(16, 16), 85, 2.0, &path)
            .expect("save jpeg on macOS");
        assert_eq!(std::fs::read(&path).expect("read jpeg"), bytes);
        let _ = std::fs::remove_file(&path);
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert!(matches!(res, Err(PlatformError::Unimplemented(_))));
    }
}

#[test]
fn encode_rgba_to_webp_supports_lossy_and_lossless_round_trip() {
    assert!(encode_rgba_to_webp(&[], PhysicalSize::new(0, 2), 85, 2.0).is_err());
    assert!(encode_rgba_to_webp(&[0; 4], PhysicalSize::new(2, 2), 85, 2.0).is_err());
    assert!(encode_rgba_to_webp(&[0; 4], PhysicalSize::new(16_385, 1), 85, 1.0).is_err());

    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u8 {
        for x in 0..16u8 {
            rgba.extend_from_slice(&[x * 16, y * 16, 200, 255]);
        }
    }

    // Lossy opaque WebP
    let lossy =
        encode_rgba_to_webp(&rgba, PhysicalSize::new(16, 16), 80, 2.0).expect("encode lossy webp");
    assert_eq!(&lossy[..4], b"RIFF");
    assert_eq!(&lossy[8..12], b"WEBP");

    // Lossless WebP with transparency round-trips exact pixels
    rgba[3] = 128;
    let lossless = encode_rgba_to_webp(&rgba, PhysicalSize::new(16, 16), 100, 2.0)
        .expect("encode lossless webp");
    assert_eq!(&lossless[..4], b"RIFF");
    assert_eq!(&lossless[8..12], b"WEBP");

    let mut decoder =
        image_webp::WebPDecoder::new(std::io::Cursor::new(&lossless)).expect("webp decoder");
    assert_eq!(decoder.dimensions(), (16, 16));
    assert!(decoder.has_alpha());
    let mut decoded = vec![0u8; rgba.len()];
    decoder.read_image(&mut decoded).expect("decode webp");
    assert_eq!(decoded, rgba);

    let path = std::env::temp_dir().join(format!("apus-export-test-{}.webp", std::process::id()));
    save_rgba_as_webp(&rgba, PhysicalSize::new(16, 16), 100, 2.0, &path).expect("save webp");
    assert_eq!(std::fs::read(&path).expect("read webp"), lossless);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn flatten_rgba_on_white_handles_opaque_and_transparent_pixels() {
    let opaque = [10, 20, 30, 255, 200, 150, 100, 255];
    let res = flatten_rgba_on_white_if_needed(&opaque);
    assert!(matches!(res, std::borrow::Cow::Borrowed(_)));
    assert_eq!(res.as_ref(), &opaque);

    let mixed = [0, 0, 0, 0, 255, 0, 0, 128, 0, 0, 0, 128, 20, 40, 60, 255];
    let flattened = flatten_rgba_on_white_if_needed(&mixed);
    assert!(matches!(flattened, std::borrow::Cow::Owned(_)));
    assert_eq!(
        flattened.as_ref(),
        &[
            255, 255, 255, 255, // transparent black -> white
            255, 127, 127, 255, // half-transparent red -> light red
            127, 127, 127, 255, // half-transparent black -> mid-gray
            20, 40, 60, 255, // opaque unchanged
        ]
    );
}

#[test]
fn encode_rgba_to_jpeg_with_profile_and_transparency() {
    let mut rgba = vec![0u8; 8 * 8 * 4];
    // Leave alpha=0 on first row, opaque color on rest.
    for px in rgba[8 * 4..].as_chunks_mut::<4>().0 {
        *px = [32, 128, 224, 255];
    }
    let res = encode_rgba_to_jpeg_with_profile(
        &rgba,
        PhysicalSize::new(8, 8),
        90,
        2.0,
        CaptureColorProfile::DisplayP3,
    );
    #[cfg(target_os = "macos")]
    {
        let bytes = res.expect("encode Display P3 jpeg");
        assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF]);
        assert!(
            bytes
                .windows(b"ICC_PROFILE".len())
                .any(|w| w == b"ICC_PROFILE"),
            "expected APP2 ICC_PROFILE marker in Display P3 JPEG"
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert!(matches!(res, Err(PlatformError::Unimplemented(_))));
    }
}

#[test]
fn webp_export_falls_back_when_scroll_height_exceeds_vp8_limit() {
    assert!(!webp_dimensions_supported(
        PhysicalSize::new(1280, 20_000),
        85
    ));
    assert!(webp_dimensions_supported(
        PhysicalSize::new(1280, 16_000),
        85
    ));
    assert!(webp_dimensions_supported(
        PhysicalSize::new(1280, 16_384),
        100
    ));
}

#[test]
fn encode_rgba_to_webp_lossy_rejects_16384_and_lossless_allows_it() {
    let strip = vec![255u8; 16_384 * 4];
    assert!(encode_rgba_to_webp(&strip, PhysicalSize::new(16_384, 1), 85, 1.0).is_err());
    assert!(encode_rgba_to_webp(&strip, PhysicalSize::new(1, 16_384), 85, 1.0).is_err());

    let lossless = encode_rgba_to_webp(&strip, PhysicalSize::new(16_384, 1), 100, 1.0)
        .expect("lossless 16384x1 webp should succeed");
    let decoder =
        image_webp::WebPDecoder::new(std::io::Cursor::new(&lossless)).expect("webp decoder");
    assert_eq!(decoder.dimensions(), (16_384, 1));
}

#[test]
fn encode_rgba_to_webp_with_profile_embeds_display_p3_icc() {
    let rgba = vec![255u8; 4 * 4 * 4];
    let srgb = encode_rgba_to_webp_with_profile(
        &rgba,
        PhysicalSize::new(4, 4),
        100,
        1.0,
        CaptureColorProfile::Srgb,
    )
    .expect("encode srgb webp");
    let mut srgb_dec =
        image_webp::WebPDecoder::new(std::io::Cursor::new(&srgb)).expect("srgb decoder");
    assert!(srgb_dec.icc_profile().expect("srgb icc").is_none());

    let p3 = encode_rgba_to_webp_with_profile(
        &rgba,
        PhysicalSize::new(4, 4),
        100,
        1.0,
        CaptureColorProfile::DisplayP3,
    )
    .expect("encode p3 webp");
    let mut p3_dec = image_webp::WebPDecoder::new(std::io::Cursor::new(&p3)).expect("p3 decoder");
    #[cfg(target_os = "macos")]
    {
        assert!(
            p3_dec.icc_profile().expect("p3 icc").is_some(),
            "expected Display P3 ICCP chunk in WebP on macOS"
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert!(p3_dec.icc_profile().expect("p3 icc").is_none());
    }
}
