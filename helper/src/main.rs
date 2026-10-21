//! launcher-helper: the fast parts behind the SUPER+SPACE launcher.
//!
//!   launcher-helper serve
//!       Resident file index of $HOME, queried over stdin/stdout (one per shell).
//!   launcher-helper crop <in.jpg> <out.jpg>
//!   launcher-helper rank [--cache out.json] <wallpaper> <colors.toml> <dir-with-backdrops.json>
//!       Backdrop band cropping and palette ranking (port of backdrops.py).
//!   launcher-helper fetch-art [--force] <plugin-dir>
//!       Download the third-party art (Danbooru, by post id) the repo leaves out.

mod art;
mod backdrops;
mod files;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = match args.get(1).map(String::as_str) {
        Some("serve") => files::serve(),
        Some("crop") if args.len() == 4 => backdrops::crop_cmd(&args[2], &args[3]),
        Some("rank") => backdrops::rank_cmd(&args[2..]),
        Some("fetch-art") => art::fetch_art_cmd(&args[2..]),
        _ => {
            eprintln!(
                "usage: launcher-helper serve\n       launcher-helper crop <in> <out>\n       launcher-helper rank [--cache out.json] <wallpaper> <colors.toml> <dir>\n       launcher-helper fetch-art [--force] <plugin-dir>"
            );
            Err("bad arguments".into())
        }
    };
    if let Err(e) = code {
        eprintln!("launcher-helper: {e}");
        std::process::exit(1);
    }
}
