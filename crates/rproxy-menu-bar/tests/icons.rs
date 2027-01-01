use std::io::Cursor;

const SIDE: usize = 88;

fn tray_alpha(png: &[u8]) -> Vec<u8> {
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((frame.width, frame.height), (SIDE as u32, SIDE as u32));
    assert_eq!(frame.color_type, png::ColorType::Rgba);
    assert_eq!(frame.bit_depth, png::BitDepth::Eight);
    pixels[..frame.buffer_size()]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|rgba| rgba[3])
        .collect()
}

fn assert_tray_footprint(alpha: &[u8]) {
    let (mut left, mut top) = (SIDE, SIDE);
    let (mut right, mut bottom) = (0, 0);
    for (index, &opacity) in alpha.iter().enumerate() {
        let (x, y) = (index % SIDE, index / SIDE);
        if opacity >= 128 {
            left = left.min(x);
            right = right.max(x + 1);
            top = top.min(y);
            bottom = bottom.max(y + 1);
        }
    }

    // Both final templates share a centered 72 × 64 px footprint.
    assert_eq!((left, top, right, bottom), (8, 12, 80, 76));
    let area = f64::from(alpha.iter().map(|&opacity| u32::from(opacity)).sum::<u32>()) / 255.0;
    let reference_area = 2119.50;
    assert!(
        (area / reference_area - 1.0).abs() <= 0.01,
        "painted area {area:.1}px²"
    );
}

#[test]
fn normal_template_matches_the_shared_optical_footprint() {
    assert_tray_footprint(&tray_alpha(include_bytes!("../icons/glyph.png")));
}
