//! launcher-helper: the fast parts behind the SUPER+SPACE launcher.
//!
//!   launcher-helper serve
//!       Resident file index of $HOME, queried over stdin/stdout (one per shell).
//!   launcher-helper preview <path>
//!       The JSON a `preview` request in serve answers (rich file previews).
//!   launcher-helper crop <in.jpg> <out.jpg>
//!   launcher-helper rank [--cache out.json] <wallpaper> <colors.toml> <dir-with-backdrops.json>
//!       Backdrop band cropping and palette ranking (port of backdrops.py).
//!   launcher-helper fetch-art [--force] <plugin-dir>
//!       Download the third-party art (Danbooru, by post id) the repo leaves out.
//!   launcher-helper convert "<query>"
//!       Currency, time-zone and unit conversion as JSON (empty when not one).

mod art;
mod backdrops;
mod convert;
mod files;
mod live;
mod preview;
mod tree;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = match args.get(1).map(String::as_str) {
        Some("serve") => files::serve(),
        Some("preview") => preview::preview_cmd(&args[2..]),
        Some("crop") if args.len() == 4 => backdrops::crop_cmd(&args[2], &args[3]),
        Some("rank") => backdrops::rank_cmd(&args[2..]),
        Some("fetch-art") => art::fetch_art_cmd(&args[2..]),
        Some("convert") if args.len() == 3 => {
            convert::warm_blocking();
            println!("{}", convert::convert(&args[2]).unwrap_or_default());
            Ok(())
        }
        _ => {
            eprintln!(
                "usage: launcher-helper serve\n       launcher-helper preview <path>\n       launcher-helper crop <in> <out>\n       launcher-helper rank [--cache out.json] <wallpaper> <colors.toml> <dir>\n       launcher-helper fetch-art [--force] <plugin-dir>\n       launcher-helper convert \"<query>\""
            );
            Err("bad arguments".into())
        }
    };
    if let Err(e) = code {
        eprintln!("launcher-helper: {e}");
        std::process::exit(1);
    }
}
