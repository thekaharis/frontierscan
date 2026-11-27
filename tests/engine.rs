use frontierscan::engine::{self, curve::Curve, decode::LinearImage, params::*, pipeline::*};

/// Synthesise a colour negative: neutral grey ramp seen through an orange
/// mask with different dye-layer contrasts, then check the inversion is
/// monotonic and neutral.
fn synthetic_negative() -> LinearImage {
    let (w, h) = (256u32, 64u32);
    let base = [0.85f32, 0.45, 0.25]; // orange mask transmittance
    let gamma = [0.55f32, 0.62, 0.70]; // dye layer contrast
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for _y in 0..h {
        for x in 0..w {
            let log_e = x as f32 / (w - 1) as f32 * 2.4; // scene log exposure
            for c in 0..3 {
                let d = gamma[c] * log_e;
                let t = base[c] * 10f32.powf(-d);
                data.push((t * 65535.0) as u16);
            }
        }
    }
    LinearImage { width: w, height: h, data }
}

#[test]
fn inversion_is_monotonic_and_neutral() {
    let img = synthetic_negative();
    let mut params = EditParams::default();
    // check the bare inversion: cancel the warm print baseline
    params.look.temperature = -BASE_TEMPERATURE;
    let roi = CropRect::default();
    let a = analyze(&img, &roi, &params.look, None);
    let pipe = Pipeline::new(&params.look, &a);
    let out = pipe.render_rgb16(&img, (0, 0, img.width, 1));
    let mut prev = 0u32;
    for x in 0..img.width as usize {
        let p = &out[x * 3..x * 3 + 3];
        let lum = (p[0] as u32 + p[1] as u32 + p[2] as u32) / 3;
        assert!(lum + 200 >= prev, "not monotonic at {x}: {p:?} prev {prev} row {:?}", &out[(x - 3) * 3..x * 3]);
        prev = lum;
        // mid-tones of a grey ramp should be grey
        if (40..216).contains(&x) {
            let spread = *p.iter().max().unwrap() as i32 - *p.iter().min().unwrap() as i32;
            assert!(spread < 2500, "colour cast at {x}: {p:?}");
        }
    }
    // dense end = white, thin end = black
    assert!(out[(img.width as usize - 1) * 3 + 1] > 60000);
    assert!(out[1] < 4000);
}

#[test]
fn curve_is_monotone_and_hits_points() {
    let c = Curve { points: vec![(0.0, 0.0), (0.3, 0.1), (0.6, 0.9), (1.0, 1.0)] };
    let lut = c.bake(1001);
    assert!(lut.windows(2).all(|w| w[1] >= w[0] - 1e-6));
    assert!((lut[300] - 0.1).abs() < 1e-3);
    assert!((lut[600] - 0.9).abs() < 1e-3);
}

#[test]
fn neutral_picker_neutralises() {
    let img = synthetic_negative();
    let mut look = LookParams::default();
    look.temperature = 40.0;
    let a = analyze(&img, &CropRect::default(), &look, None);
    let i = (32 * img.width as usize + 128) * 3;
    let px = [0, 1, 2].map(|c| img.data[i + c] as f32 / 65535.0);
    let mut l0 = look.clone();
    l0.temperature = 0.0;
    l0.tint = 0.0;
    let (t, g) = Pipeline::neutralize(Pipeline::normalized_x(&l0, &a, px), l0.film);
    l0.temperature = t;
    l0.tint = g;
    let pipe = Pipeline::new(&l0, &a);
    let out = pipe.render_rgb16(&img, (128, 32, 1, 1));
    let spread = *out.iter().max().unwrap() as i32 - *out.iter().min().unwrap() as i32;
    assert!(spread < 1200, "{out:?}");
}

#[test]
fn profiles_roundtrip() {
    for p in builtin_profiles() {
        let s = serde_json::to_string(&p).unwrap();
        let q: Profile = serde_json::from_str(&s).unwrap();
        assert_eq!(p.look, q.look);
    }
    // older files missing new fields still load
    let q: Profile = serde_json::from_str(r#"{"name":"x","look":{"exposure":0.5}}"#).unwrap();
    assert_eq!(q.look.exposure, 0.5);
    let _ = engine::profiles_dir();
}

#[test]
fn brightness_moves_midtones_but_not_end_points() {
    let img = synthetic_negative();
    // cancel the print baseline so the ramp spans pure black..white
    let base = LookParams { exposure: -BASE_EXPOSURE, ..LookParams::default() };
    let a = analyze(&img, &CropRect::default(), &base, None);
    let row = |look: &LookParams| Pipeline::new(look, &a).render_rgb16(&img, (0, 0, img.width, 1));
    let g = |r: &[u16], x: usize| r[x * 3 + 1] as i32;
    let r0 = row(&base);
    let rb = row(&LookParams { brightness: 60.0, ..base.clone() });
    let re = row(&LookParams { exposure: 1.0, ..base.clone() });
    let last = img.width as usize - 1;
    // mid-tones get brighter with both
    assert!(g(&rb, 128) > g(&r0, 128) + 3000);
    assert!(g(&re, 128) > g(&r0, 128) + 3000);
    // brightness keeps black and white where they were
    assert!((g(&rb, 0) - g(&r0, 0)).abs() < 300, "{} vs {}", g(&rb, 0), g(&r0, 0));
    assert!((g(&rb, last) - g(&r0, last)).abs() < 300);
    // exposure lifts the shadows end too (it is a shift, not a gamma)
    assert!(g(&re, 20) > g(&rb, 20) || g(&re, 0) > g(&r0, 0) + 300);
}

#[test]
fn default_look_is_warm_for_colour_and_neutral_for_bw() {
    let img = synthetic_negative();
    let mid = |look: &LookParams| {
        let a = analyze(&img, &CropRect::default(), look, None);
        let o = Pipeline::new(look, &a).render_rgb16(&img, (128, 0, 1, 1));
        (o[0] as i32, o[1] as i32, o[2] as i32)
    };
    let (r, _, b) = mid(&LookParams::default());
    assert!(r > b + 1500, "default colour look should be warm: r {r} b {b}");
    let (r, g, b) = mid(&LookParams { film: FilmType::BwNegative, ..LookParams::default() });
    assert!((r - b).abs() < 200 && (r - g).abs() < 200, "B&W must stay neutral");
}

/// Camera-scan layout: a wide opaque holder around the frame (here 15% on
/// one side), a thin clear rebate, then the picture. Auto-crop must land on
/// the picture even though the holder covers a large part of the scan.
#[test]
fn autocrop_finds_frame_inside_wide_holder() {
    use frontierscan::engine::{decode::LinearImage, params::LookParams, pipeline::detect_frame};
    let (w, h) = (1200usize, 800usize);
    let (fx0, fy0, fx1, fy1) = (190usize, 100usize, 1150usize, 710usize); // picture
    let reb = 14;
    let base = [52000u16, 30000, 16000]; // orange film base (thinnest)
    let mut data = vec![0u16; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let inside = x >= fx0 && x < fx1 && y >= fy0 && y < fy1;
            let in_film = x + reb >= fx0 && x < fx1 + reb && y + reb >= fy0 && y < fy1 + reb;
            let px = if inside {
                // a textured negative: densities between base+0.3 and base+1.8
                let t = ((x * 7 + y * 13) % 97) as f32 / 97.0 * 0.5 + (x as f32 / w as f32) * 0.5;
                let d = 0.3 + 1.5 * t;
                base.map(|b| (b as f32 * 10f32.powf(-d)) as u16)
            } else if in_film {
                base
            } else {
                base.map(|b| (b as f32 * 0.01) as u16 + 80) // opaque holder
            };
            data[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&px);
        }
    }
    let img = LinearImage { width: w as u32, height: h as u32, data };
    let c = detect_frame(&img, &LookParams::default());
    let near = |found: f32, truth: f32, inward: f32| {
        let d = (found - truth) * inward; // >0 means inside the picture
        (-0.002..0.02).contains(&d)
    };
    assert!(near(c.x0, fx0 as f32 / w as f32, 1.0), "left {c:?}");
    assert!(near(c.x1, fx1 as f32 / w as f32, -1.0), "right {c:?}");
    assert!(near(c.y0, fy0 as f32 / h as f32, 1.0), "top {c:?}");
    assert!(near(c.y1, fy1 as f32 / h as f32, -1.0), "bottom {c:?}");
}
