<script setup lang="ts">
/**
 * The first-run screen (T12): six steps over the main window, once.
 *
 * **The models do not wait for it.** The voice and the ear start fetching their
 * weights the moment the application starts, with the shipped defaults — the
 * recommended ones. Every choice made here is applied live through the same
 * `set_config` the settings use, so the screen costs no time: the 2.4 GB of
 * the ear come down while someone reads the first step. The footer shows that
 * download on every step.
 *
 * **The steps are the settings themselves**, one group at a time
 * (`<Settings only="…">`), never a copy — AGENTS.md's first invariant. What is
 * here and nowhere else is what a newcomer needs before anything works: is
 * a CLI installed — without Claude Code, Antigravity, Codex then Vibe is
 * chosen at start when it is there, `engines::first_engine` — and — for a gated voice model, which the
 * French one no longer is — a Hugging Face token. The last step embeds
 * `only="startup"`: the switch that starts ARIA at login.
 *
 * The « Toi » step is the other exception, added on 2026-12-12: it writes to
 * the **memory**, not to the settings, so there is no group of
 * `<Settings>` for it to embed. It exists because a memory that is empty on
 * the first sentence makes ARIA stop and ask for things it should know — « la
 * météo pour demain » could not be answered at all for want of a city.
 *
 * Finishing writes `welcomed = true`. Nothing in the settings plays it again:
 * set `welcomed = false` in `aria.toml`.
 */
import { computed, onBeforeUnmount, ref, watch } from "vue";

import Settings from "./Settings.vue";
import {
  getConfig,
  hfToken,
  introduce,
  openLink,
  phononModels,
  providerInfo,
  saveConfig,
  saveHfToken,
} from "../lib/bridge";
import {
  LOAD_LABEL,
  type Introduction,
  type PhononModel,
  type ProviderInfo,
} from "../lib/contract";
import { tr } from "../lib/i18n";
import { store } from "../lib/store";
import { describeDownload } from "../lib/download";

const emit = defineEmits<{ done: [] }>();

const STEPS = ["welcome", "agent", "you", "voice", "micro", "ready"] as const;

function stepName(key: (typeof STEPS)[number]): string {
  switch (key) {
    case "welcome":
      return tr({ fr: "Bienvenue", en: "Welcome" });
    case "agent":
      return "Agent";
    case "you":
      return tr({ fr: "Toi", en: "You" });
    case "voice":
      return tr({ fr: "Voix", en: "Voice" });
    case "micro":
      return tr({ fr: "Micro", en: "Microphone" });
    case "ready":
      return tr({ fr: "Prêt", en: "Ready" });
  }
}
const step = ref(0);

// ------------------------------------------------------------ Claude Code
const provider = ref<ProviderInfo | null>(null);
const checking = ref(false);
async function checkCli() {
  checking.value = true;
  try {
    provider.value = await providerInfo();
  } finally {
    checking.value = false;
  }
}
void checkCli();
const cliReady = computed(() => provider.value?.availability.state === "ready");

// --------------------------------------------------------- Hugging Face
/**
 * Whether the voice in force needs a token nobody has given yet.
 *
 * Re-read every few seconds while the voice step is open, because the model is
 * chosen in the embedded settings below and they do not report back.
 */
const needsToken = ref(false);
const token = ref("");
const tokenError = ref<string | null>(null);
const tokenSaved = ref(false);

async function checkToken() {
  try {
    const [config, models, has] = await Promise.all([getConfig(), phononModels(), hfToken()]);
    const french = config.voice.language.toLowerCase().startsWith("fr");
    const model: PhononModel | undefined =
      models.find((m) => m.repo === config.voice.phonon.model) ??
      (french ? models.find((m) => m.language === "fr") : undefined) ??
      models[0];
    needsToken.value = !!model && model.gated && !model.cached && !has;
  } catch {
    needsToken.value = false;
  }
}

async function sendToken() {
  tokenError.value = null;
  try {
    await saveHfToken(token.value);
    token.value = "";
    tokenSaved.value = true;
    await checkToken();
  } catch (e) {
    tokenError.value = String(e);
  }
}

let poll: number | undefined;
watch(
  step,
  (now) => {
    window.clearInterval(poll);
    if (STEPS[now] === "voice") {
      void checkToken();
      poll = window.setInterval(checkToken, 3000);
    }
    if (STEPS[now] === "welcome") void checkCli();
    // Left the « Toi » step, forwards or backwards: what was typed is kept.
    if (STEPS[now] !== "you") void keepAbout();
  },
  { immediate: true },
);
onBeforeUnmount(() => window.clearInterval(poll));

// ------------------------------------------------------------------- you
/**
 * The three basics, written to the memory on a button — and on leaving the
 * step, for someone who types and goes straight on.
 *
 * **Once, and once only.** The memory appends: a save per keystroke would
 * leave a page holding forty versions of a half typed name, and a save each
 * time the user walked back through the step would hold the same three facts
 * three times. So the fields lock once it is written, with the ✓ saying where
 * it went — the page is a file they can open and edit, which is a better
 * answer than a form that tries to be editable.
 */
const about = ref<Introduction>({ name: "", city: "", about: "" });
const kept = ref<string | null>(null);
const keptError = ref<string | null>(null);
const nothingYet = computed(
  () => !about.value.name.trim() && !about.value.city.trim() && !about.value.about.trim(),
);

async function keepAbout() {
  if (kept.value !== null || nothingYet.value) return;
  keptError.value = null;
  try {
    // `null` means the core found nothing worth a page — no name. Kept as
    // `null` so the fields stay open rather than locking on a non-event.
    kept.value = await introduce(about.value);
  } catch (e) {
    keptError.value = String(e);
  }
}

// ------------------------------------------------------------- progress
const download = computed(() => describeDownload(store.download));

const loading = computed(() =>
  store.loading.pending.map((what) => LOAD_LABEL[what]).join(", "),
);
const ready = computed(() => !store.download && store.loading.pending.length === 0);

// --------------------------------------------------------------- finish
const finishing = ref(false);
async function finish() {
  finishing.value = true;
  try {
    // Read fresh: the embedded settings have written the file at every step.
    const config = await getConfig();
    await saveConfig({ ...config, welcomed: true });
    emit("done");
  } finally {
    finishing.value = false;
  }
}
</script>

<template>
  <div class="scrim" role="dialog" aria-modal="true" aria-labelledby="frTitle">
    <div class="card ring">
      <header>
        <h2 id="frTitle">{{ tr({ fr: "Premier démarrage", en: "First start" }) }}</h2>
        <ol class="steps">
          <li
            v-for="(name, i) in STEPS"
            :key="name"
            :data-state="i === step ? 'on' : i < step ? 'done' : 'todo'"
          >
            <button :disabled="i > step" @click="step = i">{{ stepName(name) }}</button>
          </li>
        </ol>
      </header>

      <div class="body">
        <!-- 1 ─ Welcome, and the one thing that cannot be fixed from here. -->
        <section v-if="step === 0">
          <p class="lead">{{ tr({ fr: "Bonjour, je suis", en: "Hello, I'm" }) }} <b>ARIA</b>.</p>
          <Settings only="language" />
          <p>
            {{ tr({ fr: "Tu me parles, je réponds à voix haute, et je confie les tâches longues à des agents qui travaillent pendant que tu fais autre chose. Quatre réglages, et c'est parti. Les modèles se téléchargent déjà en arrière-plan.", en: "You talk to me, I answer aloud, and I hand long tasks to agents that work while you do something else. Four settings, and off we go. The models are already downloading in the background." }) }}
          </p>
          <div class="check" :data-ok="cliReady ? '1' : '0'">
            <template v-if="checking && !provider">{{ tr({ fr: "Recherche d'une CLI…", en: "Looking for a CLI…" }) }}</template>
            <template v-else-if="cliReady">
              ✓ {{ provider?.display_name }}
              {{ tr({ fr: "est installé : c'est lui qui fera réfléchir ARIA.", en: "is installed: it is what will make ARIA think." }) }}
            </template>
            <template v-else>
              <b>{{ tr({ fr: "Aucune CLI trouvée.", en: "No CLI found." }) }}</b>
              {{ tr({ fr: "C'est elle qui fait réfléchir ARIA. Installe Claude Code en suivant", en: "It is what makes ARIA think. Install Claude Code by following" }) }}
              <a href="https://claude.com/claude-code" @click.prevent="openLink('https://claude.com/claude-code')">claude.com/claude-code</a>,
              {{ tr({ fr: "puis connecte-toi en lançant", en: "then log in by running" }) }} <code>claude</code>
              {{ tr({ fr: "une fois dans un terminal.", en: "once in a terminal." }) }}
              Antigravity CLI (<code>agy</code>), Codex CLI (<code>codex</code>) {{ tr({ fr: "et", en: "and" }) }}
              Mistral Vibe (<code>vibe</code>)
              {{ tr({ fr: "conviennent aussi : relance alors ARIA pour qu'elle les trouve.", en: "work too: then restart ARIA so she finds them." }) }}
              <button class="hudbtn" :disabled="checking" @click="checkCli">
                {{ checking ? "…" : tr({ fr: "vérifier à nouveau", en: "check again" }) }}
              </button>
            </template>
          </div>
        </section>

        <!-- 2 ─ The main agent. -->
        <section v-else-if="step === 1">
          <p>
            {{ tr({ fr: "Qui te répond, et comment. Le mode recommandé transcrit ta voix et la confie à une CLI, avec ton abonnement ; un modèle local tourne entièrement sur cet ordinateur ; une API en ligne ne demande qu'une adresse et une clé, mais c'est le seul mode facturé au jeton. Tu peux changer d'avis à tout moment dans les réglages.", en: "Who answers you, and how. The recommended mode transcribes your voice and hands it to a CLI, on your subscription; a local model runs entirely on this computer; an online API asks only for an address and a key, but is the only mode billed per token. You can change your mind at any time in the settings." }) }}
          </p>
          <Settings only="agent" />
        </section>

        <!-- 3 ─ Who ARIA is working for. 2026-12-12: « la météo pour demain »
             could not be answered at all, because ARIA had no city for its
             user and had to stop and ask for one. Everything optional. -->
        <section v-else-if="step === 2">
          <p>
            {{ tr({ fr: "Ce qu'ARIA retient de toi, pour ne pas avoir à le demander. Tout est facultatif, et tu peux le corriger ou le supprimer à tout moment : c'est un fichier dans ton dossier personnel.", en: "What ARIA keeps about you, so it does not have to ask. All optional, and you can correct or delete any of it at any time: it is a file in your own folder." }) }}
          </p>
          <div class="fields">
            <label>
              <span>{{ tr({ fr: "Comment ARIA doit t'appeler", en: "What ARIA should call you" }) }}</span>
              <input
                v-model="about.name"
                class="txt"
                spellcheck="false"
                :readonly="kept !== null"
                :placeholder="tr({ fr: 'Jeanne', en: 'Jane' })"
              />
            </label>
            <label>
              <span>{{ tr({ fr: "Où tu habites", en: "Where you live" }) }}</span>
              <input
                v-model="about.city"
                class="txt"
                spellcheck="false"
                :readonly="kept !== null"
                :placeholder="tr({ fr: 'Lyon', en: 'Bristol' })"
              />
              <small>{{ tr({ fr: "Pour la météo, les horaires et ce qui est ouvert près de toi.", en: "For the weather, opening times and what is open near you." }) }}</small>
            </label>
            <label>
              <span>{{ tr({ fr: "Autre chose à savoir", en: "Anything else to know" }) }}</span>
              <textarea
                v-model="about.about"
                class="area"
                rows="2"
                :readonly="kept !== null"
                :placeholder="tr({ fr: 'Je suis sage-femme et je travaille de nuit.', en: 'I am a midwife and I work nights.' })"
              />
            </label>
          </div>
          <p v-if="kept" class="check" data-ok="1">
            ✓ {{ tr({ fr: "C'est noté dans", en: "Noted in" }) }} <code>{{ kept }}</code>.
            {{ tr({ fr: "Pour changer, ouvre ce fichier, ou dis-le à ARIA.", en: "To change it, open that file, or tell ARIA." }) }}
          </p>
          <template v-else>
            <div class="pair keep">
              <button class="hudbtn" :disabled="nothingYet" @click="keepAbout">
                {{ tr({ fr: "enregistrer", en: "save" }) }}
              </button>
              <small v-if="!about.name.trim() && !nothingYet">
                {{ tr({ fr: "Il faut au moins un prénom : c'est lui qui nomme la page.", en: "A name is needed: it is what the page is called." }) }}
              </small>
            </div>
            <p v-if="keptError" class="err">{{ keptError }}</p>
          </template>
        </section>

        <!-- 4 ─ The voice, and the token the French ones need. -->
        <section v-else-if="step === 3">
          <div v-if="needsToken" class="check" data-ok="0">
            <b>{{ tr({ fr: "Le modèle de voix choisi demande un compte Hugging Face.", en: "The voice model chosen needs a Hugging Face account." }) }}</b>
            <ol class="howto">
              <li>
                {{ tr({ fr: "Accepte la licence du modèle sur", en: "Accept the model's licence on" }) }}
                <a href="https://huggingface.co/gradium" target="_blank" rel="noreferrer">huggingface.co/gradium</a>.
              </li>
              <li>
                {{ tr({ fr: "Crée un jeton en lecture sur", en: "Create a read token on" }) }}
                <a href="https://huggingface.co/settings/tokens" target="_blank" rel="noreferrer">huggingface.co/settings/tokens</a>,
                {{ tr({ fr: "puis colle-le ici.", en: "then paste it here." }) }}
              </li>
            </ol>
            <div class="pair">
              <input
                v-model="token"
                class="txt"
                type="password"
                placeholder="hf_…"
                spellcheck="false"
                :aria-label="tr({ fr: 'Jeton Hugging Face', en: 'Hugging Face token' })"
                @keydown.enter="sendToken"
              />
              <button class="hudbtn" :disabled="!token.trim()" @click="sendToken">
                {{ tr({ fr: "enregistrer", en: "save" }) }}
              </button>
            </div>
            <p v-if="tokenError" class="err">{{ tokenError }}</p>
          </div>
          <p v-else-if="tokenSaved" class="check" data-ok="1">
            ✓ {{ tr({ fr: "Jeton enregistré : la voix se charge.", en: "Token saved: the voice is loading." }) }}
          </p>
          <Settings only="voice" />
        </section>

        <!-- 5 ─ The microphone. -->
        <section v-else-if="step === 4">
          <p>
            {{ tr({ fr: "Pour qu'ARIA t'entende bien et ignore le bruit de la pièce. Facultatif, mais conseillé.", en: "So that ARIA hears you well and ignores the room's noise. Optional, but advised." }) }}
          </p>
          <Settings only="listen" />
        </section>

        <!-- 6 ─ Ready, or nearly. -->
        <section v-else>
          <p class="lead" v-if="ready">{{ tr({ fr: "Tout est prêt.", en: "All set." }) }}</p>
          <p class="lead" v-else>{{ tr({ fr: "Presque prêt.", en: "Nearly ready." }) }}</p>
          <ul class="tips">
            <li>
              {{ tr({ fr: "Dis", en: "Say" }) }} « <b>Aria</b> »
              {{ tr({ fr: "suivi de ta demande, ou écris-la en bas.", en: "followed by your request, or type it below." }) }}
            </li>
            <li>
              <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>C</kbd>
              {{ tr({ fr: "affiche ou cache ARIA depuis n'importe où.", en: "shows or hides ARIA from anywhere." }) }}
            </li>
            <li>{{ tr({ fr: "Fermer la fenêtre ne l'arrête pas : elle reste près de l'horloge.", en: "Closing the window does not stop her: she stays by the clock." }) }}</li>
            <li>{{ tr({ fr: "Tout se change ensuite dans les réglages, menu de gauche.", en: "Everything can be changed later in the settings, left menu." }) }}</li>
          </ul>
          <Settings only="startup" />
          <p v-if="!ready" class="muted">
            {{ tr({ fr: "Tu peux commencer maintenant : le reste finit de se charger en arrière-plan.", en: "You can start now: the rest finishes loading in the background." }) }}
          </p>
        </section>
      </div>

      <footer>
        <div class="progress" aria-live="polite">
          <template v-if="download">
            <div class="bar"><i :style="{ width: `${download.share * 100}%` }" /></div>
            <span>{{ download.line }}</span>
          </template>
          <span v-else-if="loading">{{ tr({ fr: "Chargement :", en: "Loading:" }) }} {{ loading }}…</span>
          <span v-else class="muted">{{ tr({ fr: "Modèles prêts.", en: "Models ready." }) }}</span>
        </div>
        <div class="nav">
          <button v-if="step > 0" class="hudbtn" @click="step -= 1">{{ tr({ fr: "précédent", en: "back" }) }}</button>
          <button
            v-if="step < STEPS.length - 1"
            class="hudbtn primary"
            @click="step += 1"
          >
            {{ tr({ fr: "suivant", en: "next" }) }}
          </button>
          <button
            v-else
            class="hudbtn primary"
            :disabled="finishing"
            @click="finish"
          >
            {{ tr({ fr: "commencer", en: "start" }) }}
          </button>
        </div>
      </footer>
    </div>
  </div>
</template>

<style scoped>
.scrim {
  position: fixed;
  inset: 0;
  z-index: 50;
  display: grid;
  place-items: center;
  padding: 24px;
  background: rgba(1, 4, 9, 0.82);
  backdrop-filter: blur(6px);
}

.card {
  width: min(680px, 100%);
  max-height: calc(100vh - 48px);
  display: flex;
  flex-direction: column;
  border-radius: var(--r-lg);
  background: #050a12;
  box-shadow: var(--glow);
  overflow: hidden;
}

header {
  padding: 18px 22px 12px;
  border-bottom: 1px solid rgba(183, 164, 255, 0.14);
}
h2 {
  margin: 0 0 12px;
  font-family: var(--font-mono);
  font-size: 12px;
  font-weight: 400;
  letter-spacing: 0.3em;
  text-transform: uppercase;
  color: var(--chrome);
}

.steps {
  display: flex;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}
.steps li {
  flex: 1;
}
.steps button {
  width: 100%;
  min-height: 28px;
  padding: 4px 6px;
  border: 0;
  border-bottom: 2px solid rgba(183, 164, 255, 0.18);
  background: none;
  color: var(--dim);
  font-family: var(--font-hud);
  font-size: 13px;
  cursor: pointer;
}
.steps button:disabled {
  cursor: default;
}
.steps [data-state="done"] button {
  color: var(--text);
  border-bottom-color: rgba(183, 164, 255, 0.5);
}
.steps [data-state="on"] button {
  color: var(--chrome);
  border-bottom-color: var(--chrome);
}

.body {
  flex: 1;
  overflow-y: auto;
  padding: 18px 22px;
  font-family: var(--font-read);
  font-size: 14px;
  line-height: 1.55;
  color: var(--text);
}
.body p {
  margin: 0 0 12px;
}
.lead {
  font-size: 18px;
}
.lead b {
  color: var(--amber);
  font-weight: 600;
}
.muted {
  color: var(--dim);
}

/* A prerequisite, said once and plainly: green when met, red when not. */
.check {
  margin: 14px 0;
  padding: 12px 14px;
  border-radius: var(--r-md);
  border: 1px solid rgba(255, 84, 112, 0.45);
  background: rgba(255, 84, 112, 0.06);
}
.check[data-ok="1"] {
  border-color: rgba(67, 255, 164, 0.4);
  background: rgba(67, 255, 164, 0.05);
}
.check pre,
.check code {
  font-family: var(--font-mono);
  font-size: 12px;
}
.check pre {
  margin: 8px 0 10px;
  padding: 8px 10px;
  border-radius: var(--r-sm);
  background: rgba(255, 255, 255, 0.05);
  user-select: all;
}
.howto {
  margin: 8px 0 10px;
  padding-left: 20px;
}
.check a {
  color: var(--cyan);
}
.pair {
  display: flex;
  gap: 8px;
}
.txt {
  flex: 1;
  min-height: 28px;
  padding: 4px 10px;
  border-radius: var(--r-sm);
  border: 1px solid rgba(183, 164, 255, 0.3);
  background: rgba(255, 255, 255, 0.04);
  color: var(--text);
  font-family: var(--font-mono);
  font-size: 12px;
}
.err {
  margin-top: 8px;
  color: var(--err);
}

/* The « Toi » step. One column: three short answers read faster stacked
   than side by side, and the hint under the city has to sit with it. */
.fields {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.fields label {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.fields label > span {
  font-size: 12px;
  color: var(--muted);
}
.fields small {
  font-size: 11px;
  color: var(--muted);
}
.keep {
  margin-top: 12px;
  align-items: center;
}
.keep small {
  font-size: 11px;
  color: var(--muted);
}
.fields .area {
  padding: 6px 10px;
  border-radius: var(--r-sm);
  border: 1px solid rgba(183, 164, 255, 0.3);
  background: rgba(255, 255, 255, 0.04);
  color: var(--text);
  font-family: inherit;
  font-size: 12px;
  resize: vertical;
}

.tips {
  margin: 0 0 14px;
  padding-left: 20px;
}
.tips li {
  margin-bottom: 6px;
}
kbd {
  padding: 1px 6px;
  border-radius: 5px;
  border: 1px solid rgba(183, 164, 255, 0.35);
  font-family: var(--font-mono);
  font-size: 12px;
}

/* The embedded settings bring their own padding for the menu; here the card
   already has it. */
.body :deep(.settings) {
  padding: 0;
}

footer {
  display: flex;
  align-items: center;
  gap: 16px;
  padding: 12px 22px 16px;
  border-top: 1px solid rgba(183, 164, 255, 0.14);
}
.progress {
  flex: 1;
  min-width: 0;
  font-family: var(--font-mono);
  font-size: 11px;
  color: var(--text);
}
.progress span {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.bar {
  height: 4px;
  margin-bottom: 6px;
  border-radius: 2px;
  background: rgba(255, 255, 255, 0.08);
  overflow: hidden;
}
.bar i {
  display: block;
  height: 100%;
  background: var(--ring);
  transition: width 0.3s;
}
.nav {
  display: flex;
  gap: 8px;
}
.primary {
  border-color: var(--chrome);
  color: var(--chrome);
}
</style>
