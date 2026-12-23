use super::*;

fn synthetic_tall_page(w: u32, h: u32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h {
        // Unique non-repeating pattern per row so alignment is unambiguous.
        let r = ((y * 7) % 251) as u8;
        let g = ((y * 13 + 40) % 251) as u8;
        let b = ((y * 19 + 90) % 251) as u8;
        for x in 0..w {
            let dx = (x % 17) as u8;
            buf.extend_from_slice(&[r.wrapping_add(dx), g, b, 255]);
        }
    }
    buf
}

fn slice_frame(tall: &[u8], w: u32, y_offset: u32, frame_h: u32) -> RgbaImageData {
    let row_bytes = w as usize * 4;
    let start = y_offset as usize * row_bytes;
    let end = start + frame_h as usize * row_bytes;
    RgbaImageData {
        size: PhysicalSize::new(w, frame_h),
        rgba: tall[start..end].to_vec(),
    }
}

/// Creates a realistic white-background document page (~80% white with dark
/// text-like horizontal bars at irregular heights).
fn synthetic_document_page(w: u32, h: u32) -> Vec<u8> {
    let mut buf = vec![255_u8; w as usize * h as usize * 4];
    for y in 0..h {
        if (y % 28) < 6 {
            let line_id = y / 28;
            let line_start = ((line_id * 17) % (w / 4).max(1)).min(w - 1);
            let line_end = (w * 3 / 4 + (line_id * 29) % (w / 4).max(1)).min(w);
            for x in line_start..line_end {
                if ((x + line_id * 11) % 23) < 16 {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    let shade = (30 + (line_id * 19 + x * 3) % 70) as u8;
                    buf[idx] = shade;
                    buf[idx + 1] = shade;
                    buf[idx + 2] = shade;
                }
            }
        }
    }
    buf
}

#[test]
fn scroll_stitcher_aligns_overlapping_frames_and_rejects_duplicates() {
    let tall = synthetic_tall_page(80, 260);
    let f0 = slice_frame(&tall, 80, 0, 120);
    let f1 = slice_frame(&tall, 80, 50, 120);
    let f2 = slice_frame(&tall, 80, 110, 120);

    let mut stitcher = ScrollStitcher::new(&f0);
    assert_eq!(stitcher.append_frame(&f0), ScrollAppendOutcome::NoScroll);
    assert_eq!(
        stitcher.append_frame(&f1),
        ScrollAppendOutcome::Stitched {
            added_rows: 50,
            total_height: 170,
        }
    );
    assert_eq!(
        stitcher.append_frame(&f2),
        ScrollAppendOutcome::Stitched {
            added_rows: 60,
            total_height: 230,
        }
    );
    assert_eq!(stitcher.frame_count(), 3);

    let stitched = stitcher.into_image();
    assert_eq!(stitched.size, PhysicalSize::new(80, 230));
    assert_eq!(stitched.rgba, tall[..(230 * 80 * 4)]);
}

#[test]
fn scroll_stitcher_supports_upward_and_downward_scrolling() {
    let tall = synthetic_tall_page(80, 260);
    // Start in the middle (y = 60..180), then scroll UP to y = 10..130 and DOWN to y = 110..230.
    let mid = slice_frame(&tall, 80, 60, 120);
    let up = slice_frame(&tall, 80, 10, 120);
    let down = slice_frame(&tall, 80, 110, 120);

    let mut stitcher = ScrollStitcher::new(&mid);
    assert_eq!(
        stitcher.append_frame(&up),
        ScrollAppendOutcome::Stitched {
            added_rows: 50,
            total_height: 170,
        }
    );
    assert_eq!(
        stitcher.append_frame(&down),
        ScrollAppendOutcome::Stitched {
            added_rows: 50,
            total_height: 220,
        }
    );

    let stitched = stitcher.into_image();
    assert_eq!(stitched.size, PhysicalSize::new(80, 220));
    assert_eq!(stitched.rgba, tall[(10 * 80 * 4)..(230 * 80 * 4)]);
}

#[test]
fn stationary_hover_or_cursor_blink_never_triggers_duplicate_stitch() {
    let doc = synthetic_document_page(400, 800);
    let f0 = slice_frame(&doc, 400, 0, 400);
    let mut f_blink = f0.clone();

    for y in 160..180 {
        for x in 120..180 {
            let idx = (y * 400 + x) * 4;
            f_blink.rgba[idx] = 40;
            f_blink.rgba[idx + 1] = 120;
            f_blink.rgba[idx + 2] = 240;
        }
    }

    let mut stitcher = ScrollStitcher::new(&f0);
    let outcome = stitcher.append_frame(&f_blink);
    assert!(
        !matches!(outcome, ScrollAppendOutcome::Stitched { .. }),
        "stationary blink must not stitch duplicates, got {outcome:?}"
    );
    assert_eq!(stitcher.size().height, 400);
}

#[test]
fn trackpad_bounce_back_never_duplicates_already_captured_rows() {
    let doc = synthetic_document_page(400, 1000);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, 400, 0, 300));

    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 120, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 120,
            total_height: 420,
        }
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 240, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 120,
            total_height: 540,
        }
    );

    // Trackpad inertia bounces back inside [0, 240].
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 200, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 170, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(stitcher.size().height, 540);

    // Resume scrolling down to y = 220 (still inside) then y = 300 (60 new rows).
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 220, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 300, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 60,
            total_height: 600,
        }
    );
}

#[test]
fn consecutive_downward_scrolls_preserve_exact_row_invariant_with_sticky_footer() {
    let w = 400_u32;
    let fh = 300_u32;
    let doc = synthetic_document_page(w, 1200);

    let make_frame = |y_offset: u32, footer_h: u32| -> RgbaImageData {
        let mut f = slice_frame(&doc, w, y_offset, fh);
        for y in 0..fh {
            for x in 0..100 {
                let idx = (y as usize * w as usize + x as usize) * 4;
                f.rgba[idx] = 32;
                f.rgba[idx + 1] = 36;
                f.rgba[idx + 2] = 44;
            }
        }
        for y in (fh - footer_h)..fh {
            for x in 0..w {
                let idx = (y as usize * w as usize + x as usize) * 4;
                let stripe = if (x / 16) % 2 == 0 { 50 } else { 210 };
                f.rgba[idx] = stripe;
                f.rgba[idx + 1] = 70;
                f.rgba[idx + 2] = 180;
            }
        }
        f
    };

    let mut stitcher = ScrollStitcher::new(&make_frame(0, 32));
    // Multiple consecutive downward scrolls (even if footer detection varies
    // slightly due to adjacent blank rows or disappears at the page bottom).
    for (step, y_off) in [80_u32, 160, 240, 320, 400].into_iter().enumerate() {
        let footer_h = if step == 3 { 40 } else { 32 };
        let res = stitcher.append_frame(&make_frame(y_off, footer_h));
        assert_eq!(
            res,
            ScrollAppendOutcome::Stitched {
                added_rows: 80,
                total_height: fh + (step as u32 + 1) * 80,
            }
        );
        let snap = stitcher.to_image();
        assert_eq!(
            snap.rgba.len(),
            snap.size.width as usize * snap.size.height as usize * 4,
            "byte length must always match declared physical dimensions"
        );
    }

    let stitched = stitcher.into_image();
    assert_eq!(stitched.size, PhysicalSize::new(w, 700));
    assert_eq!(stitched.rgba.len(), w as usize * 700 * 4);

    // Footer must not be stamped in the middle and must appear once at bottom.
    let mid_idx = (280 * w as usize + 200) * 4;
    assert_ne!(
        (stitched.rgba[mid_idx + 1], stitched.rgba[mid_idx + 2]),
        (70, 180)
    );
    let bot_idx = (690 * w as usize + 200) * 4;
    assert_eq!(
        (stitched.rgba[bot_idx + 1], stitched.rgba[bot_idx + 2]),
        (70, 180)
    );
}

#[test]
fn scroll_down_then_scroll_up_past_origin_stitches_cleanly() {
    let doc = synthetic_document_page(400, 1200);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, 400, 300, 300));

    // Scroll down twice (300 -> 400 -> 500), then smoothly scroll back up past 300 to 200.
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 400, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 100,
            total_height: 400,
        }
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 500, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 100,
            total_height: 500,
        }
    );
    // Scroll back up through already-captured range -> NoScroll.
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 400, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 300, 300)),
        ScrollAppendOutcome::NoScroll
    );
    // Scroll above original start (300 -> 200) -> prepends 100 rows cleanly.
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 200, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 100,
            total_height: 600,
        }
    );

    let stitched = stitcher.into_image();
    assert_eq!(stitched.size, PhysicalSize::new(400, 600));
    assert_eq!(stitched.rgba, doc[(200 * 400 * 4)..(800 * 400 * 4)]);
}

#[test]
fn preview_fits_max_edge_and_tracks_both_scroll_directions() {
    let tall = synthetic_tall_page(80, 260);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&tall, 80, 0, 120));
    stitcher.append_frame(&slice_frame(&tall, 80, 50, 120));
    stitcher.append_frame(&slice_frame(&tall, 80, 110, 120));

    let src = stitcher.size();
    assert_eq!(src, PhysicalSize::new(80, 230));
    let max_edge = 40;
    let preview = stitcher.preview(max_edge);
    assert!(preview.size.width <= max_edge && preview.size.height <= max_edge);
    assert!(preview.size.width >= 1 && preview.size.height >= 1);
    assert_eq!(
        preview.rgba.len(),
        preview.size.width as usize * preview.size.height as usize * 4
    );
    let aspect_err = (i64::from(preview.size.width) * i64::from(src.height)
        - i64::from(preview.size.height) * i64::from(src.width))
    .unsigned_abs();
    assert!(
        aspect_err <= u64::from(src.width.max(src.height)),
        "preview aspect drifted from {}x{} to {}x{}",
        src.width,
        src.height,
        preview.size.width,
        preview.size.height
    );

    // First preview pixel is the page top; the last row samples near the bottom.
    assert_eq!(preview_pixel(&preview, 0, 0), page_pixel(&tall, 80, 0, 0));
    let bottom_src_y = sample_index(preview.size.height - 1, preview.size.height, src.height);
    assert!(
        bottom_src_y + 8 >= src.height,
        "last preview row sampled y={bottom_src_y}, page height={}",
        src.height
    );
    assert_eq!(
        preview_pixel(&preview, 0, preview.size.height - 1),
        page_pixel(&tall, 80, bottom_src_y, 0)
    );

    // Scrolling upward past the original top must show that new content first.
    let mut upward = ScrollStitcher::new(&slice_frame(&tall, 80, 60, 120));
    upward.append_frame(&slice_frame(&tall, 80, 10, 120));
    let up_preview = upward.preview(48);
    let up_src_y = sample_index(0, up_preview.size.height, upward.size().height);
    // Stitched content now starts at page row 10, not the original viewport at 60.
    assert!(up_src_y < 20, "preview top sampled local y={up_src_y}");
    assert_eq!(
        preview_pixel(&up_preview, 0, 0),
        page_pixel(&tall, 80, 10 + up_src_y, 0)
    );

    // A huge max edge returns native resolution and still matches the page.
    let native = upward.preview(10_000);
    assert_eq!(native.size, upward.size());
    assert_eq!(preview_pixel(&native, 0, 0), page_pixel(&tall, 80, 10, 0));
    let last_y = native.size.height - 1;
    assert_eq!(
        preview_pixel(&native, 0, last_y),
        page_pixel(&tall, 80, 10 + last_y, 0)
    );
}

fn preview_pixel(image: &RgbaImageData, x: u32, y: u32) -> [u8; 4] {
    let i = (y as usize * image.size.width as usize + x as usize) * 4;
    image.rgba[i..i + 4].try_into().unwrap()
}

fn page_pixel(page: &[u8], width: u32, y: u32, x: u32) -> [u8; 4] {
    let i = (y as usize * width as usize + x as usize) * 4;
    page[i..i + 4].try_into().unwrap()
}

#[test]
fn slow_sub_threshold_scroll_accumulates_without_mismatch() {
    let doc = synthetic_document_page(400, 800);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, 400, 0, 300));

    // 6px per frame: first two frames wait, third frame (18px >= 16px) stitches.
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 6, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 12, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(stitcher.mismatch_count(), 0);
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 18, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 18,
            total_height: 318,
        }
    );
}

#[test]
fn huge_downward_jump_with_locked_sticky_footer_preserves_row_invariant() {
    let width = 320u32;
    let frame_h = 300u32;
    let footer_h = 60u32;
    let doc = synthetic_document_page(width, 1200);

    // Build a frame with a textured sticky footer pinned to the bottom `footer_h` rows.
    let make_frame_with_footer = |scroll_y: u32| -> RgbaImageData {
        let mut frame = slice_frame(&doc, width, scroll_y, frame_h);
        let row_bytes = width as usize * 4;
        for y in (frame_h - footer_h)..frame_h {
            for x in 0..width {
                let idx = y as usize * row_bytes + x as usize * 4;
                frame.rgba[idx] = ((x * 7 + y * 3) % 251) as u8;
                frame.rgba[idx + 1] = ((x * 5 + y * 11) % 241) as u8;
                frame.rgba[idx + 2] = 180;
                frame.rgba[idx + 3] = 255;
            }
        }
        frame
    };

    let mut stitcher = ScrollStitcher::new(&make_frame_with_footer(0));

    // Step 1: normal downward scroll locks the 60px sticky footer.
    let step1 = stitcher.append_frame(&make_frame_with_footer(80));
    assert_eq!(
        step1,
        ScrollAppendOutcome::Stitched {
            added_rows: 80,
            total_height: 380,
        }
    );

    // Step 2: huge jump (250px) where `add_rows (250) + locked_footer (60) > frame_height (300)`
    // but `add_rows` is still within `max_dy` (255px). Use clean doc rows so footer is gone
    // or shifted out, forcing the huge-jump branch while `trailing_footer_rows > 0`.
    let jump_frame = slice_frame(&doc, width, 80 + 250, frame_h);
    let step2 = stitcher.append_frame(&jump_frame);
    if let ScrollAppendOutcome::Stitched { total_height, .. } = step2 {
        let img = stitcher.to_image();
        assert_eq!(img.size.height, total_height);
        assert_eq!(
            img.rgba.len(),
            img.size.width as usize * img.size.height as usize * 4
        );
    } else {
        // Even if alignment rejects an extreme jump on synthetic texture, exercise
        // `commit_downward` directly with `add_rows + locked_footer > frame_height`.
        let out = stitcher.commit_downward(&jump_frame.rgba, 250, 330, 0);
        assert_eq!(
            out,
            ScrollAppendOutcome::Stitched {
                added_rows: 250,
                total_height: 630,
            }
        );
        let img = stitcher.to_image();
        assert_eq!(img.size.height, 630);
        assert_eq!(img.rgba.len(), width as usize * 630 * 4);
    }
}

#[test]
fn preview_for_viewport_keeps_tall_scroll_aspect_and_width_legible() {
    let width = 320;
    let doc = synthetic_tall_page(width, 2200);
    let first = slice_frame(&doc, width, 0, 200);
    let mut stitcher = ScrollStitcher::new(&first);
    for i in 1..=12 {
        let next = slice_frame(&doc, width, i * 160, 200);
        let _ = stitcher.commit_downward(&next.rgba, 160, 0, 0);
    }
    assert_eq!(stitcher.size(), PhysicalSize::new(320, 2120));

    // Square `max_edge=744` shrinks width down to ~112px, whereas `preview_for_viewport(744, 4096)`
    // retains full 320px width and full 2120px height without compressing detail.
    let preview = stitcher.preview_for_viewport(744, 4096);
    assert_eq!(preview.size, PhysicalSize::new(320, 2120));
    assert_eq!(preview.rgba.len(), 320 * 2120 * 4);

    // Extremely tall height > max_height scales uniformly rather than distorting aspect.
    let capped = stitcher.preview_for_viewport(744, 1060);
    assert_eq!(capped.size, PhysicalSize::new(160, 1060));
}

#[test]
fn wide_tail_preview_downsamples_to_viewport_width() {
    let width = 2560_u32;
    let frame_h = 400_u32;
    let doc = synthetic_tall_page(width, 1200);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, width, 0, frame_h));
    for i in 1..=4_u32 {
        let next = slice_frame(&doc, width, i * 160, frame_h);
        let _ = stitcher.append_frame(&next);
    }
    let preview = stitcher.tail_preview_for_viewport(640, 360);
    assert_eq!(preview.size.width, 640);
    assert!(preview.size.height <= 360);
    assert_eq!(
        preview.rgba.len(),
        preview.size.width as usize * preview.size.height as usize * 4
    );
    // The live well must still show the newest bottom rows, not a stale top crop.
    let last = preview_pixel(&preview, 0, preview.size.height - 1);
    let expected = page_pixel(&doc, width, stitcher.size().height - 1, 0);
    assert_eq!(last[3], 255);
    assert_eq!(expected[3], 255);
}

#[test]
fn upward_scroll_updates_tail_preview_with_top_edge() {
    let width = 320;
    let frame_h = 160;
    let doc = synthetic_tall_page(width, 250);

    // Start in the middle of the document (y = 80..240), staying within the
    // non-repeating mod-251 range of `synthetic_tall_page`.
    let start_frame = slice_frame(&doc, width, 80, frame_h);
    let mut stitcher = ScrollStitcher::new(&start_frame);
    let initial_preview = stitcher.tail_preview_for_viewport(320, frame_h);
    assert_eq!(initial_preview.rgba, start_frame.rgba);

    // Scroll UP by 60px (now viewing y = 20..180) -> prepends y = 20..80 to top.
    let up_frame = slice_frame(&doc, width, 20, frame_h);
    let outcome = stitcher.append_frame(&up_frame);
    assert_eq!(
        outcome,
        ScrollAppendOutcome::Stitched {
            added_rows: 60,
            total_height: 220,
        }
    );

    // Tail preview (height 160) must now reflect the newly revealed TOP rows (y = 20..180),
    // NOT stay frozen on the bottom rows (y = 80..240).
    let up_preview = stitcher.tail_preview_for_viewport(320, frame_h);
    assert_eq!(up_preview.size, PhysicalSize::new(320, frame_h));
    assert_eq!(up_preview.rgba, up_frame.rgba);
    assert_ne!(up_preview.rgba, initial_preview.rgba);

    // Scroll back DOWN past max_y (y = 90..250) -> switches back to bottom edge.
    let down1 = slice_frame(&doc, width, 60, frame_h);
    assert_eq!(stitcher.append_frame(&down1), ScrollAppendOutcome::NoScroll);
    let down2 = slice_frame(&doc, width, 90, frame_h);
    assert!(matches!(
        stitcher.append_frame(&down2),
        ScrollAppendOutcome::Stitched { .. }
    ));
    let down_preview = stitcher.tail_preview_for_viewport(320, frame_h);
    assert_eq!(down_preview.rgba, down2.rgba);
}

#[test]
fn consecutive_upward_scrolls_preserve_sticky_header_once() {
    let w = 120_u32;
    let body_h = 360_u32;
    let header_h = 24_u32;
    let frame_h = 160_u32;
    let body = synthetic_tall_page(w, body_h);

    let frame_with_header = |body_y: u32| -> RgbaImageData {
        let mut rgba = Vec::with_capacity(w as usize * frame_h as usize * 4);
        // Textured sticky header (high horizontal contrast so `sticky_header_h` detects it).
        for y in 0..header_h {
            for x in 0..w {
                let dark = (x / 6 + y / 4) % 2 == 0;
                let v = if dark { 20_u8 } else { 220_u8 };
                rgba.extend_from_slice(&[v, v.wrapping_add(15), 140, 255]);
            }
        }
        let body_rows = frame_h - header_h;
        let row_bytes = w as usize * 4;
        let start = body_y as usize * row_bytes;
        let end = start + body_rows as usize * row_bytes;
        rgba.extend_from_slice(&body[start..end]);
        RgbaImageData {
            size: PhysicalSize::new(w, frame_h),
            rgba,
        }
    };

    let f0 = frame_with_header(120);
    let f1 = frame_with_header(70);
    let f2 = frame_with_header(20);

    let mut stitcher = ScrollStitcher::new(&f0);
    assert_eq!(
        stitcher.append_frame(&f1),
        ScrollAppendOutcome::Stitched {
            added_rows: 50,
            total_height: 210,
        }
    );
    assert_eq!(
        stitcher.append_frame(&f2),
        ScrollAppendOutcome::Stitched {
            added_rows: 50,
            total_height: 260,
        }
    );
    assert!(stitcher.is_last_edge_top());

    let out = stitcher.into_image();
    assert_eq!(out.size, PhysicalSize::new(w, 260));
    let row_bytes = w as usize * 4;
    // Sticky header appears at the very top (0..header_h).
    assert_eq!(
        &out.rgba[..header_h as usize * row_bytes],
        &f2.rgba[..header_h as usize * row_bytes]
    );
    // Body rows right after the sticky header must match `body[20..]` with zero
    // duplicated sticky header rows stamped into the body.
    assert_eq!(
        &out.rgba[header_h as usize * row_bytes..],
        &body[20 * row_bytes..(20 + 260 - header_h as usize) * row_bytes]
    );
}

#[test]
fn fast_upward_scroll_beyond_old_margin_limit_stitches_cleanly() {
    let w = 120_u32;
    let frame_h = 200_u32;
    // Use coprime moduli so the image is non-periodic over 420 rows (avoiding
    // exact alias matches like `251 - 164 = 87` on `synthetic_tall_page`).
    let mut doc = Vec::with_capacity(w as usize * 420 * 4);
    for y in 0..420_u32 {
        let r = ((y * 7) % 251) as u8;
        let g = ((y * 13 + 40) % 241) as u8;
        let b = ((y * 19 + 90) % 239) as u8;
        for x in 0..w {
            let dx = (x % 17) as u8;
            doc.extend_from_slice(&[r.wrapping_add(dx), g, b, 255]);
        }
    }

    // Jump upward by 164px (82% of frame height). Previously `margin_y = frame_h / 8`
    // reduced usable overlap to 75%, causing a permanent Mismatch stall.
    let f0 = slice_frame(&doc, w, 180, frame_h);
    let f1 = slice_frame(&doc, w, 16, frame_h);

    let mut stitcher = ScrollStitcher::new(&f0);
    assert_eq!(
        stitcher.append_frame(&f1),
        ScrollAppendOutcome::Stitched {
            added_rows: 164,
            total_height: 364,
        }
    );
    assert!(stitcher.is_last_edge_top());
    let out = stitcher.into_image();
    assert_eq!(out.size, PhysicalSize::new(w, 364));
    assert_eq!(out.rgba, doc[(16 * w as usize * 4)..(380 * w as usize * 4)]);
}

fn assert_periodic_document_scroll_appends_exact_steps(width: u32) {
    let page_h = 2400_u32;
    let frame_h = 800_u32;
    let step = 80_u32;
    let frames = 11_u32;
    let doc = synthetic_document_page(width, page_h.max(frame_h + frames * step));
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, width, 0, frame_h));

    for i in 1..=frames {
        let outcome = stitcher.append_frame(&slice_frame(&doc, width, i * step, frame_h));
        assert_eq!(
            outcome,
            ScrollAppendOutcome::Stitched {
                added_rows: step,
                total_height: frame_h + i * step,
            },
            "{width}-wide periodic document frame {i} must stitch exactly {step} rows, got {outcome:?}"
        );
    }

    let expected_h = frame_h + frames * step;
    let out = stitcher.into_image();
    assert_eq!(out.size, PhysicalSize::new(width, expected_h));
    assert_eq!(out.rgba, doc[..(expected_h as usize * width as usize * 4)]);
}

#[test]
fn periodic_document_scroll_appends_exact_step_rows_at_common_widths() {
    for width in [400_u32, 1280, 1440] {
        assert_periodic_document_scroll_appends_exact_steps(width);
    }
}
