use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    let sizes: &[u32] = &[16, 32, 48, 64, 256];
    let mut dib_frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for &sz in sizes {
        dib_frames.push((sz, render_scanner_dib(sz)));
    }

    // 1. Write standard multi-resolution Windows .ico file to assets/rscan.ico for Inno Setup & winresource
    let assets_dir = manifest_dir.join("assets");
    let _ = fs::create_dir_all(&assets_dir);
    let ico_path = assets_dir.join("rscan.ico");
    let ico_bytes = build_ico_file(&dib_frames);
    fs::write(&ico_path, ico_bytes).expect("Failed to write assets/rscan.ico");

    // 2. Embed Windows icon + VERSIONINFO (Publisher: ADT)
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(ico_path.to_str().unwrap());
        res.set("ProductName", "Rscan");
        res.set("FileDescription", "Rscan — Document Scanner");
        res.set("CompanyName", "ADT");
        res.set("LegalCopyright", "Copyright (c) ADT");
        res.set("OriginalFilename", "Rscan.exe");
        res.set("InternalName", "Rscan");
        res.compile().expect("Failed to compile Windows resources");
    } else {
        // Pure-Rust compiled Windows .res binary (RT_ICON + RT_GROUP_ICON) passed directly to rust-lld on GNU
        let res_path = out_dir.join("rscan_icon.res");
        let res_bytes = build_win32_res(&dib_frames);
        fs::write(&res_path, res_bytes).expect("Failed to write rscan_icon.res");
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}

/// Renders a crisp Fluent Windows scanner icon at `size x size` as a BITMAPINFOHEADER + BGRA + AND-mask DIB.
fn render_scanner_dib(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut bgra = vec![0u8; (size * size * 4) as usize];

    for py in 0..size {
        // DIB rows are stored bottom-up!
        let y = (size - 1 - py) as f32 + 0.5;
        let ny = y / s;

        for px in 0..size {
            let x = px as f32 + 0.5;
            let nx = x / s;

            // 4x supersampled rounded rectangle coverage for anti-aliased edges
            let mut alpha_cov = 0.0_f32;
            for sy in [-0.25_f32, 0.25] {
                for sx in [-0.25_f32, 0.25] {
                    let ux = (x + sx) / s;
                    let uy = (y + sy) / s;
                    if inside_rounded_rect(ux, uy, 0.08, 0.08, 0.92, 0.92, 0.19) {
                        alpha_cov += 0.25;
                    }
                }
            }

            if alpha_cov <= 0.0 {
                continue;
            }

            // Fluent blue vertical gradient base (#0A78D6 -> #005A9E)
            let grad = ny.clamp(0.0, 1.0);
            let mut r = lerp(12.0, 0.0, grad);
            let mut g = lerp(124.0, 88.0, grad);
            let mut b = lerp(218.0, 162.0, grad);

            // Inner dark glass bed frame
            if inside_rounded_rect(nx, ny, 0.17, 0.16, 0.83, 0.84, 0.08) {
                r = lerp(r, 9.0, 0.48);
                g = lerp(g, 42.0, 0.48);
                b = lerp(b, 78.0, 0.48);
            }

            // White A4 document sheet
            if inside_rounded_rect(nx, ny, 0.24, 0.19, 0.76, 0.81, 0.045) {
                r = 250.0;
                g = 252.0;
                b = 255.0;

                // Document header bar + subtle text lines
                if nx >= 0.31 && nx <= 0.56 && ny >= 0.26 && ny <= 0.31 {
                    r = 0.0;
                    g = 103.0;
                    b = 192.0;
                } else {
                    let lines: &[(f32, f32)] = &[
                        (0.37, 0.69),
                        (0.44, 0.65),
                        (0.58, 0.68),
                        (0.65, 0.58),
                        (0.72, 0.63),
                    ];
                    for &(ly, max_lx) in lines {
                        if nx >= 0.31 && nx <= max_lx && (ny - ly).abs() <= 0.017 {
                            r = 162.0;
                            g = 178.0;
                            b = 196.0;
                        }
                    }
                }
            }

            // Glowing cyan scan beam across the middle (ny ~ 0.50)
            let dist_beam = (ny - 0.50).abs();
            if nx >= 0.13 && nx <= 0.87 {
                if dist_beam <= 0.024 {
                    r = 135.0;
                    g = 236.0;
                    b = 255.0;
                } else if dist_beam <= 0.085 {
                    let glow = (1.0 - (dist_beam - 0.024) / 0.061).clamp(0.0, 1.0);
                    let glow = glow * glow * 0.65;
                    r = lerp(r, 76.0, glow);
                    g = lerp(g, 212.0, glow);
                    b = lerp(b, 255.0, glow);
                }
            }

            let a = (alpha_cov * 255.0).round() as u8;
            let idx = ((py * size + px) * 4) as usize;
            bgra[idx] = b.round().clamp(0.0, 255.0) as u8;
            bgra[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            bgra[idx + 2] = r.round().clamp(0.0, 255.0) as u8;
            bgra[idx + 3] = a;
        }
    }

    // 1-bit AND mask rows padded to 32-bit (4-byte) boundary
    let mask_stride = ((size + 31) / 32) * 4;
    let and_mask = vec![0u8; (mask_stride * size) as usize];

    // BITMAPINFOHEADER (40 bytes)
    let mut dib = Vec::with_capacity(40 + bgra.len() + and_mask.len());
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (doubled for XOR + AND)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&((bgra.len() + and_mask.len()) as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    dib.extend_from_slice(&bgra);
    dib.extend_from_slice(&and_mask);
    dib
}

fn inside_rounded_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    let dx = if x < x0 + radius {
        (x0 + radius) - x
    } else if x > x1 - radius {
        x - (x1 - radius)
    } else {
        0.0
    };
    let dy = if y < y0 + radius {
        (y0 + radius) - y
    } else if y > y1 - radius {
        y - (y1 - radius)
    } else {
        0.0
    };
    (dx * dx + dy * dy) <= radius * radius
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn build_ico_file(frames: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let count = frames.len() as u16;
    let mut out = Vec::new();
    // ICONDIR header (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // Type = 1 (ICO)
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + (frames.len() as u32) * 16;
    for (sz, data) in frames {
        let dim_byte = if *sz >= 256 { 0u8 } else { *sz as u8 };
        out.push(dim_byte); // bWidth
        out.push(dim_byte); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset += data.len() as u32;
    }

    for (_, data) in frames {
        out.extend_from_slice(data);
    }
    out
}

fn build_win32_res(frames: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut res = Vec::new();

    // Mandatory 32-byte null prelude entry
    write_res_entry(&mut res, 0, 0, 0, &[]);

    // RT_ICON = 3, IDs 1..=N
    for (i, (_, dib)) in frames.iter().enumerate() {
        let icon_id = (i + 1) as u16;
        write_res_entry(&mut res, 3, icon_id, 0x040C, dib);
    }

    // RT_GROUP_ICON = 14, ID 1
    let mut grp = Vec::with_capacity(6 + frames.len() * 14);
    grp.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    grp.extend_from_slice(&1u16.to_le_bytes()); // Type = 1
    grp.extend_from_slice(&(frames.len() as u16).to_le_bytes());
    for (i, (sz, dib)) in frames.iter().enumerate() {
        let dim_byte = if *sz >= 256 { 0u8 } else { *sz as u8 };
        let icon_id = (i + 1) as u16;
        grp.push(dim_byte);
        grp.push(dim_byte);
        grp.push(0);
        grp.push(0);
        grp.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        grp.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        grp.extend_from_slice(&(dib.len() as u32).to_le_bytes()); // dwBytesInRes
        grp.extend_from_slice(&icon_id.to_le_bytes()); // nID
    }
    write_res_entry(&mut res, 14, 1, 0x040C, &grp);

    res
}

fn write_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, lang_id: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    let mem_flags: u16 = if data.is_empty() { 0 } else { 0x1030 };
    out.extend_from_slice(&mem_flags.to_le_bytes());
    out.extend_from_slice(&lang_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics

    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}
