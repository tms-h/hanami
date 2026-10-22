//! fetch-art: download the third-party art the launcher uses (never committed
//! to the repo) by Danbooru post id, and rebuild the exact files it loads.
//!
//!   backdrops/<id>.jpg   aenamiart scenery: the post's original file, cut to the
//!                        4:1 band strip from the top offsets below, lower part
//!                        baked soft (backdrops::soft_tail); a backdrop not in
//!                        that table gets `crop`'s calmest strip.
//!   ganyu.png            minoa_(lastswallow) #5167421, background cut out.
//!   ganyu_think.png      #5392244 cut out, 460 px wide at +35+8 on a 531x722 canvas.
//!   ganyu_happy.png      #5424805, left 640x800 crop, cut out, 531 px wide at +0-48.
//!
//! The cut-outs call ImageMagick (`magick`) with the same commands that made
//! the originals, so the files come out the same. One request per ~1.1 s.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{thread, time::Duration};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Where each shipped band starts, as a fraction of its picture's height.
const BAND_Y: [(&str, f64); 8] = [
    ("10769998", 0.0), ("10950403", 9.0 / 1080.0), ("10951510", 100.0 / 900.0), ("10951583", 0.0),
    ("10951730", 230.0 / 1080.0), ("10970614", 76.0 / 1080.0), ("10970684", 0.0), ("6736894", 182.0 / 1080.0),
];

const UA: &str = "hanami-launcher-fetch-art/0.1 (+https://github.com/tms-h/hanami)";

fn get(url: &str) -> Res<Vec<u8>> {
    let resp = ureq::get(url).set("User-Agent", UA).call()?;
    let mut buf = Vec::new();
    resp.into_reader().take(64 << 20).read_to_end(&mut buf)?;
    thread::sleep(Duration::from_millis(1100));
    Ok(buf)
}

/// Downloads a post's image. `large` prefers the site's large sample (what the
/// backdrops were cut from), otherwise the original file.
fn post_image(id: &str, large: bool, out_dir: &Path) -> Res<PathBuf> {
    let meta: serde_json::Value = serde_json::from_slice(&get(&format!("https://danbooru.donmai.us/posts/{id}.json"))?)?;
    let (a, b) = if large { ("large_file_url", "file_url") } else { ("file_url", "large_file_url") };
    let url = meta[a].as_str().or_else(|| meta[b].as_str()).ok_or("post has no image url (deleted or restricted)")?;
    let ext = url.rsplit('.').next().unwrap_or("jpg");
    let path = out_dir.join(format!("src-{id}.{ext}"));
    fs::write(&path, get(url)?)?;
    Ok(path)
}

fn magick(args: &[&str]) -> Res<()> {
    let ok = Command::new("magick").args(args).status()?.success();
    if ok { Ok(()) } else { Err(format!("magick {} failed", args.join(" ")).into()) }
}

/// White border, flood-fill the background from the corner, soften the edge, trim.
fn cut(input: &Path, output: &Path) -> Res<()> {
    let (i, o) = (input.to_string_lossy(), output.to_string_lossy());
    magick(&[&i, "-bordercolor", "white", "-border", "2", "-alpha", "set", "-fuzz", "9%", "-fill", "none",
        "-draw", "color 0,0 floodfill", "-shave", "2x2", "-channel", "A", "-morphology", "Erode", "Disk:1",
        "-blur", "0x0.6", "+channel", "-trim", "+repage", &o])
}

fn place(input: &Path, width: &str, at: &str, output: &Path) -> Res<()> {
    let (i, o) = (input.to_string_lossy(), output.to_string_lossy());
    magick(&["-size", "531x722", "xc:none", "(", &i, "-resize", width, ")", "-geometry", at, "-composite", &o])
}

pub fn fetch_art_cmd(args: &[String]) -> Res<()> {
    let force = args.iter().any(|a| a == "--force");
    let dir = PathBuf::from(args.iter().find(|a| !a.starts_with("--")).ok_or("usage: fetch-art [--force] <plugin-dir>")?);
    let work = std::env::temp_dir().join(format!("hanami-art-{}", std::process::id()));
    fs::create_dir_all(&work)?;
    let need = |p: &Path| force || !p.exists();
    let mut made = 0;

    // Scenery bands.
    let list: serde_json::Value = serde_json::from_str(&fs::read_to_string(dir.join("backdrops/backdrops.json"))?)?;
    for b in list.as_array().ok_or("backdrops.json is not a list")? {
        let (id, file) = (b["id"].as_str().unwrap_or(""), b["file"].as_str().unwrap_or(""));
        let out = dir.join("backdrops").join(file);
        if id.is_empty() || file.is_empty() || !need(&out) { continue; }
        eprintln!("backdrop {id} ({})", b["artist"].as_str().unwrap_or("?"));
        let src = post_image(id, false, &work)?;
        match BAND_Y.iter().find(|(k, _)| *k == id) {
            Some((_, y)) => crate::backdrops::crop_at(&src, &out, *y)?,
            None => crate::backdrops::crop_cmd(&src.to_string_lossy(), &out.to_string_lossy())?,
        }
        made += 1;
    }

    // Ganyu poses (minoa_(lastswallow)).
    let calm = dir.join("ganyu.png");
    if need(&calm) {
        eprintln!("ganyu calm (#5167421)");
        cut(&post_image("5167421", false, &work)?, &calm)?;
        made += 1;
    }
    let think = dir.join("ganyu_think.png");
    if need(&think) {
        eprintln!("ganyu thinking (#5392244)");
        let c = work.join("c_think.png");
        cut(&post_image("5392244", false, &work)?, &c)?;
        place(&c, "460x", "+35+8", &think)?;
        made += 1;
    }
    let happy = dir.join("ganyu_happy.png");
    if need(&happy) {
        eprintln!("ganyu happy (#5424805)");
        let src = post_image("5424805", false, &work)?;
        let left = work.join("happy_left.png");
        magick(&[&src.to_string_lossy(), "-crop", "640x800+0+0", "+repage", &left.to_string_lossy()])?;
        let c = work.join("c_happy.png");
        cut(&left, &c)?;
        place(&c, "531x", "+0-48", &happy)?;
        made += 1;
    }
    let _ = fs::remove_dir_all(&work);
    eprintln!("fetch-art: {made} file(s) written to {}", dir.display());
    Ok(())
}
