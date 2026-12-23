/**
 * The core's event contract, mirrored.
 *
 * Hand-written on purpose, and kept in one file so the mirror is checkable in
 * one place. The names below are not a translation of the Rust types — they are
 * the **wire names**, which is why they are dotted and snake_cased: `serde`
 * renames the Rust enum variants, so this file has to match the JSON, not the
 * Rust.
 *
 * Source of truth: `crates/core/src/events/mod.rs`. When that file changes,
 * this one changes with it, and `npm run check` is what catches the half that
 * got forgotten.
 */

import { tr, type Texts } from "./i18n";

export type Seq = number;

/** `crates/core/src/permissions/mod.rs` — decision 5. */
export type Profile = "plan" | "strict" | "normal" | "autonomous";

/** Decision 6. `read` never reaches the window: reads do not hit the relay. */
export type Risk = "read" | "low" | "medium" | "high";

/** Decision 7: which way an answer came in. */
/**
 * Which way an answer came in.
 *
 * `registry` is the pattern registry answering without asking anybody.
 * Decision 6 removes the confirmation, not the trace, so an auto-approved
 * action has to read as *auto-approved* in the journal rather than be
 * indistinguishable from a human yes.
 */
export type Channel = "voice" | "window" | "registry";

/** Decision 19 — the listening policy. */
export type AudioMode = "off" | "hybrid" | "active";

/** The audio pipeline right now. A different quantity from `AudioMode`. */
export type VoiceState =
  | "idle"
  /** The audio models are being read off disk — about 3.8 s, measured in T1. */
  | "loading"
  | "listening"
  | "thinking"
  | "speaking"
  | "interrupted";


/**
 * A model being read into memory.
 *
 * There are two, and `voice.state` covers **both** since 2026-10-28. It used
 * to cover only the hearing side, which was true while the only voice was the
 * one Windows already has — that one is ready before it is asked. A chosen
 * engine is not: Kyutai's holds a hundred megabytes, downloaded the first
 * time. Whichever model finished first used to end the wait for both, so the
 * bar completed, the orb lit up, and ARIA was listening with nothing to answer
 * with.
 *
 * A third since epic 10: `agent`, a local main agent — its download if
 * needed, `llama-server` reading the model, and a warm-up request. The bar
 * ends only once that model answers at full speed.
 */
export type Load = "hearing" | "voice" | "agent";

/**
 * How far the models are from being in memory.
 *
 * Counts and not a percentage, because a count is what the core actually
 * knows: neither model reports its own progress. The bar eases from `done` to
 * `done + pending.length` rather than claiming a figure.
 */
export interface Loading {
  done: number;
  total: number;
  pending: Load[];
}

export const NOT_LOADING: Loading = { done: 0, total: 0, pending: [] };

/** One model file coming down from the Hub — the first-run screen shows it
 *  (T12). `size` is 0 until the Hub has answered. */
export interface Download {
  file: string;
  index: number;
  count: number;
  received: number;
  size: number;
}

/** What moved the mode, so the interface can say *why*. */
export type ModeTrigger =
  | "interface"
  | "shortcut"
  | "name_heard"
  | "spoken_sleep"
  | "idle_timeout"
  /** The policy switch, which is a different gesture from the ear switch. */
  | "listen_to_all"
  | "named_only";

export type SessionState =
  | "idle"
  | "thinking"
  | "executing"
  | "awaiting_permission"
  | "unresponsive"
  | "done"
  | "failed"
  | "expired";

export type StepStatus = "running" | "ok" | "failed" | "denied";

export interface ActivityStep {
  label: string;
  /**
   * The command itself. Carried from the V0 because a pattern registry that
   * only ever sees tool names can express no pattern — epic 02.
   */
  command?: string;
  status: StepStatus;
}

export interface Session {
  id: string;
  /** The engine's own id. Needed to resume, and it outlives the process. */
  native_id?: string;
  title: string;
  /** The profile this session runs under, which epic 04 insists is displayed. */
  profile: Profile;
  state: SessionState;
  opened_at: number;
}

export interface PermissionRequest {
  id: string;
  session: string;
  tool: string;
  command?: string;
  detail: string;
  risk: Risk;
  /** When it was asked. There is no field for when it lapses: it does not. */
  asked_at: number;
}

export type Decision =
  | { decision: "allow" }
  | { decision: "allow_always"; scope: string }
  | { decision: "deny" };

/** One event, as the stream carries it. */
export type AriaEvent =
  /** The live thread changed — a fresh one at startup, or one the user
   *  clicked in the left-hand menu. */
  | { type: "conversation.opened"; id: string }
  | { type: "session.opened"; session: string; title: string; profile: Profile }
  | { type: "session.state"; session: string; state: SessionState }
  | { type: "message.delta"; session: string; text: string }
  | { type: "transcript.partial"; text: string; final: boolean }
  // What ARIA says out loud. No session, and that is the point: this is the
  // main agent's own voice, not a task reporting to the screen.
  | { type: "spoken"; text: string }
  | { type: "session.engaged"; session: string; native_id: string }
  | { type: "activity.step"; session: string; step: ActivityStep }
  | { type: "permission.request"; request: PermissionRequest }
  | {
      type: "permission.resolved";
      id: string;
      decision: Decision;
      by: Channel;
    }
  /** A tile already on screen has new contents, or its files changed. */
  | { type: "tile.updated"; uri: string }
  /** A hook changed: the tab reads the list again. */
  | { type: "hooks.changed" }
  /** A hook's news reached the user, said or only shown. */
  | ({ type: "hook.event" } & HookNews)
  /** A session asks for a hook's secret: ARIA's own form, never a tile. */
  | { type: "secret.asked"; ask: SecretAsk }
  | { type: "secret.closed"; id: string; saved: boolean }
  /** The files waiting above the input changed: all of them, every time. */
  | { type: "attachments.pending"; attachments: Attachment[] }
  /** Files reached the main agent: joined to a turn, or the screen it saw. */
  | { type: "attachments.sent"; attachments: Attachment[] }
  /** The main agent asks to see the screen. Asked every time. */
  | { type: "screen.asked"; id: string }
  | { type: "screen.closed"; id: string; allowed: boolean }
  | { type: "webhook.handed"; id: string }
  | {
      type: "tile.ready";
      session: string;
      uri: string;
      title: string;
      /** Where to frame it. Built by the core: a `ui://` URI is not a path. */
      source: string;
      /** Fields to ask for, declared by the session and drawn by the window. */
      form?: TileForm | null;
      /**
       * PDFs to frame **beside** the tile, without `sandbox`. Built by the
       * core: Chromium refuses its PDF viewer inside a sandboxed frame.
       */
      documents?: string[];
    }
  | { type: "voice.state"; state: VoiceState }
  | { type: "voice.loading"; loading: Loading }
  | { type: "models.download"; download: Download | null }
  | { type: "audio.mode"; mode: AudioMode; trigger: ModeTrigger }
  | { type: "task.done"; session: string; summary: string }
  | { type: "task.error"; session: string; message: string }
  | { type: "fault"; part: Part; message?: string };

/** What can stop working on its own: the ear, or the agent that answers. */
export type Part = "hearing" | "agent" | "main" | "delegation";

/** An event with its position in the stream. `serde` flattens it, so the event's
 *  own fields sit alongside `seq` and `at`. */
export type Envelope = { seq: Seq; at: number } & AriaEvent;

/**
 * What the stream answers a subscription with.
 *
 * The gap case is not an error to swallow: it means the client was away longer
 * than the replay ring holds, and the honest recovery is to ask for a fresh
 * snapshot rather than render a history with a hole in it.
 */
export type Resume =
  | { type: "resume.replay"; from: Seq; events: Envelope[] }
  | { type: "resume.gap"; asked: Seq; oldest: Seq };

/** Everything needed to draw the interface from nothing. */
export interface Snapshot {
  seq: Seq;
  mode: AudioMode;
  voice: VoiceState;
  /** How far the models are, so a window connecting mid-load shows the bar. */
  loading: Loading;
  profile: Profile;
  sessions: Session[];
  pending: PermissionRequest[];
  /**
   * Whether the tiles' sandbox origin is actually up.
   *
   * The window cannot find out by itself: its CSP lets it reach the event
   * stream and nothing else, so it may not probe `/health`. Without this, a
   * port that was taken shows as the browser's « refused to connect » page
   * inside every tile — which reads as broken tiles.
   */
  tiles_served: boolean;
  /** What does not work right now, in words for the user. */
  faults: Partial<Record<Part, string>>;
}

/** How the window opens the stream. Handed over IPC and nowhere else. */
export interface Connection {
  port: number;
  token: string;
}

/**
 * The settings, as `app/src/config.rs` writes them.
 *
 * Keys are snake_case because they are TOML keys, read back through `serde`
 * without renaming — see that file for why the keys are English and the file is
 * TOML rather than the YAML sketched in the original specification.
 */
export interface Config {
  profile: Profile;
  /** Unticked, closing the window **stops ARIA**. */
  stay_in_background: boolean;
  /** Frees the memory, at about 3.8 s to wake. */
  unload_audio_on_sleep: boolean;
  /** The local model and Parakeet on the graphics card; off moves both to the CPU. */
  gpu: boolean;
  /** Never on the Windows key by default: Windows 11 reassigns Win+C. */
  global_shortcut: string;
  /** What ARIA answers to. The aliases are learned, not typed. */
  name: { canonical: string; aliases: string[]; address_within_words: number };
  /** The wake-word detector, `aria_voice::wake::Settings`. Not on screen: carried through. */
  wake: {
    enabled: boolean;
    model: string | null;
    threshold: number;
    consecutive: number;
    refractory: number;
    confirm: boolean;
  };
  agent: Agent;
  delegation: Delegation;
  voice: VoiceSetting;
  /** Where other programs post hook news: 127.0.0.1 unless opened to the network. Read at start. */
  hooks: { network: boolean; address: string };
  /** Which Parakeet, and how long a voice must last to cut ARIA off. Both apply at once. */
  listen: { asr: AsrVariant; interruption: Sensitivity };
  /** The memory's deep search: off drops its vectoriser, about a gigabyte. */
  memory: { deep_search: boolean };
  /** Per input device, keyed by its identifier. */
  calibration: Record<string, Calibration>;
  /** Spoken or shown, by default. Takes effect on the next turn, no relaunch. */
  answers: Answers;
  /** The first-run screen has been through (T12). False on a fresh install. */
  welcomed: boolean;
}

/**
 * `aria_core::agent::Answers`: what the user wants by default.
 *
 * A default and not a decree — asking for a tile gets one whatever this says.
 * What it moves is the silent case.
 */
export type Answers = "as_needed" | "spoken" | "shown";

/**
 * `aria_core::store::memory::intro::Introduction`: what the first-run screen
 * asks about the user, so the memory is not empty on the first sentence.
 *
 * Every field optional. The **core** turns these into facts: a sentence that
 * has to read well months later is product knowledge, not form handling.
 */
export interface Introduction {
  /** What ARIA should call them. No name, no page. */
  name: string;
  /** Where they are — the weather, times, what is open nearby. */
  city: string;
  /** Anything else, in their own words. */
  about: string;
}

/**
 * `aria_voice::asr::Variant`: the full Parakeet, its fp16 build, or Nemotron,
 * which hears as you speak instead of reading the turn back at each pause.
 */
export type AsrVariant = "full" | "light" | "nemotron";

/** `crate::voice::Sensitivity`: how readily ARIA lets herself be cut off. */
export type Sensitivity = "low" | "normal" | "high";

/** A maker's compute stack, or DirectML which runs on any card. */
export type GpuStack = "cuda" | "rocm" | "oneapi" | "directml";

/** The graphics card found, as `aria_voice::gpu::Card` reports it. */
export interface GpuCard {
  vendor: "nvidia" | "amd" | "intel" | null;
  /** What the driver calls it. Empty when nothing was recognised. */
  name: string;
  /** The maker's own stack, which may not be available yet. */
  native: GpuStack | null;
  /** What runs once the maker's stack is there: that stack, or DirectML. */
  runs: GpuStack;
  /** The runtime this process loaded — DirectML until the next start after a download. */
  loaded: GpuStack;
  /** The maker's own runtime is downloaded. */
  installed: boolean;
}

export const GPU_STACK_LABEL: Record<GpuStack, string> = {
  cuda: "CUDA",
  rocm: "ROCm",
  oneapi: "oneAPI",
  directml: "DirectML",
};

/** The post that holds the conversation. */
export interface Agent {
  /** Which engine holds the conversation. An id from the voice list. */
  engine: string;
  /** The binary, or a path to it. */
  command: string;
  /** In full, never an alias: an alias resolves a generation behind, silently. */
  model: string;
  /** Added to the shipped prompt, never in its place. */
  persona: string;
  /** The `llama-server` behind a local engine (epic 10). Edited in `aria.toml`. */
  local: {
    server: string;
    args: string[];
    no_transcript: boolean;
  };
  /** Where the completion-API engine points. **The key is not in here** — it is
   *  in the system keyring, and the window only ever learns whether there is one
   *  (`apiKeyStored`). */
  api: ApiAgent;
}

/** `crate::config::ApiAgent`: the endpoint behind a main agent on an API. */
export interface ApiAgent {
  /** A preset's id, or `custom`. Unknown reads as the first preset. */
  provider: string;
  /** Wins over the preset's address when filled — a proxy, or a gateway of
   *  one's own. */
  base_url: string;
  /** Which wire a hand-typed address speaks. Ignored for a preset, which
   *  declares its own: a preset the file could re-point would mean nothing. */
  wire: Wire;
}

/**
 * `aria_core::agent::api::Wire`: how a provider wants to be spoken to.
 *
 * Two, each read from its own documentation rather than guessed from the other.
 * An OpenAI-compatible client reaching the Anthropic API through its
 * compatibility endpoint was rejected: a compatibility layer is the one path a
 * provider does not test its own features against.
 */
export type Wire = "anthropic" | "open_ai";

/** One provider the settings offer without an address being typed. */
export interface ApiPreset {
  id: string;
  display_name: string;
  /** Empty for the one the user types. */
  base_url: string;
  wire: Wire;
  /** The model to start on when the field is empty; empty where naming one
   *  would be a guess. A per-provider model catalogue is a fact about somebody
   *  else's product, which this project never restates from memory. */
  model: string;
}

/** What the completion-API group offers. Declared by the core, passed on here. */
export interface ApiChoices {
  presets: ApiPreset[];
  /** Offered for a hand-typed address only. */
  wires: { wire: Wire; label: string }[];
  /** The id of the one preset whose address the user types. */
  custom: string;
}

/**
 * The engine delegated sessions run on.
 *
 * A section of its own, and that is the point: the two posts are not the same
 * job. The voice post is a dispatcher whose every word is spoken, under a byte
 * budget; a delegated session is the one doing the work, and may be given reach
 * the voice post never has. So each keeps its own engine, its own binary and
 * no version check: the CLI is called, and a failure says why.
 */
export interface Delegation {
  engine: string;
  command: string;
}

/**
 * Which synthesis engine speaks.
 *
 * The original specification asked for the engine to be a setting before either
 * one existed — *les identifiants de modèles vivent en configuration, jamais
 * en dur*.
 *
 * Phonon only since 2026-11-19: the Windows voice is removed, Kyutai is
 * suspended — still a valid value, never offered (`ENGINES` in Settings.vue),
 * and resolved to Phonon by the core.
 */
export type VoiceEngine = "kyutai" | "phonon";

/** What ARIA sounds like. */
export interface VoiceSetting {
  /** Unticked, ARIA answers in writing. */
  enabled: boolean;
  /** Which engine does the speaking. */
  engine: VoiceEngine;
  language: string;
  /** Each engine keeps its own voice, so switching never mixes name spaces. */
  kyutai: KyutaiSetting;
  phonon: PhononSetting;
}

/** Where Phonon's model and voice are chosen. */
export interface PhononSetting {
  /** A repository from `phononModels()`, or empty for the language's default:
   *  the French model in French (decision 121), the open English one otherwise. */
  model: string;
  /** A `voice_id` from the catalogue, or empty for the model's own voice. */
  voice: string;
}

/** One Phonon model, with what choosing it costs. */
export interface PhononModel {
  repo: string;
  language: string;
  /** Whether its licence allows commercial use. Every French one is false. */
  commercial: boolean;
  /** Whether it needs an accepted licence and a Hugging Face token. */
  gated: boolean;
  /** Whether its files are already on this machine. */
  cached: boolean;
  /** The languages of the voices offered with it. */
  voices: string[];
}

/** One Phonon voice. All `apache-2.0`, so none has to be flagged. */
export interface PhononVoice {
  id: string;
  /** What a person reads — `Noémie`, `Augustin`. */
  name: string;
  /** `fr`, `en`, `es`… */
  language: string;
  gender: string;
  description: string;
}

/**
 * How Pocket TTS should speak.
 *
 * It carried a `binary` path and a `port` while the engine was a subprocess.
 * Decision 56 linked the model instead, which deleted both questions rather
 * than answering them.
 */
export interface KyutaiSetting {
  /** A catalogued voice, or empty for the language's default — `estelle` in French. */
  voice: string;
  /** int8 weights: less memory, slightly different sound. */
  quantize: boolean;
}

/**
 * One voice Kyutai can speak with.
 *
 * Carries its licence: these come from several corpora under different
 * licences and nothing in the name says which.
 */
export interface KyutaiVoice {
  id: string;
  commercial: boolean;
}

/**
 * What Kyutai costs on this machine right now.
 *
 * Four fields fewer than it had: where the binary was, whether it was there,
 * where to download it, and whether a server answered. Decision 56 linked the
 * model, so none of the four is a question any more.
 */
export interface KyutaiStatus {
  /** Where the weights live — ARIA decides it rather than inheriting it. */
  cache: string;
  /** Whether that cache already holds a model. */
  weights: boolean;
  /**
   * Whether the weights are in memory, this instant — so whether « écouter »
   * answers in a moment or takes a few seconds. Not a gate: a preview loads
   * what it needs.
   */
  loaded: boolean;
}

/** Which of the three states the shell is in. */
export type ShellState = "sleeping" | "overview" | "main";

// ------------------------------------------------------------------- the labels
//
// Decision 12: the code is English, what the user reads is in their language.
// These are the only place the two meet, and they are tables rather than
// scattered ternaries so that a missing label is a type error. Each entry is a
// getter through `tr`, so `MODE_LABEL[mode]` follows the language where it is
// read.

function localized<K extends string>(texts: Record<K, Texts>): Record<K, string> {
  const out = {} as Record<K, string>;
  for (const key of Object.keys(texts) as K[]) {
    Object.defineProperty(out, key, { get: () => tr(texts[key]), enumerable: true });
  }
  return out;
}

export const PROFILE_LABEL = localized<Profile>({
  plan: { fr: "plan", en: "plan" },
  strict: { fr: "strict", en: "strict" },
  normal: { fr: "normal", en: "normal" },
  autonomous: { fr: "autonome", en: "autonomous" },
});

export const SESSION_LABEL = localized<SessionState>({
  idle: { fr: "en attente", en: "waiting" },
  thinking: { fr: "réflexion", en: "thinking" },
  executing: { fr: "exécution", en: "running" },
  awaiting_permission: { fr: "autorisation requise", en: "permission needed" },
  unresponsive: { fr: "sans réponse", en: "unresponsive" },
  done: { fr: "terminée", en: "done" },
  failed: { fr: "échec", en: "failed" },
  expired: { fr: "plus reprenable", en: "no longer resumable" },
});

export const RISK_LABEL = localized<Risk>({
  read: { fr: "lecture", en: "read" },
  low: { fr: "faible", en: "low" },
  medium: { fr: "moyen", en: "medium" },
  high: { fr: "élevé", en: "high" },
});

export const MODE_LABEL = localized<AudioMode>({
  off: { fr: "coupé", en: "off" },
  hybrid: { fr: "nommé seulement", en: "name only" },
  active: { fr: "à l'écoute", en: "listening" },
});

export const ANSWERS_LABEL = localized<Answers>({
  as_needed: { fr: "ARIA décide", en: "ARIA decides" },
  spoken: { fr: "Répondre à l'oral", en: "Answer aloud" },
  shown: { fr: "Afficher une tuile", en: "Show a tile" },
});

/** What each choice actually changes, since the words alone do not say it. */
export const ANSWERS_HINT = localized<Answers>({
  as_needed: {
    fr: "Une tuile quand le résultat se lit mieux qu'il ne s'entend : un tableau, des chiffres à comparer.",
    en: "A tile when the result reads better than it sounds: a table, figures to compare.",
  },
  spoken: {
    fr: "Une réponse parlée, et une tuile seulement si tu la demandes.",
    en: "A spoken answer, and a tile only if you ask for one.",
  },
  shown: {
    fr: "Une tuile dès qu'il y a quelque chose à montrer.",
    en: "A tile whenever there is something to show.",
  },
});

/**
 * Why the mode moved, as a sentence rather than a word.
 *
 * `spoken_sleep` and `idle_timeout` both end up in hybrid, and showing the same
 * text for both would lose the one thing the user wants to know: whether ARIA
 * stopped because they asked, or because it gave up waiting.
 */
export const TRIGGER_LABEL = localized<ModeTrigger>({
  interface: { fr: "à la demande", en: "on request" },
  shortcut: { fr: "au raccourci", en: "by the shortcut" },
  name_heard: { fr: "nom reconnu", en: "name heard" },
  spoken_sleep: { fr: "mise en veille demandée", en: "asked to sleep" },
  idle_timeout: { fr: "deux minutes sans échange", en: "two minutes without a word" },
  listen_to_all: { fr: "tu as demandé l'écoute complète", en: "you asked for full listening" },
  named_only: { fr: "tu es repassé en écoute nommée", en: "you went back to name only" },
});

/**
 * What each listening policy does, for the label that appears on hover.
 *
 * Long on purpose. The difference between the two is a **privacy guarantee**
 * (decision 19), not a convenience, and a switch whose two positions are two
 * words is a switch people flip without knowing what they gave up.
 */
export const MODE_EXPLAINED = localized<AudioMode>({
  off: {
    fr: "Micro coupé, modèles déchargés. Rien n'est écouté. Le réveil coûte le rechargement des modèles — environ 3,8 secondes.",
    en: "Microphone off, models unloaded. Nothing is heard. Waking costs reloading the models — about 3.8 seconds.",
  },
  hybrid: {
    fr: "ARIA écoute, mais rien ne sort de la machine tant que son nom n'a pas été reconnu. C'est le mode de repos, et c'est ce qui fait du « nommé seulement » une garantie et pas un simple silence.",
    en: "ARIA listens, but nothing leaves the machine until her name has been heard. It is the resting mode, and it is what makes « name only » a guarantee rather than mere silence.",
  },
  active: {
    fr: "ARIA répond à tout ce qu'elle entend, sans avoir à être nommée. Tout ce qui est dit dans la pièce lui parvient. Elle revient d'elle-même en mode nommé après deux minutes sans échange.",
    en: "ARIA answers everything she hears, without being named. Everything said in the room reaches her. She goes back to name only by herself after two minutes without a word.",
  },
});

/** What each engine is called on screen. */
export const ENGINE_LABEL = localized<VoiceEngine>({
  kyutai: { fr: "Kyutai Pocket TTS", en: "Kyutai Pocket TTS" },
  phonon: { fr: "Phonon (dans le processus)", en: "Phonon (in process)" },
});

/** What choosing one actually means. */
export const ENGINE_EXPLAINED = localized<VoiceEngine>({
  phonon: {
    fr: "Le moteur léger : le modèle monte en un quart de seconde et la synthèse arrive en flux, premier morceau en 70 à 140 ms. Chargé dans le processus d'ARIA — ni port, ni sous-processus. En échange : seul son modèle anglais est sous licence ouverte, tous ses modèles français sont en CC-BY-NC et demandent un jeton Hugging Face.",
    en: "The light engine: the model loads in a quarter of a second and speech streams, first chunk in 70 to 140 ms. Loaded in ARIA's process — no port, no subprocess. In exchange: only its English model has an open licence, all its French models are CC-BY-NC and need a Hugging Face token.",
  },
  kyutai: {
    fr: "Cent millions de paramètres sur le processeur, environ 200 ms avant le premier son, poids en CC-BY-4.0, et une voix française livrable — « estelle », en CC0. Elle ne prend aucune VRAM : la voix ne dispute plus la carte graphique au cerveau. Chargée dans le processus d'ARIA, en flux elle aussi, donc rien à installer à la main et aucun port. En échange, 400 Mo à télécharger une fois et un modèle qui reste en mémoire.",
    en: "A hundred million parameters on the processor, about 200 ms before the first sound, CC-BY-4.0 weights, and a French voice that can ship — « estelle », CC0. It takes no VRAM: the voice no longer fights the brain for the graphics card. Loaded in ARIA's process, streaming too, so nothing to install by hand and no port. In exchange, 400 MB to download once and a model that stays in memory.",
  },
});

/** What each model is called while it is being read. */
export const LOAD_LABEL = localized<Load>({
  hearing: { fr: "l'oreille", en: "the ear" },
  voice: { fr: "la voix", en: "the voice" },
  agent: { fr: "l'agent principal", en: "the main agent" },
});

// ------------------------------------------------------------------ the engine
//
// `crates/core/src/providers/mod.rs`. The shape that matters here is
// `ProfileSupport.native` being nullable: a provider that cannot honour a
// profile has to be *sayable*, or "the interface says which are missing" is a
// sentence with no mechanism behind it.

export interface NativeMode {
  /** The provider's own name for it — `acceptEdits`, and so on. */
  name: string;
  /** What it actually does, in French. Shown: a profile whose translation you
   *  cannot see is a trap. */
  explanation: string;
}

export interface ProfileSupport {
  profile: Profile;
  /** `null` when the provider has no equivalent for this profile. */
  native: NativeMode | null;
}

export type Availability =
  | { state: "ready"; version: string }
  | { state: "missing"; reason: string };

/** A CLI, a model on this machine, or a remote API. What the dropdown groups by. */
export type EngineKind = "cli" | "local" | "api";

export const ENGINE_KIND = localized<EngineKind>({
  cli: { fr: "CLI", en: "CLI" },
  local: { fr: "moteur local", en: "local engine" },
  api: { fr: "API", en: "API" },
});

/** One entry in an engine dropdown. */
export interface EngineChoice {
  id: string;
  display_name: string;
  kind: EngineKind;
}

/**
 * What a model is **for**, which is the only vocabulary a dispatcher can choose
 * by.
 *
 * A tier and never a model id: `claude-opus-5-5` means nothing to Gemini or
 * Codex, it costs more bytes in a schema sent on every turn of speech, and
 * models are renamed constantly — a dispatcher that named one would eventually
 * name something that no longer exists.
 */
export type ModelTier = "fast" | "standard" | "expert";

export const TIER_LABEL = localized<ModelTier>({
  fast: { fr: "rapide", en: "fast" },
  standard: { fr: "standard", en: "standard" },
  expert: { fr: "expert", en: "expert" },
});

/** One model an engine offers. Asked of the provider, never listed here. */
export interface ModelChoice {
  /** The engine\x27s own identifier, in full. Never an alias: an alias resolves a
   *  generation behind, silently. */
  id: string;
  display_name: string;
  tier: ModelTier;
  /** One line for this screen. */
  note: string;
}

/** One tier, and the model it lands on. */
export interface ResolvedTier {
  tier: ModelTier;
  /** The word the voice agent writes. */
  word: string;
  /** `null` on an engine that declares no models: the session then runs on that
   *  engine\x27s own default. */
  model: ModelChoice | null;
}

/** What one post may run on, and what it is running on. */
export interface PostEngines {
  /** The **resolved** id: a typo in the file shows what is running, not what is not. */
  selected: string;
  choices: EngineChoice[];
  /** Cheapest first. */
  models: ModelChoice[];
  /** What each tier resolves to — shown, because the voice agent picks one on
   *  its own and the user is entitled to see what those words will run. */
  tiers: ResolvedTier[];
  /** The CLIs of `choices` this computer cannot launch, by id: shown greyed out. */
  missing: string[];
}

/**
 * Both dropdowns.
 *
 * Two, because the two posts are two jobs. The voice list has one entry today
 * and is shown as one entry rather than implying a choice that does not exist —
 * its second engine is tier B, a local model, not another CLI.
 */
export interface Engines {
  voice: PostEngines;
  delegation: PostEngines;
  /** Sent whatever is selected, so the API group does not appear a round trip
   *  late when the engine is switched to it. */
  api: ApiChoices;
}

export interface ProviderInfo {
  id: string;
  display_name: string;
  kind: EngineKind;
  availability: Availability;
  mapping: ProfileSupport[];
  /** What this engine cannot do, in French. Empty when nothing is missing.
   *
   *  Said and not merely logged: an engine that cannot be asked for permission
   *  stops showing cards, and a capability you cannot see missing is as much a
   *  trap as a profile silently absent. */
  shortcomings: string[];
}

/** What the settings screen says about the engine, in French. */
export function availabilityLabel(a: Availability): string {
  switch (a.state) {
    case "ready":
      return `CLI ${a.version} — ${tr({ fr: "prête", en: "ready" })}`;
    case "missing":
      return `${tr({ fr: "CLI introuvable", en: "CLI not found" })} (${a.reason})`;
  }
}

/**
 * What a microphone measurement found.
 *
 * `app/src/voice/calibration.rs`. The verdict is a sentence and not a code:
 * the numbers alone leave the reader to work out that a threshold below the
 * noise means a gate that never closes, which is a deduction nobody should
 * have to make from percentiles.
 */
export interface Noise {
  device: string;
  frames: number;
  median: number;
  p90: number;
  /** The worst of the background. What a threshold has to clear. */
  p99: number;
  default_threshold: number;
  suggested: number;
  verdict: string;
}

/**
 * The voice chain's thresholds, stored **per input device**.
 *
 * `crates/voice/src/calibration.rs`. Per device and never global (decision
 * 38): a threshold measured on a headset is wrong on laptop speakers, and a
 * chain that silently degrades when a headset is plugged in is a fault nobody
 * ever diagnoses.
 */
export interface Calibration {
  speech_rms: number;
  silence_ms: number;
  min_voiced_ms: number;
  turn_threshold: number;
  echo_margin_db: number;
}

/** What ships, and what a device with nothing stored falls back to. */
export const DEFAULT_CALIBRATION: Calibration = {
  speech_rms: 0.01,
  silence_ms: 300,
  min_voiced_ms: 250,
  turn_threshold: 0.85,
  echo_margin_db: 12.0,
};

/**
 * A form a tile asked for — **declared**, never drawn by the tile.
 *
 * The window renders these fields outside the sandboxed frame, and that is the
 * whole point: the tile's script cannot read what the user types, because it
 * is not in its document, and cannot submit it, because it has no hand on the
 * IPC call. Anything a tile drew itself would only ever be "the tile says X".
 *
 * Mirrors `aria_core::tiles::Form`.
 */
export interface TileForm {
  /** The button's label. "Envoyer" when empty. */
  submit: string;
  fields: TileField[];
}

export interface TileField {
  /** The key this answer is reported under. */
  name: string;
  label: string;
  kind: "text" | "number" | "choice" | "toggle";
  /** The choices, for `choice`. Empty otherwise. */
  options: string[];
  /** What it starts with. */
  value: string;
}

/**
 * One line of a tile's « enregistrer sous » menu.
 *
 * Mirrors `aria_core::tiles::save::Saving`. Neither field is translated: a
 * label is a format's name or a file's own name, and neither is a word of
 * ours.
 */
export interface Saving {
  /** What goes back to the core: `html`, `markdown`, `mermaid`, `f:<name>`. */
  id: string;
  label: string;
}

// ------------------------------------------------------------ conversations

/**
 * A saved thread, as the left-hand menu lists it.
 *
 * Mirrors `aria_core::store::history::Conversation`. The turns are **not**
 * here: the menu shows every conversation and reads none of them, and loading
 * thirty threads to draw thirty lines is the mistake that split exists to
 * prevent.
 */
export interface Conversation {
  id: string;
  /** RFC 3339, with its offset. */
  started_at: string;
  last_used_at: string;
  /** The first thing said, trimmed. Empty until somebody speaks. */
  title: string;
  turns: number;
}

/** The menu's whole answer. Mirrors `ipc::Conversations`. */
export interface Conversations {
  /** The thread being written into, when there is one. */
  current: string | null;
  threads: Conversation[];
  /**
   * Whether anything is being saved at all — `false` when `aria.db` would not
   * open. An empty menu meaning "nothing yet" and one meaning "nothing is
   * being saved" look identical otherwise, and the user finds out tomorrow.
   */
  saving: boolean;
}

/**
 * One turn of a thread. Mirrors `aria_core::agent::journal::Entry`, which is
 * an externally-tagged enum: exactly one key, named after the variant.
 */
export type ThreadEntry =
  | { Said: { at: string; text: string } }
  | { Answered: { at: string; text: string } }
  | { Delegated: { at: string; id: string; task: string } }
  | { Returned: { at: string; id: string; spoken: string } };

/**
 * A session kept because it belongs to a project.
 *
 * Mirrors `aria_core::store::history::ProjectSession`. `expired` is set after
 * a resume **failed**, never deduced from a date: `cleanupPeriodDays` lives in
 * the user's own settings and can be one day. The entry stays either way —
 * what is lost is the ability to continue, not the memory of what was done.
 */
export interface ProjectSession {
  id: string;
  native: string | null;
  project: string;
  title: string;
  last_used_at: string;
  expired: boolean;
}

/** One line of the audit. Mirrors `aria_core::store::history::audit::Decided`. */
export interface Decided {
  at: string;
  session: string | null;
  tool: string;
  command: string | null;
  risk: Risk;
  decision: Decision;
  /** `registry` is an automatic approval — decision 6 keeps the trace. */
  channel: Channel;
}

/** What a hook's state is. Mirrors `aria_core::hooks::Status`. */
export type HookStatus = "new" | "active" | "off" | "failing" | "modified" | "broken";

/** How a hook's news reached the user. Mirrors `aria_core::hooks::inbox::How`. */
export type HookHow = "notify" | "lead" | "follow" | "interject";

export type HookLevel = "info" | "normal" | "urgent";

/** One run, as the tab shows it. Mirrors `aria_core::hooks::Record`. */
/** What a run said. */
export type HookResult =
  | { result: "nothing" }
  | { result: "event"; why: string; say: string | null; level: HookLevel }
  | { result: "failed"; message: string };

/** One run, as the tab shows it. Mirrors `aria_core::hooks::Record`. */
export type HookRecord = { at: string; elapsed_ms: number } & HookResult;

/** A webhook made from the tab. Mirrors `aria_core::hooks::Created`. */
export interface WebhookCreated {
  id: string;
  url: string | null;
  key: string;
}

/** A row of the hooks tab. Mirrors `aria_core::hooks::Row`. */
export interface HookRow {
  id: string;
  name: string;
  /** A script ARIA runs, or another program posting to the webhook. */
  kind: "script" | "webhook";
  status: HookStatus;
  /** Where another program posts, for a webhook, when the inlet is open. */
  url: string | null;
  /** Whether a webhook's key exists; null for a script. Never the key. */
  key: boolean | null;
  problem: string | null;
  every_secs: number | null;
  last_run: string | null;
  next_run: string | null;
  recent: HookRecord[];
  waiting: number;
  /** The secrets it declares: names, and whether one is stored. Never a value. */
  secrets: { name: string; stored: boolean }[];
  /** A trial run waiting for the user's verdict. */
  awaiting: ({ number: number } & HookResult) | null;
}


/** One run of a trial, waiting for the user's verdict. */
export type HookTrialStep = { number: number; refused: string | null; elapsed_ms: number } & (
  | { result: "nothing" }
  | { result: "event"; why: string; say: string | null; level: HookLevel; data: unknown }
  | { result: "failed"; message: string }
);

/** What follows the user's verdict on a run. Mirrors `aria_core::hooks::Next`. */
export type HookNext = "run_again" | "validated" | "discarded";

/** A hook's news, said or shown. */
export interface HookNews {
  hook: string;
  name: string;
  why: string;
  say?: string | null;
  how: HookHow;
  count: number;
}

/** A secret a session asks the user for. Never a value. Mirrors `aria_core::hooks::secrets::Ask`. */
export interface SecretAsk {
  id: string;
  hook: string;
  hook_name: string;
  name: string;
  label: string;
}

/** A file joined to a message, as a chip shows it. Mirrors `aria_core::attachments::Shown`. */
export interface Attachment {
  id: string;
  name: string;
  /** Which icon: pasted text, an image, a PDF, or a file sent by its path. */
  kind: "text" | "image" | "document" | "file";
  size: number;
}

/** What the picker left, and why any file was refused. Mirrors `ipc::attachments::Joined`. */
export interface Joined {
  pending: Attachment[];
  refused: string[];
}
