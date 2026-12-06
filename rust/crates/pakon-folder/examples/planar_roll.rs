//! A folder of a Pakon's planar raws as a roll, as open-pakon opens it: `cargo run --release -p pakon-folder
//! --example planar_roll -- REPO FOLDER WORK`. Prints the film base and the layout; the preview strip is
//! WORK/preview.jpg.
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut env = pakon_roll::Env::from_env(std::path::Path::new(&a[0]), None);
    env.work_dir = a[2].clone().into();
    let (meta, widths) = pakon_folder::planar_roll(&env, std::path::Path::new(&a[1]), pakon_roll::FilmKind::C41, None).unwrap();
    println!("base {:?}  rows {} cols {}  frame_w {} pitch {}", meta.base, meta.rows, meta.cols, meta.frame_w, meta.pitch);
    println!("centres {:?}", meta.centres);
    println!("widths {widths:?}");
    println!("preview {}", env.preview_path().display());
}
