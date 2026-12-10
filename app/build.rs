//! Tauri's build, preceded by the two things the installer cannot do without:
//! the DirectML ONNX Runtime, in `resources/ort/` (decision 131), and Mermaid,
//! in `resources/mermaid/`, which is what draws a tile's diagrams.
//!
//! ONNX Runtime is loaded at start-up from a DLL. The card's own stack (CUDA,
//! OpenVINO) is downloaded by ARIA when it is wanted; **DirectML is shipped**,
//! because it is the fallback on every machine. `bundle.resources` puts this
//! folder beside the executable, and `tauri dev` copies it under `target/`.
//!
//! Pinned and checked like the runtime downloads (`aria_voice::runtime`), and
//! cached in `target/ort-cache` so a rebuild does not fetch 200 MB again.

use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

struct Package {
    url: &'static str,
    sha256: &'static str,
    /// Entry in the zip → file name in `resources/ort`.
    take: &'static [(&'static str, &'static str)],
}

const PACKAGES: &[Package] = &[
    Package {
        url: "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.directml/1.24.4/microsoft.ml.onnxruntime.directml.1.24.4.nupkg",
        sha256: "57e9f11b73437bef7a309496135d4c1f96b1a8e9ddba60013fa27bfc1d788681",
        take: &[
            ("runtimes/win-x64/native/onnxruntime.dll", "onnxruntime.dll"),
            (
                "runtimes/win-x64/native/onnxruntime_providers_shared.dll",
                "onnxruntime_providers_shared.dll",
            ),
        ],
    },
    // The version ORT DirectML 1.24.4 declares in its nuspec. Not the system's
    // own `System32\DirectML.dll`, which is older.
    Package {
        url: "https://api.nuget.org/v3-flatcontainer/microsoft.ai.directml/1.15.4/microsoft.ai.directml.1.15.4.nupkg",
        sha256: "4e7cb7ddce8cf837a7a75dc029209b520ca0101470fcdf275c1f49736a3615b9",
        take: &[("bin/x64-win/DirectML.dll", "DirectML.dll")],
    },
];

/// Mermaid's one-file build, pinned and hashed like everything else fetched
/// here.
///
/// # Why one file and not the package
///
/// `dist/mermaid.min.js` of the 12 line is **self-contained**: every diagram
/// type is inside it. The ES module build next to it (`mermaid.esm.min.mjs`) is
/// a loader with some two hundred chunks beside it, and the v13 line makes that
/// the only shape — so the day we move to it, this becomes a tarball to unpack
/// and `tiles::wrap` keeps working unchanged, since the sandbox already serves
/// a whole folder under `/lib/`.
///
/// 5.8 MB raw, which the NSIS installer compresses to about a quarter of that.
/// It is served from the sandbox origin, never from a CDN: a tile has no
/// network (`connect-src 'none'`), and ARIA draws diagrams offline.
const MERMAID: (&str, &str) = (
    "https://cdn.jsdelivr.net/npm/mermaid@12.4.1/dist/mermaid.min.js",
    "9b5293fd4b93ee841010d1089147c585d2a29a7f9605070d2a0d8d3c32f90820",
);

fn main() {
    mermaid();

    let into = Path::new("resources/ort");
    std::fs::create_dir_all(into).expect("resources/ort");
    if cfg!(windows) {
        let cache = target_dir().join("ort-cache");
        std::fs::create_dir_all(&cache).expect("target/ort-cache");
        for package in PACKAGES {
            if package.take.iter().all(|(_, name)| into.join(name).is_file()) {
                continue;
            }
            let archive = fetch(package, &cache);
            unpack(&archive, package, into);
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
    // Tauri does not watch them: a new icon alone would leave the former one in the program.
    println!("cargo:rerun-if-changed=icons");
    tauri_build::build()
}

/// `target/`, from `OUT_DIR` = `target/<profile>/build/<crate>/out`.
fn target_dir() -> PathBuf {
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    out.ancestors().nth(4).expect("target/<profile>/build/<crate>/out").to_path_buf()
}

/// `resources/mermaid/mermaid.min.js`, fetched once and kept.
///
/// Written into the resources directly rather than cached under `target/`: it
/// is one file, it is the thing that ships, and a `.part` rename means a build
/// interrupted mid-download leaves nothing half-written for the installer to
/// pick up. Nothing is fetched when it is already there with the right
/// fingerprint — a changed pin above is what makes it fetch again.
fn mermaid() {
    let (url, sha) = MERMAID;
    let into = Path::new("resources/mermaid");
    std::fs::create_dir_all(into).expect("resources/mermaid");
    let file = into.join("mermaid.min.js");
    if file.is_file() && sha256(&std::fs::read(&file).expect("readable")) == sha {
        return;
    }
    println!("cargo:warning=téléchargement de mermaid.min.js");
    let mut bytes = Vec::new();
    ureq::get(url)
        .call()
        .unwrap_or_else(|e| panic!("mermaid : {e}"))
        .into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .unwrap_or_else(|e| panic!("mermaid : {e}"));
    assert_eq!(sha256(&bytes), sha, "mermaid : empreinte inattendue");
    let partial = into.join("mermaid.min.js.part");
    std::fs::write(&partial, &bytes).expect("resources/mermaid writable");
    std::fs::rename(&partial, &file).expect("renamed");
}

fn fetch(package: &Package, cache: &Path) -> PathBuf {
    let name = package.url.rsplit('/').next().expect("a file name");
    let path = cache.join(name);
    if path.is_file() && sha256(&std::fs::read(&path).expect("readable cache")) == package.sha256 {
        return path;
    }
    println!("cargo:warning=téléchargement de {name}");
    let mut bytes = Vec::new();
    ureq::get(package.url)
        .call()
        .unwrap_or_else(|e| panic!("{name} : {e}"))
        .into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .unwrap_or_else(|e| panic!("{name} : {e}"));
    let digest = sha256(&bytes);
    assert_eq!(digest, package.sha256, "{name} : empreinte inattendue");
    std::fs::write(&path, &bytes).expect("cache writable");
    path
}

fn unpack(archive: &Path, package: &Package, into: &Path) {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).expect("archive")).expect("a zip");
    for (entry, name) in package.take {
        let mut file = zip.by_name(entry).unwrap_or_else(|_| panic!("{entry} absent"));
        let partial = into.join(format!("{name}.part"));
        let mut out = std::fs::File::create(&partial).expect("resources/ort writable");
        std::io::copy(&mut file, &mut out).expect("unpacked");
        drop(out);
        std::fs::rename(&partial, into.join(name)).expect("renamed");
    }
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}
