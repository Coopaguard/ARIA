//! Loading Parakeet, in one place.
//!
//! Three binaries need the same 2.4 GB model and the same explicit ONNX
//! environment; three copies of that is three places to fix the day an
//! execution provider is chosen.

use anyhow::{Result, anyhow, bail};
use parakeet_rs::{ExecutionConfig, ExecutionProvider, Nemotron, ParakeetTDT, Transcriber};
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
    /// Nemotron 3.5 streaming, 2.6 GB, from `altunenes/parakeet-rs`.
    ///
    /// The one build that is **told the turn as it happens** instead of being
    /// asked a whole question at each pause, and the only reason to offer it:
    /// what is paid after the talking stops stops depending on how long the
    /// turn was. Measured 2026-12-22 — a flat 177 ms, where Parakeet pays
    /// 251 ms on a short sentence and 3 077 ms on forty seconds.
    ///
    /// It is **not the default and never should be**: 10.98 % word error
    /// against Parakeet's 5.08 % on the same 150 clips. Twice the mistakes, in
    /// exchange for an answer that never makes you wait. That is a trade only
    /// the person using it can make, which is why it is a setting and not a
    /// judgement.
    Nemotron,
}

impl Variant {
    /// The folder under the models root. The full one's name is decision 104's
    /// and must never change.
    pub fn folder(self) -> &'static str {
        match self {
            Variant::Full => "parakeet-tdt-0.6b-v3",
            Variant::Light => "parakeet-tdt-0.6b-v3-fp16",
            Variant::Nemotron => "nemotron-3.5-asr-streaming-0.6b",
        }
    }

    /// The file whose presence says the model is there.
    pub fn encoder(self) -> &'static str {
        match self {
            Variant::Full => "encoder-model.onnx",
            Variant::Light => "encoder-model.fp16.onnx",
            Variant::Nemotron => "encoder.onnx",
        }
    }

    /// Whether this build is told the turn as it happens.
    ///
    /// The whole shape of the ear hangs off this: a build that hears
    /// continuously has already done its work when the pause arrives, and one
    /// that does not is handed the turn and asked to read it.
    pub fn streams(self) -> bool {
        matches!(self, Variant::Nemotron)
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
        2 => Variant::Nemotron,
        _ => Variant::Full,
    }
}

/// The locale the streaming build is told to expect, `fr-FR` or `en-US`.
///
/// Process-wide like [`set_gpu`] and [`set_variant`], and for the same reason:
/// the setting belongs to the application and the load happens deep in the
/// voice thread. Parakeet ignores it — it is multilingual with no prompt — but
/// Nemotron defaults to `auto`, and its own documentation says naming the
/// language is strictly more accurate. ARIA always knows it, so leaving it on
/// `auto` would be giving away accuracy for nothing.
static LANGUAGE: Mutex<Option<String>> = Mutex::new(None);

pub fn set_language(locale: &str) {
    *LANGUAGE.lock().expect("the locale is only ever written") = Some(locale.to_string());
}

fn language() -> String {
    LANGUAGE
        .lock()
        .expect("the locale is only ever read")
        .clone()
        .unwrap_or_else(|| "fr-FR".to_string())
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

/// What the chain listens with, whichever build was chosen.
///
/// # Why an enum and not a trait
///
/// The two builds are not two implementations of one idea; they are two
/// **shapes of conversation**. Parakeet is handed a stretch of audio and asked
/// what it says, and knows nothing between calls. Nemotron is told the turn as
/// it happens, keeps an encoder cache across the whole of it, and at the pause
/// is only asked to finish. A trait with one `transcribe(audio)` would make
/// the second lie: it would have to throw its cache away and re-read what it
/// had already heard, which is the entire cost this build exists to avoid.
///
/// So the seam is drawn where the difference actually is — [`Self::feed`] for
/// what is heard as it happens, [`Self::read`] for what it adds up to — and
/// `Engine` asks which shape it holds rather than pretending it does not know.
pub enum Ear {
    /// Asked a whole question at each pause.
    Parakeet(Box<ParakeetTDT>),
    /// Told the turn as it happens; asked only to finish it.
    Streaming(Box<Nemotron>),
}

impl Ear {
    /// Whether this ear is hearing continuously.
    pub fn streams(&self) -> bool {
        matches!(self, Ear::Streaming(_))
    }

    /// Audio as it is captured. Nothing to do for a build that is asked
    /// questions instead; the stream is kept by `Engine` either way, because
    /// the gate, the wake word and the turn detector all read it.
    pub fn feed(&mut self, audio: &[f32]) -> Result<()> {
        match self {
            Ear::Parakeet(_) => Ok(()),
            // Buffers internally and runs the encoder only when a whole chunk
            // is ready, so any frame size is fine to hand it.
            Ear::Streaming(model) => model
                .transcribe_chunk(audio)
                .map(|_| ())
                .map_err(|e| anyhow!("the stream refused a frame: {e}")),
        }
    }

    /// What the turn says, at a pause.
    ///
    /// `audio` is the turn so far, and only the asked-a-question build reads
    /// it — the streaming one has already heard every sample of it through
    /// [`Self::feed`] and would be re-reading its own past.
    ///
    /// # The flush, and what it costs
    ///
    /// A cache-aware encoder holds its right context until audio arrives to
    /// fill it, so at a pause the last word is still inside it: « ou le ta »
    /// for « ou le tabac », measured. It is handed one chunk of the room's own
    /// noise floor — the same move [`crate::engine`]'s `padded` already makes
    /// for Parakeet, and the one Kyutai's `unmute` makes — which costs 177 ms
    /// and brings the words out.
    ///
    /// The price is that the cache then holds half a second that was never
    /// said, and on a turn with many pauses that accumulates. It is accepted
    /// rather than hidden: the alternative is losing the end of every
    /// sentence, and at a pause the invented audio is a copy of real silence,
    /// which is what was about to be there anyway.
    pub fn read(&mut self, audio: &[f32]) -> Result<String> {
        match self {
            Ear::Parakeet(model) => Ok(model
                .transcribe_samples(audio.to_vec(), crate::wav::SAMPLE_RATE, 1, None)
                .map_err(|e| anyhow!("transcription failed: {e}"))?
                .text
                .trim()
                .to_string()),
            Ear::Streaming(model) => {
                let chunk = model.chunk_samples().max(1);
                let tail = &audio[audio.len().saturating_sub(FLUSH_FRAME)..];
                if !tail.is_empty() {
                    let mut silence = Vec::with_capacity(chunk);
                    while silence.len() < chunk {
                        silence.extend_from_slice(tail);
                    }
                    silence.truncate(chunk);
                    model
                        .transcribe_chunk(&silence)
                        .map_err(|e| anyhow!("the flush failed: {e}"))?;
                }
                Ok(model.get_transcript().trim().to_string())
            }
        }
    }

    /// A new turn. The streaming build drops its cache; the other never had
    /// one.
    pub fn restart(&mut self) {
        if let Ear::Streaming(model) = self {
            model.reset();
        }
    }

    /// One question nobody is waiting for, to pay the runtime's first-run cost
    /// somewhere other than the user's first sentence. See `Engine::warm_up`.
    pub fn warm(&mut self, quiet: Vec<f32>) -> Result<()> {
        self.read(&quiet)?;
        self.restart();
        Ok(())
    }
}

/// 20 ms at 16 kHz — the slice repeated to build a flush, and the frame the
/// gate judges on.
const FLUSH_FRAME: usize = 320;

/// What the ear is asked for, from the voice thread.
enum Ask {
    /// Audio as it was captured. Only a streaming ear does anything with it.
    Feed(Vec<f32>),
    /// Write what the turn says. The only ask that is answered, and the `tag`
    /// comes back with the answer so a caller can tell whose pause it was.
    Read { tag: u64, audio: Vec<f32> },
    /// A new turn: drop whatever cache the last one left.
    Restart,
    /// Pay the runtime's first-run cost. Answered, so the caller can wait.
    Warm(Vec<f32>),
}

/// What the ear wrote, and for which ask.
pub struct Written {
    pub tag: u64,
    pub text: Result<String>,
}

/// The ear, on a thread of its own.
///
/// # Why it is not simply called inline
///
/// It used to be, and the cost was measured on 2026-12-23. An offline ear
/// re-reads the whole turn at every pause — 30 ms on a sentence, **3 077 ms at
/// forty seconds** — and it did that on the voice thread, the one that also
/// runs the energy gate, the echo gate and the barge-in cut. For the length of
/// that read the gate saw nothing: captured frames piled up in the channel,
/// none lost but all late, so on a long turn an interruption was noticed
/// **seconds** after the person spoke over ARIA. The code knew and said so —
/// "a barge-in starting inside that window is noticed up to 250 ms late" — but
/// 250 ms was the figure for a sentence, not for a turn, and the window is as
/// long as the turn is.
///
/// What crosses the boundary is audio and text, never a model. The turn
/// detector stays on the voice thread deliberately: it reads a **fixed** 8 s
/// window and costs 18 ms whatever the turn's length, so moving it would buy
/// nothing and cost a second queue.
///
/// # Dropping it blocks, and that is the point
///
/// The shell frees the old ear **before** reading a new one — 2.4 GB, and the
/// user asked for unload-then-load. A worker thread that was merely told to
/// stop would still be holding those bytes while the next model was read, so
/// [`Drop`] joins the thread. The wait is the guarantee.
pub struct Hearing {
    ask: std::sync::mpsc::Sender<Ask>,
    written: std::sync::mpsc::Receiver<Written>,
    thread: Option<std::thread::JoinHandle<()>>,
    streams: bool,
    next_tag: u64,
}

impl Hearing {
    /// Hands the ear to a thread of its own and returns the way to reach it.
    pub fn start(mut ear: Ear) -> Self {
        let streams = ear.streams();
        let (ask, asked) = std::sync::mpsc::channel::<Ask>();
        let (writes, written) = std::sync::mpsc::channel::<Written>();
        let thread = std::thread::Builder::new()
            .name("aria-ear".into())
            .spawn(move || {
                // Ends when the sender is dropped, which is `Hearing`'s own
                // drop — so the ear is released here, on this thread, before
                // the join returns.
                while let Ok(ask) = asked.recv() {
                    match ask {
                        Ask::Feed(audio) => {
                            if let Err(e) = ear.feed(&audio) {
                                tracing::warn!("the streaming ear refused a frame: {e:#}");
                            }
                        }
                        Ask::Restart => ear.restart(),
                        Ask::Read { tag, audio } => {
                            let text = ear.read(&audio);
                            // A closed receiver means the engine is gone. There
                            // is nobody to tell, and nothing to clean up.
                            if writes.send(Written { tag, text }).is_err() {
                                return;
                            }
                        }
                        Ask::Warm(quiet) => {
                            let text = ear.warm(quiet).map(|()| String::new());
                            if writes.send(Written { tag: 0, text }).is_err() {
                                return;
                            }
                        }
                    }
                }
            })
            .expect("the ear thread can be named");
        Self {
            ask,
            written,
            thread: Some(thread),
            streams,
            next_tag: 1,
        }
    }

    /// Whether this ear is hearing continuously.
    pub fn streams(&self) -> bool {
        self.streams
    }

    /// Audio as it is captured, for a streaming ear. A no-op for the other,
    /// and not even sent.
    pub fn feed(&self, audio: &[f32]) {
        if self.streams {
            let _ = self.ask.send(Ask::Feed(audio.to_vec()));
        }
    }

    /// Ask for the words of a pause. Returns the tag the answer will carry.
    ///
    /// Does not wait. The answer is collected by [`Self::written`], which is
    /// what keeps the gate running while a long turn is being read.
    pub fn read(&mut self, audio: Vec<f32>) -> u64 {
        let tag = self.next_tag;
        self.next_tag += 1;
        let _ = self.ask.send(Ask::Read { tag, audio });
        tag
    }

    /// A new turn. Queued behind whatever is still being read, so a cache is
    /// never dropped out from under an answer still owed.
    pub fn restart(&self) {
        let _ = self.ask.send(Ask::Restart);
    }

    /// Whatever the ear has finished writing, if anything. Never blocks.
    pub fn written(&self) -> Option<Written> {
        self.written.try_recv().ok()
    }

    /// One question nobody is waiting for — except here, where the caller is
    /// the loading bar and waiting is the whole idea. See `Engine::warm_up`.
    pub fn warm(&self, quiet: Vec<f32>) -> Result<()> {
        self.ask
            .send(Ask::Warm(quiet))
            .map_err(|_| anyhow!("the ear thread is gone"))?;
        self.written
            .recv()
            .map_err(|_| anyhow!("the ear thread stopped without answering"))?
            .text
            .map(|_| ())
    }
}

impl Drop for Hearing {
    fn drop(&mut self) {
        // The sender first: it is what ends the loop. Then the join, so the
        // 2.4 GB are gone by the time this returns — see the type's own doc.
        let (ask, _) = std::sync::mpsc::channel();
        drop(std::mem::replace(&mut self.ask, ask));
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::warn!("the ear thread panicked on its way out");
        }
    }
}

/// Loads the build the settings chose, ready to listen.
pub fn load_ear(dir: &Path) -> Result<Ear> {
    if !variant().streams() {
        return Ok(Ear::Parakeet(Box::new(load(dir)?)));
    }
    if !dir.join("encoder.onnx").is_file() {
        bail!(
            "no model in {}\n\
             Expected: encoder.onnx, encoder.onnx.data, decoder_joint.onnx, tokenizer.model\n\
             From: https://huggingface.co/altunenes/parakeet-rs, folder \
             nemotron-3.5-asr-streaming-0.6b-onnx",
            dir.display()
        );
    }
    let gpu = gpu();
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
    // Same fallback as Parakeet's, for the same reason: a card's provider may
    // refuse the whole model rather than leave what it cannot run to the CPU,
    // and slower beats deaf.
    let mut model = match Nemotron::from_pretrained(dir, Some(config)) {
        Ok(model) => model,
        Err(e) if on_card => {
            tracing::warn!("{device} refuses Nemotron, it is loaded on the processor: {e}");
            device = "the processor, the card having refused it".to_string();
            let cpu = ExecutionConfig::new()
                .with_environment(environment()?)
                .with_execution_provider(ExecutionProvider::Cpu)
                .with_custom_configure(|builder| Ok(builder.with_intra_op_spinning(false)?));
            Nemotron::from_pretrained(dir, Some(cpu))
                .map_err(|e| anyhow!("loading the model failed: {e}"))?
        }
        Err(e) => return Err(anyhow!("loading the model failed: {e}")),
    };
    let locale = language();
    // Not fatal: a locale this build does not know leaves it on `auto`, which
    // is less accurate and still works. Being deaf over a language tag would
    // be the wrong trade.
    match model.set_target_lang(&locale) {
        Ok(()) => tracing::info!("Nemotron is listening for {locale}"),
        Err(e) => tracing::warn!("Nemotron stays on `auto`, {locale} was refused: {e}"),
    }
    tracing::info!(gpu, ms = started.elapsed().as_millis(), "Nemotron loaded on {device}");
    Ok(Ear::Streaming(Box::new(model)))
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

    /// The streaming ear, through the calls `Engine` actually makes.
    ///
    /// `#[ignore]` because it reads 2.6 GB. What it proves is the seam, not the
    /// model: that audio handed in frame by frame through [`Ear::feed`] comes
    /// back as words from [`Ear::read`] without the whole turn being handed
    /// over again, and that [`Ear::restart`] really forgets — a streaming ear
    /// that did not would grow one transcript across every turn of a session.
    ///
    /// ```powershell
    /// $env:ARIA_BENCH_WAV = "C:\...\phrase.wav"
    /// cargo test -p aria-voice --lib the_streaming_ear -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "charge Nemotron, 2,6 Go"]
    fn the_streaming_ear_hears_as_it_goes_and_forgets_between_turns() {
        let wav = std::env::var("ARIA_BENCH_WAV").expect("ARIA_BENCH_WAV");
        let audio = crate::wav::read(Path::new(&wav)).expect("lu");
        set_variant(Variant::Nemotron);
        let dir = default_model_dir();
        let mut ear = load_ear(&dir).expect("chargé");
        assert!(ear.streams(), "cette variante doit entendre en continu");

        // Frame by frame, as the capture thread hands them over — not one
        // block, which would prove nothing about the buffering.
        let frame = crate::wav::SAMPLE_RATE as usize / 50;
        for piece in audio.chunks(frame) {
            ear.feed(piece).expect("nourri");
        }
        let heard = ear.read(&audio).expect("lu");
        println!("entendu   « {heard} »");
        assert!(!heard.is_empty(), "rien n'est ressorti du flux");

        // A new turn starts empty. Asked again with nothing fed, the ear must
        // have nothing to say.
        ear.restart();
        let after = ear.read(&vec![0.0; frame]).expect("lu");
        println!("après restart « {after} »");
        assert!(after.is_empty(), "le tour précédent est resté dans le cache : « {after} »");
    }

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
