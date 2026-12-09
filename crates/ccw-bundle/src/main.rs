//! Pure-Rust Apple Silicon macOS `.app` bundle builder & icon generator for CC Writer.
//!
//! Usage:
//!   `cargo run -p ccw-bundle`               (builds release `cc-writer` + creates `dist/CC Writer.app`)
//!   `cargo run -p ccw-bundle -- --skip-build` (reuses an already-built release binary)

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
compile_error!("ccw-bundle exclusively targets Apple Silicon macOS (aarch64-apple-darwin).");

use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const APP_NAME: &str = "CC Writer";
const BUNDLE_ID: &str = "com.ccwriter.app";
const EXECUTABLE_NAME: &str = "cc-writer";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Apple `.icns` OSType chunks + pixel sizes (macOS Retina + standard).
const ICNS_CHUNKS: [(&[u8; 4], u32); 10] = [
    (b"icp4", 16),   // 16x16
    (b"ic11", 32),   // 16x16@2x
    (b"icp5", 32),   // 32x32
    (b"ic12", 64),   // 32x32@2x
    (b"ic07", 128),  // 128x128
    (b"ic13", 256),  // 128x128@2x
    (b"ic08", 256),  // 256x256
    (b"ic14", 512),  // 256x256@2x
    (b"ic09", 512),  // 512x512
    (b"ic10", 1024), // 512x512@2x
];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let skip_build = std::env::args().skip(1).any(|a| a == "--skip-build");
    let workspace_root = workspace_root()?;
    let target_triple = "aarch64-apple-darwin";

    if !skip_build {
        println!("Building {EXECUTABLE_NAME} ({target_triple}, release)...");
        run_cmd(
            Command::new("cargo")
                .args([
                    "build",
                    "--release",
                    "-p",
                    EXECUTABLE_NAME,
                    "--target",
                    target_triple,
                ])
                .current_dir(&workspace_root),
            "cargo build --release",
        )?;
    }

    let binary_src = workspace_root
        .join("target")
        .join(target_triple)
        .join("release")
        .join(EXECUTABLE_NAME);
    let binary_src = if binary_src.exists() {
        binary_src
    } else {
        workspace_root
            .join("target")
            .join("release")
            .join(EXECUTABLE_NAME)
    };
    if !binary_src.exists() {
        return Err(format!(
            "release binary not found at {}; run without --skip-build first",
            binary_src.display()
        ));
    }

    let dist_dir = workspace_root.join("dist");
    let app_bundle = dist_dir.join(format!("{APP_NAME}.app"));
    let contents_dir = app_bundle.join("Contents");
    let macos_dir = contents_dir.join("MacOS");
    let resources_dir = contents_dir.join("Resources");

    if app_bundle.exists() {
        fs::remove_dir_all(&app_bundle)
            .map_err(|e| format!("failed to clear existing bundle: {e}"))?;
    }
    fs::create_dir_all(&macos_dir).map_err(|e| format!("failed to create MacOS dir: {e}"))?;
    fs::create_dir_all(&resources_dir)
        .map_err(|e| format!("failed to create Resources dir: {e}"))?;

    // 1. Copy Apple Silicon release binary.
    let binary_dst = macos_dir.join(EXECUTABLE_NAME);
    fs::copy(&binary_src, &binary_dst)
        .map_err(|e| format!("failed to copy release binary: {e}"))?;

    // 2. Write PkgInfo.
    fs::write(contents_dir.join("PkgInfo"), b"APPL????")
        .map_err(|e| format!("failed to write PkgInfo: {e}"))?;

    // 3. Write Info.plist & validate with plutil.
    let plist_path = contents_dir.join("Info.plist");
    fs::write(&plist_path, generate_info_plist())
        .map_err(|e| format!("failed to write Info.plist: {e}"))?;
    run_cmd(
        Command::new("plutil").arg("-lint").arg(&plist_path),
        "plutil -lint Info.plist",
    )?;

    // 4. Generate AppIcon.icns in pure Rust -> iconutil.
    let icns_path = resources_dir.join("AppIcon.icns");
    generate_app_icon_icns(&icns_path)?;

    // 5. Ad-hoc sign the bundle so Apple Silicon macOS Gatekeeper / LaunchServices accepts it cleanly.
    println!("Ad-hoc signing {}...", app_bundle.display());
    run_cmd(
        Command::new("codesign")
            .args(["--force", "--deep", "--sign", "-"])
            .arg(&app_bundle),
        "codesign",
    )?;
    run_cmd(
        Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app_bundle),
        "codesign --verify",
    )?;

    let bin_bytes = fs::metadata(&binary_dst).map(|m| m.len()).unwrap_or(0);
    let icns_bytes = fs::metadata(&icns_path).map(|m| m.len()).unwrap_or(0);
    println!(
        "\nPackaged {} (v{VERSION}, arm64)\n  Binary: {:.2} MiB\n  Icon:   {:.1} KiB\n  Plist:  validated",
        app_bundle.display(),
        bin_bytes as f64 / (1024.0 * 1024.0),
        icns_bytes as f64 / 1024.0,
    );
    Ok(())
}

fn workspace_root() -> Result<PathBuf, String> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "could not locate workspace root from CARGO_MANIFEST_DIR".to_string())
}

fn run_cmd(cmd: &mut Command, label: &str) -> Result<(), String> {
    let status = cmd
        .status()
        .map_err(|e| format!("failed to spawn '{label}': {e}"))?;
    if !status.success() {
        return Err(format!("'{label}' exited with status {status}"));
    }
    Ok(())
}

/// Generate a complete Apple Silicon `Info.plist` with `.md` file type associations.
pub fn generate_info_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>{APP_NAME}</string>
	<key>CFBundleDocumentTypes</key>
	<array>
		<dict>
			<key>CFBundleTypeExtensions</key>
			<array>
				<string>md</string>
				<string>markdown</string>
				<string>mdown</string>
				<string>mkd</string>
				<string>mkdn</string>
				<string>mdwn</string>
			</array>
			<key>CFBundleTypeIconFile</key>
			<string>AppIcon</string>
			<key>CFBundleTypeName</key>
			<string>Markdown Document</string>
			<key>CFBundleTypeRole</key>
			<string>Editor</string>
			<key>LSHandlerRank</key>
			<string>Alternate</string>
			<key>LSItemContentTypes</key>
			<array>
				<string>net.daringfireball.markdown</string>
				<string>public.markdown</string>
			</array>
		</dict>
	</array>
	<key>CFBundleExecutable</key>
	<string>{EXECUTABLE_NAME}</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>CFBundleIdentifier</key>
	<string>{BUNDLE_ID}</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>{APP_NAME}</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>{VERSION}</string>
	<key>CFBundleVersion</key>
	<string>{VERSION}</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.productivity</string>
	<key>LSArchitecturePriority</key>
	<array>
		<string>arm64</string>
	</array>
	<key>LSMinimumSystemVersion</key>
	<string>14.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSHumanReadableCopyright</key>
	<string>Copyright © 2026 CC Writer Contributors. MIT License.</string>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
	<key>UTImportedTypeDeclarations</key>
	<array>
		<dict>
			<key>UTTypeConformsTo</key>
			<array>
				<string>public.plain-text</string>
			</array>
			<key>UTTypeDescription</key>
			<string>Markdown Document</string>
			<key>UTTypeIdentifier</key>
			<string>net.daringfireball.markdown</string>
			<key>UTTypeTagSpecification</key>
			<dict>
				<key>public.filename-extension</key>
				<array>
					<string>md</string>
					<string>markdown</string>
					<string>mdown</string>
					<string>mkd</string>
					<string>mkdn</string>
					<string>mdwn</string>
				</array>
				<key>public.mime-type</key>
				<array>
					<string>text/markdown</string>
					<string>text/x-markdown</string>
				</array>
			</dict>
		</dict>
	</array>
</dict>
</plist>
"#
    )
}

/// Generate `AppIcon.icns` in 100% pure Rust (multi-resolution Retina PNG chunks).
fn generate_app_icon_icns(dest_icns: &Path) -> Result<(), String> {
    let icns = build_app_icon_icns();
    fs::write(dest_icns, icns).map_err(|e| format!("failed to write AppIcon.icns: {e}"))
}

/// Build a valid Apple `.icns` container with compressed PNG chunks for all Retina sizes.
pub fn build_app_icon_icns() -> Vec<u8> {
    // Cache unique sizes so shared sizes (32, 256, 512) are only rasterized once.
    let mut encoded: Vec<(u32, Vec<u8>)> = Vec::new();
    for &(_, size) in &ICNS_CHUNKS {
        if !encoded.iter().any(|(s, _)| *s == size) {
            let rgba = render_icon_rgba(size);
            let png = encode_png_rgba(size, size, &rgba);
            encoded.push((size, png));
        }
    }

    let mut body = Vec::new();
    for &(ostype, size) in &ICNS_CHUNKS {
        let png = &encoded.iter().find(|(s, _)| *s == size).unwrap().1;
        let chunk_len = (png.len() + 8) as u32;
        body.extend_from_slice(ostype);
        body.extend_from_slice(&chunk_len.to_be_bytes());
        body.extend_from_slice(png);
    }

    let total_len = (body.len() + 8) as u32;
    let mut out = Vec::with_capacity(total_len as usize);
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&total_len.to_be_bytes());
    out.extend_from_slice(&body);
    out
}

/// Rasterize the CC Writer macOS app icon at `size x size` RGBA pixels (2x supersampled).
///
/// Design:
/// - Standard macOS icon tile silhouette (Apple HIG ~10% outer margin + continuous superellipse)
///   painted in CC Writer's One Dark pane `#21252b` with a crisp `#3b4048` border.
/// - Inner sharp-cornered (0px radius) prose canvas `#282c34` featuring:
///   - Outdented `#` heading marker (`#5c6370`)
///   - Heading text bar (`#e5c07b` One Dark gold) + sharp Normal-mode Vim block cursor (`#528bff`)
///   - Clean minimalist prose lines (`#abb2bf` & `#828997`) with a sharp accent highlight
fn render_icon_rgba(size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let n = size as f64;

    // Palette strictly matching CC Writer's One Dark semantic tokens.
    const PANE_BG: [f64; 3] = [0x21 as f64, 0x25 as f64, 0x2b as f64];
    const BORDER: [f64; 3] = [0x3b as f64, 0x40 as f64, 0x48 as f64];
    const CANVAS: [f64; 3] = [0x28 as f64, 0x2c as f64, 0x34 as f64];
    const HEADING_HASH: [f64; 3] = [0x5c as f64, 0x63 as f64, 0x70 as f64];
    const HEADING_GOLD: [f64; 3] = [0xe5 as f64, 0xc0 as f64, 0x7b as f64];
    const CURSOR_BLUE: [f64; 3] = [0x52 as f64, 0x8b as f64, 0xff as f64];
    const PROSE_PRIMARY: [f64; 3] = [0xab as f64, 0xb2 as f64, 0xbf as f64];
    const PROSE_MUTED: [f64; 3] = [0x5c as f64, 0x63 as f64, 0x70 as f64];

    // Sample a single normalized point `(u, v)` in `[0, 1] x [0, 1]` -> premultiplied RGBA.
    let sample = |u: f64, v: f64| -> [f64; 4] {
        // Outer macOS icon tile: centered at (0.5, 0.5), half-extent 0.415, superellipse n = 4.6.
        let dx = (u - 0.5).abs() / 0.415;
        let dy = (v - 0.5).abs() / 0.415;
        let tile_dist = (dx.powf(4.6) + dy.powf(4.6)).powf(1.0 / 4.6);
        if tile_dist > 1.0 {
            return [0.0, 0.0, 0.0, 0.0];
        }

        // Subtle outer hairline border on the macOS icon tile.
        let mut col = if tile_dist > 0.968 { BORDER } else { PANE_BG };

        // Inner sharp 0px-corner writing sheet.
        if (0.17..=0.83).contains(&u) && (0.17..=0.83).contains(&v) {
            col = if u < 0.185 || u > 0.815 || v < 0.185 || v > 0.815 {
                BORDER
            } else {
                CANVAS
            };

            // Outdented sharp `#` heading marker (left margin column).
            let in_hash = ((0.240..=0.262).contains(&u) && (0.285..=0.415).contains(&v))
                || ((0.295..=0.317).contains(&u) && (0.285..=0.415).contains(&v))
                || ((0.215..=0.342).contains(&u) && (0.320..=0.340).contains(&v))
                || ((0.215..=0.342).contains(&u) && (0.360..=0.380).contains(&v));
            if in_hash {
                col = HEADING_HASH;
            }

            // Scaled heading bar aligned with body prose + sharp Normal-mode Vim block cursor.
            if (0.385..=0.675).contains(&u) && (0.305..=0.395).contains(&v) {
                col = HEADING_GOLD;
            }
            if (0.700..=0.765).contains(&u) && (0.285..=0.415).contains(&v) {
                col = CURSOR_BLUE;
            }

            // Sharp body prose lines aligned directly under heading text.
            if (0.385..=0.765).contains(&u) && (0.485..=0.525).contains(&v) {
                col = PROSE_PRIMARY;
            }
            if (0.385..=0.720).contains(&u) && (0.575..=0.615).contains(&v) {
                col = PROSE_PRIMARY;
            }
            if (0.385..=0.620).contains(&u) && (0.665..=0.705).contains(&v) {
                col = PROSE_MUTED;
            }
        }

        [col[0], col[1], col[2], 255.0]
    };

    // 2x2 box-filter supersampling for crisp anti-aliased edges at every icon size.
    for y in 0..size {
        for x in 0..size {
            let mut acc = [0.0f64; 4];
            for sy in 0..2 {
                for sx in 0..2 {
                    let u = (x as f64 + (sx as f64 + 0.5) * 0.5) / n;
                    let v = (y as f64 + (sy as f64 + 0.5) * 0.5) / n;
                    let p = sample(u, v);
                    let a = p[3] / 255.0;
                    acc[0] += p[0] * a;
                    acc[1] += p[1] * a;
                    acc[2] += p[2] * a;
                    acc[3] += p[3];
                }
            }
            let alpha = (acc[3] * 0.25).round().clamp(0.0, 255.0);
            let idx = ((y * size + x) * 4) as usize;
            if alpha > 0.0 {
                let norm = (alpha / 255.0) * 4.0;
                out[idx] = (acc[0] / norm).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (acc[1] / norm).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (acc[2] / norm).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = alpha as u8;
            }
        }
    }

    out
}

/// Standards-compliant RGBA PNG encoder with zlib DEFLATE compression.
fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row_bytes = (width as usize) * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..(height as usize) {
        raw.push(0u8); // Filter type 0 (None)
        let start = y * row_bytes;
        raw.extend_from_slice(&rgba[start..start + row_bytes]);
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(&raw).expect("zlib write");
    let zlib = encoder.finish().expect("zlib finish");

    let mut out = Vec::with_capacity(zlib.len() + 128);
    // PNG 8-byte signature.
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    // IHDR chunk: 8-bit truecolor + alpha (color type 6).
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_png_chunk(&mut out, b"IHDR", &ihdr);

    // IDAT chunk.
    write_png_chunk(&mut out, b"IDAT", &zlib);

    // IEND chunk.
    write_png_chunk(&mut out, b"IEND", &[]);

    out
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_two(chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_two(a: &[u8], b: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in a.iter().chain(b.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_plist_declares_markdown_associations_and_arm64() {
        let plist = generate_info_plist();
        assert!(plist.contains("<string>com.ccwriter.app</string>"));
        assert!(plist.contains("<string>arm64</string>"));
        assert!(plist.contains("<string>net.daringfireball.markdown</string>"));
        assert!(plist.contains("<string>md</string>"));
        assert!(plist.contains("<string>AppIcon</string>"));
    }

    #[test]
    fn png_encoder_and_icon_rasterizer_produce_valid_png() {
        let rgba = render_icon_rgba(64);
        assert_eq!(rgba.len(), 64 * 64 * 4);
        // Center pixel should be opaque (inside canvas sheet), corner transparent.
        assert_eq!(rgba[3], 0);
        let center_alpha = rgba[((32 * 64 + 32) * 4) + 3];
        assert_eq!(center_alpha, 255);

        let png = encode_png_rgba(64, 64, &rgba);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.windows(4).any(|w| w == b"IHDR"));
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert!(png.windows(4).any(|w| w == b"IEND"));
    }

    #[test]
    fn icns_builder_writes_valid_apple_icns_header_and_chunks() {
        let icns = build_app_icon_icns();
        assert!(icns.starts_with(b"icns"));
        let declared_len = u32::from_be_bytes(icns[4..8].try_into().unwrap()) as usize;
        assert_eq!(declared_len, icns.len());
        assert!(icns.windows(4).any(|w| w == b"ic10"));
        assert!(icns.windows(4).any(|w| w == b"ic07"));
    }
}
