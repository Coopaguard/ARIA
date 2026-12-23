//! Word error rate and speed for one build of the ear, on a corpus with
//! references.
//!
//! `dictate --bench` times a synthetic tone, which says what the encoder costs
//! and nothing about what the model hears. Choosing between two builds of
//! Parakeet needs the other half: the same audio, the same references, one
//! number each. Written on 2026-12-22 to answer whether Parakeet Ultra should
//! replace `parakeet-tdt-0.6b-v3` as the default.
//!
//! The corpus is not in the repository and never will be — it is audio, and the
//! repository is public. FLEURS is the one used here, fetched beside the models:
//!
//! ```bash
//! cargo run --release -p aria-voice --bin bench-asr -- \
//!     "$LOCALAPPDATA/aria/models/parakeet-tdt-0.6b-v3" \
//!     --tsv  "$LOCALAPPDATA/aria/bench/fleurs-fr/test.tsv" \
//!     --audio "$LOCALAPPDATA/aria/bench/fleurs-fr/test" \
//!     --limit 150
//! ```
//!
//! The TSV is FLEURS': tab separated, column 1 the file name, column 3 the
//! normalised transcription. Both sides go through [`normalise`] anyway, so a
//! corpus whose references keep their punctuation is judged on the same terms.
//!
//! `--streaming` feeds a cache-aware model its own chunks instead of handing it
//! the utterance whole, and reports what is still owed when the talking stops.
//!
//! `--pieces`, `--settle` and `--join` answer a different question, added on
//! 2026-12-23: **may an offline ear stop re-reading the turn it has already
//! read?** They cut the audio where the product's own gate cuts it, freeze the
//! text of any piece at least `--settle` seconds long, and glue clips into
//! turns of `--join` seconds because the question only bites on long ones. The
//! answer was no, and the numbers are in `AGENTS.md`; the flags stay so the
//! next person to have the idea can re-run it rather than re-reason it.
//!
//! ```bash
//! cargo run --release -p aria-voice --bin bench-asr -- "$MODEL" \
//!     --tsv "$TSV" --audio "$DIR" --limit 38 --join 40 --pieces --settle 10
//! ```

use anyhow::{Result, anyhow, bail};
use aria_voice::wav;
use parakeet_rs::{ExecutionConfig, Nemotron, ParakeetTDT, Transcriber};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// 20 ms at 16 kHz — the frame the gate judges on, and the slice repeated to
/// build the flush. Same value as `aria_voice::calibration::FRAME`.
const FRAME: usize = 320;

struct Args {
    model: PathBuf,
    tsv: PathBuf,
    audio: PathBuf,
    limit: usize,
    verbose: bool,
    /// Feed the audio as a stream, in the model's own chunks, instead of
    /// handing it the whole utterance. Only a cache-aware model can do this.
    streaming: bool,
    /// What the multilingual Nemotron is told it is listening to. `auto` is
    /// its default and its own documentation says naming the language is
    /// strictly more accurate — ARIA always knows it, so the bench says it.
    lang: String,
    /// Cut the clip where the product's own gate would call a pause a pause,
    /// transcribe each piece on its own, and glue the text back together.
    ///
    /// This is the question behind the whole mode: ARIA re-transcribes the
    /// **turn so far** at every pause, so a forty-second turn pays three
    /// seconds on its last pause. Transcribing only what is new would make that
    /// cost flat — if the pieces say the same words. A piece is read without
    /// its left context, and Parakeet punctuates from context, so this is
    /// measured rather than assumed.
    pieces: bool,
    /// The shortest piece worth settling, in seconds. A pause that would close
    /// a shorter one is simply not a cut: the turn is re-read whole, as today.
    ///
    /// The first measurement cut at **every** pause and lost four words in five
    /// of what it saved. The pieces were short — 2.4 per ten-second clip — and
    /// a short piece read without its left context is where a transducer
    /// guesses. Keeping only long cuts spends the re-reading exactly where it
    /// is cheap (a turn still short) and saves it where it is not.
    settle: f32,
    /// Glue consecutive clips into turns of about this many seconds, with the
    /// corpus's references glued the same way.
    ///
    /// The whole question is about **long** turns — ten-second clips cannot
    /// ask it, since a ten-second turn is already fast. FLEURS has no long
    /// utterances, so they are built from it.
    join: f32,
}

fn parse_args() -> Result<Args> {
    let mut model = None;
    let mut tsv = None;
    let mut audio = None;
    let mut limit = usize::MAX;
    let mut verbose = false;
    let mut streaming = false;
    let mut lang = "fr-FR".to_string();
    let mut pieces = false;
    let mut settle = 0f32;
    let mut join = 0f32;

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    let next = |i: &mut usize, what: &str| -> Result<String> {
        *i += 1;
        argv.get(*i)
            .cloned()
            .ok_or_else(|| anyhow!("{what} wants a value"))
    };
    while i < argv.len() {
        match argv[i].as_str() {
            "--tsv" => tsv = Some(PathBuf::from(next(&mut i, "--tsv")?)),
            "--audio" => audio = Some(PathBuf::from(next(&mut i, "--audio")?)),
            "--limit" => limit = next(&mut i, "--limit")?.parse()?,
            "--streaming" => streaming = true,
            "--pieces" => pieces = true,
            "--settle" => settle = next(&mut i, "--settle")?.parse()?,
            "--join" => join = next(&mut i, "--join")?.parse()?,
            "--lang" => lang = next(&mut i, "--lang")?,
            "-v" | "--verbose" => verbose = true,
            other if other.starts_with("--") => bail!("unknown argument: {other}"),
            positional => model = Some(PathBuf::from(positional)),
        }
        i += 1;
    }

    Ok(Args {
        model: model.ok_or_else(|| anyhow!("the model directory is the positional argument"))?,
        tsv: tsv.ok_or_else(|| anyhow!("--tsv is required"))?,
        audio: audio.ok_or_else(|| anyhow!("--audio is required"))?,
        limit,
        verbose,
        streaming,
        lang,
        pieces,
        settle,
        join,
    })
}

/// What both sides are reduced to before they are compared.
///
/// Lowercase, the typographic apostrophe folded onto the plain one, hyphens
/// opened into spaces, and everything that is neither alphanumeric nor an
/// apostrophe dropped. Applied to the reference as well as to the hypothesis,
/// so neither model is rewarded for punctuating the way the corpus does.
fn normalise(text: &str) -> Vec<String> {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            '\u{2019}' => '\'',
            '-' | '\u{2010}'..='\u{2015}' => ' ',
            c if c.is_alphanumeric() || c == '\'' => c,
            _ => ' ',
        })
        .collect::<String>()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// Edit distance between two word sequences — the numerator of the WER.
fn distance(reference: &[String], hypothesis: &[String]) -> usize {
    let mut previous: Vec<usize> = (0..=hypothesis.len()).collect();
    let mut current = vec![0usize; hypothesis.len() + 1];
    for (i, r) in reference.iter().enumerate() {
        current[0] = i + 1;
        for (j, h) in hypothesis.iter().enumerate() {
            let substitute = previous[j] + usize::from(r != h);
            current[j + 1] = substitute.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[hypothesis.len()]
}

/// The two ways a model can be fed, which is the whole question this bench
/// exists to settle.
///
/// [`Self::Offline`] is handed the utterance entire and answers once — what
/// ARIA does today, at every pause, over the whole turn so far.
/// [`Self::Streaming`] is handed one chunk at a time and keeps its encoder
/// cache between them, so the work already done is never redone.
enum Engine {
    Offline(Box<ParakeetTDT>),
    Streaming(Box<Nemotron>),
}

/// Loads whatever the directory holds, in the mode asked for.
///
/// Deliberately not [`aria_voice::asr::load`]: that one names the file layouts
/// the product ships and refuses anything else, which is the right thing in
/// the product and the wrong thing here, where the point is to try a build
/// that is not shipped yet. `parakeet-rs` finds the files itself.
fn load(dir: &Path, streaming: bool, lang: &str) -> Result<Engine> {
    let environment = parakeet_rs::ort::init()
        .build()
        .map_err(|e| anyhow!("ONNX Runtime refused to start: {e}"))?;
    let execution = ExecutionConfig::new().with_environment(environment);
    let started = Instant::now();
    let engine = if streaming {
        let mut model = Nemotron::from_pretrained(dir, Some(execution))
            .map_err(|e| anyhow!("loading the model failed: {e}"))?;
        // `auto` is the default and the crate says naming the language is
        // strictly more accurate. ARIA always knows it, so a bench that left
        // this on `auto` would measure a handicap the product never has.
        match model.set_target_lang(lang) {
            Ok(()) => println!("lang    {lang}"),
            Err(e) => println!("lang    left as the model's default: {e}"),
        }
        println!(
            "chunk   {} samples, {:.0} ms",
            model.chunk_samples(),
            1000.0 * model.chunk_samples() as f32 / wav::SAMPLE_RATE as f32
        );
        Engine::Streaming(Box::new(model))
    } else {
        Engine::Offline(Box::new(
            ParakeetTDT::from_pretrained(dir, Some(execution))
                .map_err(|e| anyhow!("loading the model failed: {e}"))?,
        ))
    };
    println!("model   {}", dir.display());
    println!("loaded  {} ms", started.elapsed().as_millis());
    Ok(engine)
}

/// One utterance: what was heard, and how long each step of hearing it took.
///
/// Offline returns a single step — there is only one call. Streaming returns
/// one per chunk, and that list is the point: its **largest** value is what
/// decides whether the model keeps up with a microphone, and its **last** is
/// what the user waits through after they stop speaking.
fn run(engine: &mut Engine, samples: &[f32]) -> Result<(String, Vec<u128>)> {
    match engine {
        Engine::Offline(asr) => {
            let started = Instant::now();
            let result = asr
                .transcribe_samples(samples.to_vec(), wav::SAMPLE_RATE, 1, None)
                .map_err(|e| anyhow!("transcription failed: {e}"))?;
            Ok((result.text, vec![started.elapsed().as_millis()]))
        }
        Engine::Streaming(model) => {
            // A fresh utterance, not a continuation of the last one.
            model.reset();
            let chunk = model.chunk_samples().max(1);
            let mut steps = Vec::new();
            for piece in samples.chunks(chunk) {
                let started = Instant::now();
                model
                    .transcribe_chunk(piece)
                    .map_err(|e| anyhow!("transcription failed: {e}"))?;
                steps.push(started.elapsed().as_millis());
            }
            // The flush, and it is not an optimisation — without it the last
            // words are simply missing: « ou le ta » for « ou le tabac ». A
            // cache-aware encoder holds its right context until audio arrives
            // to fill it, and at the end of a turn that audio never comes. So
            // it is handed the silence that is about to be there, which is the
            // move `Engine::padded` already makes in the product, and the one
            // Kyutai's `unmute` makes for the same reason.
            //
            // It is timed into the steps because this, and nothing before it,
            // is what the person waits through after they stop talking.
            let tail = &samples[samples.len().saturating_sub(FRAME)..];
            let mut silence = Vec::with_capacity(chunk);
            while silence.len() < chunk {
                silence.extend_from_slice(tail);
            }
            silence.truncate(chunk);
            let started = Instant::now();
            model
                .transcribe_chunk(&silence)
                .map_err(|e| anyhow!("the flush failed: {e}"))?;
            steps.push(started.elapsed().as_millis());
            Ok((model.get_transcript(), steps))
        }
    }
}

/// The same clip, cut where ARIA's own gate would cut it, each piece
/// transcribed alone and the text glued back together.
///
/// The cuts are **not invented for the bench**: it is `gate::segments`, the one
/// implementation the live loop pushes its frames through, at the shipped
/// calibration. A piece therefore ends where a pause was *confirmed*, closing
/// silence included — which is exactly why no word can straddle a cut, and the
/// whole reason this is worth trying.
///
/// The first piece starts a fifth of a second before the first speech, as
/// [`aria_voice::engine`] does, for an onset the gate caught late.
///
/// What this measures is **words**, because [`normalise`] drops case and
/// punctuation. That is the right question here: punctuation only has to be
/// right on the piece that ends the turn, and that piece is read with its own
/// closing silence either way.
fn run_pieces(engine: &mut Engine, samples: &[f32], settle: f32) -> Result<(String, Vec<u128>)> {
    let least = (settle * wav::SAMPLE_RATE as f32) as usize;
    let cuts = aria_voice::gate::segments(samples, Default::default());
    let lead = wav::SAMPLE_RATE as usize / 5;
    let mut text = String::new();
    let mut steps = Vec::new();
    if cuts.is_empty() {
        // The gate never opened on this clip, so the product would have heard
        // nothing at all and there is no cut to judge. Measuring it as an empty
        // transcript would charge this mode for the gate's calibration rather
        // than for the cutting.
        return run(engine, samples).map(|(text, took)| (text, took));
    }
    // The frozen prefix, and where it ends. Everything after it is re-read at
    // every pause, exactly as the product does with the whole turn today — so
    // `--settle 0` is the product, and a `settle` longer than any turn is the
    // product too. Only what is frozen is never read again.
    let mut settled = String::new();
    let mut settled_to = cuts.first().map_or(0, |s| s.from.saturating_sub(lead));
    for segment in &cuts {
        let to = segment.to.min(samples.len());
        if to <= settled_to {
            continue;
        }
        // A fifth of a second before the unread part starts, every piece and
        // not only the first. It costs nothing and duplicates nothing: a piece
        // begins where the **previous** one's confirmed silence ended, so what
        // is re-read is that silence, never a word. Without it the encoder is
        // handed speech already under way from its first sample.
        let from = settled_to.saturating_sub(lead);
        let (piece, took) = run(engine, &samples[from..to])?;
        steps.extend(took);
        text = settled.clone();
        if !text.is_empty() && !piece.trim().is_empty() {
            text.push(' ');
        }
        text.push_str(piece.trim());
        // Long enough to be worth never reading again. Shorter than that, this
        // pause is not a cut and the next one re-reads from the same place.
        if to - settled_to >= least {
            settled = text.clone();
            settled_to = to;
        }
    }
    Ok((text, steps))
}

/// How much audio one chunk carries, in milliseconds — the time the model has
/// to finish it before the next one is due. Offline has no such clock.
fn chunk_ms(engine: &Engine) -> f32 {
    match engine {
        Engine::Streaming(model) => {
            1000.0 * model.chunk_samples() as f32 / wav::SAMPLE_RATE as f32
        }
        Engine::Offline(_) => f32::INFINITY,
    }
}

/// The value at `q` of a sorted-in-place list. Empty gives zero.
fn at(values: &mut [u128], q: f32) -> u128 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    values[((values.len() - 1) as f32 * q) as usize]
}

fn main() -> Result<()> {
    let args = parse_args()?;
    let mut asr = load(&args.model, args.streaming, &args.lang)?;

    let tsv = std::fs::read_to_string(&args.tsv)?;
    let mut errors = 0usize;
    let mut words = 0usize;
    let mut audio_seconds = 0f32;
    let mut compute_ms = 0u128;
    let mut done = 0usize;
    // Every chunk of every utterance, for the distribution at the end.
    let mut steps: Vec<u128> = Vec::new();
    // The last chunk of each utterance — what is paid after the talking stops.
    let mut tails: Vec<u128> = Vec::new();
    // How many calls the whole corpus took, which in `--pieces` is how many
    // pauses the gate found.
    let mut cut_into = 0usize;
    // The turn being glued together, when `--join` asks for long ones.
    let mut held_samples: Vec<f32> = Vec::new();
    let mut held_reference = String::new();

    for line in tsv.lines() {
        if done >= args.limit {
            break;
        }
        let columns: Vec<&str> = line.split('\t').collect();
        let (Some(file), Some(reference)) = (columns.get(1), columns.get(3)) else {
            continue;
        };
        let path = args.audio.join(file);
        if !path.is_file() {
            continue;
        }
        // A turn under construction: clips glued end to end, with four tenths
        // of a second of quiet between them so the gate closes a segment there
        // — which is what makes a joined turn a turn with pauses in it rather
        // than one long unbroken utterance.
        held_samples.extend(wav::read(&path)?);
        if !held_reference.is_empty() {
            held_reference.push(' ');
        }
        held_reference.push_str(reference);
        if wav::seconds(&held_samples) < args.join {
            held_samples.extend(std::iter::repeat_n(0f32, 2 * wav::SAMPLE_RATE as usize / 5));
            continue;
        }
        let samples = std::mem::take(&mut held_samples);
        let reference = std::mem::take(&mut held_reference);
        let (text, took) = if args.pieces {
            run_pieces(&mut asr, &samples, args.settle)
        } else {
            run(&mut asr, &samples)
        }
        .map_err(|e| anyhow!("{e} on {}", path.display()))?;
        cut_into += took.len();
        compute_ms += took.iter().sum::<u128>();
        if let Some(last) = took.last() {
            tails.push(*last);
        }
        steps.extend(&took);
        audio_seconds += wav::seconds(&samples);

        let reference = normalise(&reference);
        let hypothesis = normalise(&text);
        let edits = distance(&reference, &hypothesis);
        errors += edits;
        words += reference.len();
        done += 1;

        if args.verbose {
            println!(
                "  {file}  {:.1}% \n    ref {}\n    hyp {}",
                100.0 * edits as f32 / reference.len().max(1) as f32,
                reference.join(" "),
                hypothesis.join(" ")
            );
        } else if done % 25 == 0 {
            println!(
                "  {done} clips, WER {:.2}%",
                100.0 * errors as f32 / words.max(1) as f32
            );
        }
    }

    if words == 0 {
        bail!("no clip was read — check --tsv and --audio");
    }
    println!("\n{done} clips, {audio_seconds:.0} s of audio");
    println!("WER     {:.2}%  ({errors} edits over {words} words)", 100.0 * errors as f32 / words as f32);
    println!(
        "speed   {compute_ms} ms — {:.0}× real time",
        audio_seconds * 1000.0 / compute_ms as f32
    );
    if args.pieces {
        println!(
            "pieces  {cut_into} over {done} clips — {:.1} per clip; last piece median {} ms, p95 {} ms",
            cut_into as f32 / done.max(1) as f32,
            at(&mut tails.clone(), 0.5),
            at(&mut tails.clone(), 0.95),
        );
    }
    if args.streaming {
        // Throughput is not the question for a streaming model: it runs while
        // the person is still talking, so what matters is whether one chunk is
        // done before the next arrives, and what is still owed at the end.
        let budget = chunk_ms(&asr);
        let over = steps.iter().filter(|ms| **ms as f32 > budget).count();
        println!(
            "chunk   median {} ms, p95 {} ms, worst {} ms — budget {budget:.0} ms, {over} over",
            at(&mut steps.clone(), 0.5),
            at(&mut steps.clone(), 0.95),
            at(&mut steps.clone(), 1.0),
        );
        println!(
            "tail    median {} ms, p95 {} ms — what is paid after the talking stops",
            at(&mut tails.clone(), 0.5),
            at(&mut tails.clone(), 0.95),
        );
    }
    Ok(())
}
