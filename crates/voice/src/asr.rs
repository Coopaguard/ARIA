//! Loading Parakeet, in one place.
//!
//! Three binaries need the same 2.4 GB model and the same explicit ONNX
//! environment; three copies of that is three places to fix the day an
//! execution provider is chosen.

use anyhow::{Result, anyhow, bail};
use parakeet_rs::{ExecutionConfig, ExecutionProvider, ParakeetTDT};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Which build of Parakeet the ear loads.
///
/// The same model in two precisions, chosen in the settings (2026-12-01): the
/// full one is 2.5 GB on disk and in memory, too much for a modest machine; the
/// light one is 1.5 GB. Each has **its own folder**, so switching back costs no
/// download and an existing install is never touched.
///
/// # The light build was int8 until 2026-12-22, and it was deaf
///
/// Measured that day with `bench-asr` over 150 clips of FLEURS French:
/// `encoder-model.int8.onnx` from `istupakov/parakeet-tdt-0.6b-v3-onnx` scores
/// **99.95 % word error** — « study proved to have a » for a sentence about
/// travellers, then nothing at all. Not a degradation, an absence. It had
/// shipped since v0.2.1 as « a little less accurate », and nothing in the tree
/// could catch it: `dictate --bench` times a tone and the GPU test compares
/// milliseconds, so no test ever read what was transcribed.
///
/// The fault is that file and not quantisation in general — a q8 encoder of
/// another build transcribed correctly through the same `parakeet-rs` and the
/// same runtime on the same day. Putting the `decoder_joint` back to fp32
/// beside it changed nothing, which is what pins it on the encoder.
///
/// So the light build is **fp16** now: 1.5 GB instead of 2.5, and
/// **no loss at all** — 5.08 % against the full build's 5.08 %, the same 194
/// errors over the same 3 817 words. It is slower, 12× real time against 17×,
/// which is the price of the memory saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Variant {
    /// fp32, from `altunenes/parakeet-rs`.
    #[default]
    Full,
    /// fp16, from `istupakov/parakeet-tdt-0.6b-v3-onnx` (CC-BY-4.0).
    ///
    /// `alias` because this choice was called `int8` in every config written
    /// before 2026-12-22. Someone who ticked « light » asked for a smaller
    /// model, not for that file, so their setting is kept and now points at a
    /// build that works. The broken folder is left where it is rather than
    /// deleted: it is 677 MB of derived data, and nothing reads it any more.
    #[serde(alias = "int8")]
    Light,
}

impl Variant {
    /// The folder under the models root. The full one's name is decision 104's
    /// and must never change.
    pub fn folder(self) -> &'static str {
        match self {
            Variant::Full => "parakeet-tdt-0.6b-v3",
            Variant::Light => "parakeet-tdt-0.6b-v3-fp16",
        }
    }

    /// The file whose presence says the model is there.
    pub fn encoder(self) -> &'static str {
        match self {
            Variant::Full => "encoder-model.onnx",
            Variant::Light => "encoder-model.fp16.onnx",
        }
    }
}

static VARIANT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Which build the next [`load`] reads. Process-wide, like [`set_gpu`], and for
/// the same reason: the voice thread sees the change and reloads.
pub fn set_variant(variant: Variant) {
    VARIANT.store(variant as u8, Ordering::Relaxed);
}

pub fn variant() -> Variant {
    match VARIANT.load(Ordering::Relaxed) {
        1 => Variant::Light,
        _ => Variant::Full,
    }
}

/// Where the model lives — outside the repository, because it is 2.4 GB and it
/// is not ours. `ARIA_ASR_MODEL` overrides it.
pub fn default_model_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ARIA_ASR_MODEL") {
        return PathBuf::from(dir);
    }
    crate::models_root().join(variant().folder())
}

/// Loads the TDT model, with the message that says what to download when it is
/// not there — the failure a newcomer hits first.
pub fn load(dir: &Path) -> Result<ParakeetTDT> {
    if !dir.join("encoder-model.onnx").is_file() && !dir.join("encoder-model.fp16.onnx").is_file() {
        bail!(
            "no model in {}\n\
             Expected: encoder-model.onnx, encoder-model.onnx.data, \
             decoder_joint-model.onnx, vocab.txt\n\
             From: https://huggingface.co/altunenes/parakeet-rs, folder parakeet-tdt-0.6b-v3",
            dir.display()
        );
    }
    let gpu = gpu();
    // Always asked for the CPU, and the card's provider registered by us in
    // the configure hook (decision 131): `parakeet-rs` registers OpenVINO on
    // its default device, the CPU, and every provider without
    // `error_on_failure`. The stack is the loaded runtime's — `runtime.rs`.
    //
    // And no spinning, wherever it runs (2026-12-01): ORT's threads otherwise
    // keep a core each busy between runs — see `wake::Detector::load`.
    let stack = crate::runtime::stack();
    let on_card = gpu && crate::runtime::ready();
    let config = ExecutionConfig::new()
        .with_environment(environment()?)
        .with_execution_provider(ExecutionProvider::Cpu)
        .with_custom_configure(move |builder| {
            let builder = builder.with_intra_op_spinning(false)?;
            if on_card { crate::runtime::register(builder, stack) } else { Ok(builder) }
        });
    let mut device = "the processor".to_string();
    if on_card {
        device = format!("the graphics card ({stack:?})");
    }
    let started = std::time::Instant::now();
    let model = match ParakeetTDT::from_pretrained(dir, Some(config)) {
        Ok(model) => model,
        // A card's provider may refuse the whole model rather than leave the
        // nodes it cannot run to the CPU: OpenVINO did, on 2026-11-27, and the
        // ear was gone. Slower beats deaf.
        Err(e) if on_card => {
            tracing::warn!("{device} refuses Parakeet, it is loaded on the processor: {e}");
            device = "the processor, the card having refused it".to_string();
            let cpu = ExecutionConfig::new()
                .with_environment(environment()?)
                .with_execution_provider(ExecutionProvider::Cpu)
                .with_custom_configure(|builder| Ok(builder.with_intra_op_spinning(false)?));
            ParakeetTDT::from_pretrained(dir, Some(cpu))
                .map_err(|e| anyhow!("loading the model failed: {e}"))?
        }
        Err(e) => return Err(anyhow!("loading the model failed: {e}")),
    };
    tracing::info!(gpu, ms = started.elapsed().as_millis(), "Parakeet loaded on {device}");
    Ok(model)
}

/// Whether the next [`load`] puts Parakeet on the graphics card.
///
/// Process-wide rather than a parameter, because the setting belongs to the
/// application and the loads happen deep in the voice thread, which already
/// re-reads what it needs before each one. Smart Turn is not concerned: its
/// model is the `-cpu` build, quantised for the processor, and it takes 16 ms.
static GPU: AtomicBool = AtomicBool::new(true);

pub fn set_gpu(on: bool) {
    GPU.store(on, Ordering::Relaxed);
}

pub fn gpu() -> bool {
    GPU.load(Ordering::Relaxed)
}

/// The one ONNX Runtime environment this process is allowed.
///
/// `ort::init().build()` refuses a second call outright — *"only one
/// environment is allowed per process"* — and ARIA runs **two** ONNX models: the
/// turn detector and the ASR. Found by running both in one binary, which is
/// exactly what the voice loop will do.
///
/// It is also the handle through which an execution provider is chosen later
/// (CUDA, DirectML) for everything at once, without touching any call site.
pub fn environment() -> Result<parakeet_rs::ort::environment::Environment> {
    static ENV: OnceLock<Mutex<Option<parakeet_rs::ort::environment::Environment>>> =
        OnceLock::new();
    let mut guard = ENV
        .get_or_init(|| Mutex::new(None))
        .lock()
        .expect("the environment is only ever built, never panicked through");
    if guard.is_none() {
        // The runtime DLL first: with `load-dynamic`, which one is a choice
        // (decision 131), and it must be made before anything touches ONNX.
        crate::runtime::init()?;
        *guard = Some(
            parakeet_rs::ort::init()
                .build()
                .map_err(|e| anyhow!("ONNX Runtime refused to start: {e}"))?,
        );
    }
    Ok(guard.as_ref().expect("just built").clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use parakeet_rs::Transcriber;

    /// The same utterance on the processor, then on the graphics card.
    ///
    /// `#[ignore]` because it reads Parakeet's 2.4 GB twice. Any 16 kHz mono
    /// WAV will do; the GPU is only worth its switch if this says so.
    ///
    /// ```powershell
    /// $env:ARIA_BENCH_WAV = "C:\...\phrase.wav"
    /// cargo test -p aria-voice --lib gpu_against_cpu -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "charge Parakeet deux fois"]
    fn gpu_against_cpu() {
        let wav = std::env::var("ARIA_BENCH_WAV").expect("ARIA_BENCH_WAV");
        let audio = crate::wav::read(Path::new(&wav)).expect("lu");
        println!("{:.1} s d'audio", crate::wav::seconds(&audio));
        for gpu in [false, true] {
            set_gpu(gpu);
            let started = std::time::Instant::now();
            let mut model = load(&default_model_dir()).expect("chargé");
            let loaded = started.elapsed();
            let mut runs = Vec::new();
            let mut text = String::new();
            // The first run pays the runtime's own warm-up; it is shown apart.
            for _ in 0..6 {
                let started = std::time::Instant::now();
                text = model
                    .transcribe_samples(audio.clone(), crate::wav::SAMPLE_RATE, 1, None)
                    .expect("transcrit")
                    .text;
                runs.push(started.elapsed().as_millis());
            }
            let mut steady = runs[1..].to_vec();
            steady.sort();
            // Every utterance has its own length. A provider that tunes per
            // shape (cuDNN's algorithm search) pays again on each one, and a
            // bench that repeats one file never sees it.
            let lengths: Vec<u128> = [0.55f32, 0.7, 0.85]
                .iter()
                .map(|share| {
                    let cut = audio[..(audio.len() as f32 * share) as usize].to_vec();
                    let started = std::time::Instant::now();
                    model
                        .transcribe_samples(cut, crate::wav::SAMPLE_RATE, 1, None)
                        .expect("transcrit");
                    started.elapsed().as_millis()
                })
                .collect();
            println!("  autres longueurs : {lengths:?} ms");
            println!(
                "{} : chargé en {} ms, 1re passe {} ms, médiane {} ms\n  « {} »",
                if gpu { "carte graphique" } else { "processeur" },
                loaded.as_millis(),
                runs[0],
                steady[steady.len() / 2],
                text.trim()
            );
        }
    }
}
