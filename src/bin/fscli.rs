//! Headless batch converter / benchmark: `fscli [--bw] [--tiff16] [--out DIR] files...`

use frontierscan::engine::{self, params::*, pipeline::Pipeline, ExportFormat};
use std::path::PathBuf;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let mut params = EditParams::default();
    let mut fmt = ExportFormat::Jpeg { quality: 95 };
    let mut out_dir: Option<PathBuf> = None;
    let mut files = Vec::new();
    let mut autocrop = false;
    let mut sheet: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--autocrop" => autocrop = true,
            "--profile-sheet" => sheet = args.next().map(PathBuf::from),
            "--hl" => params.look.balance = Balance::Highlights,
            "--avg" => params.look.balance = Balance::Average,
            "--bw" => params.look.film = FilmType::BwNegative,
            "--slide" => params.look.film = FilmType::Positive,
            "--tiff16" => fmt = ExportFormat::Tiff16,
            "--out" => out_dir = args.next().map(PathBuf::from),
            "--profile" => {
                let p: Profile = serde_json::from_str(&std::fs::read_to_string(args.next().unwrap())?)?;
                params.look = p.look;
            }
            _ => files.push(PathBuf::from(a)),
        }
    }
    for f in files {
        let t0 = Instant::now();
        let full = engine::decode::load(&f)?;
        let t_load = t0.elapsed();
        let proxy = engine::decode::downscale(&full, engine::PROXY_EDGE);
        let t_proxy = t0.elapsed();
        let mut params = params.clone();
        if autocrop {
            let a0 = engine::analysis_for(&proxy, &params);
            params.crop = engine::pipeline::detect_frame(&proxy, &a0);
            println!("  crop {:?}", params.crop);
        }
        let analysis = engine::analysis_for(&proxy, &params);
        let t_an = t0.elapsed();
        if let Some(path) = &sheet {
            // Render every built-in profile into one labelled-by-order grid.
            let small = engine::decode::downscale(&proxy, 420);
            let small = engine::orient(&small, if small.height > small.width { 3 } else { 0 }, false);
            let crop = engine::pipeline::detect_frame(&small, &engine::analysis_for(&small, &params));
            let region = crop.to_pixels(small.width, small.height);
            let profiles = builtin_profiles();
            let cols = 6u32;
            let rows = (profiles.len() as u32).div_ceil(cols);
            let (cw, ch) = (region.2 + 8, region.3 + 8);
            let mut out = image::RgbImage::from_pixel(cols * cw, rows * ch, image::Rgb([17, 18, 20]));
            for (i, prof) in profiles.iter().enumerate() {
                let p2 = EditParams { look: prof.look.clone(), crop, ..Default::default() };
                let a = engine::analysis_for(&small, &p2);
                let buf = Pipeline::new(&prof.look, &a).render_rgb8(&small, region);
                let tile = image::RgbImage::from_raw(region.2, region.3, buf).unwrap();
                let (x, y) = ((i as u32 % cols) * cw + 4, (i as u32 / cols) * ch + 4);
                image::imageops::overlay(&mut out, &tile, x as i64, y as i64);
                println!("{:2}: {}", i + 1, prof.name);
            }
            out.save(path)?;
            return Ok(());
        }
        // Benchmark an interactive edit: rebuild pipeline + render proxy.
        let t1 = Instant::now();
        let n = 20;
        for i in 0..n {
            let mut look = params.look.clone();
            look.exposure = i as f32 * 0.01;
            let p = Pipeline::new(&look, &analysis);
            let buf = p.render_bgra8(&proxy, (0, 0, proxy.width, proxy.height));
            std::hint::black_box(buf);
        }
        let per_edit = t1.elapsed() / n;
        let out = engine::default_export_path(&f, out_dir.as_deref(), fmt);
        let t2 = Instant::now();
        engine::export(&f, &params, &analysis, &out, fmt)?;
        println!(
            "{}: {}x{} load {:?} proxy {:?} analysis {:?} | edit {:?}/frame ({}x{}) | export {:?}\n  lo {:?} hi {:?}\n  -> {}",
            f.display(),
            full.width,
            full.height,
            t_load,
            t_proxy - t_load,
            t_an - t_proxy,
            per_edit,
            proxy.width,
            proxy.height,
            t2.elapsed(),
            analysis.lo,
            analysis.hi,
            out.display()
        );
    }
    Ok(())
}
