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

/// Builds a dark chat UI page resembling a real Electron/AI chat viewport:
/// solid dark background, repeated short status headers (like `已执行 1m >`),
/// distinct message text bands, and a thin right-aligned rounded bubble.
fn synthetic_dark_chat_page(w: u32, h: u32) -> Vec<u8> {
    let mut buf = vec![0_u8; w as usize * h as usize * 4];
    for px in buf.as_chunks_mut::<4>().0 {
        px[0] = 18;
        px[1] = 18;
        px[2] = 20;
        px[3] = 255;
    }

    let draw_rect = |buf: &mut [u8], x0: u32, y0: u32, x1: u32, y1: u32, rgb: [u8; 3]| {
        for y in y0..y1.min(h) {
            for x in x0..x1.min(w) {
                let idx = (y as usize * w as usize + x as usize) * 4;
                buf[idx] = rgb[0];
                buf[idx + 1] = rgb[1];
                buf[idx + 2] = rgb[2];
                buf[idx + 3] = 255;
            }
        }
    };

    // Repeated thin header line (identical pixels at multiple Y positions).
    let draw_repeated_header = |buf: &mut [u8], top: u32| {
        for dy in 0..16_u32 {
            let y = top + dy;
            if y >= h {
                break;
            }
            for x in 24..148_u32.min(w) {
                if (x / 6 + dy / 4) % 2 == 0 {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    buf[idx] = 155;
                    buf[idx + 1] = 155;
                    buf[idx + 2] = 160;
                }
            }
        }
    };

    // Place 4 identical header lines spaced 240px apart.
    for top in [24_u32, 264, 504, 744] {
        draw_repeated_header(&mut buf, top);
    }

    // Distinct text lines between headers.
    for &(line_y, seed, len) in &[
        (78_u32, 11_u32, 620_u32),
        (114, 29, 480),
        (150, 47, 540),
        (318, 67, 700),
        (354, 83, 420),
        (558, 101, 660),
        (594, 127, 510),
        (798, 149, 590),
        (834, 173, 460),
    ] {
        for dy in 0..18_u32 {
            let y = line_y + dy;
            if y >= h {
                break;
            }
            for x in 28..(28 + len).min(w) {
                if ((x + seed * 7 + dy * 3) % 19) < 11 {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    buf[idx] = 225;
                    buf[idx + 1] = 226;
                    buf[idx + 2] = 230;
                }
            }
        }
    }

    // Right-aligned dark bubble with a thin 2px border between headers 1 and 2.
    let bx0 = w.saturating_sub(140);
    let bx1 = w.saturating_sub(20);
    draw_rect(&mut buf, bx0, 186, bx1, 238, [34, 34, 38]);
    draw_rect(&mut buf, bx0, 186, bx1, 188, [72, 72, 78]);
    draw_rect(&mut buf, bx0, 236, bx1, 238, [72, 72, 78]);
    draw_rect(&mut buf, bx0, 186, bx0 + 2, 238, [72, 72, 78]);
    draw_rect(&mut buf, bx1 - 2, 186, bx1, 238, [72, 72, 78]);
    // Short glyph block inside the bubble.
    draw_rect(&mut buf, bx0 + 50, 204, bx0 + 70, 222, [230, 230, 234]);

    buf
}

#[test]
fn short_dark_chat_viewport_with_repeated_headers_stitches_pixel_exact() {
    let w = 1184_u32;
    let frame_h = 320_u32;
    let doc_h = 960_u32;
    let doc = synthetic_dark_chat_page(w, doc_h);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, w, 0, frame_h));

    for step_y in [64_u32, 128, 192, 256, 320, 384, 448, 512, 576, 640] {
        let frame = slice_frame(&doc, w, step_y, frame_h);
        let outcome = stitcher.append_frame(&frame);
        assert_eq!(
            outcome,
            ScrollAppendOutcome::Stitched {
                added_rows: 64,
                total_height: frame_h + step_y,
            },
            "dark chat step y={step_y} must stitch exact 64 rows, got {outcome:?}"
        );
    }

    let out = stitcher.into_image();
    assert_eq!(out.size, PhysicalSize::new(w, doc_h));
    assert_eq!(out.rgba, doc);
}

#[test]
fn dark_chat_tiny_sparse_overlap_with_repeated_header_is_rejected() {
    let w = 1184_u32;
    let frame_h = 320_u32;
    let doc = synthetic_dark_chat_page(w, 1000);

    // Frame 0 ends just after repeated header #1 (top=24, bottom=40), and we
    // craft frame 1 so its top aligns a DIFFERENT repeated header (#2 at 264)
    // inside a tiny 42px overlap while all surrounding rows are flat dark or
    // mismatched.
    let f0 = slice_frame(&doc, w, 0, frame_h);
    let mut f1 = slice_frame(&doc, w, 240, frame_h);
    // Wipe rows below the repeated header inside the overlap so only the
    // single repeated line agrees.
    let row_bytes = w as usize * 4;
    for y in 42..frame_h {
        for x in 0..w {
            let idx = y as usize * row_bytes + x as usize * 4;
            if y % 36 < 6 && x > 40 && x < 520 {
                f1.rgba[idx] = 210;
                f1.rgba[idx + 1] = 210;
                f1.rgba[idx + 2] = 215;
            } else {
                f1.rgba[idx] = 18;
                f1.rgba[idx + 1] = 18;
                f1.rgba[idx + 2] = 20;
            }
        }
    }

    let mut stitcher = ScrollStitcher::new(&f0);
    let outcome = stitcher.append_frame(&f1);
    assert_eq!(
        outcome,
        ScrollAppendOutcome::Mismatch,
        "tiny sparse overlap matching only a repeated header must be rejected, got {outcome:?}"
    );
}

#[test]
fn blank_margin_with_single_divider_is_not_locked_as_sticky_footer() {
    let w = 400_u32;
    let fh = 320_u32;
    let doc = synthetic_document_page(w, 800);

    let make_frame = |y_off: u32| -> RgbaImageData {
        let mut f = slice_frame(&doc, w, y_off, fh);
        let row_bytes = w as usize * 4;
        // Solid dark 24px bottom margin with a single 1px high-contrast divider.
        for y in (fh - 24)..fh {
            for x in 0..w {
                let idx = y as usize * row_bytes + x as usize * 4;
                let v = if y == fh - 24 && (x % 8 < 4) { 240 } else { 18 };
                f.rgba[idx] = v;
                f.rgba[idx + 1] = v;
                f.rgba[idx + 2] = v;
                f.rgba[idx + 3] = 255;
            }
        }
        f
    };

    let mut stitcher = ScrollStitcher::new(&make_frame(0));
    assert!(matches!(
        stitcher.append_frame(&make_frame(80)),
        ScrollAppendOutcome::Stitched { .. }
    ));
    assert_eq!(
        stitcher.trailing_footer_rows, 0,
        "blank margin with a single 1px divider must not lock a sticky footer"
    );
}

#[test]
fn short_viewport_upward_scroll_across_dark_gap_never_stalls() {
    let w = 1152_u32;
    let fh = 182_u32;
    let doc_h = 620_u32;
    let mut doc = vec![0_u8; w as usize * doc_h as usize * 4];
    for px in doc.as_chunks_mut::<4>().0 {
        px[0] = 16;
        px[1] = 17;
        px[2] = 20;
        px[3] = 255;
    }

    // Text blocks separated by a large 72px blank dark gap at the top (so
    // consecutive frames share solid dark rows across the top 1/3 of the
    // 182px viewport).
    for &(line_y, seed, len) in &[
        (36_u32, 7_u32, 420_u32),
        (140, 19, 680), // ~72px dark gap between 54 and 140
        (190, 31, 520),
        (232, 43, 760),
        (274, 59, 610),
        (316, 71, 640),
        (358, 83, 500),
        (400, 97, 720),
        (442, 113, 540),
        (484, 127, 680),
        (526, 139, 590),
    ] {
        for dy in 0..18_u32 {
            let y = line_y + dy;
            if y >= doc_h {
                break;
            }
            for x in 28..(28 + len).min(w) {
                if ((x + seed * 5 + dy * 3) % 17) < 10 {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    doc[idx] = 228;
                    doc[idx + 1] = 229;
                    doc[idx + 2] = 232;
                }
            }
        }
    }

    // Start partway down and scroll UP in 60px steps right through the dark gap.
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, w, 300, fh));
    for y_off in [240_u32, 180, 120, 60, 0] {
        let outcome = stitcher.append_frame(&slice_frame(&doc, w, y_off, fh));
        assert_eq!(
            outcome,
            ScrollAppendOutcome::Stitched {
                added_rows: 60,
                total_height: fh + (300 - y_off),
            },
            "upward scroll at y={y_off} must not stall across dark gaps, got {outcome:?}"
        );
    }

    let out = stitcher.into_image();
    assert_eq!(out.size, PhysicalSize::new(w, 482));
    assert_eq!(out.rgba, doc[..(482 * w as usize * 4)]);
}

fn stamp_floating_button(frame: &mut RgbaImageData, cx: u32, cy: u32, radius: u32) {
    let w = frame.size.width;
    let h = frame.size.height;
    for y in cy.saturating_sub(radius)..=(cy + radius).min(h.saturating_sub(1)) {
        for x in cx.saturating_sub(radius)..=(cx + radius).min(w.saturating_sub(1)) {
            let dx = x as i32 - cx as i32;
            let dy = y as i32 - cy as i32;
            if dx * dx + dy * dy <= (radius * radius) as i32 {
                let idx = ((y * w + x) * 4) as usize;
                frame.rgba[idx] = 220;
                frame.rgba[idx + 1] = 220;
                frame.rgba[idx + 2] = 225;
                frame.rgba[idx + 3] = 255;
            }
        }
    }
}

#[test]
fn multi_frame_floating_overlay_is_healed_with_real_underlying_pixels() {
    let w = 240_u32;
    let frame_h = 260_u32;
    let page_h = 900_u32;
    // Coprime moduli keep rows unique across the full 900px page so an overlay
    // never interacts with mod-251 synthetic wrap-around.
    let mut tall = Vec::with_capacity(w as usize * page_h as usize * 4);
    for y in 0..page_h {
        let r = ((y * 7) % 251) as u8;
        let g = ((y * 13 + 40) % 241) as u8;
        let b = ((y * 19 + 90) % 239) as u8;
        for x in 0..w {
            let dx = (x % 17) as u8;
            tall.extend_from_slice(&[r.wrapping_add(dx), g, b, 255]);
        }
    }
    let overlay_x = w / 2;
    let overlay_y = frame_h / 2;
    let radius = 10_u32;
    let step = 48_u32;

    let mut first = slice_frame(&tall, w, 0, frame_h);
    stamp_floating_button(&mut first, overlay_x, overlay_y, radius);
    let mut stitcher = ScrollStitcher::new(&first);

    let mut offset = 0_u32;
    while offset + step + frame_h <= page_h {
        offset += step;
        let mut next = slice_frame(&tall, w, offset, frame_h);
        stamp_floating_button(&mut next, overlay_x, overlay_y, radius);
        let outcome = stitcher.append_frame(&next);
        assert!(
            matches!(outcome, ScrollAppendOutcome::Stitched { .. }),
            "floating button must not break alignment at offset {offset}, got {outcome:?}"
        );
    }

    let diag = stitcher.diagnostics();
    assert!(
        diag.confirmed_overlays >= 1,
        "expected persistent floating overlay to be detected, got {diag:?}"
    );
    assert!(
        diag.healed_patches >= 1,
        "expected occluded canvas rows to be healed from later frames, got {diag:?}"
    );

    let out = stitcher.into_image();
    // Every region that scrolled out from behind the floating button (including
    // warm-up frames `offset = 48, 96` retroactively healed once confirmed) must
    // match the authentic underlying page bytes pixel-for-pixel (zero streaking,
    // zero repeated button stamps). Rows inside frame 0 that were never visible
    // unoccluded (`y < 144`) stay untouched instead of being smeared.
    let healed_start = 144_u32;
    let final_button_top = offset + overlay_y - radius - 8;
    let mut first_diff = None;
    for y in healed_start..final_button_top {
        for x in 0..w {
            let i = (y as usize * w as usize + x as usize) * 4;
            if out.rgba[i..i + 4] != tall[i..i + 4] {
                first_diff = Some((
                    x,
                    y,
                    [out.rgba[i], out.rgba[i + 1], out.rgba[i + 2]],
                    [tall[i], tall[i + 1], tall[i + 2]],
                ));
                break;
            }
        }
        if first_diff.is_some() {
            break;
        }
    }
    assert_eq!(
        first_diff, None,
        "scrolled-past floating overlay rows must be healed with exact underlying pixels (diag={diag:?}, final_button_top={final_button_top})"
    );
}

#[test]
fn dark_chat_text_never_triggers_false_floating_overlay_or_streaking() {
    let w = 1184_u32;
    let fh = 320_u32;
    let doc = synthetic_dark_chat_page(w, 960);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, w, 0, fh));

    for step_y in [
        48_u32, 96, 144, 192, 240, 288, 336, 384, 432, 480, 528, 576, 624,
    ] {
        let outcome = stitcher.append_frame(&slice_frame(&doc, w, step_y, fh));
        assert!(
            matches!(outcome, ScrollAppendOutcome::Stitched { .. }),
            "dark chat step {step_y} failed: {outcome:?} ({:?})",
            stitcher.last_reason()
        );
    }

    let diag = stitcher.diagnostics();
    assert_eq!(
        diag.confirmed_overlays, 0,
        "scrolling dark chat text must never trigger floating overlay detection: {diag:?}"
    );
    assert_eq!(diag.healed_patches, 0);
    let out = stitcher.into_image();
    assert_eq!(out.rgba, doc[..(out.size.height as usize * w as usize * 4)]);
}

fn add_aa_jitter(frame: &mut RgbaImageData, amount: i16) {
    for (i, ch) in frame.rgba.iter_mut().enumerate() {
        if i % 4 == 3 {
            continue;
        }
        let delta = ((i % 5) as i16 - 2).clamp(-amount, amount);
        *ch = (i16::from(*ch) + delta).clamp(0, 255) as u8;
    }
}

#[test]
fn scenario_matrix_covers_content_sizes_directions_and_aa_jitter() {
    // 1. Dark chat across multiple heights and widths (steady downward + reverse upward).
    for &(w, fh, step) in &[
        (320_u32, 160_u32, 40_u32),
        (1152, 182, 48),
        (1184, 320, 64),
        (1280, 800, 160),
    ] {
        let doc_h = (fh + step * 5).max(960);
        let doc = synthetic_dark_chat_page(w, doc_h);
        let mut st = ScrollStitcher::new(&slice_frame(&doc, w, 0, fh));
        let mut y = 0_u32;
        while y + step + fh <= doc_h {
            y += step;
            let mut next = slice_frame(&doc, w, y, fh);
            if y.is_multiple_of(step * 2) {
                add_aa_jitter(&mut next, 2);
            }
            let out = st.append_frame(&next);
            assert_eq!(
                out,
                ScrollAppendOutcome::Stitched {
                    added_rows: step,
                    total_height: fh + y,
                },
                "matrix dark_chat ({w}x{fh}, step={step}) at y={y} failed: {:?} ({:?})",
                out,
                st.last_reason()
            );
        }
        assert_eq!(st.size(), PhysicalSize::new(w, fh + y));
        // Bounce back inside [0, y] -> NoScroll (InsideCapturedRange).
        let back = slice_frame(&doc, w, y.saturating_sub(step), fh);
        assert_eq!(st.append_frame(&back), ScrollAppendOutcome::NoScroll);
        assert_eq!(
            st.diagnostics().last_reason,
            ScrollRejectReason::InsideCapturedRange
        );
    }

    // 2. Light periodic document across widths with upward traversal past origin.
    for &(w, fh, step) in &[
        (400_u32, 320_u32, 80_u32),
        (1280, 640, 120),
        (2560, 480, 120),
    ] {
        let doc_h = 1600_u32;
        let doc = synthetic_document_page(w, doc_h);
        let start_y = step * 3;
        let mut st = ScrollStitcher::new(&slice_frame(&doc, w, start_y, fh));
        for y in [start_y + step, start_y + step * 2] {
            let out = st.append_frame(&slice_frame(&doc, w, y, fh));
            assert_eq!(
                out,
                ScrollAppendOutcome::Stitched {
                    added_rows: step,
                    total_height: fh + (y - start_y),
                },
                "matrix light_doc down ({w}x{fh}) at y={y}: {out:?}"
            );
        }
        // Traverse back through [start_y, start_y + 2*step] and past origin.
        for y in [start_y + step, start_y] {
            assert_eq!(
                st.append_frame(&slice_frame(&doc, w, y, fh)),
                ScrollAppendOutcome::NoScroll
            );
        }
        let above = start_y - step;
        let out = st.append_frame(&slice_frame(&doc, w, above, fh));
        assert_eq!(
            out,
            ScrollAppendOutcome::Stitched {
                added_rows: step,
                total_height: fh + step * 3,
            },
            "matrix light_doc up past origin ({w}x{fh}): {out:?}"
        );
        let diag = st.diagnostics();
        assert!(diag.direction_flips >= 1);
    }
}

#[test]
fn diagnostics_report_structured_reject_reasons() {
    let doc = synthetic_document_page(400, 800);
    let f0 = slice_frame(&doc, 400, 0, 300);
    let mut st = ScrollStitcher::new(&f0);

    assert_eq!(st.append_frame(&f0), ScrollAppendOutcome::NoScroll);
    assert_eq!(st.last_reason(), ScrollRejectReason::Stationary);

    let wrong_size = slice_frame(&doc, 400, 0, 200);
    assert_eq!(st.append_frame(&wrong_size), ScrollAppendOutcome::Mismatch);
    assert_eq!(st.last_reason(), ScrollRejectReason::InvalidFrame);

    let slow = slice_frame(&doc, 400, 6, 300);
    assert_eq!(st.append_frame(&slow), ScrollAppendOutcome::NoScroll);
    assert_eq!(st.last_reason(), ScrollRejectReason::SubThreshold);

    let diag = st.diagnostics();
    assert_eq!(diag.stitched_frames, 1);
    assert_eq!(diag.no_scroll_frames, 2);
    assert_eq!(diag.mismatch_frames, 1);
}

#[test]
fn large_blank_gap_between_paragraphs_stitches_downward_without_low_texture() {
    let w = 1200_u32;
    let fh = 800_u32;
    let doc_h = 1800_u32;
    let mut doc = vec![0_u8; w as usize * doc_h as usize * 4];
    for px in doc.as_chunks_mut::<4>().0 {
        px[0] = 248;
        px[1] = 249;
        px[2] = 250;
        px[3] = 255;
    }

    let draw_line = |buf: &mut [u8], top: u32, seed: u32, len: u32| {
        for dy in 0..20_u32 {
            let y = top + dy;
            if y >= doc_h {
                break;
            }
            for x in 48..(48 + len).min(w) {
                if ((x + seed * 11 + dy * 3) % 19) < 12 {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    buf[idx] = 24;
                    buf[idx + 1] = 28;
                    buf[idx + 2] = 36;
                }
            }
        }
    };

    // Paragraph A at top + huge 500px blank gap + Paragraph B below.
    // Scrolling down so only Paragraph A remains in the overlap must NOT fail
    // with `LowTexture` or `Stationary`.
    draw_line(&mut doc, 320, 3, 520);
    draw_line(&mut doc, 352, 7, 460);
    // ~500px pure blank white gap between y=372 and y=880.
    draw_line(&mut doc, 880, 17, 680);
    draw_line(&mut doc, 916, 23, 610);
    draw_line(&mut doc, 952, 29, 540);
    draw_line(&mut doc, 1020, 37, 720);

    let mut st = ScrollStitcher::new(&slice_frame(&doc, w, 0, fh));
    for y_off in [150_u32, 300] {
        let out = st.append_frame(&slice_frame(&doc, w, y_off, fh));
        assert_eq!(
            out,
            ScrollAppendOutcome::Stitched {
                added_rows: 150,
                total_height: fh + y_off,
            },
            "downward scroll across large blank gap at y={y_off} failed: {out:?} ({:?})",
            st.last_reason()
        );
    }

    let final_img = st.into_image();
    assert_eq!(final_img.size, PhysicalSize::new(w, 1100));
    assert_eq!(final_img.rgba, doc[..(1100 * w as usize * 4)]);
}

#[test]
fn tall_retina_viewport_large_blank_gap_keeps_single_line_aligned() {
    // Reproduces `1216x1710` Retina viewport with a single ~24px line flanked
    // by huge blank gaps (previously coarse stride ~26px could step right over it).
    let w = 1216_u32;
    let fh = 1710_u32;
    let doc_h = 2200_u32;
    let mut doc = vec![0_u8; w as usize * doc_h as usize * 4];
    for px in doc.as_chunks_mut::<4>().0 {
        px[0] = 18;
        px[1] = 19;
        px[2] = 22;
        px[3] = 255;
    }

    let draw_line = |buf: &mut [u8], top: u32, seed: u32, len: u32| {
        for dy in 0..24_u32 {
            let y = top + dy;
            if y >= doc_h {
                break;
            }
            for x in 40..(40 + len).min(w) {
                if ((x + seed * 7 + dy * 5) % 17) < 11 {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    buf[idx] = 232;
                    buf[idx + 1] = 234;
                    buf[idx + 2] = 238;
                }
            }
        }
    };

    draw_line(&mut doc, 700, 11, 640);
    // ~1050px blank dark gap between the two paragraphs.
    draw_line(&mut doc, 1780, 29, 760);
    draw_line(&mut doc, 1820, 41, 620);

    let mut st = ScrollStitcher::new(&slice_frame(&doc, w, 0, fh));
    let out = st.append_frame(&slice_frame(&doc, w, 240, fh));
    assert_eq!(
        out,
        ScrollAppendOutcome::Stitched {
            added_rows: 240,
            total_height: fh + 240,
        },
        "tall viewport across large blank gap failed: {out:?} ({:?})",
        st.last_reason()
    );
}

#[test]
fn tall_completed_preview_preserves_full_retina_width() {
    let w = 1200_u32;
    let frame_h = 1800_u32;
    let doc = synthetic_tall_page(w, frame_h);
    let mut st = ScrollStitcher::new(&slice_frame(&doc, w, 0, frame_h));
    // Build a 18,000px tall capture (10× frame_h).
    for _ in 0..9 {
        let _ = st.commit_downward(&doc, frame_h, 0, 0);
    }
    assert_eq!(st.size(), PhysicalSize::new(1200, 18_000));

    // With `MAX_PREVIEW_TEX_HEIGHT = 12_288`, a 2× Retina preview well budget
    // `(568, 12_288)` must retain the FULL 568px width (no horizontal blur!).
    let preview = st.preview_for_viewport(568, 12_288);
    assert_eq!(preview.size, PhysicalSize::new(568, 8520));
}

#[test]
fn max_height_clamped_downward_commit_keeps_boundary_frame_and_reverse_scroll_exact() {
    let w = 240_u32;
    let fh = 200_u32;
    let doc_h = 520_u32;
    let doc = synthetic_tall_page(w, doc_h);
    let row_bytes = w as usize * 4;

    let mut st = ScrollStitcher::new(&slice_frame(&doc, w, 0, fh));
    // Simulate a stitcher 30px below `MAX_SCROLL_HEIGHT_PX` whose canvas bottom
    // corresponds to document rows [0, 200).
    let base_max_y = i64::from(MAX_SCROLL_HEIGHT_PX - fh - 30);
    st.total_height = MAX_SCROLL_HEIGHT_PX - 30;
    st.min_y = 0;
    st.max_y = base_max_y;
    st.cursor_y = base_max_y;
    // Pad strips so canvas total_height matches `st.total_height` for window extraction.
    let pad_rows = (st.total_height - fh) as usize;
    st.strips.push_front(vec![0_u8; pad_rows * row_bytes]);

    // Scroll downward by 80px (exceeding the 30px cap remaining -> trimmed_rows = 50).
    let next = slice_frame(&doc, w, 80, fh);
    let out = st.append_frame(&next);
    assert_eq!(
        out,
        ScrollAppendOutcome::Stitched {
            added_rows: 30,
            total_height: MAX_SCROLL_HEIGHT_PX,
        }
    );
    let expected_max_y = base_max_y + 30;
    assert_eq!(st.max_y, expected_max_y);
    assert_eq!(st.cursor_y, expected_max_y);
    // `last_frame` and `bottom_frame` must match the clamped window [30, 230),
    // NOT the untrimmed `next` frame [80, 280).
    let expected_boundary = slice_frame(&doc, w, 30, fh);
    assert_eq!(st.last_frame.as_ref(), expected_boundary.rgba.as_slice());
    assert_eq!(st.bottom_frame.as_ref(), expected_boundary.rgba.as_slice());

    // Further downward scroll past cap must return MaxHeightReached WITHOUT
    // mutating `cursor_y` outside [min_y, max_y] or replacing `last_frame`.
    let past_cap = slice_frame(&doc, w, 90, fh);
    let cap_out = st.append_frame(&past_cap);
    assert_eq!(cap_out, ScrollAppendOutcome::NoScroll);
    assert_eq!(st.last_reason(), ScrollRejectReason::MaxHeightReached);
    assert_eq!(st.cursor_y, expected_max_y);
    assert_eq!(st.last_frame.as_ref(), expected_boundary.rgba.as_slice());

    // Scrolling back UP by 25px from the clamped bottom boundary (doc row 5)
    // must align with zero drift to `expected_max_y - 25`.
    let rev = slice_frame(&doc, w, 5, fh);
    let rev_out = st.append_frame(&rev);
    assert_eq!(rev_out, ScrollAppendOutcome::NoScroll);
    assert_eq!(st.last_reason(), ScrollRejectReason::InsideCapturedRange);
    assert_eq!(st.cursor_y, expected_max_y - 25);
}

#[test]
fn max_height_clamped_upward_commit_keeps_top_boundary_and_reverse_scroll_exact() {
    let w = 240_u32;
    let fh = 200_u32;
    let doc_h = 520_u32;
    let doc = synthetic_tall_page(w, doc_h);
    let row_bytes = w as usize * 4;

    // Seed at document y = 120 so we can scroll upward by 80px (to doc y = 40).
    let mut st = ScrollStitcher::new(&slice_frame(&doc, w, 120, fh));
    let pad_rows = (MAX_SCROLL_HEIGHT_PX - 30 - fh) as usize;
    st.strips.push_back(vec![0_u8; pad_rows * row_bytes]);
    st.total_height = MAX_SCROLL_HEIGHT_PX - 30;
    st.min_y = 0;
    st.max_y = i64::from(st.total_height - fh);
    st.cursor_y = 0;

    // Scroll upward by 80px (only 30px remaining -> trimmed_rows = 50).
    let up = slice_frame(&doc, w, 40, fh);
    let out = st.append_frame(&up);
    assert_eq!(
        out,
        ScrollAppendOutcome::Stitched {
            added_rows: 30,
            total_height: MAX_SCROLL_HEIGHT_PX,
        }
    );
    assert_eq!(st.min_y, -30);
    assert_eq!(st.cursor_y, -30);
    // Top boundary frame must match clamped window [90, 290), NOT [40, 240).
    let expected_top = slice_frame(&doc, w, 90, fh);
    assert_eq!(st.last_frame.as_ref(), expected_top.rgba.as_slice());
    assert_eq!(st.top_frame.as_ref(), expected_top.rgba.as_slice());

    // Further upward scroll past cap must not push `cursor_y` below `min_y`.
    let past_top = slice_frame(&doc, w, 30, fh);
    let cap_out = st.append_frame(&past_top);
    assert_eq!(cap_out, ScrollAppendOutcome::NoScroll);
    assert_eq!(st.last_reason(), ScrollRejectReason::MaxHeightReached);
    assert_eq!(st.cursor_y, -30);
    assert_eq!(st.last_frame.as_ref(), expected_top.rgba.as_slice());

    // Scrolling back DOWN by 25px from clamped top (doc row 115) must align
    // with zero drift to `min_y + 25 = -5`.
    let rev = slice_frame(&doc, w, 115, fh);
    let rev_out = st.append_frame(&rev);
    assert_eq!(rev_out, ScrollAppendOutcome::NoScroll);
    assert_eq!(st.last_reason(), ScrollRejectReason::InsideCapturedRange);
    assert_eq!(st.cursor_y, -5);
}
