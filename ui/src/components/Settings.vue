<script setup lang="ts">
/**
 * The settings screen — a **tab of the left-hand menu** since 2026-11-16.
 *
 * It was a dialog over a scrim, opened by a button at the foot of the left
 * column. The visual rework folded it into the menu with the sessions: one
 * panel, one way in. So there is no « fermer » any more — leaving the tab is
 * leaving the screen, and saving already happens on leaving each field.
 *
 * Epic 04 asks for four things here, and three of them carry a warning the user
 * has to see rather than discover:
 *
 *  - **the default profile** — no longer here since 2026-11-19: the main view
 *    already chooses it, and two places to set one thing is one too many.
 *    What the delegation engine cannot honour is still said, on its row.
 *  - **stay in background.** Unticked, closing the window *stops ARIA*. Epic 04
 *    asks for that to be said explicitly, and it is the one setting that turns
 *    a background service into an ordinary application.
 *  - **unload the audio models on sleep.** A memory-against-latency trade with
 *    a measured number on each side: about 3.8 s to reload, against the 300 MB
 *    resting target of the original specification.
 *  - **the global shortcut.** Captured by pressing it, not typed.
 *
 * **Everything saves on leaving the field.** There is no button, and the one
 * argument there was for one has an answer: the global shortcut is the single
 * setting where saving *acts* — registering a new one releases the current —
 * so a live-apply text field would leave someone who changed their mind
 * holding a shortcut they never confirmed. That field is not typed into. It is
 * **captured**: you press the combination, and pressing it is the
 * confirmation. Nobody presses Ctrl+Alt+K by accident.
 *
 * The write is in flight at most once. A toggle clicked twice quickly would
 * otherwise send two writes that can land in either order, and the file would
 * keep whichever the disk finished last rather than the last thing clicked.
 *
 * What a save does **not** do is restart anything. The engine, the model, the
 * persona and the voice are read once at start-up; the panel says so rather
 * than letting someone change the model and wonder why ARIA still sounds the
 * same.
 */
import { computed, ref, watch } from "vue";

import {
  apiKeyForget,
  apiKeySave,
  apiKeyStored,
  autostart as readAutostart,
  getConfig,
  gpuCard,
  setAutostart,
  kyutaiStatus,
  kyutaiVoices,
  engines,
  measureNoise,
  providerInfo,
  saveConfig,
  shippedPrompt,
  phononModels,
  phononVoices,
  prepareKyutai,
  preparePhonon,
  tryVoice,
} from "../lib/bridge";
import {
  ANSWERS_HINT,
  ANSWERS_LABEL,
  type Answers,
  availabilityLabel,
  GPU_STACK_LABEL,
  type GpuCard,
  DEFAULT_CALIBRATION,
  ENGINE_EXPLAINED,
  ENGINE_KIND,
  ENGINE_LABEL,
  PROFILE_LABEL,
  TIER_LABEL,
  type ApiPreset,
  type Config,
  type EngineChoice,
  type EngineKind,
  type Engines,
  type ModelChoice,
  type KyutaiStatus,
  type KyutaiVoice,
  type Noise,
  type PhononModel,
  type PhononVoice,
  type ProviderInfo,
  type VoiceEngine,
  type Wire,
  type AsrVariant,
  type Sensitivity,
} from "../lib/contract";
import { lang, LANGUAGES, tr } from "../lib/i18n";
import { store } from "../lib/store";
import { checkUpdate, update } from "../lib/update";
import { getVersion } from "@tauri-apps/api/app";

const version = ref("");
getVersion().then((v) => (version.value = v)).catch(() => {});
const updateNote = ref("");
async function recheck() {
  const found = await checkUpdate();
  // Asked for by hand, so a « plus tard » given earlier no longer holds.
  update.declined = null;
  updateNote.value = found
    ? `${found.version} ${tr({ fr: "est disponible.", en: "is available." })}`
    : tr({ fr: "Aucune version plus récente.", en: "No newer version." });
}

/**
 * One group only, for the first-run screen (T12), which walks through them a
 * step at a time. The same component rather than a copy: AGENTS.md's first
 * invariant, one implementation per component. `only` also drops the rows a
 * newcomer has no use for — the command, the model, the persona.
 *
 * « Answers by default » is deliberately **not** one of those: it was asked
 * for in the first-run screen as much as in the settings, so it carries no
 * `v-if="full"` and appears in both from this one place.
 */
type Group = "language" | "agent" | "voice" | "listen" | "startup";
const props = defineProps<{ only?: Group }>();
const full = computed(() => !props.only);
const show = (group: Group) => !props.only || props.only === group;

const draft = ref<Config | null>(null);
const error = ref<string | null>(null);
const saved = ref(false);
/** True while the next key press is being read as the new shortcut. */
const capturing = ref(false);

// A failed read leaves `draft` null and says so. The alternative — falling back
// to the defaults — would show someone their settings reset to factory values
// and let them save that over the file they could not read.
getConfig()
  .then((config) => {
    draft.value = config;
    void checkKyutai();
  })
  .catch((e) => (error.value = `${tr({ fr: "Réglages illisibles :", en: "Settings unreadable:" })} ${e}`));

/**
 * Start at login, read from Windows and not from `aria.toml`: the entry can be
 * removed from the Task Manager. `null` greys the switch out — a debug build,
 * which must not register itself. Shown anyway, so it is not looked for.
 */
const autostart = ref<boolean | null>(null);
const autostartRead = ref(false);
readAutostart()
  .then((on) => (autostart.value = on))
  .catch((e) => (error.value = String(e)))
  .finally(() => (autostartRead.value = true));
async function toggleAutostart() {
  if (autostart.value === null) return;
  error.value = null;
  try {
    autostart.value = await setAutostart(!autostart.value);
  } catch (e) {
    error.value = String(e);
  }
}

/**
 * The card found, so the switch can say what it switches on (2026-11-22).
 * With no card from a known maker, DirectML runs anyway and the switch is
 * disabled: there is nothing to choose.
 */
const card = ref<GpuCard | null>(null);
gpuCard()
  .then((found) => (card.value = found))
  .catch(() => (card.value = null));
const VENDOR_LABEL = { nvidia: "NVIDIA", amd: "AMD", intel: "Intel" } as const;
const cardLine = computed(() => {
  const c = card.value;
  if (!c) return "";
  if (!c.vendor) return tr({ fr: "Aucune carte reconnue : DirectML est utilisé.", en: "No known card: DirectML is used." });
  const found = c.name || VENDOR_LABEL[c.vendor];
  // AMD: ROCm has no Windows build (decision 131). Intel: OpenVINO refuses
  // Parakeet (2026-11-27, `aria_voice::gpu::Stack::available`).
  if (c.native && c.native !== c.runs) {
    const why =
      c.native === "oneapi"
        ? tr({ fr: "ne lit pas encore le modèle d'écoute", en: "cannot read the listening model yet" })
        : tr({ fr: "n'existe pas sous Windows", en: "does not exist on Windows" });
    return `${found} — ${GPU_STACK_LABEL[c.native]} ${why} : DirectML.`;
  }
  if (c.loaded === c.runs) return `${found} — ${GPU_STACK_LABEL[c.runs]}.`;
  // The maker's runtime is downloaded on demand and loaded at the next start.
  if (c.installed) {
    return `${found} — ${GPU_STACK_LABEL[c.runs]} ${tr({
      fr: "installé : actif au prochain démarrage d'ARIA.",
      en: "installed: active at ARIA's next start.",
    })}`;
  }
  return `${found} — ${GPU_STACK_LABEL[c.runs]} ${tr({
    fr: "n'est pas encore installé : DirectML en attendant.",
    en: "is not installed yet: DirectML meanwhile.",
  })}`;
});
/** What the maker's runtime weighs, to say before it is fetched. */
const DOWNLOAD_SIZE = computed<Partial<Record<string, string>>>(() =>
  lang.value === "en" ? { cuda: "1.4 GB", oneapi: "43 MB" } : { cuda: "1,4 Go", oneapi: "43 Mo" },
);
const gpuSwitchable = computed(() => !!card.value?.vendor);

/**
 * What each profile means on the active provider.
 *
 * **Asked of the provider, never written here.** Decision 5, and it is the whole
 * reason the abstraction is worth having with one implementation: wiring a
 * second engine is a mapping it declares, not a table in this file.
 */
const provider = ref<ProviderInfo | null>(null);
providerInfo().then((info) => (provider.value = info));

/**
 * What each post may run on.
 *
 * **Two lists, because the two posts are two jobs.** The agent that speaks is a
 * dispatcher whose every word is spoken, under a byte budget, never billed per
 * token; a delegated session is the one doing the work, and may be given reach
 * the voice post never has. An engine good at one can be wrong for the other,
 * so this screen asks twice.
 *
 * Asked of the core, never written here — the same rule as the profile table
 * above, one level up. A release build offers one engine per post and that is
 * shown as one entry rather than as a choice that does not exist.
 */
const engineList = ref<Engines | null>(null);
engines().then((list) => (engineList.value = list));

/**
 * The models offered for the conversation, plus whatever is configured.
 *
 * **Plus whatever is configured**, and that is the half worth the code: the
 * model identifier lives in `aria.toml`, a file a person edits, and
 * the original specification is explicit that identifiers belong in configuration. A dropdown
 * that silently replaced a hand-set value with one of three would be this
 * screen overruling the file.
 */
const voiceModels = computed<ModelChoice[]>(() => {
  const offered = engineList.value?.voice.models ?? [];
  const set = draft.value?.agent.model?.trim();
  if (!set || offered.some((m) => m.id === set)) return offered;
  return [
    ...offered,
    {
      id: set,
      display_name: set,
      tier: "standard",
      note: tr({ fr: "Réglé à la main dans aria.toml.", en: "Set by hand in aria.toml." }),
    },
  ];
});


/**
 * The completion-API group — `aria_core::agent::api`.
 *
 * Shown only when the voice post is on that engine, because it is the only
 * engine any of it means anything to. The providers and the wires come from
 * the core like every other list on this screen: a table here is the table
 * that ends up disagreeing with the one that decides.
 */
/// The same thing `agentKind` says, read from the id so this group does not
/// have to be declared after it: no other engine is of that kind.
const onApi = computed(() => draft.value?.agent.engine === "api");
const apiPresets = computed<ApiPreset[]>(() => engineList.value?.api.presets ?? []);
/** The preset in force. An empty or unknown id is the first one, as in the core. */
const apiPreset = computed<ApiPreset | null>(
  () =>
    apiPresets.value.find((p) => p.id === draft.value?.agent.api.provider) ??
    apiPresets.value[0] ??
    null,
);
/** The one preset whose address and wire the user types. */
const apiTyped = computed(
  () => !!apiPreset.value && apiPreset.value.id === engineList.value?.api.custom,
);

/**
 * Another provider.
 *
 * The address is emptied with it, so the new preset's own is used: a base URL
 * left over from the previous provider is the one mistake this field can make
 * that nothing else would catch. The model goes the same way, for the reason
 * `pickEngine` empties it.
 */
function pickApiProvider(id: string) {
  if (!draft.value) return;
  draft.value.agent.api.provider = id;
  draft.value.agent.api.base_url = "";
  draft.value.agent.model = "";
  void save();
}

/**
 * The key: whether one is saved, and the field to type a new one in.
 *
 * **The window never holds the key.** It learns that there is one, sends what
 * was typed straight to the system keyring, and forgets it — so there is
 * nothing here for a tile's script or a crash report to pick up. See
 * `aria_core::agent::api::SECRET_SCOPE`.
 */
const keyStored = ref(false);
const keyTyped = ref("");
const keyError = ref<string | null>(null);
apiKeyStored()
  .then((has) => (keyStored.value = has))
  .catch(() => (keyStored.value = false));

async function saveKey() {
  const typed = keyTyped.value.trim();
  if (!typed) return;
  keyError.value = null;
  try {
    await apiKeySave(typed);
    keyStored.value = true;
    // Dropped the moment it is saved, and before anything can read it back.
    keyTyped.value = "";
  } catch (e) {
    keyError.value = String(e);
  }
}

async function forgetKey() {
  keyError.value = null;
  await apiKeyForget();
  keyStored.value = false;
  keyTyped.value = "";
}

/**
 * Point a post at another engine.
 *
 * Saved like every other setting — on leaving the field — and read at start-up
 * like the model and the voice, which the footer already says. Switching the
 * delegation engine also re-asks the core what it can do: the profile table and
 * the shortcomings below belong to whichever engine is attached, and showing
 * the previous one's would be worse than showing none.
 */
function pickEngine(post: "voice" | "delegation", event: Event | string) {
  if (!draft.value) return;
  const id =
    typeof event === "string" ? event : (event.target as HTMLSelectElement).value;
  // Emptied: each CLI then finds its own program, and `claude` never stays
  // under Antigravity.
  const target = post === "voice" ? draft.value.agent : draft.value.delegation;
  target.engine = id;
  target.command = "";
  // The previous engine's model means nothing to the next one: back to "the
  // fastest", which the core resolves once the new engine's models are known.
  if (post === "voice") draft.value.agent.model = "";
  void save().then(() => {
    void providerInfo().then((info) => (provider.value = info));
    void engines().then((list) => (engineList.value = list));
  });
}

/**
 * The main agent's three modes.
 *
 * It was two until 2026-12-13, with a note saying an API engine would « count
 * with the CLI — both are fed a transcript ». That is true of the ear and
 * false of everything the user chooses: a CLI is a program to install and a
 * subscription, an API is an address, a key and a bill per sentence. Hiding
 * the second inside the first dropdown made the one mode nobody should land on
 * unawares the hardest to find on purpose.
 *
 * `EngineKind` already told them apart, so the mode is just that distinction
 * reaching the screen.
 */
type AgentKind = "local" | "cli" | "api";
const AGENT_KINDS = computed<{ kind: AgentKind; label: string }[]>(() => [
  { kind: "cli", label: "Parakeet + CLI" },
  { kind: "local", label: tr({ fr: "modèle vocal local", en: "local voice model" }) },
  { kind: "api", label: tr({ fr: "API en ligne", en: "online API" }) },
]);
const kindOf = (k: EngineKind): AgentKind =>
  k === "local" ? "local" : k === "api" ? "api" : "cli";

const SENSITIVITIES = computed<{ value: Sensitivity; label: string }[]>(() => [
  { value: "low", label: tr({ fr: "faible", en: "low" }) },
  { value: "normal", label: tr({ fr: "normale", en: "normal" }) },
  { value: "high", label: tr({ fr: "forte", en: "high" }) },
]);
/// Spoken or shown, by default. `aria_core::agent::Answers`.
const ANSWER_CHOICES = computed<{ value: Answers; label: string }[]>(() =>
  (["as_needed", "spoken", "shown"] as Answers[]).map((value) => ({
    value,
    label: ANSWERS_LABEL[value],
  })),
);
const ASR_VARIANTS = computed<{ value: AsrVariant; label: string }[]>(() => [
  { value: "full", label: tr({ fr: "complet", en: "full" }) },
  { value: "light", label: tr({ fr: "léger", en: "light" }) },
  { value: "nemotron", label: tr({ fr: "au fil de l'eau", en: "as you speak" }) },
]);
function agentChoices(kind: AgentKind): EngineChoice[] {
  return (engineList.value?.voice.choices ?? []).filter((c) => kindOf(c.kind) === kind);
}
const agentKind = computed<AgentKind>(() => {
  const id = draft.value?.agent.engine;
  const c = engineList.value?.voice.choices.find((c) => c.id === id);
  if (c) return kindOf(c.kind);
  // Before the lists have come back, from the id alone.
  if (id === "api") return "api";
  return id?.startsWith("local-") ? "local" : "cli";
});
/** A CLI this computer cannot launch: greyed out, never picked for the user. */
function isMissing(post: "voice" | "delegation", id: string): boolean {
  return engineList.value?.[post].missing?.includes(id) ?? false;
}
const NOT_INSTALLED = computed(() => tr({ fr: "non installé", en: "not installed" }));
/**
 * Switching mode picks that mode's first **installed** engine; staying put does
 * nothing. The first entry, Claude Code, was picked on a machine without it
 * (2026-12-04), which then answered "cannot start claude".
 */
function pickAgentKind(kind: AgentKind) {
  if (kind === agentKind.value) return;
  const choices = agentChoices(kind);
  // The API is its own mode since 2026-12-13, so it is no longer among the
  // CLIs here: nothing can land on the one post billed per token except a
  // click on the mode that says so.
  const first = choices.find((c) => !isMissing("voice", c.id)) ?? choices[0];
  if (first) pickEngine("voice", first.id);
}

/**
 * The engines offered. Phonon only since 2026-11-19: the Windows voice is
 * removed, and Kyutai is **suspended** — add `"kyutai"` back here, and drop
 * `Engine::in_force` in `app/src/config.rs`, to bring it back. Its rows below
 * are kept for that day.
 */
const ENGINES: VoiceEngine[] = ["phonon"];

/**
 * The Phonon models, with their licences.
 *
 * Fetched once: the list is fixed in the core, only `cached` changes — and
 * that is refreshed by `checkPhonon` after a download.
 */
const phononCatalogue = ref<PhononModel[]>([]);
async function checkPhonon() {
  try {
    phononCatalogue.value = await phononModels();
  } catch {
    phononCatalogue.value = [];
  }
}
void checkPhonon();

/**
 * The model in force, defaults resolved — the same rule as
 * `phonon::default_for` in the core: empty means the French model in French
 * (decision 121), the open English one otherwise. `MODELS` lists the French
 * model before the multilingual one, so the first `fr` entry is it.
 */
const phononModel = computed(() => {
  const chosen = draft.value?.voice.phonon.model;
  const list = phononCatalogue.value;
  const french = draft.value?.voice.language.toLowerCase().startsWith("fr");
  return (
    list.find((m) => m.repo === chosen) ??
    (french ? list.find((m) => m.language === "fr") : undefined) ??
    list[0]
  );
});

/**
 * The models offered: those of the voice's language only (asked for on
 * 2026-11-22 — an English model speaking French is an accent, not a choice).
 * The one in force stays listed even when it does not match, so a hand-edited
 * `aria.toml` is shown rather than silently overruled.
 */
const phononOffered = computed(() => {
  const language = draft.value?.voice.language.toLowerCase().split(/[-_]/)[0] ?? "";
  return phononCatalogue.value.filter(
    (m) => m.language === language || m.repo === phononModel.value?.repo,
  );
});

/**
 * Every Phonon voice, all languages.
 *
 * It can fail — without the shipped set and without a network there is nothing
 * to read — and then a row says so, rather than a spinner that never ends.
 */
const phononVoiceList = ref<PhononVoice[]>([]);
const phononVoicesFailed = ref(false);
async function loadPhononVoices() {
  try {
    phononVoiceList.value = await phononVoices();
    phononVoicesFailed.value = false;
  } catch {
    phononVoiceList.value = [];
    phononVoicesFailed.value = true;
  }
}

/** ARIA's language, as its tag. */
const language = computed(
  () => draft.value?.voice.language.toLowerCase().split(/[-_]/)[0] ?? "fr",
);

/**
 * Switch ARIA's language. The voices chosen were the former language's: each
 * engine goes back to the new language's own default, which the core does too
 * when the screen does not.
 */
function chooseLanguage(tag: string) {
  if (!draft.value || language.value === tag) return;
  const voice = draft.value.voice;
  voice.language = tag;
  voice.phonon.model = "";
  voice.phonon.voice = "";
  voice.kyutai.voice = "";
  void save();
  void checkPhonon();
}

/** The catalogue's language tags, as the screen says them. */
function languageName(tag: string): string {
  const names: Record<string, [string, string]> = {
    de: ["allemand", "German"],
    en: ["anglais", "English"],
    es: ["espagnol", "Spanish"],
    fr: ["français", "French"],
    pt: ["portugais", "Portuguese"],
  };
  const pair = names[tag];
  return pair ? tr({ fr: pair[0], en: pair[1] }) : tag;
}

/**
 * The voices the model in force offers: the fifteen French ones with the
 * French model, all the others with the multilingual one (asked for on
 * 2026-11-24). The voice in force stays listed even when it is not one of
 * them, for the same reason as the models above. Grouped by language; the
 * catalogue is already in alphabetical order.
 */
const phononVoicesOffered = computed(() => {
  const languages = phononModel.value?.voices ?? [];
  const current = draft.value?.voice.phonon.voice;
  return phononVoiceList.value
    .filter((v) => languages.includes(v.language) || v.id === current)
    .sort((a, b) => a.language.localeCompare(b.language));
});

/**
 * Change model. A voice the new model does not offer is let go: the list
 * would otherwise keep one that belongs to the other model.
 */
function chooseModel(repo: string) {
  if (!draft.value) return;
  const phonon = draft.value.voice.phonon;
  phonon.model = repo;
  const offered = phononCatalogue.value.find((m) => m.repo === repo)?.voices;
  const voice = phononVoiceList.value.find((v) => v.id === phonon.voice);
  if (offered && voice && !offered.includes(voice.language)) phonon.voice = "";
  void save();
  void checkPhonon();
}

/**
 * The voices Kyutai can speak with.
 *
 * A catalogue published with the model, so it is the same list everywhere.
 * Not filtered by
 * language either: the embeddings exist for every released language, and a
 * French model speaking with `giovanni` is a legitimate thing to want to hear.
 */
const catalogue = ref<KyutaiVoice[]>([]);
kyutaiVoices().then((list) => (catalogue.value = list));

/**
 * Where the weights go, whether they are on disk, and whether they are in
 * memory.
 *
 * Takes nothing: the two draft fields it used to be asked about — the binary
 * path and the port — stopped existing with decision 56. Re-asked after a
 * download, which is the only thing that changes the answer.
 */
const kyutai = ref<KyutaiStatus | null>(null);
async function checkKyutai() {
  if (!draft.value) return;
  try {
    kyutai.value = await kyutaiStatus();
  } catch {
    // Not surfaced: the row below simply says nothing is known, which is
    // honest, where an error banner over a status probe would be noise.
    kyutai.value = null;
  }
}

/**
 * Whether the chosen Kyutai voice allows commercial use.
 *
 * Two of the twenty-seven voices come from Expresso and EARS, which are
 * CC-BY-NC, and nothing in their names says so — hence the flag, and hence
 * this line on screen beside the choice.
 */
const chosenIsCommercial = computed(() => {
  const chosen = draft.value?.voice.kyutai.voice;
  if (!chosen) return true; // the language default, which is CC0 by design
  return catalogue.value.find((v) => v.id === chosen)?.commercial ?? true;
});

/**
 * One voice on offer, whichever engine provides it.
 *
 * **One shape for both engines, and that is the point.** The two catalogues
 * have nothing in common underneath — Phonon's is a manifest with names,
 * Kyutai ships a fixed list with licences attached — and the row that used to
 * show each of them was written separately, so choosing a voice looked like a
 * different gesture depending on which engine was selected. It is the same
 * gesture. `orb.js` earned this rule the hard way (AGENTS.md: one
 * implementation per component, because the orb was written three times); a
 * voice picker is small enough to make the same mistake in.
 */
interface Persona {
  /** What the engine is given. Empty means "the best one for the language". */
  id: string;
  /** What to show. */
  name: string;
  /** A qualifier under the name: the language tag, or a licence that bites. */
  note?: string;
  /** A short, stable identifier, so two voices can be told apart in a
   *  conversation about them — names may repeat, the id does not. */
  tag?: string;
  /** False greys it out as a choice while leaving it audible. */
  shippable: boolean;
}

/** The empty choice, which both engines have and neither names the same way. */
/** The catalogue is in English; the screen is not. */
function genderName(gender: string): string {
  if (gender === "female") return tr({ fr: "femme", en: "female" });
  if (gender === "male") return tr({ fr: "homme", en: "male" });
  return gender;
}

const best = (): Persona => ({
  id: "",
  name: tr({ fr: "la meilleure pour la langue", en: "the best for the language" }),
  shippable: true,
});

/**
 * The voices on offer for the engine currently selected.
 *
 * The default comes **first** rather than in alphabetical place: it is the one
 * answer that is right without knowing anything, and a list that opens on
 * `alba` invites a choice nobody needed to make.
 */
const personas = computed<Persona[]>(() => {
  if (!draft.value) return [];
  switch (draft.value.voice.engine) {
    case "kyutai":
      return [
        best(),
        ...catalogue.value.map((v) => ({
          id: v.id,
          name: v.id,
          note: v.commercial ? undefined : tr({ fr: "licence non commerciale", en: "non-commercial licence" }),
          shippable: v.commercial,
        })),
      ];
    case "phonon":
      // The catalogue that carries what a person would actually choose by:
      // a name, a gender and a sentence about the voice. All `apache-2.0`,
      // so nothing here is flagged — the licence that bites for this engine
      // is the model's, one row below.
      return [
        best(),
        ...phononVoicesOffered.value.map((v, i) => ({
          id: v.id,
          name: v.name || `${tr({ fr: "Voix", en: "Voice" })} ${i + 1}`,
          tag: v.id.slice(0, 6),
          note:
            [
              v.language === language.value ? "" : languageName(v.language),
              genderName(v.gender),
              v.description,
            ]
              .filter(Boolean)
              .join(" · ") || undefined,
          shippable: true,
        })),
      ];
  }
  return [];
});

/** Which one is in force, read from whichever field the engine owns. */
const chosen = computed(() => {
  if (!draft.value) return "";
  switch (draft.value.voice.engine) {
    case "kyutai":
      return draft.value.voice.kyutai.voice;
    case "phonon":
      return draft.value.voice.phonon.voice;
  }
  return "";
});

/** Pick one. Writes to the field the engine owns, never to the other. */
function choose(id: string) {
  if (!draft.value) return;
  switch (draft.value.voice.engine) {
    case "kyutai":
      draft.value.voice.kyutai.voice = id;
      break;
    case "phonon":
      draft.value.voice.phonon.voice = id;
      break;
  }
  void save();
}

/** Open by default when nothing has been chosen, shut once something has. */
const personasOpen = ref(!full.value);

/**
 * Which voice is being auditioned, or `null`.
 *
 * The identifier rather than a flag, so the row that is speaking is the row
 * that lights up. It also holds `""` — the default voice is a legitimate
 * choice to audition, so "nothing selected" cannot be the sentinel.
 */
const trying = ref<string | null>(null);

/**
 * Hear one voice.
 *
 * Takes the identifier rather than reading the selection, so a voice can be
 * **tried before being chosen**. That was the actual complaint about the old
 * row: auditioning meant selecting, which saved, which changed what ARIA
 * sounds like — so comparing three voices left the third one in force whether
 * or not it was the one wanted.
 */
async function hear(id?: string) {
  if (!draft.value || trying.value !== null) return;
  const voice = draft.value.voice;
  const want = id ?? chosen.value;
  trying.value = want;
  try {
    await tryVoice(
      voice.engine,
      want,
      voice.language,
      voice.phonon.model,
      voice.kyutai.quantize,
    );
  } catch (e) {
    error.value = `${tr({ fr: "La voix n'a rien dit :", en: "The voice said nothing:" })} ${e}`;
  } finally {
    trying.value = null;
  }
}

/** What `prepare_*` answered, for the line under the button. */
const prepared = ref<string | null>(null);
const preparing = ref(false);

/**
 * Download the model now instead of at the next launch.
 *
 * One button for the two engines that read something, because from where the
 * user sits it is one action — « mets le modèle sur la machine ». All that
 * differs underneath is which command.
 */
async function prepare() {
  if (!draft.value || preparing.value) return;
  preparing.value = true;
  prepared.value = null;
  const { engine, kyutai, phonon, language } = draft.value.voice;
  try {
    prepared.value =
      engine === "phonon"
        ? await preparePhonon(phonon.model, phonon.voice, language)
        : await prepareKyutai(language, kyutai.voice, kyutai.quantize);
    await checkKyutai();
    await checkPhonon();
  } catch (e) {
    error.value = `${tr({ fr: "Le modèle n'a pas pu être préparé :", en: "The model could not be prepared:" })} ${e}`;
  } finally {
    preparing.value = false;
  }
}

/**
 * Phonon's voices are read when they are needed rather than at start-up: an
 * engine nobody selected costs nothing.
 */
watch(
  () => [draft.value?.voice.engine, draft.value?.voice.language] as const,
  ([engine]) => {
    if (engine === "phonon" && phononVoiceList.value.length === 0) {
      void loadPhononVoices();
    }
  },
  { immediate: true },
);

/**
 * What ARIA is told it is, before the user's lines.
 *
 * Shown, not summarised. A field that says "your text is appended" without
 * showing to *what* is a field people fill in blind — and these are the lines
 * that make delegation and verbatim repetition work, so someone writing a
 * persona has to be able to see they are not overruling them.
 */
const shipped = ref("");
const promptOpen = ref(false);
shippedPrompt().then((text) => (shipped.value = text));

/**
 * Measuring the microphone — the first tier of decision 38.
 *
 * `speech_rms` is the one calibration number that depends on the room and the
 * gain rather than on the voice, and getting it wrong is **silent from both
 * ends**: too high and nothing is ever heard, too low and the gate never finds
 * a pause, so nothing is ever transcribed.
 *
 * Measured, then **offered** — never applied behind the user's back. A
 * threshold that changed without being seen is one nobody can undo.
 */
const measuring = ref(false);
const noise = ref<Noise | null>(null);

async function measure() {
  if (measuring.value) return;
  measuring.value = true;
  noise.value = null;
  error.value = null;
  try {
    noise.value = await measureNoise(6);
  } catch (e) {
    error.value = String(e);
  } finally {
    measuring.value = false;
  }
}

/** Store the suggestion under the device it was measured on. */
function applyNoise() {
  if (!draft.value || !noise.value) return;
  const device = noise.value.device;
  const existing = draft.value.calibration[device];
  draft.value.calibration = {
    ...draft.value.calibration,
    // Only `speech_rms` is touched. The other four come from the twenty
    // dictated utterances, which this measurement says nothing about — and
    // overwriting them with defaults would quietly undo that work.
    [device]: { ...(existing ?? DEFAULT_CALIBRATION), speech_rms: noise.value.suggested },
  };
  noise.value = null;
  void save();
}

/** Profiles the active engine cannot honour, listed by name. The profile
 *  itself is chosen from the main view, not here. */
const unsupported = computed(() =>
  (provider.value?.mapping ?? [])
    .filter((row) => row.native === null)
    .map((row) => PROFILE_LABEL[row.profile]),
);

/**
 * Read a shortcut from an actual key press.
 *
 * Typing one into a text field means accepting strings nothing can parse. This
 * builds the accelerator from the event, in the order Tauri expects.
 */
function captureKey(event: KeyboardEvent) {
  if (!capturing.value || !draft.value) return;
  event.preventDefault();

  const key = event.key;
  // A modifier on its own is not a shortcut: keep listening.
  if (["Control", "Alt", "Shift", "Meta"].includes(key)) return;

  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  // Deliberately no Meta: decision 9 keeps the default off the Windows key,
  // because Windows 11 reassigns Win+C to Copilot. Someone who insists can
  // still edit aria.toml.
  if (parts.length === 0) {
    error.value = tr({
      fr: "Un raccourci global a besoin d'au moins un modificateur.",
      en: "A global shortcut needs at least one modifier.",
    });
    return;
  }
  parts.push(key.length === 1 ? key.toUpperCase() : key);
  draft.value.global_shortcut = parts.join("+");
  capturing.value = false;
  error.value = null;
  // The combination having been *pressed* is the confirmation. This is the one
  // field where saving means acting — registering a shortcut releases the
  // current one — which is why the panel used to wait for a button. Capture
  // replaces it: nobody presses Ctrl+Alt+K by accident, and a refusal
  // ("already taken") comes straight back into `error` with the old shortcut
  // still registered, because `set_config` registers before it writes.
  void save();
}

watch(capturing, (on) => {
  if (on) window.addEventListener("keydown", captureKey);
  else window.removeEventListener("keydown", captureKey);
});

/**
 * Write the settings. Called when a field is left, never from a button.
 *
 * In flight at most once: a toggle clicked twice quickly would otherwise send
 * two writes that can land in either order, and the file would end up holding
 * whichever one the disk finished last rather than the last thing clicked.
 * The second click sets `again`, and the write repeats with the current draft
 * once the first has landed.
 */
let writing = false;
let again = false;

async function save() {
  if (!draft.value) return;
  if (writing) {
    again = true;
    return;
  }
  writing = true;
  error.value = null;
  try {
    await saveConfig(draft.value);
    saved.value = true;
    window.setTimeout(() => (saved.value = false), 1600);
  } catch (e) {
    // "Already taken", most often. The settings are not applied and the file is
    // not written — see `set_config`, which registers the shortcut first for
    // exactly this reason.
    error.value = String(e);
  } finally {
    writing = false;
    if (again) {
      again = false;
      void save();
    }
  }
}
</script>

<template>
  <div>
    <div class="settings" aria-labelledby="setTitle">
      <h2 v-if="full" id="setTitle">
        {{ tr({ fr: "réglages", en: "settings" }) }}
        <span class="sp" />
        <!-- In the pinned header, because it is the one place a confirmation
             is visible from wherever you are in the list — and a save that
             happens on leaving a field needs to be seen, or nobody believes
             it happened. -->
        <Transition name="fade">
          <span v-if="saved" class="ok">{{ tr({ fr: "enregistré", en: "saved" }) }}</span>
        </Transition>
      </h2>

      <template v-if="draft">
        <!-- ARIA's one language (2026-12-02): the screen, the ear, the voice
             and the agents. Its name stays in both languages, so whoever opens
             the screen in the language they do not read can still find it. -->
        <div v-if="show('language')" class="srow">
          <div class="lbl">
            <div class="n">Langue · Language</div>
            <div class="d">
              {{ tr({ fr: "Ce qu'ARIA entend, dit et écrit. Change la voix et relance l'agent.", en: "What ARIA hears, says and writes. Changes the voice and restarts the agent." }) }}
            </div>
          </div>
          <div class="seg" role="radiogroup" aria-label="Langue · Language">
            <button
              v-for="l in LANGUAGES"
              :key="l.tag"
              role="radio"
              :aria-checked="language === l.tag"
              :data-on="language === l.tag ? '1' : '0'"
              @click="chooseLanguage(l.tag)"
            >
              {{ l.name }}
            </button>
          </div>
        </div>

        <!-- Two selectors, because the two posts are two jobs. The one that
             speaks is a dispatcher under a byte budget whose every word is
             spoken; the one that is delegated to does the work. Asked of the
             core, never listed here. -->
        <template v-if="show('agent')">
        <h3 v-if="full" class="grp">{{ tr({ fr: "Agent principal", en: "Main agent" }) }}</h3>

        <!-- The mode first, then the engine within it: which of the two
             decides what the rest of the group even offers. -->
        <div class="srow">
          <div class="lbl">
            <div class="n">Mode</div>
            <div class="d">
              <b>Parakeet + CLI</b>
              {{ tr({ fr: "(recommandé) : ta voix est transcrite en texte, puis confiée à un assistant déjà installé sur cet ordinateur, avec ton abonnement.", en: "(recommended): your voice is transcribed to text, then handed to an assistant already installed on this computer, on your subscription." }) }}
              <b>{{ tr({ fr: "Modèle vocal local", en: "Local voice model" }) }}</b>
              {{ tr({ fr: ": l'IA tourne sur cet ordinateur et entend directement ta voix — plus rapide, mais moins capable.", en: ": the AI runs on this computer and hears your voice directly — faster, but less capable." }) }}
              <b>{{ tr({ fr: "API en ligne", en: "Online API" }) }}</b>
              {{ tr({ fr: ": rien à installer, une adresse et une clé suffisent — mais c'est le seul mode facturé au jeton, à chaque phrase.", en: ": nothing to install, an address and a key are enough — but it is the only mode billed per token, on every sentence." }) }}
            </div>
          </div>
          <div class="seg" role="radiogroup" :aria-label="tr({ fr: 'Mode de l\'agent principal', en: 'Main agent\'s mode' })">
            <button
              v-for="k in AGENT_KINDS"
              :key="k.kind"
              role="radio"
              :aria-checked="agentKind === k.kind"
              :data-on="agentKind === k.kind ? '1' : '0'"
              :disabled="!agentChoices(k.kind).length"
              @click="pickAgentKind(k.kind)"
            >
              {{ k.label }}
            </button>
          </div>
        </div>

        <!-- Right under the mode (2026-11-22): it moves both the transcription
             and the local model, so it belongs to the agent before anything
             that depends on it. The card found is named, with what runs on it. -->
        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Calcul sur la carte graphique", en: "Compute on the graphics card" }) }}</div>
            <div class="d">
              {{ tr({ fr: "ARIA est plus rapide sur la carte graphique, pour écouter comme pour parler. Décoche pour la laisser libre, pendant un jeu par exemple : ARIA sera plus lente.", en: "ARIA is faster on the graphics card, to listen as well as to speak. Untick to leave it free, during a game for example: ARIA will be slower." }) }}
              <template v-if="cardLine"><br /><b>{{ cardLine }}</b></template>
              <template
                v-if="card && !card.installed && DOWNLOAD_SIZE[card.runs] && card.loaded !== card.runs"
              >
                <br />{{ tr({ fr: "Activé, ARIA télécharge une fois", en: "On, ARIA downloads once" }) }}
                {{ GPU_STACK_LABEL[card.runs] }} ({{ DOWNLOAD_SIZE[card.runs] }}),
                {{ tr({ fr: "utilisé au démarrage suivant.", en: "used at the next start." }) }}
              </template>
            </div>
          </div>
          <button
            class="sw"
            role="switch"
            :data-on="(gpuSwitchable ? draft.gpu : true) ? '1' : '0'"
            :aria-checked="gpuSwitchable ? draft.gpu : true"
            :disabled="!gpuSwitchable"
            :aria-label="tr({ fr: 'Calcul sur la carte graphique', en: 'Compute on the graphics card' })"
            @click="draft.gpu = !draft.gpu; save()"
          />
        </div>

        <!-- Not in the API mode: there is one engine there, and the choice
             that matters is the provider, two rows down. A dropdown with a
             single entry implies one that does not exist. -->
        <div v-if="agentKind !== 'api'" class="srow">
          <div class="lbl">
            <div class="n">
              {{ agentKind === "local" ? tr({ fr: "Modèle vocal", en: "Voice model" }) : "CLI" }}
            </div>
          </div>
          <select
            class="txt wide"
            :value="draft.agent.engine"
            :aria-label="agentKind === 'local' ? tr({ fr: 'Modèle vocal', en: 'Voice model' }) : 'CLI'"
            @change="pickEngine('voice', $event)"
          >
            <option
              v-for="choice in agentChoices(agentKind)"
              :key="choice.id"
              :value="choice.id"
              :disabled="isMissing('voice', choice.id)"
            >
              {{ choice.display_name }}{{ isMissing("voice", choice.id) ? ` — ${NOT_INSTALLED}` : "" }}
            </option>
          </select>
        </div>

        <!-- The completion API, when that is what holds the conversation.
             The one post billed per token, and the screen says so rather than
             letting someone find out on an invoice: ARIA chooses it for
             nobody, and the per-token rule of 2026-10-24 was reopened only so
             the choice could exist (`aria_core::agent::api`). -->
        <template v-if="onApi">
        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Fournisseur", en: "Provider" }) }}</div>
            <div class="d">
              {{ tr({ fr: "Cette conversation est facturée au jeton, à chaque phrase. Les autres modes ne le sont pas.", en: "This conversation is billed per token, on every sentence. The other modes are not." }) }}
            </div>
          </div>
          <select
            class="txt wide"
            :value="apiPreset?.id"
            :aria-label="tr({ fr: 'Fournisseur de l\'API', en: 'The API\'s provider' })"
            @change="pickApiProvider(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="p in apiPresets" :key="p.id" :value="p.id">
              {{ p.display_name }}
            </option>
          </select>
        </div>

        <!-- Shown for every provider and not only for « Autre »: what it
             serves beyond a gateway of one's own is a proxy in front of a
             known provider, which is the same field. Left empty it is the
             preset's own address, which the placeholder shows. -->
        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Adresse", en: "Address" }) }}</div>
            <div class="d">
              {{ apiTyped
                ? tr({ fr: "L'adresse de base de l'API, avec https:// — ARIA ajoute le reste du chemin.", en: "The API's base address, with https:// — ARIA appends the rest of the path." })
                : tr({ fr: "Laisse vide pour l'adresse du fournisseur. À remplir seulement pour passer par un relais.", en: "Leave empty for the provider's own address. Fill it only to go through a relay." }) }}
            </div>
          </div>
          <input
            class="txt wide"
            :value="draft.agent.api.base_url"
            :placeholder="apiPreset?.base_url || 'https://'"
            :aria-label="tr({ fr: 'Adresse de base de l\'API', en: 'The API\'s base address' })"
            spellcheck="false"
            @change="draft.agent.api.base_url = ($event.target as HTMLInputElement).value.trim(); save()"
          />
        </div>

        <!-- Asked only for an address we know nothing about. A preset declares
             its own wire, and one the screen could re-point would be a preset
             that means nothing. -->
        <div v-if="apiTyped" class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Format", en: "Format" }) }}</div>
            <div class="d">
              {{ tr({ fr: "La plupart des fournisseurs parlent le format OpenAI.", en: "Most providers speak the OpenAI format." }) }}
            </div>
          </div>
          <select
            class="txt wide"
            :value="draft.agent.api.wire"
            :aria-label="tr({ fr: 'Format de l\'API', en: 'The API\'s format' })"
            @change="draft.agent.api.wire = ($event.target as HTMLSelectElement).value as Wire; save()"
          >
            <option v-for="w in engineList?.api.wires ?? []" :key="w.wire" :value="w.wire">
              {{ w.label }}
            </option>
          </select>
        </div>

        <!-- A free field and not a list: a per-provider model catalogue is a
             fact about somebody else's product, and this project references or
             re-measures those rather than restating them from memory. -->
        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Modèle", en: "Model" }) }}</div>
            <div class="d">
              {{ tr({ fr: "Son identifiant complet, tel que le fournisseur l'écrit. Le moins cher suffit : ce poste répond à chaque phrase.", en: "Its full identifier, as the provider writes it. The cheapest is enough: this post answers every sentence." }) }}
            </div>
          </div>
          <input
            class="txt wide"
            :value="draft.agent.model"
            :placeholder="apiPreset?.model || 'claude-haiku-5-5'"
            :aria-label="tr({ fr: 'Modèle de l\'agent principal', en: 'Main agent\'s model' })"
            spellcheck="false"
            @change="draft.agent.model = ($event.target as HTMLInputElement).value.trim(); save()"
          />
        </div>

        <!-- The key never comes back out: the window is told whether there is
             one, the value goes straight to the system keyring, and nothing
             written to `aria.toml` holds it. -->
        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Clé d'API", en: "API key" }) }}</div>
            <div class="d">
              {{ keyStored
                ? tr({ fr: "Enregistrée dans le trousseau de Windows. Saisis-en une autre pour la remplacer.", en: "Saved in the Windows keyring. Type another to replace it." })
                : tr({ fr: "Enregistrée dans le trousseau de Windows, jamais dans un fichier et jamais montrée à un modèle.", en: "Saved in the Windows keyring, never in a file and never shown to a model." }) }}
              {{ tr({ fr: "Elle est lue au démarrage suivant de l'agent.", en: "It is read at the agent's next start." }) }}
              <template v-if="keyError"><br /><b>{{ keyError }}</b></template>
            </div>
          </div>
          <div class="pair">
            <input
              class="txt"
              type="password"
              v-model="keyTyped"
              :placeholder="keyStored ? '••••••••' : 'sk-…'"
              :aria-label="tr({ fr: 'Clé d\'API', en: 'API key' })"
              spellcheck="false"
              autocomplete="off"
              @keyup.enter="saveKey"
            />
            <button class="hudbtn" :disabled="!keyTyped.trim()" @click="saveKey">
              {{ tr({ fr: "enregistrer", en: "save" }) }}
            </button>
            <button v-if="keyStored" class="hudbtn" @click="forgetKey">
              {{ tr({ fr: "effacer", en: "erase" }) }}
            </button>
          </div>
        </div>
        </template>

        <template v-if="agentKind === 'cli' && full">
        <!-- No command row since 2026-11-28: each CLI finds its own program,
             and `agent.command` in `aria.toml` still points elsewhere. -->

        <!-- A list rather than a free field, and the models are asked of the
             engine. The fastest is the default and that is not a compromise:
             this post answers every sentence and is never billed per token. -->
        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Modèle", en: "Model" }) }}</div>
            <div class="d">
              {{ tr({ fr: "Le plus rapide suffit pour la conversation. L'agent principal redémarre aussitôt avec le modèle choisi.", en: "The fastest is enough for conversation. The main agent restarts at once with the model chosen." }) }}
            </div>
          </div>
          <select
            v-model="draft.agent.model"
            @change="save()"
            class="txt wide"
            :aria-label="tr({ fr: 'Modèle de l\'agent principal', en: 'Main agent\'s model' })"
          >
            <option value="">{{ tr({ fr: "le plus rapide (automatique)", en: "the fastest (automatic)" }) }}</option>
            <option v-for="m in voiceModels" :key="m.id" :value="m.id">
              {{ m.display_name }} — {{ TIER_LABEL[m.tier] }}
            </option>
          </select>
        </div>
        </template>

        <!-- 2026-12-12: ARIA decided this alone, answer by answer. Right often
             enough to stay the default, wrong in two opposite ways — at the
             keyboard one wants the table, hands full one wants the sentence.
             A default and not a decree: asking for a tile still gets one. -->
        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Réponses par défaut", en: "Answers by default" }) }}</div>
            <div class="d">{{ ANSWERS_HINT[draft.answers] }}</div>
          </div>
          <div class="seg" role="radiogroup" :aria-label="tr({ fr: 'Réponses par défaut', en: 'Answers by default' })">
            <button
              v-for="a in ANSWER_CHOICES"
              :key="a.value"
              role="radio"
              :aria-checked="draft.answers === a.value"
              :data-on="draft.answers === a.value ? '1' : '0'"
              @click="draft.answers = a.value; save()"
            >
              {{ a.label }}
            </button>
          </div>
        </div>

        <!-- The persona. Shown next to what it is added to, because a field
             that says "your text is appended" without showing to what is a
             field people fill in blind. -->
        <div v-if="full" class="srow col">
          <div class="lbl">
            <div class="n">
              {{ tr({ fr: "Consignes personnelles", en: "Personal instructions" }) }}
              <button class="hudbtn tiny" @click="promptOpen = !promptOpen">
                {{ promptOpen ? tr({ fr: "masquer", en: "hide" }) : tr({ fr: "voir les règles", en: "see the rules" }) }}
              </button>
            </div>
            <div class="d">
              {{ tr({ fr: "Ce qu'ARIA doit savoir de toi, ou comment elle doit te parler. Elles s'ajoutent à ses règles de base sans les remplacer.", en: "What ARIA should know about you, or how she should speak to you. They add to her base rules without replacing them." }) }}
            </div>
          </div>
          <pre v-if="promptOpen" class="shipped">{{ shipped }}</pre>
          <textarea
            v-model="draft.agent.persona"
            @blur="save"
            class="area"
            rows="3"
            :placeholder="tr({ fr: 'Tutoie-moi. Je m\'appelle…', en: 'Call me by my first name. My name is…' })"
            :aria-label="tr({ fr: 'Consignes personnelles', en: 'Personal instructions' })"
          />
        </div>

        </template>

        <template v-if="show('voice')">
        <h3 v-if="full" class="grp">{{ tr({ fr: "Voix", en: "Voice" }) }}</h3>

        <!-- No on/off switch: silencing ARIA is the orb's job.
             The engine, before the voice: which engine is speaking decides
             what the next row even offers. -->
        <div v-if="ENGINES.length > 1" class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Moteur de voix", en: "Voice engine" }) }}</div>
            <div class="d">
              {{ ENGINE_EXPLAINED[draft.voice.engine] }}
              <b>{{ tr({ fr: "Lu au démarrage : le changement prend effet au prochain lancement.", en: "Read at start-up: the change takes effect at the next launch." }) }}</b>
            </div>
          </div>
          <select
            v-model="draft.voice.engine"
            @change="save(); checkKyutai()"
            class="txt wide"
            :aria-label="tr({ fr: 'Moteur de voix', en: 'Voice engine' })"
          >
            <option v-for="e in ENGINES" :key="e" :value="e">
              {{ ENGINE_LABEL[e] }}
            </option>
          </select>
        </div>

        <!-- The voice itself, as a sub-menu, and the **same** sub-menu for
             both engines. Choosing a voice is one gesture; it was two rows
             written separately, which made it look like two.

             A list rather than a `<select>` for two reasons that only show up
             with real data: Kyutai ships twenty-seven voices, which is past
             where a dropdown is comfortable, and each row carries its own
             « écouter » — so a voice can be tried **without** being chosen.
             With the dropdown, auditioning meant selecting, which saved, which
             changed what ARIA sounds like: comparing three voices left the
             third one in force whether or not it was wanted. -->
        <div class="srow col">
          <div class="lbl">
            <div class="n">
              {{ tr({ fr: "Voix", en: "Voice" }) }}
              <button class="hudbtn tiny" @click="personasOpen = !personasOpen">
                {{
                  personasOpen
                    ? tr({ fr: "replier", en: "fold" })
                    : `${tr({ fr: "choisir", en: "choose" })} (${personas.length})`
                }}
              </button>
            </div>
            <div class="d">
              <template v-if="draft.voice.engine === 'kyutai'">
                {{ catalogue.length }}
                {{ tr({ fr: "voix livrées avec le modèle, les mêmes sur toutes les machines. Le défaut en français est", en: "voices shipped with the model, the same on every machine. The French default is" }) }}
                <code>estelle</code>, {{ tr({ fr: "en CC0.", en: "under CC0." }) }}
                <b v-if="!chosenIsCommercial">
                  {{ tr({ fr: "Celle choisie est en CC-BY-NC : pas d'usage commercial.", en: "The one chosen is CC-BY-NC: no commercial use." }) }}
                </b>
                <b v-else-if="kyutai && !kyutai.loaded">
                  {{ tr({ fr: "Le modèle n'est pas encore en mémoire : la première « écoute » prendra quelques secondes, les suivantes non.", en: "The model is not in memory yet: the first « listen » will take a few seconds, the next ones will not." }) }}
                </b>
              </template>
              <template v-else-if="draft.voice.engine === 'phonon'">
                {{ phononVoicesOffered.length }}
                {{ tr({ fr: "voix disponibles avec ce modèle. « Écouter » en essaie une sans la choisir.", en: "voices available with this model. « Listen » tries one without choosing it." }) }}
              </template>
            </div>
          </div>

          <!-- Shut, the choice in force is still readable: a sub-menu that
               hides what it holds makes you open it to find out nothing
               changed. -->
          <div v-if="!personasOpen" class="chosen">
            <span class="pline">
              <span class="pn">{{
                personas.find((p) => p.id === chosen)?.name ?? chosen
              }}</span>
              <code
                v-if="personas.find((p) => p.id === chosen)?.tag"
                class="ptag"
                :title="chosen"
              >{{ personas.find((p) => p.id === chosen)?.tag }}</code>
            </span>
            <button
              class="hudbtn"
              :disabled="trying !== null"
              @click="hear()"
            >
              {{ trying !== null ? "…" : tr({ fr: "écouter", en: "listen" }) }}
            </button>
          </div>

          <div v-else class="personas" role="radiogroup" :aria-label="tr({ fr: 'Voix', en: 'Voice' })">
            <div
              v-for="p in personas"
              :key="p.id"
              class="persona"
              :data-on="p.id === chosen ? '1' : '0'"
            >
              <button
                class="pick"
                role="radio"
                :aria-checked="p.id === chosen"
                @click="choose(p.id)"
              >
                <span class="pline">
                  <span class="pn">{{ p.name }}</span>
                  <code v-if="p.tag" class="ptag" :title="p.id">{{ p.tag }}</code>
                </span>
                <span v-if="p.note" class="pnote" :class="{ warn: !p.shippable }">
                  {{ p.note }}
                </span>
              </button>
              <button
                class="hudbtn tiny"
                :disabled="trying !== null"
                @click="hear(p.id)"
              >
                {{ trying === p.id ? "…" : tr({ fr: "écouter", en: "listen" }) }}
              </button>
            </div>
          </div>
        </div>

        <!-- Phonon: the model, and the licence that goes with it. The rest — the
             voice — is the shared sub-menu above. -->
        <template v-if="draft.voice.engine === 'phonon'">
          <div class="srow">
            <div class="lbl">
              <div class="n">{{ tr({ fr: "Modèle de voix", en: "Voice model" }) }}</div>
              <div class="d">
                {{ tr({ fr: "Change dès la phrase suivante, après quelques secondes de chargement.", en: "Changes from the next sentence, after a few seconds of loading." }) }}
                <b v-if="draft.voice.language.startsWith('fr') && phononModel?.language === 'en'">
                  {{ tr({ fr: "Ce modèle est anglais : il parlera français avec un accent.", en: "This model is English: it will speak French with an accent." }) }}
                </b>
                <b v-if="phononModel?.gated && !phononModel.cached">
                  {{ tr({ fr: "Son téléchargement demande un compte Hugging Face.", en: "Its download needs a Hugging Face account." }) }}
                </b>
              </div>
            </div>
            <select
              :value="phononModel?.repo"
              @change="chooseModel(($event.target as HTMLSelectElement).value)"
              class="txt wide"
              :aria-label="tr({ fr: 'Modèle Phonon', en: 'Phonon model' })"
            >
              <option v-for="m in phononOffered" :key="m.repo" :value="m.repo">
                {{ m.repo.replace("gradium/phonon-", "") }} ·
                {{ m.voices.length > 1 ? tr({ fr: "multilingue", en: "multilingual" }) : m.language }}{{ m.commercial ? "" : " (NC)" }}
              </option>
            </select>
          </div>
          <div v-if="phononVoicesFailed" class="srow">
            <div class="lbl">
              <div class="n">{{ tr({ fr: "Liste des voix", en: "Voice list" }) }}</div>
              <div class="d">
                <b>
                  {{ tr({ fr: "La liste n'a pas pu être chargée (pas de connexion ?). La voix par défaut est utilisée en attendant.", en: "The list could not be loaded (no connection?). The default voice is used meanwhile." }) }}
                </b>
              </div>
            </div>
            <button class="hudbtn" @click="loadPhononVoices">{{ tr({ fr: "réessayer", en: "retry" }) }}</button>
          </div>
        </template>

        <!-- Kyutai: where its weights go, and at what precision. The voice is
             the shared sub-menu above.

             **Two rows fewer than before, and that is the point of decision
             56.** There was a « Pocket TTS binary » row — a path to fill in, a
             .zip to fetch from a releases page — and a port to set because a
             port can be taken. Linking the model did not answer those two
             questions: it removed them. -->
        <template v-if="draft.voice.engine === 'kyutai'">
          <!-- The weights, downloaded when the engine is chosen instead of at
               the next launch.

               Left alone, the model fetches them the first time it is asked to
               speak — which is at start-up, behind an orb that stays dim for
               four hundred megabytes with nothing saying why. Here it is a
               button, with the orb's own loading bar behind it. -->
          <div class="srow col">
            <div class="lbl">
              <div class="n">
                {{ tr({ fr: "Modèle", en: "Model" }) }}
                <button class="hudbtn tiny" :disabled="preparing" @click="prepare">
                  {{
                    preparing
                      ? tr({ fr: "chargement…", en: "loading…" })
                      : kyutai?.loaded
                        ? tr({ fr: "recharger", en: "reload" })
                        : kyutai?.weights
                          ? tr({ fr: "charger la voix", en: "load the voice" })
                          : tr({ fr: "télécharger la voix", en: "download the voice" })
                  }}
                </button>
              </div>
              <div class="d">
                <template v-if="kyutai?.weights">
                  {{ tr({ fr: "Déjà sur la machine, dans", en: "Already on the machine, in" }) }} <code>{{ kyutai.cache }}</code>.
                </template>
                <template v-else>
                  {{ tr({ fr: "Environ 400 Mo, depuis un dépôt public : aucun compte ni jeton Hugging Face n'est nécessaire. Ils vont dans", en: "About 400 MB, from a public repository: no Hugging Face account or token is needed. They go in" }) }}
                  <code>{{ kyutai?.cache }}</code>
                  {{ tr({ fr: "— un dossier qu'ARIA impose, parce que la bibliothèque mettrait sinon son cache là d'où ARIA a été lancée, c'est-à-dire dans le dépôt.", en: "— a folder ARIA sets, because the library would otherwise put its cache where ARIA was launched from, that is in the repository." }) }}
                </template>
                {{ tr({ fr: "Le modèle reste ensuite en mémoire dans le processus d'ARIA : les voix du sous-menu sont écoutables tout de suite, et il n'y a qu'un seul exemplaire chargé, partagé entre l'écoute d'essai et la voix qui parle.", en: "The model then stays in memory in ARIA's process: the sub-menu's voices can be heard at once, and only one copy is loaded, shared between the trial and the voice that speaks." }) }}
              </div>
            </div>
            <div v-if="prepared" class="result">{{ prepared }}</div>
          </div>

          <div class="srow">
            <div class="lbl">
              <div class="n">{{ tr({ fr: "Mémoire", en: "Memory" }) }}</div>
              <div class="d">
                {{ tr({ fr: "Les poids en int8 tiennent moins de mémoire, pour un son légèrement différent. C'est le seul réglage qui change ce qu'on entend — et basculer le fait charger un second exemplaire, jusqu'au prochain lancement.", en: "int8 weights take less memory, for a slightly different sound. It is the only setting that changes what you hear — and switching loads a second copy, until the next launch." }) }}
              </div>
            </div>
            <button
              class="sw"
              role="switch"
              :data-on="draft.voice.kyutai.quantize ? '1' : '0'"
              :aria-checked="draft.voice.kyutai.quantize"
              :aria-label="tr({ fr: 'Poids int8', en: 'int8 weights' })"
              @click="draft.voice.kyutai.quantize = !draft.voice.kyutai.quantize; save()"
            />
          </div>
        </template>

        <!-- 2026-12-01: three voiced frames in a row cut ARIA off, and a
             headset brushing a cheek made them. `crate::voice::Sensitivity`. -->
        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Sensibilité de l'interruption", en: "Interruption sensitivity" }) }}</div>
            <div class="d">
              {{ tr({ fr: "À quel point ARIA se tait quand tu lui parles dessus.", en: "How readily ARIA falls silent when you talk over her." }) }}
              <b>{{ tr({ fr: "Faible", en: "Low" }) }}</b>
              {{ tr({ fr: "ignore les frottements du micro, mais il faut parler un peu plus longtemps pour la couper.", en: "ignores the microphone rubbing, but you have to speak a little longer to cut her off." }) }}
            </div>
          </div>
          <div class="seg" role="radiogroup" :aria-label="tr({ fr: 'Sensibilité de l\'interruption', en: 'Interruption sensitivity' })">
            <button
              v-for="s in SENSITIVITIES"
              :key="s.value"
              role="radio"
              :aria-checked="draft.listen.interruption === s.value"
              :data-on="draft.listen.interruption === s.value ? '1' : '0'"
              @click="draft.listen.interruption = s.value; save()"
            >
              {{ s.label }}
            </button>
          </div>
        </div>

        <!-- Parakeet transcribes for anything that cannot hear — a CLI and an
             API alike. Only a local model hears the audio itself, and nothing
             here would change for it. -->
        <div v-if="agentKind !== 'local'" class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Modèle de transcription", en: "Transcription model" }) }}</div>
            <div class="d">
              <b>{{ tr({ fr: "Complet", en: "Full" }) }}</b>
              {{ tr({ fr: ": 2,5 Go de mémoire, le plus rapide.", en: ": 2.5 GB of memory, the fastest." }) }}
              <b>{{ tr({ fr: "Léger", en: "Light" }) }}</b>
              {{ tr({ fr: ": 1,5 Go, pour un ordinateur modeste. Aussi précis que le complet, un peu plus lent.", en: ": 1.5 GB, for a modest computer. As accurate as the full one, a little slower." }) }}
              <b>{{ tr({ fr: "Au fil de l'eau", en: "As you speak" }) }}</b>
              {{ tr({ fr: ": un autre modèle, 2,6 Go, qui transcrit pendant que tu parles au lieu de relire ton tour à chaque pause. L'attente après que tu te tais ne dépend plus de la longueur de ce que tu viens de dire — un cinquième de seconde, que tu dises trois mots ou que tu parles une minute. En échange il fait environ deux fois plus de fautes. À essayer si ARIA te paraît lente sur les longues demandes.", en: ": a different model, 2.6 GB, that transcribes while you speak instead of re-reading your turn at every pause. The wait after you stop no longer depends on how long you spoke — a fifth of a second, whether you say three words or talk for a minute. In exchange it makes about twice as many mistakes. Worth trying if ARIA feels slow on long requests." }) }}
              {{ tr({ fr: "Chaque modèle est téléchargé une fois, puis chargé aussitôt.", en: "Each model is downloaded once, then loaded at once." }) }}
            </div>
          </div>
          <div class="seg" role="radiogroup" :aria-label="tr({ fr: 'Modèle de transcription', en: 'Transcription model' })">
            <button
              v-for="v in ASR_VARIANTS"
              :key="v.value"
              role="radio"
              :aria-checked="draft.listen.asr === v.value"
              :data-on="draft.listen.asr === v.value ? '1' : '0'"
              @click="draft.listen.asr = v.value; save()"
            >
              {{ v.label }}
            </button>
          </div>
        </div>

        </template>

        <template v-if="show('listen')">
        <h3 v-if="full" class="grp">{{ tr({ fr: "Écoute", en: "Listening" }) }}</h3>

        <!-- Calibration. First tier: the noise floor, which is the one number
             that depends on the room rather than on the voice. -->
        <div class="srow col">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Calibrer le micro", en: "Calibrate the microphone" }) }}</div>
            <div class="d">
              {{ tr({ fr: "ARIA écoute six secondes de silence pour régler la sensibilité du micro. À refaire si elle t'entend mal ou réagit au bruit.", en: "ARIA listens to six seconds of silence to set the microphone's sensitivity. Do it again if she hears you badly or reacts to noise." }) }}
              <b v-if="store.mode === 'off'">{{ tr({ fr: "Active d'abord le micro.", en: "Turn the microphone on first." }) }}</b>
            </div>
          </div>
          <div class="pair">
            <button
              class="hudbtn"
              :disabled="measuring || store.mode === 'off'"
              @click="measure"
            >
              {{ measuring ? tr({ fr: "ne dis rien…", en: "say nothing…" }) : tr({ fr: "mesurer", en: "measure" }) }}
            </button>
          </div>
          <div v-if="noise" class="result">
            <p>{{ noise.verdict }}</p>
            <div class="pair">
              <button class="hudbtn" @click="applyNoise">{{ tr({ fr: "appliquer", en: "apply" }) }}</button>
              <button class="hudbtn" @click="noise = null">{{ tr({ fr: "ignorer", en: "ignore" }) }}</button>
            </div>
            <p class="tiny-note">
              {{ tr({ fr: "Réglage propre à ce micro :", en: "Setting for this microphone only:" }) }} {{ noise.device }}.
            </p>
          </div>
        </div>

        </template>

        <template v-if="full">
        <h3 class="grp">{{ tr({ fr: "Tâches déléguées", en: "Delegated tasks" }) }}</h3>

        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Moteur des tâches déléguées", en: "Delegated tasks' engine" }) }}</div>
            <div class="d">
              {{ tr({ fr: "Le programme qui fait les tâches longues qu'ARIA lui confie.", en: "The program that does the long tasks ARIA hands it." }) }}<br />
              {{
                provider
                  ? availabilityLabel(provider.availability)
                  : tr({ fr: "aucun moteur attaché", en: "no engine attached" })
              }}
              <!-- The three words the voice agent chooses between on its own,
                   and what each one will actually run. Shown because it picks
                   one without asking, and the user is entitled to know. -->
              <span v-for="row in engineList?.delegation.tiers ?? []" :key="row.word">
                <br />{{ TIER_LABEL[row.tier] }} →
                {{ row.model ? row.model.display_name : tr({ fr: "défaut du moteur", en: "engine's default" }) }}
              </span>
              <b v-if="unsupported.length">
                {{ tr({ fr: "Profils non pris en charge par", en: "Profiles not supported by" }) }} {{ provider?.display_name }}{{ tr({ fr: " :", en: ":" }) }}
                {{ unsupported.join(", ") }}.
              </b>
              <!-- A capability you cannot see missing is as much a trap as a
                   profile silently absent. An engine that cannot be asked for
                   permission stops showing cards, and that has to be read. -->
              <b v-for="line in provider?.shortcomings ?? []" :key="line">
                {{ provider?.display_name }} {{ line }}.
              </b>
            </div>
          </div>
          <select
            class="txt wide"
            :value="draft.delegation.engine"
            :aria-label="tr({ fr: 'Moteur des tâches déléguées', en: 'Delegated tasks\' engine' })"
            @change="pickEngine('delegation', $event)"
          >
            <option
              v-for="choice in engineList?.delegation.choices ?? []"
              :key="choice.id"
              :value="choice.id"
              :disabled="isMissing('delegation', choice.id)"
            >
              {{ choice.display_name }} — {{ isMissing("delegation", choice.id) ? NOT_INSTALLED : ENGINE_KIND[choice.kind] }}
            </option>
          </select>
        </div>
        </template>

        <!-- The first-run screen shows this group alone, on its last step. -->
        <template v-if="show('startup')">
        <h3 v-if="full" class="grp">Application</h3>

        <div class="srow" v-if="autostartRead">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Lancer ARIA au démarrage de Windows", en: "Start ARIA with Windows" }) }}</div>
            <div class="d" v-if="autostart !== null">
              {{ tr({ fr: "À l'ouverture de ta session, ARIA démarre en arrière-plan, près de l'horloge.", en: "When you log in, ARIA starts in the background, by the clock." }) }}
            </div>
            <div class="d" v-else>
              {{ tr({ fr: "Disponible dans ARIA installée : la version de développement ne s'inscrit pas au démarrage.", en: "Available in installed ARIA: the development build does not register itself at start-up." }) }}
            </div>
          </div>
          <button
            class="sw"
            role="switch"
            :data-on="autostart ? '1' : '0'"
            :aria-checked="!!autostart"
            :disabled="autostart === null"
            :aria-label="tr({ fr: 'Lancer ARIA au démarrage de Windows', en: 'Start ARIA with Windows' })"
            @click="toggleAutostart"
          />
        </div>
        </template>

        <template v-if="full">
        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Rester en arrière-plan", en: "Stay in the background" }) }}</div>
            <div class="d">
              {{ tr({ fr: "ARIA reste disponible quand sa fenêtre est fermée, et les tâches en cours se terminent.", en: "ARIA stays available when her window is closed, and running tasks finish." }) }}
              <b v-if="!draft.stay_in_background">
                {{ tr({ fr: "Décoché, fermer la fenêtre quitte ARIA et arrête les tâches en cours.", en: "Unticked, closing the window quits ARIA and stops running tasks." }) }}
              </b>
            </div>
          </div>
          <button
            class="sw"
            role="switch"
            :data-on="draft.stay_in_background ? '1' : '0'"
            :aria-checked="draft.stay_in_background"
            :aria-label="tr({ fr: 'Rester en arrière-plan', en: 'Stay in the background' })"
            @click="draft.stay_in_background = !draft.stay_in_background; save()"
          />
        </div>

        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Hooks depuis le réseau", en: "Hooks from the network" }) }}</div>
            <div class="d">
              {{ tr({ fr: "D'autres programmes (n8n, Home Assistant) envoient leurs nouvelles à ARIA, chacun avec sa clé. Décoché, seuls ceux de cette machine le peuvent.", en: "Other programs (n8n, Home Assistant) send their news to ARIA, each with its key. Unticked, only those on this machine can." }) }}
              <b v-if="draft.hooks.network">
                {{ tr({ fr: "Ouvert à l'adresse saisie, port 7422 : celle de cette machine sur ton réseau local. Pris en compte au prochain démarrage.", en: "Open on the address entered, port 7422: this machine's on your local network. Taken into account at the next start." }) }}
              </b>
            </div>
          </div>
          <button
            class="sw"
            role="switch"
            :data-on="draft.hooks.network ? '1' : '0'"
            :aria-checked="draft.hooks.network"
            :aria-label="tr({ fr: 'Hooks depuis le réseau', en: 'Hooks from the network' })"
            @click="draft.hooks.network = !draft.hooks.network; save()"
          />
        </div>
        <div class="srow" v-if="draft.hooks.network">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Adresse d'écoute", en: "Listening address" }) }}</div>
            <div class="d">{{ tr({ fr: "Par exemple 192.168.1.20. 127.0.0.1 reste sur cette machine.", en: "For example 192.168.1.20. 127.0.0.1 stays on this machine." }) }}</div>
          </div>
          <input
            class="txt"
            :value="draft.hooks.address"
            placeholder="192.168.1.20"
            :aria-label="tr({ fr: 'Adresse d\'écoute des hooks', en: 'Hooks\' listening address' })"
            spellcheck="false"
            @change="draft.hooks.address = ($event.target as HTMLInputElement).value.trim(); save()"
          />
        </div>

        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Raccourci global", en: "Global shortcut" }) }}</div>
            <div class="d">
              {{ tr({ fr: "Affiche ou cache ARIA depuis n'importe où. Clique, puis appuie sur la combinaison voulue.", en: "Shows or hides ARIA from anywhere. Click, then press the combination you want." }) }}
            </div>
          </div>
          <button class="skbd" @click="capturing = true">
            {{ capturing ? tr({ fr: "appuie…", en: "press…" }) : draft.global_shortcut }}
          </button>
        </div>

        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Recherche approfondie dans la mémoire", en: "Deep memory search" }) }}</div>
            <div class="d">
              {{ tr({ fr: "ARIA retrouve ses souvenirs par le sens, pas seulement par les mots. Décoche pour libérer environ 1 Go de mémoire : elle cherchera par mots seulement.", en: "ARIA finds her memories by meaning, not only by words. Untick to free about 1 GB of memory: she will search by words only." }) }}
            </div>
          </div>
          <button
            class="sw"
            role="switch"
            :data-on="draft.memory.deep_search ? '1' : '0'"
            :aria-checked="draft.memory.deep_search"
            :aria-label="tr({ fr: 'Recherche approfondie dans la mémoire', en: 'Deep memory search' })"
            @click="draft.memory.deep_search = !draft.memory.deep_search; save()"
          />
        </div>

        <div class="srow">
          <div class="lbl">
            <div class="n">{{ tr({ fr: "Mises à jour", en: "Updates" }) }}</div>
            <div class="d">
              Version {{ version || "…" }}.
              {{ tr({ fr: "ARIA vérifie au démarrage puis toutes les six heures, et propose l'installation.", en: "ARIA checks at start-up and then every six hours, and offers to install." }) }}
              <b v-if="updateNote">{{ updateNote }}</b>
            </div>
          </div>
          <button class="hudbtn" :disabled="update.checking" @click="recheck">
            {{ update.checking ? "…" : tr({ fr: "vérifier", en: "check" }) }}
          </button>
        </div>

        </template>

        <div v-if="error" class="swarn">{{ error }}</div>

        <p v-if="full" class="muted foot">
          {{ tr({ fr: "Les réglages s'enregistrent tout seuls. Certains ne s'appliquent qu'au prochain démarrage.", en: "Settings save themselves. Some only apply at the next start." }) }}
        </p>
      </template>

      <div v-else-if="error" class="swarn">{{ error }}</div>
      <div v-else class="muted">{{ tr({ fr: "Lecture des réglages…", en: "Reading the settings…" }) }}</div>
    </div>
  </div>
</template>

<style scoped>
/* Inside the menu's own scroller now: no frame, no shadow, no height of its
   own. The menu is the surface; this is its content. */
.settings {
  padding: 20px 22px 18px;
}

/* Pinned to the top of the scrolling box, so « fermer » is reachable from
   anywhere in the list. The panel is long enough that the button would
   otherwise be several screens above someone reading the last row — and
   AGENTS.md is blunt about it: nothing important goes where it can be
   scrolled out of reach.

   The negative margins and the padding give it the panel's own gutter back,
   so the backdrop covers the full width as rows slide under it rather than
   letting them show at the edges. */
h2 {
  position: sticky;
  top: 0;
  z-index: 2;
  margin: -20px -22px 14px;
  padding: 20px 22px 12px;
  /* Fully opaque: `--panel` is itself translucent, so anything mixed from it
     let the rows scrolling beneath show through the title. */
  background: #050a12; /* --panel laid over --bg, made solid */
  border-bottom: 1px solid rgba(64, 220, 255, 0.1);
  font-family: var(--font-mono);
  font-size: 11px;
  letter-spacing: 0.3em;
  text-transform: uppercase;
  color: var(--chrome);
  display: flex;
  align-items: center;
  gap: 10px;
}
h2 .sp {
  flex: 1;
}

/* A group title. The first row of a group drops its rule: the title already
   separates it from the group above. */
.grp {
  margin: 22px 0 2px;
  font-family: var(--font-mono);
  font-size: 10.5px;
  font-weight: 500;
  letter-spacing: 0.24em;
  text-transform: uppercase;
  color: var(--cyan);
}
.grp:first-of-type {
  margin-top: 4px;
}
.grp + .srow {
  border-top: none;
}

/* Two buttons acting as one choice. */
.seg {
  display: flex;
  flex-shrink: 0;
  border: 1px solid var(--line);
  border-radius: 8px;
  overflow: hidden;
}
.seg button {
  padding: 6px 10px;
  background: transparent;
  border: none;
  color: var(--dim);
  font: inherit;
  font-size: 12px;
  cursor: pointer;
}
.seg button + button {
  border-left: 1px solid var(--line);
}
.seg button[data-on="1"] {
  background: rgba(64, 220, 255, 0.12);
  color: var(--text);
}
.seg button:disabled {
  opacity: 0.4;
  cursor: default;
}
.seg button:focus-visible {
  outline: 2px solid var(--focus);
  outline-offset: -2px;
}

.srow {
  display: flex;
  align-items: flex-start;
  gap: 14px;
  padding: 11px 0;
  border-top: 1px solid rgba(64, 220, 255, 0.08);
}
.srow .lbl {
  flex: 1;
  min-width: 0;
}
.srow .lbl .n {
  font-size: 14px;
  color: var(--text);
}
.srow .lbl .d {
  font-size: 11.5px;
  color: var(--dim);
  line-height: 1.4;
  margin-top: 3px;
}
.srow .lbl .d code {
  font-family: var(--font-mono);
  color: var(--cyan);
  font-size: 11px;
}
.srow .lbl .d b {
  display: block;
  margin-top: 5px;
  color: var(--chrome);
  font-weight: 500;
}

/* A row whose control is too wide to sit beside its label — the persona, and
   anything else that is a paragraph rather than a value. */
.srow.col {
  flex-direction: column;
  align-items: stretch;
  gap: 8px;
}

.srow .lbl .n .tiny {
  font-size: 11px;
  padding: 2px 7px;
  margin-left: 9px;
  vertical-align: middle;
}

.txt,
.area {
  background: rgba(8, 14, 24, 0.55);
  border: 1px solid var(--line);
  border-radius: var(--r-sm, 8px);
  color: var(--text);
  font-family: var(--font-hud);
  font-size: 12.5px;
  padding: 7px 10px;
  min-width: 0;
}
.txt {
  flex: 0 0 auto;
  width: 148px;
}
.txt.wide {
  width: 212px;
}
/* A port number is five digits. A field sized for a path beside it would
   invite someone to type something else into it. */
.txt.narrow {
  width: 72px;
}
.area {
  width: 100%;
  resize: vertical;
  font-size: 12px;
  line-height: 1.45;
}
/* A field shows focus on its own border rather than with an outline around
   it — but in the shared focus colour, like every other control. */
.txt:focus,
.area:focus {
  outline: none;
  border-color: var(--focus);
  box-shadow: 0 0 0 1px var(--focus);
}

/* What ARIA is told it is. Monospaced and dimmed: it is quoted, not offered
   for editing — the point is to show what the persona is added to. */
.shipped {
  margin: 0;
  padding: 9px 11px;
  background: rgba(8, 14, 24, 0.7);
  border: 1px solid rgba(64, 220, 255, 0.12);
  border-radius: var(--r-sm, 8px);
  color: var(--dim);
  font-family: var(--font-mono);
  font-size: 11px;
  line-height: 1.5;
  white-space: pre-wrap;
  max-height: 180px;
  overflow-y: auto;
}


/* The voice sub-menu. A list and not a dropdown, because twenty-seven entries
   each carry their own « écouter » — see the comment on it in the template. */
.personas {
  display: flex;
  flex-direction: column;
  gap: 2px;
  width: 100%;
  max-height: 320px;
  overflow-y: auto;
  overflow-x: hidden;
  /* Its own scroll, inside a panel that already scrolls. Without the bound,
     twenty-seven rows push every setting below them off the screen and the
     sub-menu stops reading as a sub-menu. */
  padding: 4px;
  border: 1px solid rgba(255, 255, 255, 0.07);
  border-radius: 8px;
  background: rgba(0, 0, 0, 0.16);
}

.persona {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 5px 4px 5px 8px;
  border-radius: 6px;
}
/* « écouter » keeps its width whatever the description is. */
.persona > .hudbtn {
  flex: 0 0 auto;
}
.persona[data-on="1"] {
  background: rgba(183, 164, 255, 0.1);
  box-shadow: inset 2px 0 0 var(--chrome);
}

/* The name is the hit area, so picking does not need the cursor on a dot. */
.pick {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 1px;
  min-width: 0;
  background: none;
  border: 0;
  padding: 2px 0;
  color: inherit;
  font: inherit;
  text-align: left;
  cursor: pointer;
}
.pick:focus-visible {
  outline: 2px solid var(--focus);
  outline-offset: 2px;
}

.pn {
  font-size: 12px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.persona[data-on="1"] .pn {
  color: var(--chrome);
}

/* Under the name and wrapping, never beside it: on one line, a sentence of
   description ate the name and ran under « écouter ». */
.pnote {
  font-size: 11px;
  line-height: 1.35;
  opacity: 0.55;
  white-space: normal;
  overflow-wrap: anywhere;
}

/* The name and its identifier, on the first line. */
.pline {
  display: flex;
  align-items: baseline;
  gap: 6px;
  min-width: 0;
}
.ptag {
  flex: 0 0 auto;
  font-size: 10px;
  opacity: 0.45;
  letter-spacing: 0.04em;
}
/* A licence that forbids shipping is not a detail among details. */
.pnote.warn {
  opacity: 0.9;
  color: var(--chrome);
}

/* Folded: what is in force, still readable without opening anything. */
.chosen {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  width: 100%;
}
.chosen .pn {
  color: var(--chrome);
}

.pair {
  display: flex;
  gap: 7px;
  align-items: center;
  flex: 0 0 auto;
}

/* What a measurement found. Framed, because it is an offer awaiting a
   decision and not a value that has been applied. */
.result {
  border: 1px solid rgba(183, 164, 255, 0.3);
  border-radius: var(--r-sm, 8px);
  background: rgba(183, 164, 255, 0.05);
  padding: 10px 12px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.result .nums {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 16px;
  font-size: 11px;
  color: var(--dim);
}
.result code {
  font-family: var(--font-mono);
  color: var(--chrome);
  font-size: 11px;
}
.result p {
  margin: 0;
  font-size: 12px;
  color: var(--text);
  line-height: 1.45;
}
.result .tiny-note {
  font-size: 11px;
  color: var(--dim);
  line-height: 1.5;
}

.sw {
  flex: 0 0 auto;
  width: 48px;
  height: 28px;
  border: 1px solid var(--line);
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.03);
  cursor: pointer;
  position: relative;
  transition: 0.18s;
}
.sw::after {
  content: "";
  position: absolute;
  top: 4.5px;
  left: 3px;
  width: 17px;
  height: 17px;
  border-radius: 50%;
  background: var(--dim);
  transition: 0.18s;
}
.sw[data-on="1"] {
  border-color: rgba(183, 164, 255, 0.6);
  background: rgba(183, 164, 255, 0.12);
  box-shadow: 0 0 14px rgba(183, 164, 255, 0.22);
}
.sw:disabled {
  cursor: not-allowed;
  opacity: 0.45;
}
.sw[data-on="1"]::after {
  left: 26px;
  background: var(--chrome);
  box-shadow: 0 0 10px var(--chrome);
}
.sw:focus-visible {
  outline: 2px solid var(--focus);
  outline-offset: 3px;
}

.skbd {
  font-family: var(--font-mono);
  font-size: 11px;
  color: var(--cyan);
  border: 1px solid var(--line);
  border-radius: 999px;
  padding: 5px 11px;
  cursor: pointer;
  background: transparent;
  white-space: nowrap;
}
.skbd:hover {
  border-color: var(--cyan);
}

.ver {
  font-family: var(--font-mono);
  font-size: 11px;
  color: var(--dim);
  padding-top: 4px;
}

.hudbtn[data-p="strict"] {
  color: var(--err);
  border-color: rgba(255, 84, 112, 0.4);
}
.hudbtn[data-p="normal"] {
  color: var(--cyan);
  border-color: rgba(64, 220, 255, 0.4);
}
.hudbtn[data-p="autonomous"] {
  color: var(--chrome);
  border-color: rgba(183, 164, 255, 0.4);
}

.swarn {
  margin-top: 12px;
  font-size: 11.5px;
  line-height: 1.45;
  color: var(--chrome);
  border-left: 2px solid var(--chrome);
  padding-left: 10px;
}

h2 .ok {
  font-family: var(--font-mono);
  font-size: 11px;
  letter-spacing: 0.18em;
  text-transform: uppercase;
  color: var(--ok);
}

.fade-enter-active,
.fade-leave-active {
  transition: opacity 0.25s ease;
}
.fade-enter-from,
.fade-leave-to {
  opacity: 0;
}

/* The closing note: what a save does, and what it does not. */
.foot {
  margin: 18px 0 0;
  padding-top: 14px;
  border-top: 1px solid rgba(64, 220, 255, 0.08);
  font-size: 11px;
  line-height: 1.5;
}
</style>
